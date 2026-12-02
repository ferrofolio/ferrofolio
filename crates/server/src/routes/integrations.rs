// SPDX-License-Identifier: AGPL-3.0-only

//! `GET /api/v1/integrations`, ported from
//! `ferrofolio/infrastructure/controller/routes/get_external_integrations.py`.
//!
//! Every integration with its state, read from the database on every request as in
//! Python, and whether the server can connect it. The payloads, which hold the
//! credentials, are not read.

use std::path::Path;

use axum::extract::{Request, State};
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use core_app::ports::ReadError;
use core_app::use_cases::get_external_integrations::GetExternalIntegrations;
use core_domain::external_integration::{AvailableExternalIntegrations, ExternalIntegrationId};
use core_domain::text::strip;
use infra_db::Database;
use infra_db::external_integrations::ExternalIntegrationRepository;
use serde_json::{Map, Value, json};

use crate::app::AppState;
use crate::error::ApiError;
use crate::routes::database::{self, Reply};
use crate::routes::pyjson::respond;

pub const PATH: &str = "/api/v1/integrations";

/// The integrations `server.py` always has a client for (`external_integrations`).
const ALWAYS_CONNECTABLE: [ExternalIntegrationId; 10] = [
    ExternalIntegrationId::Etherscan,
    ExternalIntegrationId::Gocardless,
    ExternalIntegrationId::EnableBanking,
    ExternalIntegrationId::Ethplorer,
    ExternalIntegrationId::Zerion,
    ExternalIntegrationId::Openrouter,
    ExternalIntegrationId::Openai,
    ExternalIntegrationId::OpenaiCompatible,
    ExternalIntegrationId::LocalModels,
    ExternalIntegrationId::Chatgpt,
];

/// `FERROFOLIO_CONTAINER`, which declares whether the server runs in a container.
const CONTAINER_ENV: &str = "FERROFOLIO_CONTAINER";
/// `FERROFOLIO_CLAUDE_CLI_PATH`, the Claude Code CLI inside a container.
const CLAUDE_CLI_PATH_ENV: &str = "FERROFOLIO_CLAUDE_CLI_PATH";

/// `running_in_container()` of `server_details_adapter.py`: as declared by
/// `FERROFOLIO_CONTAINER`, else whether Docker's marker file exists or the init
/// process runs in a container's cgroup.
pub fn running_in_container() -> bool {
    if let Some(declared) = std::env::var_os(CONTAINER_ENV).filter(|value| !value.is_empty()) {
        let declared = declared.to_string_lossy();
        return !matches!(
            strip(&declared).to_lowercase().as_str(),
            "0" | "false" | "no" | "off"
        );
    }
    if Path::new("/.dockerenv").exists() {
        return true;
    }
    std::fs::read_to_string("/proc/1/cgroup").is_ok_and(|cgroup| {
        ["docker", "containerd", "kubepods"]
            .iter()
            .any(|marker| cgroup.contains(marker))
    })
}

/// The integrations `server.py` sets up a client for: the Claude agent only
/// outside a container, or inside one with `FERROFOLIO_CLAUDE_CLI_PATH`.
pub fn connectable(in_container: bool, claude_cli_path: bool) -> Vec<ExternalIntegrationId> {
    let mut integrations = ALWAYS_CONNECTABLE.to_vec();
    if !in_container || claude_cli_path {
        integrations.push(ExternalIntegrationId::ClaudeAgent);
    }
    integrations
}

/// [`connectable`] for the server's environment, which Python reads the same way
/// when it starts.
pub fn connectable_from_environment() -> Vec<ExternalIntegrationId> {
    let claude_cli_path =
        std::env::var_os(CLAUDE_CLI_PATH_ENV).is_some_and(|value| !value.is_empty());
    connectable(running_in_container(), claude_cli_path)
}

/// `GET /api/v1/integrations`: the integrations with their state.
pub async fn get_integrations(State(state): State<AppState>, request: Request) -> Response {
    database::serve(&state, request, prepare).await
}

fn prepare(
    state: &AppState,
    _parts: &Parts,
) -> Result<impl FnOnce(&Database) -> Reply + Send + use<>, ApiError> {
    let connectable = state.connectable_integrations.clone();
    Ok(move |database: &Database| {
        let repository = ExternalIntegrationRepository::new(database);
        match GetExternalIntegrations::new(&repository, &connectable).execute() {
            Ok(result) => Reply::Answer(respond(&integrations_json(&result))),
            Err(ReadError::Unreadable(reason)) => Reply::PassOn(reason),
            Err(ReadError::Failed(error)) => {
                tracing::error!(%error, "reading the integrations failed");
                Reply::Answer(ApiError::Unexpected(error.0).into_response())
            }
        }
    })
}

/// `jsonify(AvailableExternalIntegrations(...))`.
fn integrations_json(result: &AvailableExternalIntegrations) -> Value {
    let integrations: Vec<Value> = result
        .integrations
        .iter()
        .map(|integration| {
            json!({
                "id": integration.id.as_str(),
                "name": integration.name,
                "type": integration.r#type.as_str(),
                "status": integration.status.as_str(),
                "available": integration.available,
                "payload_schema": integration.payload_schema.as_ref().map(|schema| {
                    schema
                        .iter()
                        .map(|(field, label)| (field.clone(), Value::String(label.clone())))
                        .collect::<Map<_, _>>()
                }),
                "optional_fields": integration.optional_fields,
                "family": integration.family.as_ref().map(|family| json!({
                    "id": family.id,
                    "name": family.name,
                })),
            })
        })
        .collect();
    json!({ "integrations": integrations })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_claude_agent_needs_a_cli_inside_a_container() {
        assert!(connectable(false, false).contains(&ExternalIntegrationId::ClaudeAgent));
        assert!(!connectable(true, false).contains(&ExternalIntegrationId::ClaudeAgent));
        assert!(connectable(true, true).contains(&ExternalIntegrationId::ClaudeAgent));
        assert!(!connectable(false, false).contains(&ExternalIntegrationId::Coingecko));
    }
}
