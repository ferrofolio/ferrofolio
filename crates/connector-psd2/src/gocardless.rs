// SPDX-License-Identifier: AGPL-3.0-only

//! GoCardless Bank Account Data: the client of
//! `ferrofolio/infrastructure/client/financial/gocardless/gocardless_client.py`,
//! with the requests of the `nordigen` package it used, and the fetcher of
//! `client/entity/financial/psd2/gocardless_fetcher.py`.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use core_app::ports::open_banking::{LoginRequest, ProviderFailure, ProviderTx};
use core_domain::dates::Date;
use core_domain::entity::EntityType;
use core_domain::external_entity::{
    ExternalEntity, ExternalEntityConnectionResult, ExternalEntityLinkCompletion,
    ExternalEntitySetupResponseCode, ProviderExternalEntityDetails,
};
use core_domain::external_integration::{
    EnabledExternalIntegrations, ExternalIntegrationId, ExternalIntegrationPayload,
    IntegrationSetupErrorCode,
};
use core_domain::global_position::Account;
use http::Method;
use infra_market::pyjson::PyJson;
use tokio::sync::Mutex;

use crate::Context;
use crate::enablebanking::{account_type, optional_str};
use crate::http::{Call, CallError, send, status_error};
use crate::transactions::{MappingError, get, map_gocardless, type_name};

/// `NordigenClient`'s `timeout`.
const TIMEOUT: Duration = Duration::from_secs(10);
/// `TOKEN_REFRESH_MARGIN_SECONDS`.
const TOKEN_REFRESH_MARGIN: Duration = Duration::from_secs(30);
/// `REDIRECT_PATH`.
const REDIRECT_PATH: &str = "/api/v1/entities/external/complete";

/// The credentials and the tokens, never logged.
#[derive(Clone, Default)]
struct State {
    secret_id: String,
    secret_key: String,
    configured: bool,
    access: Option<String>,
    refresh: Option<String>,
    access_expires_at: Option<Instant>,
    refresh_expires_at: Option<Instant>,
}

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("State(<redacted>)")
    }
}

/// A `cachetools.TTLCache` of the client's methods: answers by key, kept for
/// their time to live, the oldest dropped beyond `capacity`.
#[derive(Debug)]
struct TtlCache {
    ttl: Duration,
    capacity: usize,
    entries: HashMap<String, (Instant, PyJson)>,
}

impl TtlCache {
    fn new(capacity: usize, seconds: u64) -> Self {
        TtlCache {
            ttl: Duration::from_secs(seconds),
            capacity,
            entries: HashMap::new(),
        }
    }

    fn get(&mut self, key: &str) -> Option<PyJson> {
        let ttl = self.ttl;
        self.entries.retain(|_, (at, _)| at.elapsed() < ttl);
        self.entries.get(key).map(|(_, value)| value.clone())
    }

    fn insert(&mut self, key: String, value: PyJson) {
        if self.entries.len() >= self.capacity
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, (at, _))| *at)
                .map(|(key, _)| key.clone())
        {
            self.entries.remove(&oldest);
        }
        self.entries.insert(key, (Instant::now(), value));
    }
}

#[derive(Debug)]
struct Caches {
    institutions: TtlCache,
    institution: TtlCache,
    agreement: TtlCache,
    balances: TtlCache,
    details: TtlCache,
    transactions: TtlCache,
}

impl Default for Caches {
    fn default() -> Self {
        Caches {
            institutions: TtlCache::new(100, 86_400),
            institution: TtlCache::new(100, 86_400),
            agreement: TtlCache::new(10, 60),
            balances: TtlCache::new(100, 10),
            details: TtlCache::new(100, 3600),
            transactions: TtlCache::new(100, 30),
        }
    }
}

/// `requests.models.HTTPError` and what else a `nordigen` call raises.
#[derive(Debug, Clone, PartialEq)]
struct GcError(CallError);

