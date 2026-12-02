// SPDX-License-Identifier: AGPL-3.0-only

//! Enable Banking: the client of
//! `ferrofolio/infrastructure/client/financial/enablebanking/enablebanking_client.py`
//! and the fetcher of `client/entity/financial/psd2/enablebanking_fetcher.py`.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use core_app::ports::open_banking::{LoginRequest, ProviderFailure, ProviderTx};
use core_domain::dates::{Date, add_days};
use core_domain::datetime::DateTime;
use core_domain::entity::EntityType;
use core_domain::external_entity::{
    ExternalEntity, ExternalEntityConnectionResult, ExternalEntityLinkCompletion,
    ExternalEntitySetupResponseCode, ProviderExternalEntityDetails, PsuType,
};
use core_domain::external_integration::{
    EnabledExternalIntegrations, ExternalIntegrationId, ExternalIntegrationPayload,
    IntegrationSetupErrorCode,
};
use core_domain::global_position::{Account, AccountType};
use http::Method;
use infra_market::pyjson::PyJson;
use serde_json::json;
use tokio::sync::Mutex;

use crate::Context;
use crate::http::{Call, CallError, send, status_error};
use crate::jwt;
use crate::transactions::{MappingError, get, get_or_empty, map_enablebanking, type_name};

/// `REQUEST_TIMEOUT`.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// `ASPSPS_TTL`.
const ASPSPS_TTL: Duration = Duration::from_secs(86_400);
/// `MAX_CONSENT_VALIDITY_SECONDS`.
const MAX_CONSENT_VALIDITY_SECONDS: i64 = 90 * 24 * 60 * 60;
/// `MAX_TRANSACTION_PAGES`.
const MAX_TRANSACTION_PAGES: usize = 50;
/// `FALLBACK_HISTORY_DAYS`.
const FALLBACK_HISTORY_DAYS: i64 = 89;
/// `CALLBACK_PATH`.
pub const CALLBACK_PATH: &str = "/api/v1/entities/external/callback";
/// `DEFAULT_REDIRECT_BASE`.
const DEFAULT_REDIRECT_BASE: &str = "http://localhost:7592";
/// `BALANCE_TYPE_PREFERENCE`.
const BALANCE_TYPE_PREFERENCE: [&str; 5] = ["CLAV", "ITAV", "CLBD", "XPCD", "OTHR"];

/// The credentials of the application, never logged.
#[derive(Clone)]
struct Credentials {
    application_id: String,
    private_key: String,
}

/// Why a request failed, as `_request` raises it.
#[derive(Debug, Clone, PartialEq)]
enum EbError {
    Call(CallError),
    /// `TooManyRequests`, raised for a `429` before the status is checked.
    TooManyRequests,
    /// `IntegrationSetupError(INVALID_PRIVATE_KEY)` of `_build_jwt`.
    InvalidPrivateKey,
}

impl EbError {
    fn status(&self) -> Option<u16> {
        match self {
            EbError::Call(CallError::Status { status, .. }) => Some(*status),
            _ => None,
        }
    }

    /// The exception propagating unhandled, as the routes answer it.
    fn failure(self) -> ProviderFailure {
        match self {
            EbError::TooManyRequests => ProviderFailure::TooManyRequests,
            EbError::InvalidPrivateKey => {
                ProviderFailure::Setup(IntegrationSetupErrorCode::InvalidPrivateKey)
            }
            EbError::Call(error) => ProviderFailure::Unexpected(error.message(false)),
        }
    }
}

fn mapping(error: MappingError) -> ProviderFailure {
    ProviderFailure::Unexpected(error.0)
}

/// `EnableBankingClient` with its credentials and the cache of the institutions.
#[derive(Debug)]
pub struct EnableBankingClient {
    http: infra_http::Client,
    base_url: String,
    credentials: Mutex<Option<Credentials>>,
    aspsps: Mutex<HashMap<String, (Instant, Vec<PyJson>)>>,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Credentials(<redacted>)")
    }
}

impl EnableBankingClient {
    pub fn new(http: infra_http::Client, base_url: &str) -> Self {
        EnableBankingClient {
            http,
            base_url: base_url.to_owned(),
            credentials: Mutex::new(None),
            aspsps: Mutex::new(HashMap::new()),
        }
    }

