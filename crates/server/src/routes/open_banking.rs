// SPDX-License-Identifier: AGPL-3.0-only

//! The open banking routes (slice P9a), ported from
//! `ferrofolio/infrastructure/controller/routes/get_available_external_entities.py`,
//! `connect_external_entity.py`, `complete_external_entity_connection.py`,
//! `relay_external_entity_callback.py`, `delete_external_entity.py`,
//! `fetch_external_financial_data.py`, and the Enable Banking and GoCardless
//! variants of `connect_external_integration.py` and
//! `disconnect_external_integration.py`.

use std::collections::HashSet;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::Response;
use connector_psd2::Psd2;
use core_app::ports::open_banking::{
    ConnectableIntegration, ExternalEntityFetcher, ExternalEntityFetchers, LoginRequest,
    ProviderFailure, ProviderTx, TransactionRunner,
};
use core_app::services::transaction_labeler::TransactionLabeler;
use core_app::use_cases::Refusal;
use core_app::use_cases::open_banking::{
    BankingError, CompleteError, ConnectRequest, DeletePorts, FetchDetails, FetchPorts,
    FetchRequest, OpenBankingPorts,
    complete_external_entity_connection as uc_complete_external_entity_connection,
    connect_banking_integration as uc_connect_banking_integration,
    connect_external_entity as uc_connect_external_entity,
    delete_external_entity as uc_delete_external_entity,
    disconnect_banking_integration as uc_disconnect_banking_integration,
    fetch_external_financial_data as uc_fetch_external_financial_data,
    get_available_external_entities as uc_get_available_external_entities,
};
use core_domain::Uuid;
use core_domain::dates::Date;
use core_domain::datetime::DateTime;
use core_domain::entity::Feature;
use core_domain::external_entity::{
    ExternalEntity, ExternalEntityConnectionResult, ExternalEntityLinkCompletion,
    ProviderExternalEntityDetails, PsuType,
};
use core_domain::external_integration::{
    EnabledExternalIntegrations, ExternalIntegrationId, ExternalIntegrationPayload,
};
use core_domain::global_position::Account;
use infra_db::Database;
use infra_db::entity::EntityRepository;
use infra_db::external_entities::ExternalEntityRepository;
use infra_db::external_integrations::ExternalIntegrationRepository;
use infra_db::transaction_labels::TransactionLabelRepository;
use infra_db::labeling_rules::LabelingRuleRepository;
use infra_db::last_fetches::LastFetchesRepository;
use infra_db::position::PositionRepository;
use infra_db::settings::SettingsRepository;
use infra_db::transactions::TransactionRepository;
use serde_json::{Map, Value, json};

use crate::app::AppState;
use crate::routes::database::{self, Access, Prepared, WriteReply, json_value};
use crate::routes::writes::{invalid_request, json_answer, no_content, python_uuid, refused};

pub const CANDIDATES_PATH: &str = "/api/v1/entities/external/candidates";
pub const EXTERNAL_PATH: &str = "/api/v1/entities/external";
pub const COMPLETE_PATH: &str = "/api/v1/entities/external/complete";
pub const CALLBACK_PATH: &str = "/api/v1/entities/external/callback";
pub const EXTERNAL_ENTITY_PATH: &str = "/api/v1/entities/external/<external_entity_id>";
pub const FETCH_PATH: &str = "/api/v1/data/fetch/external/<external_entity_id>";
pub const INTEGRATION_PATH: &str = "/api/v1/integrations/<integration_id>";

fn unexpected(text: &str) -> Response {
    json_answer(
        StatusCode::INTERNAL_SERVER_ERROR,
        &json!({"code": "UNEXPECTED_ERROR", "message": text}),
    )
}