impl GcError {
    fn status(&self) -> Option<u16> {
        match &self.0 {
            CallError::Status { status, .. } => Some(*status),
            _ => None,
        }
    }

    /// The exception propagating unhandled, `500` with `str(e)`.
    fn failure(&self) -> ProviderFailure {
        ProviderFailure::Unexpected(self.0.message(true))
    }
}

fn mapping(error: MappingError) -> ProviderFailure {
    ProviderFailure::Unexpected(error.0)
}

/// `GoCardlessClient` with its credentials, tokens and caches.
#[derive(Debug)]
pub struct GoCardlessClient {
    http: infra_http::Client,
    base_url: String,
    state: Mutex<State>,
    caches: Mutex<Caches>,
}

impl GoCardlessClient {
    pub fn new(http: infra_http::Client, base_url: &str) -> Self {
        GoCardlessClient {
            http,
            base_url: base_url.to_owned(),
            state: Mutex::new(State::default()),
            caches: Mutex::new(Caches::default()),
        }
    }

    /// `NordigenClient.request(method, endpoint, data)`: `data` without its falsy
    /// values, as the query of a `GET` or `DELETE`, as JSON of a `POST`.
    async fn call(
        &self,
        method: Method,
        endpoint: &str,
        data: Vec<(&str, PyJson)>,
        token: Option<&str>,
    ) -> Result<PyJson, GcError> {
        let data: Vec<(&str, PyJson)> = data.into_iter().filter(|(_, v)| v.truthy()).collect();
        let (query, body) = if method == Method::POST {
            let object = PyJson::Object(
                data.into_iter()
                    .map(|(key, value)| (key.to_owned(), value))
                    .collect(),
            );
            (Vec::new(), Some(object.to_value().to_string()))
        } else {
            (
                data.into_iter()
                    .map(|(key, value)| (key.to_owned(), value.py_str()))
                    .collect(),
                None,
            )
        };
        let (path, endpoint_query) = endpoint.split_once('?').unwrap_or((endpoint, ""));
        let mut all_query: Vec<(String, String)> = crate::urls::parse_qsl(endpoint_query);
        all_query.extend(query);
        let (status, json, shown) = send(
            &self.http,
            Call {
                method,
                url: format!("{}/{path}", self.base_url),
                query: all_query,
                bearer: token,
                body,
                timeout: TIMEOUT,
                follow_redirects: true,
            },
        )
        .await
        .map_err(GcError)?;
        // `response.ok` is a status below 400; the error carries the JSON body,
        // and an error without one fails reading it.
        let Some(json) = json else {
            return Err(GcError(CallError::Json));
        };
        if status >= 400 {
            return Err(GcError(status_error(status, shown, Some(json))));
        }
        Ok(json)
    }

    /// `setup(credentials)`: a new client and a new token.
    pub async fn setup(&self, payload: &ExternalIntegrationPayload) -> Result<(), ProviderFailure> {
        // `credentials["secret_id"]` before the `try`.
        let secret_id = payload
            .0
            .get("secret_id")
            .ok_or_else(|| ProviderFailure::Unexpected("'secret_id'".to_owned()))?;
        let secret_key = payload
            .0
            .get("secret_key")
            .ok_or_else(|| ProviderFailure::Unexpected("'secret_key'".to_owned()))?;
        {
            let mut state = self.state.lock().await;
            *state = State {
                secret_id: secret_id.clone(),
                secret_key: secret_key.clone(),
                configured: true,
                ..State::default()
            };
        }
        match self.generate_token().await {
            Ok(()) => Ok(()),
            Err(error) => {
                tracing::error!(status = ?error.status(), "Error generating GoCardless token");
                Err(ProviderFailure::Setup(match error.status() {
                    Some(401) => IntegrationSetupErrorCode::InvalidCredentials,
                    _ => IntegrationSetupErrorCode::Unknown,
                }))
            }
        }
    }