    /// `setup(credentials)`: keeps the credentials and checks them with
    /// `GET /application`.
    pub async fn setup(&self, payload: &ExternalIntegrationPayload) -> Result<(), ProviderFailure> {
        let application_id = payload.0.get("application_id").filter(|v| !v.is_empty());
        let private_key = payload.0.get("private_key").filter(|v| !v.is_empty());
        let (Some(application_id), Some(private_key)) = (application_id, private_key) else {
            return Err(ProviderFailure::Setup(
                IntegrationSetupErrorCode::InvalidCredentials,
            ));
        };
        *self.credentials.lock().await = Some(Credentials {
            application_id: application_id.clone(),
            private_key: private_key.clone(),
        });
        match self.request(Method::GET, "/application", Vec::new(), None).await {
            Ok(_) => Ok(()),
            Err(EbError::InvalidPrivateKey) => Err(ProviderFailure::Setup(
                IntegrationSetupErrorCode::InvalidPrivateKey,
            )),
            Err(error) => {
                let code = match error.status() {
                    Some(status @ (401 | 403)) => {
                        tracing::error!(status, "Error validating Enable Banking credentials");
                        IntegrationSetupErrorCode::InvalidCredentials
                    }
                    Some(status) => {
                        tracing::error!(status, "Error validating Enable Banking credentials");
                        IntegrationSetupErrorCode::Unknown
                    }
                    None => {
                        tracing::error!("Unexpected error during Enable Banking setup");
                        IntegrationSetupErrorCode::Unknown
                    }
                };
                Err(ProviderFailure::Setup(code))
            }
        }
    }

    /// `_request(method, path, params, json)`.
    async fn request(
        &self,
        method: Method,
        path: &str,
        query: Vec<(String, String)>,
        body: Option<serde_json::Value>,
    ) -> Result<PyJson, EbError> {
        let credentials = self.credentials.lock().await.clone();
        let Some(credentials) = credentials else {
            return Err(EbError::Call(CallError::Transport(
                "Client not set up. Call setup() first.".to_owned(),
            )));
        };
        let now = jiff::Timestamp::now().as_second();
        let token = jwt::build(&credentials.application_id, &credentials.private_key, now)
            .map_err(|_| {
                tracing::error!("Failed to build Enable Banking JWT");
                EbError::InvalidPrivateKey
            })?;
        let url = format!("{}{path}", self.base_url);
        let (status, json, shown) = send(
            &self.http,
            Call {
                method,
                url,
                query,
                bearer: Some(&token),
                body: body.map(|body| body.to_string()),
                timeout: REQUEST_TIMEOUT,
                follow_redirects: false,
            },
        )
        .await
        .map_err(|error| {
            tracing::error!("Request error calling Enable Banking");
            EbError::Call(error)
        })?;
        if !(200..300).contains(&status) {
            if status == 429 {
                return Err(EbError::TooManyRequests);
            }
            tracing::error!(status, "Error calling Enable Banking");
            return Err(EbError::Call(status_error(status, shown, json)));
        }
        json.ok_or(EbError::Call(CallError::Json))
    }

    /// `get_aspsps(country)`, cached for a day.
    async fn get_aspsps(&self, country: &str) -> Result<Vec<PyJson>, ProviderFailure> {
        let key = format!("aspsps:{country}");
        if let Some((at, cached)) = self.aspsps.lock().await.get(&key)
            && at.elapsed() < ASPSPS_TTL
        {
            return Ok(cached.clone());
        }
        let data = match self
            .request(
                Method::GET,
                "/aspsps",
                vec![("country".to_owned(), country.to_owned())],
                None,
            )
            .await
        {
            Ok(data) => data,
            Err(error) if error.status() == Some(403) => {
                tracing::warn!("Enable Banking app not linked to any account for the country");
                return Err(ProviderFailure::AppNotLinked);
            }
            Err(error) => return Err(error.failure()),
        };
        // `data.get("aspsps", [])`, which the callers iterate.
        let aspsps = match get(&data, "aspsps").map_err(mapping)? {
            None => Vec::new(),
            Some(PyJson::Array(items)) => items.clone(),
            Some(other) => {
                return Err(ProviderFailure::Unexpected(format!(
                    "'{}' object is not iterable",
                    type_name(other)
                )));
            }
        };
        self.aspsps
            .lock()
            .await
            .insert(key, (Instant::now(), aspsps.clone()));
        Ok(aspsps)
    }

    /// `_find_aspsp(country, name)`.
    async fn find_aspsp(&self, country: &str, name: &str) -> Result<Option<PyJson>, ProviderFailure> {
        for aspsp in self.get_aspsps(country).await? {
            if get(&aspsp, "name").map_err(mapping)?.and_then(PyJson::as_str) == Some(name) {
                return Ok(Some(aspsp));
            }
        }
        Ok(None)
    }

    // The fetcher.

    /// `EnableBankingFetcher.setup(integrations)`.
    pub async fn setup_from(
        &self,
        integrations: &EnabledExternalIntegrations,
    ) -> Result<(), ProviderFailure> {
        match integrations.get(&ExternalIntegrationId::EnableBanking) {
            Some(payload) => self.setup(payload).await,
            None => Err(ProviderFailure::IntegrationRequired(
                ExternalIntegrationId::EnableBanking,
            )),
        }
    }