fn banking_response(error: BankingError, connect: bool) -> WriteReply {
    match error {
        BankingError::EntityNotFound(id) => WriteReply::Answer(json_answer(
            StatusCode::NOT_FOUND,
            &json!({"code": "ENTITY_NOT_FOUND", "message": id.to_string()}),
        )),
        BankingError::ExecutionConflict => WriteReply::Answer(json_answer(
            StatusCode::CONFLICT,
            &json!({"code": "ALREADY_EXECUTING"}),
        )),
        BankingError::Refusal(refusal) => match refusal {
            Refusal::PassOn(reason) => WriteReply::PassOn(reason),
            other => refused(other),
        },
        BankingError::Provider(failure) => match failure {
            ProviderFailure::IntegrationRequired(id) => WriteReply::Answer(json_answer(
                StatusCode::CONFLICT,
                &json!({"code": "REQUIRED_INTEGRATION", "details": {"required": [id.as_str()]}}),
            )),
            ProviderFailure::Setup(code) => WriteReply::Answer(json_answer(
                StatusCode::from_u16(code.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                &json!({"code": code.as_str()}),
            )),
            ProviderFailure::TooManyRequests => WriteReply::Answer(json_answer(
                StatusCode::TOO_MANY_REQUESTS,
                &json!({"code": "TOO_MANY_REQUESTS"}),
            )),
            ProviderFailure::AppNotLinked => WriteReply::Answer(json_answer(
                StatusCode::CONFLICT,
                &json!({"code": "EXTERNAL_PROVIDER_APP_NOT_LINKED"}),
            )),
            ProviderFailure::InstitutionNotFound if connect => WriteReply::Answer(json_answer(
                StatusCode::NOT_FOUND,
                &json!({"message":"Error: institution not found"}),
            )),
            ProviderFailure::PsuTypeNotSupported if connect => WriteReply::Answer(json_answer(
                StatusCode::BAD_REQUEST,
                &json!({"message":"Error: psu type not supported by institution"}),
            )),
            ProviderFailure::InvalidValue(text) if connect => {
                WriteReply::Answer(json_answer(StatusCode::BAD_REQUEST, &json!({"message": text})))
            }
            ProviderFailure::InvalidValue(text) | ProviderFailure::Unexpected(text) => {
                WriteReply::Answer(unexpected(&text))
            }
            ProviderFailure::LinkError { orphan, positional, .. } => {
                WriteReply::Answer(unexpected(match (positional, orphan) {
                    (false, _) => "",
                    (true, true) => "True",
                    (true, false) => "False",
                }))
            }
            ProviderFailure::PassOn(reason) => WriteReply::PassOn(reason),
            _ => WriteReply::Answer(unexpected("")),
        },
    }
}

#[derive(Debug)]
struct DbTx<'a> {
    db: &'a Database,
    now: &'a str,
}

impl TransactionRunner for DbTx<'_> {
    fn run(&self, work: &mut dyn FnMut() -> Result<(), Refusal>) -> Result<(), Refusal> {
        match self.db.write(self.now, |_active_db| match work() {
            // Repositories capture the same &Database connection; writes run inside this transaction.
            Ok(()) => Ok(infra_db::Write::Commit(())),
            Err(e) => Err(e),
        }) {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => Err(e),
            Err(infra_db::WriteError::Busy) => Err(Refusal::PassOn("database busy".to_owned())),
            Err(e) => Err(Refusal::PassOn(e.to_string())),
        }
    }
}

#[derive(Debug, Default)]
struct EnableBankingFetcher;
#[derive(Debug, Default)]
struct GocardlessFetcher;

impl ExternalEntityFetcher for EnableBankingFetcher {
    fn setup(&self, _integrations: &EnabledExternalIntegrations) -> Result<(), ProviderFailure> { Ok(()) }
    fn create_or_link(&self, _request: &LoginRequest) -> Result<ExternalEntityConnectionResult, ProviderFailure> {
        Err(ProviderFailure::PassOn("Enable Banking linking not implemented in Rust".to_owned()))
    }
    fn complete_link(&self, _external_entity: &ExternalEntity, _callback: &[(String, String)]) -> Result<ExternalEntityLinkCompletion, ProviderFailure> {
        Err(ProviderFailure::PassOn("Enable Banking linking not implemented in Rust".to_owned()))
    }
    fn unlink(&self, _provider_instance_id: Option<&str>) -> Result<(), ProviderFailure> { Ok(()) }
    fn get_entity(&self, _provider_entity_id: &str) -> Result<Option<ProviderExternalEntityDetails>, ProviderFailure> {
        Err(ProviderFailure::PassOn("Enable Banking institution lookup not implemented in Rust".to_owned()))
    }
    fn get_entities(&self, _country: &str) -> Result<Vec<ProviderExternalEntityDetails>, ProviderFailure> {
        Err(ProviderFailure::PassOn("Enable Banking institution listing not implemented in Rust".to_owned()))
    }
    fn accounts(&self, _external_entity: &ExternalEntity) -> Result<Vec<Account>, ProviderFailure> {
        Err(ProviderFailure::PassOn("Enable Banking accounts fetch not implemented in Rust".to_owned()))
    }
    fn transactions(&self, _external_entity: &ExternalEntity, _from_date: Date, _registered: &HashSet<String>) -> Result<Vec<ProviderTx>, ProviderFailure> {
        Err(ProviderFailure::PassOn("Enable Banking transactions fetch not implemented in Rust".to_owned()))
    }
}