    /// `generate_token()`: `POST token/new/`.
    async fn generate_token(&self) -> Result<(), GcError> {
        let (secret_id, secret_key) = {
            let state = self.state.lock().await;
            (state.secret_id.clone(), state.secret_key.clone())
        };
        let token = self
            .call(
                Method::POST,
                "token/new/",
                vec![
                    ("secret_key", PyJson::String(secret_key)),
                    ("secret_id", PyJson::String(secret_id)),
                ],
                None,
            )
            .await?;
        self.update_tokens(&token).await
    }

    /// `_update_token_state(token)`, with `self.token = response["access"]`.
    async fn update_tokens(&self, token: &PyJson) -> Result<(), GcError> {
        let failed = |what: &str| GcError(CallError::Transport(what.to_owned()));
        let access = get(token, "access")
            .map_err(|error| failed(&error.0))?
            .ok_or_else(|| failed("'access'"))?
            .py_str();
        let now = Instant::now();
        let seconds = |key: &str| {
            token
                .get(key)
                .filter(|value| matches!(value, PyJson::Number(_)))
                .and_then(|value| value.py_str().parse::<u64>().ok())
                .map(|seconds| now + Duration::from_secs(seconds))
        };
        let mut state = self.state.lock().await;
        state.access = Some(access);
        if let Some(at) = seconds("access_expires") {
            state.access_expires_at = Some(at);
        }
        if let Some(at) = seconds("refresh_expires") {
            state.refresh_expires_at = Some(at);
        }
        state.refresh = token
            .get("refresh")
            .filter(|value| !value.is_null())
            .map(PyJson::py_str);
        Ok(())
    }

    /// `_ensure_client()`: the access token, refreshed or regenerated when it
    /// is about to expire.
    async fn ensure_token(&self) -> Result<String, GcError> {
        let (configured, needs_refresh, refresh_valid, refresh) = {
            let state = self.state.lock().await;
            let now = Instant::now();
            let needs_refresh = state
                .access_expires_at
                .is_none_or(|at| at.saturating_duration_since(now) <= TOKEN_REFRESH_MARGIN);
            let refresh_valid = state
                .refresh_expires_at
                .is_some_and(|at| now + TOKEN_REFRESH_MARGIN < at);
            (state.configured, needs_refresh, refresh_valid, state.refresh.clone())
        };
        if !configured {
            return Err(GcError(CallError::Transport(
                "Client not set up. Call setup() first.".to_owned(),
            )));
        }
        if needs_refresh {
            match (refresh_valid, refresh) {
                (true, Some(refresh)) => {
                    let exchanged = match self
                        .call(
                            Method::POST,
                            "token/refresh/",
                            vec![("refresh", PyJson::String(refresh))],
                            None,
                        )
                        .await
                    {
                        Ok(token) => self.update_tokens(&token).await,
                        Err(error) => Err(error),
                    };
                    if exchanged.is_err() {
                        self.generate_token().await?;
                    }
                }
                (true, None) => {}
                (false, _) => self.generate_token().await?,
            }
        }
        let state = self.state.lock().await;
        Ok(state.access.clone().unwrap_or_default())
    }

    /// A call with the access token.
    async fn authorized(
        &self,
        method: Method,
        endpoint: &str,
        data: Vec<(&str, PyJson)>,
    ) -> Result<PyJson, GcError> {
        let token = self.ensure_token().await?;
        self.call(method, endpoint, data, Some(&token)).await
    }

    /// A cached `GET`, `@cached(TTLCache(...))` of the client's method.
    async fn cached_get(
        &self,
        cache: fn(&mut Caches) -> &mut TtlCache,
        key: String,
        endpoint: &str,
        data: Vec<(&str, PyJson)>,
    ) -> Result<PyJson, GcError> {
        if let Some(hit) = cache(&mut *self.caches.lock().await).get(&key) {
            return Ok(hit);
        }
        let value = self.authorized(Method::GET, endpoint, data).await?;
        cache(&mut *self.caches.lock().await).insert(key, value.clone());
        Ok(value)
    }