    /// `create_or_link(request)`.
    pub async fn create_or_link(
        &self,
        request: &LoginRequest,
        context: &Context,
    ) -> Result<ExternalEntityConnectionResult, ProviderFailure> {
        let external_entity = &request.external_entity;
        let stored = stored_payload(external_entity)?;
        let aspsp = self.resolve_aspsp(request, stored.as_ref()).await?;
        let Some(aspsp) = aspsp else {
            return Err(ProviderFailure::InstitutionNotFound);
        };
        if let Some(instance) = external_entity.provider_instance_id.as_deref()
            && !instance.is_empty()
            && !request.relink
            && let Ok(true) = self.is_linked(Some(instance)).await
        {
            return Ok(ExternalEntityConnectionResult::code(
                ExternalEntitySetupResponseCode::AlreadyLinked,
            ));
        }
        let valid_until = compute_valid_until(&aspsp, context)?;
        let stored_psu = match &stored {
            Some(payload) => get(payload, "psu_type").map_err(mapping)?,
            None => None,
        };
        let psu_type = resolve_psu_type(
            request.psu_type,
            stored_psu,
            get(&aspsp, "psu_types").map_err(mapping)?,
        )?;
        let name = required(&aspsp, "name")?;
        let country = required(&aspsp, "country")?;
        let state = context.state_key.build(
            &external_entity.id.to_string(),
            request.completion_url.as_deref(),
        );
        let body = json!({
            "access": {"valid_until": valid_until, "balances": true, "transactions": true},
            "aspsp": {"name": name.to_value(), "country": country.to_value()},
            "state": state,
            "redirect_url": build_redirect_url(request.redirect_host.as_deref()),
            "psu_type": psu_type.as_str(),
        });
        let auth = self
            .request(Method::POST, "/auth", Vec::new(), Some(body))
            .await
            .map_err(EbError::failure)?;
        let authorization_id = get(&auth, "authorization_id").map_err(mapping)?.cloned();
        let payload = PyJson::Object(vec![
            (
                "aspsp".to_owned(),
                PyJson::Object(vec![
                    ("name".to_owned(), name.clone()),
                    ("country".to_owned(), country.clone()),
                ]),
            ),
            (
                "authorization_id".to_owned(),
                authorization_id.clone().unwrap_or(PyJson::Null),
            ),
            ("psu_type".to_owned(), PyJson::String(psu_type.as_str().to_owned())),
        ]);
        Ok(ExternalEntityConnectionResult {
            code: ExternalEntitySetupResponseCode::ContinueWithLink,
            link: optional_str(get(&auth, "url").map_err(mapping)?, "link")?,
            provider_instance_id: optional_str(authorization_id.as_ref(), "provider_instance_id")?,
            payload: Some(payload.dumps()),
            id: None,
        })
    }

    /// `_resolve_aspsp(request, external_entity)`.
    async fn resolve_aspsp(
        &self,
        request: &LoginRequest,
        stored: Option<&PyJson>,
    ) -> Result<Option<PyJson>, ProviderFailure> {
        let (country, name) = if let Some(institution) =
            request.institution_id.as_deref().filter(|id| !id.is_empty())
        {
            match parse_institution_id(institution) {
                Some((country, name)) => (
                    PyJson::String(country.to_owned()),
                    PyJson::String(name.to_owned()),
                ),
                None => return Ok(None),
            }
        } else if let Some(aspsp) = stored
            .filter(|payload| payload.truthy())
            .map(|payload| get(payload, "aspsp"))
            .transpose()
            .map_err(mapping)?
            .flatten()
            .filter(|aspsp| aspsp.truthy())
        {
            (
                get(aspsp, "country").map_err(mapping)?.cloned().unwrap_or(PyJson::Null),
                get(aspsp, "name").map_err(mapping)?.cloned().unwrap_or(PyJson::Null),
            )
        } else {
            return Err(ProviderFailure::InvalidValue(
                "Either institution_id or external_entity must be provided".to_owned(),
            ));
        };
        if !country.truthy() || !name.truthy() {
            return Ok(None);
        }
        // The institutions are listed for a country and named by a text.
        let (Some(country_text), Some(name_text)) = (country.as_str(), name.as_str()) else {
            return Err(ProviderFailure::PassOn(
                "a stored institution that is not text".to_owned(),
            ));
        };
        if let Some(aspsp) = self.find_aspsp(country_text, name_text).await? {
            return Ok(Some(aspsp));
        }
        Ok(Some(PyJson::Object(vec![
            ("name".to_owned(), name),
            ("country".to_owned(), country),
        ])))
    }