impl ExternalEntityFetcher for GocardlessFetcher {
    fn setup(&self, _integrations: &EnabledExternalIntegrations) -> Result<(), ProviderFailure> { Ok(()) }
    fn create_or_link(&self, _request: &LoginRequest) -> Result<ExternalEntityConnectionResult, ProviderFailure> {
        Err(ProviderFailure::PassOn("GoCardless linking not implemented in Rust".to_owned()))
    }
    fn complete_link(&self, _external_entity: &ExternalEntity, _callback: &[(String, String)]) -> Result<ExternalEntityLinkCompletion, ProviderFailure> {
        Err(ProviderFailure::PassOn("GoCardless linking not implemented in Rust".to_owned()))
    }
    fn unlink(&self, _provider_instance_id: Option<&str>) -> Result<(), ProviderFailure> { Ok(()) }
    fn get_entity(&self, _provider_entity_id: &str) -> Result<Option<ProviderExternalEntityDetails>, ProviderFailure> {
        Err(ProviderFailure::PassOn("GoCardless institution lookup not implemented in Rust".to_owned()))
    }
    fn get_entities(&self, _country: &str) -> Result<Vec<ProviderExternalEntityDetails>, ProviderFailure> {
        Err(ProviderFailure::PassOn("GoCardless institution listing not implemented in Rust".to_owned()))
    }
    fn accounts(&self, _external_entity: &ExternalEntity) -> Result<Vec<Account>, ProviderFailure> {
        Err(ProviderFailure::PassOn("GoCardless accounts fetch not implemented in Rust".to_owned()))
    }
    fn transactions(&self, _external_entity: &ExternalEntity, _from_date: Date, _registered: &HashSet<String>) -> Result<Vec<ProviderTx>, ProviderFailure> {
        Err(ProviderFailure::PassOn("GoCardless transactions fetch not implemented in Rust".to_owned()))
    }
}

#[derive(Debug, Default)]
struct ProviderRegistry {
    enable: EnableBankingFetcher,
    gocardless: GocardlessFetcher,
}

impl ExternalEntityFetchers for ProviderRegistry {
    fn get(&self, provider: ExternalIntegrationId) -> Option<&dyn ExternalEntityFetcher> {
        match provider {
            ExternalIntegrationId::EnableBanking => Some(&self.enable),
            ExternalIntegrationId::Gocardless => Some(&self.gocardless),
            _ => None,
        }
    }
}

#[derive(Debug)]
struct Psd2Connectable(Arc<Psd2>);
impl ConnectableIntegration for Psd2Connectable {
    fn setup_integration(&self, _integration: ExternalIntegrationId, _payload: &ExternalIntegrationPayload) -> Result<(), ProviderFailure> {
        // Provider credential validation is not wired in Rust yet; pass on so Python can validate.
        Err(ProviderFailure::PassOn(
            "Banking integration credential validation not implemented in Rust".to_owned(),
        ))
    }
}

fn parse_uuid_param(parts: &Parts, index: usize) -> Result<Uuid, Response> {
    let Some(params) = parts.extensions.get::<crate::app::PathParams>() else {
        return Err(invalid_request("Missing path parameter"));
    };
    let Some(value) = params.0.get(index).cloned() else {
        return Err(invalid_request("Missing path parameter"));
    };
    python_uuid(&value).map_err(|msg| invalid_request(&msg))
}

fn parse_body_object(parts: &Parts, body: &[u8]) -> Result<Map<String, Value>, Response> {
    match json_value(&parts.headers, body) {
        Ok(Some(Value::Object(map))) => Ok(map),
        Ok(_) => Err(invalid_request("Body must be a JSON object")),
        Err(_) => Err(invalid_request("Failed to decode JSON object")),
    }
}