    async fn get_institution(&self, institution_id: &str) -> Result<PyJson, GcError> {
        self.cached_get(
            |caches| &mut caches.institution,
            institution_id.to_owned(),
            &format!("institutions/{institution_id}/"),
            Vec::new(),
        )
        .await
    }

    async fn list_institutions(&self, country: &str) -> Result<PyJson, GcError> {
        let endpoint = if country.is_empty() {
            "institutions".to_owned()
        } else {
            format!("institutions/?country={country}")
        };
        self.cached_get(
            |caches| &mut caches.institutions,
            country.to_owned(),
            &endpoint,
            Vec::new(),
        )
        .await
    }

    async fn get_agreement(&self, agreement_id: &str) -> Result<PyJson, GcError> {
        self.cached_get(
            |caches| &mut caches.agreement,
            agreement_id.to_owned(),
            &format!("agreements/enduser/{agreement_id}"),
            Vec::new(),
        )
        .await
    }

    async fn get_requisition(&self, requisition_id: &str) -> Result<PyJson, GcError> {
        self.authorized(
            Method::GET,
            &format!("requisitions/{requisition_id}/"),
            Vec::new(),
        )
        .await
    }

    async fn delete_requisition(&self, requisition_id: &str) -> Result<PyJson, GcError> {
        self.authorized(
            Method::DELETE,
            &format!("requisitions/{requisition_id}"),
            Vec::new(),
        )
        .await
    }

    async fn get_account_balances(&self, account_id: &str) -> Result<PyJson, GcError> {
        self.cached_get(
            |caches| &mut caches.balances,
            account_id.to_owned(),
            &format!("accounts/{account_id}/balances/"),
            Vec::new(),
        )
        .await
    }

    async fn get_account_details(&self, account_id: &str) -> Result<PyJson, GcError> {
        self.cached_get(
            |caches| &mut caches.details,
            account_id.to_owned(),
            &format!("accounts/{account_id}/details/"),
            Vec::new(),
        )
        .await
    }

    async fn get_account_transactions(
        &self,
        account_id: &str,
        date_from: &str,
    ) -> Result<PyJson, GcError> {
        self.cached_get(
            |caches| &mut caches.transactions,
            format!("{account_id}|{date_from}"),
            &format!("accounts/{account_id}/transactions/"),
            vec![("date_from", PyJson::String(date_from.to_owned()))],
        )
        .await
    }

    /// `initialize_session(...)`: an agreement, then a requisition.
    async fn initialize_session(
        &self,
        institution_id: &str,
        reference_id: &str,
        max_historical_days: PyJson,
        access_valid_for_days: PyJson,
        base_redirect_url: Option<&str>,
        user_language: &str,
        context: &Context,
    ) -> Result<(PyJson, PyJson), ProviderFailure> {
        let failed = |error: GcError| error.failure();
        let agreement = self
            .authorized(
                Method::POST,
                "agreements/enduser/",
                vec![
                    ("max_historical_days", max_historical_days),
                    ("access_valid_for_days", access_valid_for_days),
                    (
                        "access_scope",
                        PyJson::Array(
                            ["balances", "details", "transactions"]
                                .iter()
                                .map(|scope| PyJson::String((*scope).to_owned()))
                                .collect(),
                        ),
                    ),
                    ("institution_id", PyJson::String(institution_id.to_owned())),
                ],
            )
            .await
            .map_err(failed)?;
        let default_base = format!("http://localhost:{}", context.public_port);
        let mut base = base_redirect_url
            .filter(|base| !base.is_empty())
            .unwrap_or(&default_base)
            .to_owned();
        if !base.starts_with("http") {
            base = format!("http://{base}");
        }
        if base.ends_with('/') {
            base.pop();
        }
        let agreement_id = get(&agreement, "id")
            .map_err(mapping)?
            .cloned()
            .ok_or_else(|| ProviderFailure::Unexpected("'id'".to_owned()))?;
        let requisition = self
            .authorized(
                Method::POST,
                "requisitions/",
                vec![
                    ("redirect", PyJson::String(format!("{base}{REDIRECT_PATH}"))),
                    ("reference", PyJson::String(reference_id.to_owned())),
                    ("institution_id", PyJson::String(institution_id.to_owned())),
                    ("user_language", PyJson::String(user_language.to_owned())),
                    ("agreement", agreement_id),
                ],
            )
            .await
            .map_err(failed)?;
        let link = get(&requisition, "link")
            .map_err(mapping)?
            .cloned()
            .ok_or_else(|| ProviderFailure::Unexpected("'link'".to_owned()))?;
        let id = get(&requisition, "id")
            .map_err(mapping)?
            .cloned()
            .ok_or_else(|| ProviderFailure::Unexpected("'id'".to_owned()))?;
        Ok((link, id))
    }