    /// `complete_link(external_entity, callback_payload)`.
    pub async fn complete_link(
        &self,
        external_entity: &ExternalEntity,
        callback: &[(String, String)],
    ) -> Result<ExternalEntityLinkCompletion, ProviderFailure> {
        let code = callback
            .iter()
            .find(|(name, _)| name == "code")
            .map(|(_, value)| value.as_str())
            .filter(|code| !code.is_empty());
        let Some(code) = code else {
            return Err(ProviderFailure::LinkError {
                orphan: false,
                positional: false,
                details: Some("Missing authorization code".to_owned()),
            });
        };
        let session = match self
            .request(Method::POST, "/sessions", Vec::new(), Some(json!({"code": code})))
            .await
        {
            Ok(session) => session,
            Err(error @ EbError::Call(CallError::Status { .. })) => {
                tracing::error!(status = ?error.status(), "Failed to create Enable Banking session");
                return Err(ProviderFailure::LinkError {
                    orphan: false,
                    positional: false,
                    details: Some("Failed to complete authorization".to_owned()),
                });
            }
            Err(error) => return Err(error.failure()),
        };
        let stored = stored_payload(external_entity)?;
        let stored_get = |key: &str| -> Result<Option<PyJson>, ProviderFailure> {
            match stored.as_ref().filter(|payload| payload.truthy()) {
                Some(payload) => Ok(get(payload, key).map_err(mapping)?.cloned()),
                None => Ok(None),
            }
        };
        let session_id = get(&session, "session_id").map_err(mapping)?.cloned();
        let raw_accounts = match get(&session, "accounts").map_err(mapping)? {
            None => Vec::new(),
            Some(PyJson::Array(items)) => items.clone(),
            Some(other) => {
                return Err(ProviderFailure::Unexpected(format!(
                    "'{}' object is not iterable",
                    type_name(other)
                )));
            }
        };
        let mut accounts = Vec::new();
        for account in &raw_accounts {
            let account_id = get(account, "account_id").map_err(mapping)?;
            let iban = get_or_empty(account_id, "iban").map_err(mapping)?;
            let field = |key: &str| -> Result<PyJson, ProviderFailure> {
                Ok(get(account, key).map_err(mapping)?.cloned().unwrap_or(PyJson::Null))
            };
            accounts.push(PyJson::Object(vec![
                ("uid".to_owned(), field("uid")?),
                ("currency".to_owned(), field("currency")?),
                ("name".to_owned(), field("name")?),
                ("iban".to_owned(), iban.cloned().unwrap_or(PyJson::Null)),
                ("cash_account_type".to_owned(), field("cash_account_type")?),
            ]));
        }
        let aspsp = match get(&session, "aspsp").map_err(mapping)?.filter(|v| v.truthy()) {
            Some(aspsp) => Some(aspsp.clone()),
            None => stored_get("aspsp")?,
        };
        let access = get(&session, "access").map_err(mapping)?;
        let valid_until = get_or_empty(access, "valid_until").map_err(mapping)?.cloned();
        let psu_type = match get(&session, "psu_type").map_err(mapping)?.filter(|v| v.truthy()) {
            Some(psu) => psu.clone(),
            None => match stored_get("psu_type")?.filter(PyJson::truthy) {
                Some(psu) => psu,
                None => PyJson::String(PsuType::Personal.as_str().to_owned()),
            },
        };
        let payload = PyJson::Object(vec![
            ("accounts".to_owned(), PyJson::Array(accounts)),
            ("aspsp".to_owned(), aspsp.unwrap_or(PyJson::Null)),
            ("valid_until".to_owned(), valid_until.unwrap_or(PyJson::Null)),
            ("psu_type".to_owned(), psu_type),
        ]);
        Ok(ExternalEntityLinkCompletion {
            linked: true,
            provider_instance_id: optional_str(session_id.as_ref(), "provider_instance_id")?,
            payload: Some(payload.dumps()),
        })
    }

    /// `unlink(provider_instance_id)`: `DELETE /sessions/<id>`.
    pub async fn unlink(&self, provider_instance_id: Option<&str>) -> Result<(), ProviderFailure> {
        let path = format!("/sessions/{}", provider_instance_id.unwrap_or("None"));
        match self.request(Method::DELETE, &path, Vec::new(), None).await {
            Ok(_) => Ok(()),
            Err(error) if error.status() == Some(404) => Err(ProviderFailure::EntityNotFound),
            Err(error) => Err(error.failure()),
        }
    }

    /// `is_linked(provider_instance_id)`.
    async fn is_linked(&self, provider_instance_id: Option<&str>) -> Result<bool, ProviderFailure> {
        let path = format!("/sessions/{}", provider_instance_id.unwrap_or("None"));
        match self.request(Method::GET, &path, Vec::new(), None).await {
            Ok(session) => Ok(get(&session, "status")
                .map_err(mapping)?
                .and_then(PyJson::as_str)
                == Some("AUTHORIZED")),
            Err(error) if matches!(error.status(), Some(404 | 410)) => Ok(false),
            Err(error) => Err(error.failure()),
        }
    }