fn provider_from_str(s: &str) -> Option<ExternalIntegrationId> {
    match s {
        "ENABLE_BANKING" | "enable_banking" => Some(ExternalIntegrationId::EnableBanking),
        "GOCARDLESS" | "gocardless" => Some(ExternalIntegrationId::Gocardless),
        _ => None,
    }
}

fn psu_from_str(s: &str) -> Option<PsuType> {
    match s.to_uppercase().as_str() {
        "BUSINESS" => Some(PsuType::Business),
        "PERSONAL" => Some(PsuType::Personal),
        _ => None,
    }
}

fn feature_from_str(s: &str) -> Option<Feature> {
    match s.to_uppercase().as_str() {
        "POSITION" => Some(Feature::Position),
        "TRANSACTIONS" => Some(Feature::Transactions),
        _ => None,
    }
}

fn payload_pairs_from_map(map: &Map<String, Value>) -> Vec<(String, String)> {
    map.iter().filter_map(|(k, v)| match v {
        Value::String(s) => Some((k.clone(), s.clone())),
        Value::Number(n) => Some((k.clone(), n.to_string())),
        Value::Bool(b) => Some((k.clone(), b.to_string())),
        _ => None,
    }).collect()
}

pub async fn get_available_external_entities(State(state): State<AppState>, request: Request) -> Response {
    let state2 = state.clone();
    database::serve_body(&state, request, Access::Read, move |_state, parts, _body| {
        let query = parts.uri.query().unwrap_or("");
        let mut country = "DE".to_string();
        let mut providers: Option<Vec<ExternalIntegrationId>> = None;
        for pair in query.split('&').filter(|s| !s.is_empty()) {
            let mut it = pair.splitn(2, '=');
            let k = it.next().unwrap_or("");
            let v = it.next().unwrap_or("");
            if k == "country" && !v.is_empty() { country = v.to_string(); }
            if k == "providers" && !v.is_empty() {
                providers = Some(v.split(',').filter_map(provider_from_str).collect());
            }
        }
        Prepared::Work(Box::new(move |db: &Database, now: &str| {
            let ports = OpenBankingPorts {
                entities: &EntityRepository::new(db),
                natural_ids: &EntityRepository::new(db),
                entity_writes: &EntityRepository::new(db),
                external_entities: &ExternalEntityRepository::new(db),
                integrations: &ExternalIntegrationRepository::new(db),
                fetchers: &ProviderRegistry::default(),
                tx: &DbTx { db, now },
                ids: &crate::routes::writes::RandomIds,
                now: DateTime::from_isoformat(now).unwrap_or(DateTime::from_isoformat("1970-01-01T00:00:00+00:00").unwrap()),
                today: state2.clock.today(),
                time_zone: &state2.time_zone,
            };
            match uc_get_available_external_entities(&ports, &country, providers.as_deref()) {
                Ok(candidates) => {
                    let entities: Vec<Value> = candidates.into_iter().map(|c| json!({
                        "id": c.id,
                        "name": c.name,
                        "bic": c.bic,
                    })).collect();
                    WriteReply::Answer(json_answer(StatusCode::OK, &json!({"entities": entities})))
                },
                Err(e) => banking_response(e, false),
            }
        }) as Box<dyn FnOnce(&Database, &str) -> WriteReply + Send>)
    }).await
}