    // The fetcher.

    /// `GoCardlessFetcher.setup(integrations)`.
    pub async fn setup_from(
        &self,
        integrations: &EnabledExternalIntegrations,
    ) -> Result<(), ProviderFailure> {
        match integrations.get(&ExternalIntegrationId::Gocardless) {
            Some(payload) => self.setup(payload).await,
            None => Err(ProviderFailure::IntegrationRequired(
                ExternalIntegrationId::Gocardless,
            )),
        }
    }

    /// `create_or_link(request)`.
    pub async fn create_or_link(
        &self,
        request: &LoginRequest,
        context: &Context,
    ) -> Result<ExternalEntityConnectionResult, ProviderFailure> {
        let failed = |error: GcError| error.failure();
        let mut link: Option<PyJson> = None;
        let mut requisition_id: Option<PyJson> = None;
        let mut details: Option<PyJson> = None;
        let mut institution_id = request.institution_id.clone().map(PyJson::String);
        let mut deleted_old = false;
        let mut create_new = false;
        if let Some(instance) = request
            .external_entity
            .provider_instance_id
            .as_deref()
            .filter(|id| !id.is_empty())
        {
            requisition_id = Some(PyJson::String(instance.to_owned()));
            let found = self.get_requisition(instance).await.map_err(failed)?;
            institution_id = Some(key(&found, "institution_id")?);
            let status = key(&found, "status")?;
            match status.as_str() {
                Some("LN") if request.relink => {
                    self.delete_requisition(instance).await.map_err(failed)?;
                    deleted_old = true;
                    create_new = true;
                }
                Some("LN") => {
                    return Ok(ExternalEntityConnectionResult::code(
                        ExternalEntitySetupResponseCode::AlreadyLinked,
                    ));
                }
                Some("EX") => {
                    self.delete_requisition(instance).await.map_err(failed)?;
                    deleted_old = true;
                    create_new = true;
                }
                _ => link = Some(key(&found, "link")?),
            }
            details = Some(found);
        } else if institution_id.as_ref().is_some_and(PyJson::truthy) {
            create_new = true;
        } else {
            return Err(ProviderFailure::InvalidValue(
                "Either institution_id or external_entity must be provided".to_owned(),
            ));
        }

        if create_new {
            let institution = institution_id.as_ref().map(PyJson::py_str).unwrap_or_default();
            match self.init_session(request, &institution, context).await {
                Ok((new_link, new_id)) => {
                    link = Some(new_link);
                    requisition_id = Some(new_id);
                }
                Err(_) => {
                    return Err(ProviderFailure::LinkError {
                        orphan: deleted_old,
                        positional: true,
                        details: None,
                    });
                }
            }
        }

        // The requisition with its agreement; a failure keeps what was read.
        let requisition_text = requisition_id.as_ref().map(PyJson::py_str);
        if let Some(id) = &requisition_text {
            match self.get_requisition(id).await {
                Ok(mut found) => {
                    let agreement = match found.get("agreement") {
                        Some(agreement) => Some(agreement.py_str()),
                        None => None,
                    };
                    match agreement {
                        Some(agreement_id) => match self.get_agreement(&agreement_id).await {
                            Ok(agreement) => {
                                if let PyJson::Object(entries) = &mut found
                                    && let Some(entry) =
                                        entries.iter_mut().find(|(name, _)| name == "agreement")
                                {
                                    entry.1 = agreement;
                                }
                                details = Some(found);
                            }
                            Err(_) => {
                                tracing::error!("Failed to fetch requisition and agreement details");
                                details = Some(found);
                            }
                        },
                        None => {
                            tracing::error!("Failed to fetch requisition and agreement details");
                            details = Some(found);
                        }
                    }
                }
                Err(_) => tracing::error!("Failed to fetch requisition and agreement details"),
            }
        }

        Ok(ExternalEntityConnectionResult {
            code: ExternalEntitySetupResponseCode::ContinueWithLink,
            link: optional_str(link.as_ref(), "link")?,
            provider_instance_id: optional_str(requisition_id.as_ref(), "provider_instance_id")?,
            payload: details.map(|details| details.dumps()),
            id: None,
        })
    }