    /// `get_entity(provider_entity_id)`.
    pub async fn get_entity(
        &self,
        provider_entity_id: &str,
    ) -> Result<Option<ProviderExternalEntityDetails>, ProviderFailure> {
        let Some((country, name)) = parse_institution_id(provider_entity_id) else {
            return Ok(None);
        };
        if country.is_empty() || name.is_empty() {
            return Ok(None);
        }
        match self.find_aspsp(country, name).await? {
            Some(aspsp) => map_aspsp(&aspsp, Some(country)).map(Some),
            None => Ok(None),
        }
    }

    /// `get_entities(country=country)`.
    pub async fn get_entities(
        &self,
        country: &str,
    ) -> Result<Vec<ProviderExternalEntityDetails>, ProviderFailure> {
        self.get_aspsps(country)
            .await?
            .iter()
            .map(|aspsp| map_aspsp(aspsp, Some(country)))
            .collect()
    }

    /// `global_position(request)`: the accounts of the session.
    pub async fn accounts(&self, external_entity: &ExternalEntity) -> Result<Vec<Account>, ProviderFailure> {
        let payload = stored_payload(external_entity)?.unwrap_or(PyJson::Object(Vec::new()));
        let raw_accounts = list(get(&payload, "accounts").map_err(mapping)?)?;
        if raw_accounts.is_empty() {
            tracing::warn!("Enable Banking returned no accounts for the institution");
        }
        let mut accounts = Vec::new();
        for raw_account in &raw_accounts {
            let uid = get(raw_account, "uid").map_err(mapping)?;
            let Some(uid) = uid.filter(|uid| uid.truthy()) else {
                tracing::warn!("Enable Banking account has no UID");
                continue;
            };
            let path = format!("/accounts/{}/balances", uid.py_str());
            let balances = match self.request(Method::GET, &path, Vec::new(), None).await {
                Ok(balances) => balances,
                Err(EbError::Call(CallError::Status { status, .. })) => {
                    return Err(match status {
                        401 | 403 | 410 => ProviderFailure::LinkExpired,
                        429 => ProviderFailure::TooManyRequests,
                        _ => ProviderFailure::Failed,
                    });
                }
                Err(error) => return Err(error.failure()),
            };
            let entries = match get(&balances, "balances").map_err(mapping)? {
                Some(value) if value.truthy() => list(Some(value))?,
                _ => Vec::new(),
            };
            let balance = select_balance(&entries).map_err(mapping)?;
            let cat = match get(raw_account, "cash_account_type").map_err(mapping)? {
                Some(value) if value.truthy() => upper(value)?,
                _ => "CACC".to_owned(),
            };
            let Some(balance) = balance.filter(|balance| balance.truthy()) else {
                tracing::error!(cat, entries = entries.len(), "Enable Banking returned no usable balance");
                continue;
            };
            let amount = match get(balance, "balance_amount").map_err(mapping)? {
                Some(amount) => amount.clone(),
                None => PyJson::Object(Vec::new()),
            };
            let currency = match get(&amount, "currency").map_err(mapping)?.filter(|v| v.truthy()) {
                Some(currency) => Some(currency.clone()),
                None => get(raw_account, "currency").map_err(mapping)?.cloned(),
            };
            let Some(currency) = currency.filter(PyJson::truthy) else {
                tracing::error!(cat, "Enable Banking balance has no currency");
                continue;
            };
            let total = match get(&amount, "amount").map_err(mapping)? {
                Some(value) => value.py_str(),
                None => "0".to_owned(),
            };
            let total = core_domain::Dezimal::from_python_str(&total).map_err(|_| {
                ProviderFailure::PassOn("an amount Rust's Dezimal does not read".to_owned())
            })?;
            accounts.push(Account {
                id: None,
                total,
                currency: text(&currency, "currency")?,
                r#type: account_type(&cat),
                name: optional_str(get(raw_account, "name").map_err(mapping)?, "name")?,
                iban: optional_str(get(raw_account, "iban").map_err(mapping)?, "iban")?,
                interest: None,
                retained: None,
                pending_transfers: None,
                source: Default::default(),
            });
        }
        Ok(accounts)
    }