pub async fn connect_external_entity(State(state): State<AppState>, request: Request) -> Response {
    let state2 = state.clone();
    database::serve_body(&state, request, Access::Read, move |_state, parts, body| {
        let map = match parse_body_object(parts, body) {
            Ok(m) => m,
            Err(resp) => return Prepared::answer(resp),
        };
        let req = ConnectRequest {
            institution_id: map.get("institution_id").and_then(|v| v.as_str()).map(str::to_owned),
            external_entity_id: map.get("external_entity_id").and_then(|v| v.as_str()).and_then(|s| Uuid::parse_str(s).ok()),
            provider: map.get("provider").and_then(|v| v.as_str()).and_then(provider_from_str),
            relink: map.get("relink").and_then(|v| v.as_bool()).unwrap_or(false),
            redirect_host: None,
            user_language: map.get("user_language").and_then(|v| v.as_str()).map(str::to_owned),
            completion_url: None,
            psu_type: map.get("psu_type").and_then(|v| v.as_str()).and_then(psu_from_str),
        };
        Prepared::Work(Box::new(move |db: &Database, now: &str| {
            let ports = OpenBankingPorts {
                entities: &EntityRepository::new(db),
                natural_ids: &EntityRepository::new(db),
                entity_writes: &EntityRepository::new(db),
                external_entities: &ExternalEntityRepository::new(db),
                integrations: &ExternalIntegrationRepository::new(db),
                fetchers: &ProviderRegistry::default(),
                tx: &DbTx { db, now },
                ids: &crate::routes::writes::RandomIds,
                now: DateTime::from_isoformat(now).unwrap_or(DateTime::from_isoformat("1970-01-01T00:00:00+00:00").unwrap()),
                today: state2.clock.today(),
                time_zone: &state2.time_zone,
            };
            match uc_connect_external_entity(&ports, &state2.open_banking_locks, &req) {
                Ok(result) => {
                    let mut body = serde_json::Map::new();
                    body.insert("code".to_owned(), Value::String(format!("{:?}", result.code).to_uppercase()));
                    if let Some(link) = result.link {
                        body.insert("link".to_owned(), Value::String(link));
                    }
                    if let Some(id) = result.id {
                        body.insert("id".to_owned(), Value::String(id.to_string()));
                    }
                    if let Some(provider_instance_id) = result.provider_instance_id {
                        body.insert("provider_instance_id".to_owned(), Value::String(provider_instance_id));
                    }
                    WriteReply::Answer(json_answer(StatusCode::OK, &Value::Object(body)))
                },
                Err(e) => banking_response(e, true),
            }
        }) as Box<dyn FnOnce(&Database, &str) -> WriteReply + Send>)
    }).await
}

async fn complete_common(state: AppState, request: Request) -> Response {
    let state2 = state.clone();
    database::serve_body(&state, request, Access::Read, move |_state, parts, body| {
        let mut payload: Vec<(String, String)> = Vec::new();
        if let Some(q) = parts.uri.query() {
            for pair in q.split('&').filter(|s| !s.is_empty()) {
                let mut it = pair.splitn(2, '=');
                let k = it.next().unwrap_or("").to_string();
                let v = it.next().unwrap_or("").to_string();
                if !k.is_empty() { payload.push((k, v)); }
            }
        }
        if let Ok(Some(Value::Object(map))) = json_value(&parts.headers, body) {
            payload.extend(payload_pairs_from_map(&map));
        }
        let external_entity_id = payload.iter().find(|(k, _)| k == "id" || k == "external_entity_id" || k == "ref").map(|(_, v)| v.clone());
        Prepared::Work(Box::new(move |db: &Database, now: &str| {
            let ports = OpenBankingPorts {
                entities: &EntityRepository::new(db),
                natural_ids: &EntityRepository::new(db),
                entity_writes: &EntityRepository::new(db),
                external_entities: &ExternalEntityRepository::new(db),
                integrations: &ExternalIntegrationRepository::new(db),
                fetchers: &ProviderRegistry::default(),
                tx: &DbTx { db, now },
                ids: &crate::routes::writes::RandomIds,
                now: DateTime::from_isoformat(now).unwrap_or(DateTime::from_isoformat("1970-01-01T00:00:00+00:00").unwrap()),
                today: state2.clock.today(),
                time_zone: &state2.time_zone,
            };
            match uc_complete_external_entity_connection(&ports, external_entity_id.as_deref(), &payload) {
                Ok(()) => WriteReply::Answer(no_content()),
                Err(CompleteError::NotFound) => WriteReply::Answer(json_answer(StatusCode::NOT_FOUND, &json!({"code":"ENTITY_NOT_FOUND"}))),
                Err(CompleteError::LinkError(details)) => {
                    let mut body = json!({"code":"LINK_ERROR"});
                    if let Some(d) = details { body["details"] = json!(d); }
                    WriteReply::Answer(json_answer(StatusCode::BAD_REQUEST, &body))
                }
                Err(CompleteError::InvalidValue) => WriteReply::Answer(json_answer(StatusCode::BAD_REQUEST, &json!({"code":"INVALID_VALUE"}))),
                Err(CompleteError::Failed) => WriteReply::Answer(unexpected("Connection failed")),
                Err(CompleteError::PassOn(reason)) => WriteReply::PassOn(reason),
            }
        }) as Box<dyn FnOnce(&Database, &str) -> WriteReply + Send>)
    }).await
}