    /// `_init_session(request, institution_id)`.
    async fn init_session(
        &self,
        request: &LoginRequest,
        institution_id: &str,
        context: &Context,
    ) -> Result<(PyJson, PyJson), ProviderFailure> {
        let details = self
            .get_institution(institution_id)
            .await
            .map_err(|error| error.failure())?;
        let language = request
            .user_language
            .clone()
            .filter(|language| !language.is_empty())
            .unwrap_or_else(|| "EN".to_owned());
        self.initialize_session(
            institution_id,
            &request.external_entity.id.to_string(),
            key(&details, "transaction_total_days")?,
            key(&details, "max_access_valid_for_days")?,
            request.redirect_host.as_deref(),
            &language,
            context,
        )
        .await
    }

    /// `unlink(provider_instance_id)`.
    pub async fn unlink(&self, provider_instance_id: Option<&str>) -> Result<(), ProviderFailure> {
        match self
            .delete_requisition(provider_instance_id.unwrap_or("None"))
            .await
        {
            Ok(_) => Ok(()),
            Err(error) if error.status() == Some(404) => Err(ProviderFailure::EntityNotFound),
            Err(error) => Err(error.failure()),
        }
    }

    /// `complete_link`, the default of the port: `is_linked`.
    pub async fn complete_link(
        &self,
        external_entity: &ExternalEntity,
    ) -> Result<ExternalEntityLinkCompletion, ProviderFailure> {
        let requisition = self
            .get_requisition(external_entity.provider_instance_id.as_deref().unwrap_or("None"))
            .await
            .map_err(|error| error.failure())?;
        let linked = key(&requisition, "status")?.as_str() == Some("LN");
        Ok(ExternalEntityLinkCompletion {
            linked,
            provider_instance_id: None,
            payload: None,
        })
    }

    /// `get_entity(provider_entity_id)`.
    pub async fn get_entity(
        &self,
        provider_entity_id: &str,
    ) -> Result<Option<ProviderExternalEntityDetails>, ProviderFailure> {
        let details = self
            .get_institution(provider_entity_id)
            .await
            .map_err(|error| error.failure())?;
        map_institution(&details).map(Some)
    }

    /// `get_entities(country=country)`.
    pub async fn get_entities(
        &self,
        country: &str,
    ) -> Result<Vec<ProviderExternalEntityDetails>, ProviderFailure> {
        let institutions = self
            .list_institutions(country)
            .await
            .map_err(|error| error.failure())?;
        let PyJson::Array(items) = &institutions else {
            return Err(ProviderFailure::PassOn("institutions that are not a list".to_owned()));
        };
        items.iter().map(map_institution).collect()
    }