    /// `transactions(request)`.
    pub async fn transactions(
        &self,
        external_entity: &ExternalEntity,
        from_date: Date,
        registered: &HashSet<String>,
        context: &Context,
    ) -> Result<Vec<ProviderTx>, ProviderFailure> {
        let payload = stored_payload(external_entity)?.unwrap_or(PyJson::Object(Vec::new()));
        let mut txs = Vec::new();
        for raw_account in list(get(&payload, "accounts").map_err(mapping)?)? {
            let Some(uid) = get(&raw_account, "uid")
                .map_err(mapping)?
                .filter(|uid| uid.truthy())
            else {
                continue;
            };
            let iban = get(&raw_account, "iban").map_err(mapping)?;
            let account_key = match iban.filter(|iban| iban.truthy()) {
                Some(iban) => iban.py_str(),
                None => uid.py_str(),
            };
            let raw_txs = self
                .fetch_account_transactions(&uid.py_str(), from_date, context)
                .await?;
            for raw_tx in &raw_txs {
                if let Some(tx) = map_enablebanking(raw_tx, &account_key, iban).map_err(mapping)?
                    && !registered.contains(&tx.r#ref)
                {
                    txs.push(tx);
                }
            }
        }
        Ok(txs)
    }

    /// `_fetch_account_transactions(uid, from_date)`.
    async fn fetch_account_transactions(
        &self,
        uid: &str,
        from_date: Date,
        context: &Context,
    ) -> Result<Vec<PyJson>, ProviderFailure> {
        match self.fetch_transaction_pages(uid, from_date).await {
            Ok(txs) => Ok(txs),
            Err(EbError::Call(CallError::Status { status, .. })) => {
                let today = local_today(context)?;
                let fallback = add_days(today, -FALLBACK_HISTORY_DAYS).ok_or_else(|| {
                    ProviderFailure::PassOn("a date beyond the calendar".to_owned())
                })?;
                if matches!(status, 400 | 422) && from_date < fallback {
                    tracing::warn!(
                        "Enable Banking rejected the transactions period, retrying with a shorter one"
                    );
                    return match self.fetch_transaction_pages(uid, fallback).await {
                        Ok(txs) => Ok(txs),
                        Err(EbError::Call(CallError::Status { .. })) => Err(ProviderFailure::Failed),
                        Err(error) => Err(error.failure()),
                    };
                }
                Err(ProviderFailure::Failed)
            }
            Err(error) => Err(error.failure()),
        }
    }

    /// `_fetch_transaction_pages(uid, from_date)`.
    async fn fetch_transaction_pages(&self, uid: &str, from_date: Date) -> Result<Vec<PyJson>, EbError> {
        let mut txs = Vec::new();
        let mut continuation: Option<String> = None;
        for _ in 0..MAX_TRANSACTION_PAGES {
            let mut query = vec![
                ("date_from".to_owned(), from_date.to_string()),
                ("transaction_status".to_owned(), "BOOK".to_owned()),
            ];
            if let Some(key) = &continuation {
                query.push(("continuation_key".to_owned(), key.clone()));
            }
            let page = self
                .request(Method::GET, &format!("/accounts/{uid}/transactions"), query, None)
                .await?;
            let failed = |error: MappingError| EbError::Call(CallError::Transport(error.0));
            if let Some(items) = get(&page, "transactions").map_err(failed)?.filter(|v| v.truthy()) {
                match items {
                    PyJson::Array(items) => txs.extend(items.iter().cloned()),
                    other => {
                        return Err(failed(MappingError(format!(
                            "can only concatenate list (not \"{}\") to list",
                            type_name(other)
                        ))));
                    }
                }
            }
            continuation = get(&page, "continuation_key")
                .map_err(failed)?
                .filter(|key| key.truthy())
                .map(PyJson::py_str);
            if continuation.is_none() {
                break;
            }
        }
        Ok(txs)
    }
}

/// `datetime.now(tzlocal()).date()` of the context.
fn local_today(context: &Context) -> Result<Date, ProviderFailure> {
    context
        .now
        .date()
        .ok_or_else(|| ProviderFailure::PassOn("a time beyond the calendar".to_owned()))
}

/// The external entity's stored payload as Python's `json.loads` read it.
fn stored_payload(external_entity: &ExternalEntity) -> Result<Option<PyJson>, ProviderFailure> {
    external_entity
        .payload
        .as_deref()
        .map(|text| {
            PyJson::parse(text.as_bytes())
                .map_err(|_| ProviderFailure::PassOn("a stored payload Rust does not read".to_owned()))
        })
        .transpose()
}

/// A list Python iterates; `None` is the default `[]`.
fn list(value: Option<&PyJson>) -> Result<Vec<PyJson>, ProviderFailure> {
    match value {
        None => Ok(Vec::new()),
        Some(PyJson::Array(items)) => Ok(items.clone()),
        Some(other) => Err(ProviderFailure::Unexpected(format!(
            "'{}' object is not iterable",
            type_name(other)
        ))),
    }
}

/// `value["key"]`, which Python fails on with a `KeyError` when it is missing.
fn required<'a>(value: &'a PyJson, key: &str) -> Result<&'a PyJson, ProviderFailure> {
    get(value, key)
        .map_err(mapping)?
        .ok_or_else(|| ProviderFailure::Unexpected(format!("'{key}'")))
}

