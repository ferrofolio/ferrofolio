// SPDX-License-Identifier: AGPL-3.0-only

//! The open banking routes (slice P9a), ported from
//! `ferrofolio/infrastructure/controller/routes/get_available_external_entities.py`,
//! `connect_external_entity.py`, `complete_external_entity_connection.py`,
//! `relay_external_entity_callback.py`, `delete_external_entity.py`,
//! `fetch_external_financial_data.py`, and the Enable Banking and GoCardless
//! variants of `connect_external_integration.py`,
//! `disconnect_external_integration.py` and
//! `complete_external_integration_connection.py`.
//!
//! The use cases run on the blocking thread of the request, as the other writes
//! do, and ask the providers from there (`BlockingPsd2`). Each write Python makes
//! in a transaction of its own is one here too, so the providers are never asked
//! while the database is locked for writing. Credentials, tokens, payloads and
//! the codes of the bank's callback are never logged.

use std::collections::HashSet;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::header::{ACCEPT_LANGUAGE, CONTENT_TYPE, HOST, LOCATION};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use connector_psd2::auth_state::{EXTERNAL_COMPLETE_DEEPLINK, InvalidState};
use connector_psd2::{Context, Psd2, urls};
use core_app::ports::open_banking::{
    ConnectableIntegration, ExternalEntityFetcher, ExternalEntityFetchers, LoginRequest,
    ProviderFailure, ProviderTx, TransactionRunner,
};
use core_app::services::transaction_labeler::TransactionLabeler;
use core_app::use_cases::Refusal;
use core_app::use_cases::open_banking::{
    BankingError, CompleteError, ConnectRequest, DeletePorts, FetchDetails, FetchPorts,
    FetchRequest, OpenBankingPorts, complete_external_entity_connection,
    connect_banking_integration, connect_external_entity, delete_external_entity,
    disconnect_banking_integration, fetch_external_financial_data,
    get_available_external_entities,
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
use indexmap::IndexMap;
use infra_db::entity::EntityRepository;
use infra_db::external_entities::ExternalEntityRepository;
use infra_db::external_integrations::ExternalIntegrationRepository;
use infra_db::labeling::TransactionLabelRepository;
use infra_db::labeling_rules::LabelingRuleRepository;
use infra_db::last_fetches::LastFetchesRepository;
use infra_db::position::PositionRepository;
use infra_db::settings::SettingsRepository;
use infra_db::transactions::TransactionRepository;
use infra_db::{Database, Write};
use infra_market::pyjson::PyJson;
use serde_json::{Map, Value, json};

use crate::app::AppState;
use crate::pycompat;
use crate::routes::database::{Access, Prepared, WriteReply, json_value, serve_body};
use crate::routes::flow_writes::now_of;
use crate::routes::writes::{RandomIds, json_answer, no_content, path_param, python_uuid, refused};

pub const CANDIDATES_PATH: &str = "/api/v1/entities/external/candidates";
pub const EXTERNAL_PATH: &str = "/api/v1/entities/external";
pub const COMPLETE_PATH: &str = "/api/v1/entities/external/complete";
pub const CALLBACK_PATH: &str = "/api/v1/entities/external/callback";
pub const EXTERNAL_ENTITY_PATH: &str = "/api/v1/entities/external/<external_entity_id>";
pub const FETCH_PATH: &str = "/api/v1/data/fetch/external/<external_entity_id>";
pub const INTEGRATION_PATH: &str = "/api/v1/integrations/<integration_id>";
pub const OAUTH_COMPLETE_PATH: &str = "/api/v1/integrations/<integration_id>/oauth/complete";

/// `INTEGRATION_COMPLETE_DEEPLINK`.
const INTEGRATION_COMPLETE_DEEPLINK: &str = "ferrofolio://integration/complete";

type Work = Box<dyn FnOnce(&Database, &str) -> WriteReply + Send>;

/// `{"message": message}` with a status, as the routes answer their own errors.
fn message(status: StatusCode, text: &str) -> Response {
    json_answer(status, &json!({ "message": text }))
}

/// `{"code": "UNEXPECTED_ERROR", "message": message}` with `500`.
fn unexpected(text: &str) -> Response {
    json_answer(
        StatusCode::INTERNAL_SERVER_ERROR,
        &json!({"code": "UNEXPECTED_ERROR", "message": text}),
    )
}

/// The answer of the exception handlers for an error of a use case; `connect`
/// for the route that catches `ValueError` and the institution's errors itself.
fn banking_error(error: BankingError, connect: bool) -> WriteReply {
    let response = match error {
        BankingError::EntityNotFound(id) => json_answer(
            StatusCode::NOT_FOUND,
            &json!({"code": "ENTITY_NOT_FOUND", "message": id.to_string()}),
        ),
        BankingError::ExecutionConflict => {
            json_answer(StatusCode::CONFLICT, &json!({"code": "ALREADY_EXECUTING"}))
        }
        BankingError::Refusal(refusal) => return refused(refusal),
        BankingError::Provider(failure) => match failure {
            ProviderFailure::IntegrationRequired(id) => json_answer(
                StatusCode::CONFLICT,
                &json!({"code": "REQUIRED_INTEGRATION", "details": {"required": [id.as_str()]}}),
            ),
            ProviderFailure::Setup(code) => json_answer(
                StatusCode::from_u16(code.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                &json!({"code": code.as_str()}),
            ),
            ProviderFailure::TooManyRequests => json_answer(
                StatusCode::TOO_MANY_REQUESTS,
                &json!({"code": "TOO_MANY_REQUESTS"}),
            ),
            ProviderFailure::AppNotLinked => json_answer(
                StatusCode::CONFLICT,
                &json!({"code": "EXTERNAL_PROVIDER_APP_NOT_LINKED"}),
            ),
            ProviderFailure::InstitutionNotFound if connect => {
                message(StatusCode::NOT_FOUND, "Error: institution not found")
            }
            ProviderFailure::PsuTypeNotSupported if connect => message(
                StatusCode::BAD_REQUEST,
                "Error: psu type not supported by institution",
            ),
            ProviderFailure::InvalidValue(text) if connect => {
                message(StatusCode::BAD_REQUEST, &text)
            }
            ProviderFailure::InvalidValue(text) | ProviderFailure::Unexpected(text) => {
                unexpected(&text)
            }
            // `str(ExternalEntityLinkError(flag))` is the flag given positionally.
            ProviderFailure::LinkError {
                orphan, positional, ..
            } => unexpected(match (positional, orphan) {
                (false, _) => "",
                (true, true) => "True",
                (true, false) => "False",
            }),
            ProviderFailure::InstitutionNotFound
            | ProviderFailure::PsuTypeNotSupported
            | ProviderFailure::EntityNotFound
            | ProviderFailure::LinkExpired
            | ProviderFailure::Failed => unexpected(""),
            ProviderFailure::PassOn(reason) => return WriteReply::PassOn(reason),
        },
    };
    WriteReply::Answer(response)
}

/// `public_base_url()`: `FERROFOLIO_PUBLIC_URL`, else the scheme and host the
/// request names through a reverse proxy, else its `Host`. `Err` for a header
/// Python reads differently (not ASCII).
fn public_base_url(state: &AppState, headers: &HeaderMap) -> Result<Option<String>, String> {
    if let Some(configured) = state
        .public_url
        .as_deref()
        .map(|url| pycompat::strip(url).trim_end_matches('/'))
        .filter(|url| !url.is_empty())
    {
        return Ok(Some(configured.to_owned()));
    }
    let header = |name: &str| -> Result<Option<String>, String> {
        headers
            .get(name)
            .map(|value| {
                value
                    .to_str()
                    .map(str::to_owned)
                    .map_err(|_| "a header that is not ASCII".to_owned())
            })
            .transpose()
    };
    let first = |value: Option<String>| -> Option<String> {
        let value = value.filter(|value| !value.is_empty())?;
        let first = pycompat::strip(value.split(',').next().unwrap_or_default()).to_owned();
        (!first.is_empty()).then_some(first)
    };
    let host = match first(header("x-forwarded-host")?) {
        Some(host) => Some(host),
        None => header(HOST.as_str())?.filter(|host| !host.is_empty()),
    };
    let Some(host) = host else {
        return Ok(None);
    };
    let scheme = first(header("x-forwarded-proto")?)
        .map(|scheme| scheme.to_lowercase())
        .filter(|scheme| scheme == "http" || scheme == "https")
        .unwrap_or_else(|| "http".to_owned());
    Ok(Some(format!("{scheme}://{host}")))
}

/// The providers for the use cases, asked from the blocking thread.
#[derive(Debug, Clone)]
pub(crate) struct BlockingPsd2 {
    psd2: Arc<Psd2>,
    runtime: tokio::runtime::Handle,
    context: Context,
}

/// One provider of [`BlockingPsd2`].
#[derive(Debug)]
struct Provider<'a> {
    blocking: &'a BlockingPsd2,
    enable_banking: bool,
}

impl ExternalEntityFetchers for BlockingPsd2 {
    fn get(&self, provider: ExternalIntegrationId) -> Option<&dyn ExternalEntityFetcher> {
        match provider {
            ExternalIntegrationId::EnableBanking => Some(&EnableBankingProvider(self) as &dyn ExternalEntityFetcher)
                .map(|_| self.enable_banking_ref()),
            ExternalIntegrationId::Gocardless => Some(self.gocardless_ref()),
            _ => None,
        }
    }
}

/// The two providers as fetchers, kept by `BlockingPsd2`.
#[derive(Debug)]
struct EnableBankingProvider<'a>(&'a BlockingPsd2);

impl BlockingPsd2 {
    fn enable_banking_ref(&self) -> &dyn ExternalEntityFetcher {
        &self.providers().0
    }

    fn gocardless_ref(&self) -> &dyn ExternalEntityFetcher {
        &self.providers().1
    }

    fn providers(&self) -> &(Fetcher, Fetcher) {
        unreachable_providers()
    }
}

#[derive(Debug)]
struct Fetcher;

fn unreachable_providers() -> &'static (Fetcher, Fetcher) {
    &(Fetcher, Fetcher)
}