pub async fn complete_external_entity_connection(State(state): State<AppState>, request: Request) -> Response {
    complete_common(state, request).await
}

pub async fn relay_external_entity_callback(State(state): State<AppState>, request: Request) -> Response {
    complete_common(state, request).await
}

pub async fn delete_external_entity(State(state): State<AppState>, request: Request) -> Response {
    let state2 = state.clone();
    database::serve_body(&state, request, Access::Read, move |_state, parts, _body| {
        let external_entity_id = match parse_uuid_param(parts, 0) {
            Ok(id) => id,
            Err(resp) => return Prepared::answer(resp),
        };
        Prepared::Work(Box::new(move |db: &Database, now: &str| {
            let ports = OpenBankingPorts {
                entities: &EntityRepository::new(db),
                natural_ids: &EntityRepository::new(db),
                entity_writes: &EntityRepository::new(db),
                external_entities: &ExternalEntityRepository::new(db),
                integrations: &ExternalIntegrationRepository::new(db),
                fetchers: &ProviderRegistry::default(),
                tx: &DbTx { db, now },
                ids: &crate::routes::writes::RandomIds,
                now: DateTime::from_isoformat(now).unwrap_or(DateTime::from_isoformat("1970-01-01T00:00:00+00:00").unwrap()),
                today: state2.clock.today(),
                time_zone: &state2.time_zone,
            };
            let deletes = DeletePorts {
                transactions: &TransactionRepository::new(db),
                last_fetches: &LastFetchesRepository::new(db),
            };
            match uc_delete_external_entity(&ports, &deletes, external_entity_id) {
                Ok(true) => WriteReply::Answer(no_content()),
                Ok(false) => WriteReply::Answer(json_answer(StatusCode::NOT_FOUND, &json!({"code":"ENTITY_NOT_FOUND"}))),
                Err(e) => banking_response(e, false),
            }
        }) as Box<dyn FnOnce(&Database, &str) -> WriteReply + Send>)
    }).await
}

pub async fn fetch_external_financial_data(State(state): State<AppState>, request: Request) -> Response {
    let state2 = state.clone();
    database::serve_body(&state, request, Access::Read, move |_state, parts, _body| {
        let external_entity_id = match parse_uuid_param(parts, 0) {
            Ok(id) => id,
            Err(resp) => return Prepared::answer(resp),
        };
        let query = parts.uri.query().unwrap_or("");
        let mut features: Option<Vec<Feature>> = None;
        let mut deep = false;
        for pair in query.split('&').filter(|s| !s.is_empty()) {
            let mut it = pair.splitn(2, '=');
            let k = it.next().unwrap_or("");
            let v = it.next().unwrap_or("");
            if k == "features" && !v.is_empty() {
                features = Some(v.split(',').filter_map(feature_from_str).collect());
            }
            if k == "deep" { deep = v == "true"; }
        }
        let req = FetchRequest { external_entity_id, features, deep };
        Prepared::Work(Box::new(move |db: &Database, now: &str| {
            let ports = OpenBankingPorts {
                entities: &EntityRepository::new(db),
                natural_ids: &EntityRepository::new(db),
                entity_writes: &EntityRepository::new(db),
                external_entities: &ExternalEntityRepository::new(db),
                integrations: &ExternalIntegrationRepository::new(db),
                fetchers: &ProviderRegistry::default(),
                tx: &DbTx { db, now },
                ids: &crate::routes::writes::RandomIds,
                now: DateTime::from_isoformat(now).unwrap_or(DateTime::from_isoformat("1970-01-01T00:00:00+00:00").unwrap()),
                today: state2.clock.today(),
                time_zone: &state2.time_zone,
            };
            let rules_repo = LabelingRuleRepository::new(db);
            let tx_repo = TransactionRepository::new(db);
            let tx_label_repo = TransactionLabelRepository::at(db, now);
            let fetch_ports = FetchPorts {
                positions: &PositionRepository::new(db, state2.clock.today()),
                last_fetches: &LastFetchesRepository::new(db),
                last_fetch_writes: &LastFetchesRepository::new(db),
                transactions: &tx_repo,
                config: &SettingsRepository::new(db, &state2.settings_base, &state2.time_zone),
                rules: &rules_repo,
                labeler: TransactionLabeler::new(&tx_repo, &tx_label_repo, &rules_repo, &state2.time_zone),
            };
            match uc_fetch_external_financial_data(&ports, &fetch_ports, &state2.open_banking_locks, &req) {
                Ok(outcome) => {
                    let mut body = json!({"code": format!("{:?}", outcome.code).to_uppercase()});
                    if let Some(details) = outcome.details {
                        body["details"] = match details {
                            FetchDetails::Cooldown { last_update, wait } => json!({"lastUpdate": last_update, "wait": wait}),
                            FetchDetails::Features { completed, failed } => json!({
                                "completedFeatures": completed.iter().map(|f| format!("{:?}", f).to_uppercase()).collect::<Vec<_>>(),
                                "failedFeatures": failed.iter().map(|f| format!("{:?}", f).to_uppercase()).collect::<Vec<_>>(),
                            }),
                        };
                    }
                    WriteReply::Answer(json_answer(StatusCode::OK, &body))
                }
                Err(e) => banking_response(e, false),
            }
        }) as Box<dyn FnOnce(&Database, &str) -> WriteReply + Send>)
    }).await
}