/// `value.upper()` of a text.
fn upper(value: &PyJson) -> Result<String, ProviderFailure> {
    value
        .as_str()
        .map(str::to_uppercase)
        .ok_or_else(|| ProviderFailure::Unexpected(format!(
            "'{}' object has no attribute 'upper'",
            type_name(value)
        )))
}

/// A text a pydantic field requires; anything else Python rejects with its own
/// message, which Rust leaves to Python.
fn text(value: &PyJson, field: &str) -> Result<String, ProviderFailure> {
    value
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| ProviderFailure::PassOn(format!("a {field} that is not text")))
}

/// An `Optional[str]` field of a pydantic dataclass.
pub(crate) fn optional_str(value: Option<&PyJson>, field: &str) -> Result<Option<String>, ProviderFailure> {
    match value {
        None | Some(PyJson::Null) => Ok(None),
        Some(value) => text(value, field).map(Some),
    }
}

/// `ACCOUNT_TYPE_MAP.get(cat, AccountType.CHECKING)`.
pub(crate) fn account_type(cat: &str) -> AccountType {
    match cat {
        "SVGS" => AccountType::Savings,
        "TRAS" => AccountType::Brokerage,
        _ => AccountType::Checking,
    }
}

/// `_select_balance(balances)`.
fn select_balance(balances: &[PyJson]) -> Result<Option<&PyJson>, MappingError> {
    let Some(first) = balances.first() else {
        return Ok(None);
    };
    let mut by_type: Vec<(String, &PyJson)> = Vec::new();
    for balance in balances {
        if let Some(kind) = get(balance, "balance_type")?.filter(|kind| kind.truthy()) {
            let kind = kind.py_str();
            if !by_type.iter().any(|(known, _)| *known == kind) {
                by_type.push((kind, balance));
            }
        }
    }
    for preferred in BALANCE_TYPE_PREFERENCE {
        if let Some((_, balance)) = by_type.iter().find(|(kind, _)| kind == preferred) {
            return Ok(Some(balance));
        }
    }
    Ok(Some(first))
}

/// `_parse_institution_id(institution_id)`.
fn parse_institution_id(institution_id: &str) -> Option<(&str, &str)> {
    institution_id.split_once(':')
}