    /// `global_position(request)`: the accounts of the requisition.
    pub async fn accounts(&self, external_entity: &ExternalEntity) -> Result<Vec<Account>, ProviderFailure> {
        let requisition = self
            .get_requisition(external_entity.provider_instance_id.as_deref().unwrap_or("None"))
            .await
            .map_err(|error| error.failure())?;
        let raw_accounts = key(&requisition, "accounts")?;
        let PyJson::Array(raw_accounts) = raw_accounts else {
            return Err(ProviderFailure::PassOn("accounts that are not a list".to_owned()));
        };
        let mut accounts = Vec::new();
        for account_id in &raw_accounts {
            let id = account_id.py_str();
            let fetched = async {
                let balances = self.get_account_balances(&id).await?;
                let details = self.get_account_details(&id).await?;
                Ok::<_, GcError>((balances, details))
            }
            .await;
            let (balances, details) = match fetched {
                Ok(fetched) => fetched,
                Err(error) => {
                    return Err(match error.status() {
                        Some(401 | 403 | 409) => ProviderFailure::LinkExpired,
                        Some(429) => ProviderFailure::TooManyRequests,
                        Some(_) => ProviderFailure::Failed,
                        None => error.failure(),
                    });
                }
            };
            let info = match get(&details, "account").map_err(mapping)? {
                Some(info) => info.clone(),
                None => PyJson::Object(Vec::new()),
            };
            if get(&info, "status").map_err(mapping)?.and_then(PyJson::as_str) == Some("deleted") {
                continue;
            }
            let iban = get(&info, "iban").map_err(mapping)?.cloned();
            let base_currency = get(&info, "currency").map_err(mapping)?.cloned();
            let name = match get(&info, "name").map_err(mapping)?.filter(|v| v.truthy()) {
                Some(name) => Some(name.clone()),
                None => get(&info, "displayName").map_err(mapping)?.cloned(),
            };
            let cat = match get(&info, "cashAccountType").map_err(mapping)?.filter(|v| v.truthy()) {
                Some(PyJson::String(text)) => text.to_uppercase(),
                Some(other) => {
                    return Err(ProviderFailure::Unexpected(format!(
                        "'{}' object has no attribute 'upper'",
                        type_name(other)
                    )));
                }
                None => "CACC".to_owned(),
            };
            let mut total: Option<PyJson> = None;
            let mut currency: Option<PyJson> = None;
            let mut balance: Option<PyJson> = None;
            let entries = match get(&balances, "balances").map_err(mapping)? {
                None => Vec::new(),
                Some(PyJson::Array(items)) => items.clone(),
                Some(other) => {
                    return Err(ProviderFailure::Unexpected(format!(
                        "'{}' object is not iterable",
                        type_name(other)
                    )));
                }
            };
            for entry in &entries {
                if get(entry, "balanceType").map_err(mapping)?.and_then(PyJson::as_str)
                    == Some("forwardAvailable")
                {
                    continue;
                }
                balance = get(entry, "balanceAmount").map_err(mapping)?.cloned();
                let Some(found) = balance.as_ref().filter(|found| found.truthy()) else {
                    continue;
                };
                total = get(found, "amount").map_err(mapping)?.cloned();
                currency = get(found, "currency").map_err(mapping)?.cloned();
                break;
            }
            if !balance.as_ref().is_some_and(PyJson::truthy) {
                tracing::error!("Account doesn't have balance details");
                continue;
            }
            let currency = match currency.filter(PyJson::truthy) {
                Some(currency) => Some(currency),
                None => base_currency,
            };
            let Some(currency) = currency.filter(PyJson::truthy) else {
                tracing::error!("Account without currency");
                continue;
            };
            // pydantic reads the amount with `Dezimal(value)`.
            let total = total
                .as_ref()
                .map(PyJson::to_value)
                .and_then(|value| infra_market::pyjson::dezimal(&value))
                .ok_or_else(|| ProviderFailure::PassOn("an amount Python reads with its own coercions".to_owned()))?;
            let Some(currency) = currency.as_str().map(str::to_owned) else {
                return Err(ProviderFailure::PassOn("a currency that is not text".to_owned()));
            };
            accounts.push(Account {
                id: None,
                total,
                currency,
                r#type: account_type(&cat),
                name: optional_str(name.as_ref(), "name")?,
                iban: optional_str(iban.as_ref(), "iban")?,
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
    ) -> Result<Vec<ProviderTx>, ProviderFailure> {
        let requisition = self
            .get_requisition(external_entity.provider_instance_id.as_deref().unwrap_or("None"))
            .await
            .map_err(|error| error.failure())?;
        let raw_accounts = match get(&requisition, "accounts").map_err(mapping)? {
            None => Vec::new(),
            Some(PyJson::Array(items)) => items.clone(),
            Some(_) => return Err(ProviderFailure::Failed),
        };
        let mut txs = Vec::new();
        for account_id in &raw_accounts {
            let id = account_id.py_str();
            let details = self.get_account_details(&id).await.map_err(|error| match error.status() {
                Some(429) => ProviderFailure::TooManyRequests,
                _ => ProviderFailure::Failed,
            })?;
            let info = match get(&details, "account").map_err(mapping)? {
                Some(info) => info.clone(),
                None => PyJson::Object(Vec::new()),
            };
            if get(&info, "status").map_err(mapping)?.and_then(PyJson::as_str) == Some("deleted") {
                continue;
            }
            let response = self
                .get_account_transactions(&id, &from_date.to_string())
                .await
                .map_err(|error| match error.status() {
                    Some(429) => ProviderFailure::TooManyRequests,
                    _ => ProviderFailure::Failed,
                })?;
            let iban = get(&info, "iban").map_err(mapping)?;
            let account_key = match iban.filter(|iban| iban.truthy()) {
                Some(iban) => iban.py_str(),
                None => id.clone(),
            };
            let transactions = match get(&response, "transactions").map_err(mapping)? {
                Some(value) if value.truthy() => Some(value),
                _ => None,
            };
            let booked = match transactions {
                Some(transactions) => match get(transactions, "booked").map_err(mapping)? {
                    Some(PyJson::Array(items)) => items.clone(),
                    Some(value) if !value.truthy() => Vec::new(),
                    None => Vec::new(),
                    Some(_) => return Err(ProviderFailure::Failed),
                },
                None => Vec::new(),
            };
            for raw_tx in &booked {
                if let Some(tx) = map_gocardless(raw_tx, &account_key, iban).map_err(mapping)?
                    && !registered.contains(&tx.r#ref)
                {
                    txs.push(tx);
                }
            }
        }
        Ok(txs)
    }
}

/// `value[key]`, which Python fails on with a `KeyError`.
fn key(value: &PyJson, name: &str) -> Result<PyJson, ProviderFailure> {
    get(value, name)
        .map_err(mapping)?
        .cloned()
        .ok_or_else(|| ProviderFailure::Unexpected(format!("'{name}'")))
}

/// `ProviderExternalEntityDetails(id=..., name=..., bic=details.get("bic"), ...)`:
/// pydantic requires the id, the name and the BIC to be strings.
fn map_institution(details: &PyJson) -> Result<ProviderExternalEntityDetails, ProviderFailure> {
    let text = |value: Option<&PyJson>, field: &str| -> Result<String, ProviderFailure> {
        value
            .and_then(PyJson::as_str)
            .map(str::to_owned)
            .ok_or_else(|| ProviderFailure::PassOn(format!("an institution {field} pydantic rejects")))
    };
    let id = key(details, "id")?;
    let name = key(details, "name")?;
    Ok(ProviderExternalEntityDetails {
        id: text(Some(&id), "id")?,
        name: text(Some(&name), "name")?,
        bic: text(get(details, "bic").map_err(mapping)?, "bic")?,
        r#type: EntityType::FinancialInstitution,
        icon: optional_str(get(details, "logo").map_err(mapping)?, "icon")?,
        psu_types: None,
    })
}