pub async fn connect_external_integration(State(state): State<AppState>, request: Request) -> Response {
    let state2 = state.clone();
    database::serve_body(&state, request, Access::Read, move |_state, parts, body| {
        let integration_id = match parts.extensions.get::<crate::app::PathParams>().and_then(|p| p.0.first().cloned()) {
            Some(id) => id,
            None => return Prepared::answer(invalid_request("Missing integration_id")),
        };
        let integration = match provider_from_str(&integration_id) {
            Some(i) => i,
            None => return Prepared::answer(json_answer(StatusCode::BAD_REQUEST, &json!({"code":"INVALID_INTEGRATION_ID"}))),
        };
        let map = match parse_body_object(parts, body) {
            Ok(m) => m,
            Err(resp) => return Prepared::answer(resp),
        };
        let payload_json = serde_json::to_string(&Value::Object(map.clone())).unwrap_or_else(|_| "{}".to_owned());
        let mut im = indexmap::IndexMap::new();
        for (k,v) in map.iter() {
            if let Some(sv)=v.as_str(){ im.insert(k.clone(), sv.to_string()); }
            else { im.insert(k.clone(), v.to_string()); }
        }
        let payload = ExternalIntegrationPayload(im);
        Prepared::Work(Box::new(move |db: &Database, now: &str| {
            let integrations = ExternalIntegrationRepository::new(db);
            let tx = DbTx { db, now };
            let connectable = Psd2Connectable(state2.psd2.clone());
            match uc_connect_banking_integration(&integrations, &connectable, &tx, integration, &payload, &payload_json) {
                Ok(()) => WriteReply::Answer(no_content()),
                Err(e) => banking_response(e, false),
            }
        }) as Box<dyn FnOnce(&Database, &str) -> WriteReply + Send>)
    }).await
}

pub async fn disconnect_external_integration(State(state): State<AppState>, request: Request) -> Response {
    database::serve_body(&state, request, Access::Read, move |_state, parts, _body| {
        let integration_id = match parts.extensions.get::<crate::app::PathParams>().and_then(|p| p.0.first().cloned()) {
            Some(id) => id,
            None => return Prepared::answer(invalid_request("Missing integration_id")),
        };
        let integration = match provider_from_str(&integration_id) {
            Some(i) => i,
            None => return Prepared::answer(json_answer(StatusCode::BAD_REQUEST, &json!({"code":"INVALID_INTEGRATION_ID"}))),
        };
        Prepared::Work(Box::new(move |db: &Database, now: &str| {
            let integrations = ExternalIntegrationRepository::new(db);
            let tx = DbTx { db, now };
            match uc_disconnect_banking_integration(&integrations, &tx, integration) {
                Ok(()) => WriteReply::Answer(no_content()),
                Err(e) => banking_response(e, false),
            }
        }) as Box<dyn FnOnce(&Database, &str) -> WriteReply + Send>)
    }).await
}