/// `_map_aspsp(aspsp, country)`.
fn map_aspsp(aspsp: &PyJson, country: Option<&str>) -> Result<ProviderExternalEntityDetails, ProviderFailure> {
    let aspsp_country = match get(aspsp, "country").map_err(mapping)?.filter(|v| v.truthy()) {
        Some(value) => value.py_str(),
        None => country.unwrap_or("None").to_owned(),
    };
    let name = get(aspsp, "name").map_err(mapping)?;
    let name_text = name.map_or_else(|| "None".to_owned(), PyJson::py_str);
    let bic = match get(aspsp, "bic").map_err(mapping)?.filter(|v| v.truthy()) {
        Some(bic) => text(bic, "bic")?,
        None => String::new(),
    };
    let psu_types = match get(aspsp, "psu_types").map_err(mapping)?.filter(|v| v.truthy()) {
        Some(PyJson::Array(items)) => Some(
            items
                .iter()
                .map(|item| text(item, "psu type"))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        Some(_) => return Err(ProviderFailure::PassOn("psu types that are not a list".to_owned())),
        None => None,
    };
    Ok(ProviderExternalEntityDetails {
        id: format!("{aspsp_country}:{name_text}"),
        name: text(name.unwrap_or(&PyJson::Null), "name")?,
        bic,
        r#type: EntityType::FinancialInstitution,
        icon: optional_str(get(aspsp, "logo").map_err(mapping)?, "icon")?,
        psu_types,
    })
}

/// `_compute_valid_until(aspsp)`: now plus the institution's longest consent,
/// at most 90 days, in local wall time as Python adds a `timedelta` to an aware
/// time.
fn compute_valid_until(aspsp: &PyJson, context: &Context) -> Result<String, ProviderFailure> {
    let maximum = get(aspsp, "maximum_consent_validity").map_err(mapping)?;
    let seconds = match maximum {
        // `isinstance(maximum, int) and maximum > 0`, where `True` is an int.
        Some(PyJson::Number(number)) if !number.to_string().contains(['.', 'e', 'E']) => {
            match number.as_i64() {
                Some(value) if value > 0 => value.min(MAX_CONSENT_VALIDITY_SECONDS),
                Some(_) => MAX_CONSENT_VALIDITY_SECONDS,
                None if !number.to_string().starts_with('-') => MAX_CONSENT_VALIDITY_SECONDS,
                None => MAX_CONSENT_VALIDITY_SECONDS,
            }
        }
        Some(PyJson::Bool(true)) => 1,
        _ => MAX_CONSENT_VALIDITY_SECONDS,
    };
    add_wall_seconds(&context.now, seconds, &context.time_zone)
        .map(|time| time.isoformat())
        .ok_or_else(|| ProviderFailure::PassOn("a time beyond the calendar".to_owned()))
}

/// `now + timedelta(seconds=seconds)` of an aware local time: the wall time
/// moves, the offset is the zone's at the new wall time.
fn add_wall_seconds(now: &DateTime, seconds: i64, time_zone: &core_domain::datetime::TimeZone) -> Option<DateTime> {
    let micros = i64::try_from(now.timestamp_micros()?).ok()?;
    let offset = i64::from(now.offset()?.microseconds()) / 1_000_000;
    let wall = jiff::Timestamp::from_microsecond(micros)
        .ok()?
        .to_zoned_datetime(jiff::tz::TimeZone::fixed(
            jiff::tz::Offset::from_seconds(i32::try_from(offset).ok()?).ok()?,
        ))
        .datetime()
        .checked_add(jiff::SignedDuration::from_secs(seconds))
        .ok()?;
    let zoned = time_zone.to_ambiguous_zoned_datetime(wall).compatible().ok()?;
    DateTime::from_zoned(&zoned)
}

/// `_resolve_psu_type(requested, stored, listed)`.
fn resolve_psu_type(
    requested: Option<PsuType>,
    stored: Option<&PyJson>,
    listed: Option<&PyJson>,
) -> Result<PsuType, ProviderFailure> {
    let mut supported: Vec<PsuType> = Vec::new();
    if let Some(listed) = listed.filter(|listed| listed.truthy()) {
        let PyJson::Array(items) = listed else {
            return Err(ProviderFailure::PassOn("psu types that are not a list".to_owned()));
        };
        for item in items {
            match item {
                PyJson::Array(_) | PyJson::Object(_) => {
                    return Err(ProviderFailure::PassOn("a psu type Python cannot hash".to_owned()));
                }
                PyJson::String(value) => {
                    if let Some(psu) = PsuType::from_value(value)
                        && !supported.contains(&psu)
                    {
                        supported.push(psu);
                    }
                }
                _ => {}
            }
        }
    }
    let psu_type = if let Some(requested) = requested {
        requested
    } else if let Some(stored) = stored.filter(|stored| stored.truthy()) {
        match stored.as_str().and_then(PsuType::from_value) {
            Some(psu) => psu,
            None => {
                return Err(ProviderFailure::InvalidValue(format!(
                    "{} is not a valid PsuType",
                    stored.py_repr()
                )));
            }
        }
    } else if let [only] = supported.as_slice() {
        *only
    } else {
        PsuType::Personal
    };
    if !supported.is_empty() && !supported.contains(&psu_type) {
        return Err(ProviderFailure::PsuTypeNotSupported);
    }
    Ok(psu_type)
}

/// `_build_redirect_url(redirect_host)`.
pub fn build_redirect_url(redirect_host: Option<&str>) -> String {
    let base = redirect_host
        .filter(|host| !host.is_empty())
        .unwrap_or(DEFAULT_REDIRECT_BASE)
        .trim_end_matches('/');
    let base = if base.starts_with("http://") || base.starts_with("https://") {
        base.to_owned()
    } else {
        format!("http://{base}")
    };
    format!("{base}{CALLBACK_PATH}")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn builds_the_redirect_as_python_does() {
        assert_eq!(
            build_redirect_url(None),
            "http://localhost:7592/api/v1/entities/external/callback"
        );
        assert_eq!(
            build_redirect_url(Some("https://x.example/")),
            "https://x.example/api/v1/entities/external/callback"
        );
        assert_eq!(
            build_redirect_url(Some("host:1")),
            "http://host:1/api/v1/entities/external/callback"
        );
    }

    #[test]
    fn prefers_balances_in_order() {
        let balances: Vec<PyJson> = [
            r#"{"balance_type": "OTHR", "n": 1}"#,
            r#"{"balance_type": "CLBD", "n": 2}"#,
            r#"{"balance_type": "CLBD", "n": 3}"#,
        ]
        .iter()
        .map(|text| PyJson::parse(text.as_bytes()).unwrap())
        .collect();
        let chosen = select_balance(&balances).unwrap().unwrap();
        assert_eq!(chosen.get("n").unwrap().py_str(), "2");
        assert_eq!(
            resolve_psu_type(None, None, Some(&PyJson::parse(br#"["business"]"#).unwrap())).unwrap(),
            PsuType::Business
        );
        assert_eq!(
            resolve_psu_type(Some(PsuType::Personal), None, Some(&PyJson::parse(br#"["business"]"#).unwrap())),
            Err(ProviderFailure::PsuTypeNotSupported)
        );
    }
}
