// SPDX-License-Identifier: AGPL-3.0-only

//! `GET /api/v1/ai/providers`, ported from
//! `ferrofolio/infrastructure/controller/routes/get_ai_providers.py`.
//!
//! The AI clients `server.py` sets up, in its order, with the features each
//! client declares and the recommended models of `ai_model_presets.py`; only
//! whether a provider is connected comes from the database. The Claude agent is
//! set up as for the integrations (`AppState::connectable_integrations`). The
//! answer reaches no network: the providers' own servers are asked only by the
//! routes of models and server details, which stay with Python.

use axum::extract::{Request, State};
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use core_app::ports::ReadError;
use core_app::use_cases::get_ai_providers::{AIClient, GetAIProviders};
use core_domain::ai::{AICatalogModel, AIClientFeature, AIModelPreset, AIProviderDetails, AITask};
use core_domain::external_integration::ExternalIntegrationId;
use infra_db::Database;
use infra_db::external_integrations::ExternalIntegrationRepository;
use serde_json::{Value, json};

use crate::app::AppState;
use crate::error::ApiError;
use crate::pycompat;
use crate::routes::database::{self, Reply};
use crate::routes::pyjson::respond;

pub const PATH: &str = "/api/v1/ai/providers";

use AIClientFeature::{
    Attachments, CustomModels, Decisions, Generation, ModelListing, OptionalFields, ServerInfo,
    UpstreamProviders,
};

/// The AI clients of `server.py`, in its order, with the features each declares;
/// the Claude agent last, where the server sets it up.
const CLIENTS: [AIClient; 6] = [
    AIClient {
        id: ExternalIntegrationId::Openrouter,
        features: &[
            Generation,
            Decisions,
            UpstreamProviders,
            CustomModels,
            Attachments,
        ],
    },
    AIClient {
        id: ExternalIntegrationId::Openai,
        features: &[Generation, Decisions, CustomModels, Attachments],
    },
    AIClient {
        id: ExternalIntegrationId::OpenaiCompatible,
        features: &[
            Generation,
            Decisions,
            ModelListing,
            CustomModels,
            ServerInfo,
            Attachments,
        ],
    },
    AIClient {
        id: ExternalIntegrationId::LocalModels,
        features: &[
            Generation,
            Decisions,
            ModelListing,
            Attachments,
            OptionalFields,
        ],
    },
    AIClient {
        id: ExternalIntegrationId::Chatgpt,
        features: &[Generation, ModelListing, Attachments],
    },
    AIClient {
        id: ExternalIntegrationId::ClaudeAgent,
        features: &[Generation, ModelListing, Attachments],
    },
];

/// `AI_MODEL_PRESETS[provider]`, none for a provider it does not name.
fn presets(provider: ExternalIntegrationId) -> Vec<AIModelPreset> {
    let model = |id, name, description| AICatalogModel {
        id,
        name,
        description: Some(description),
        probabilistic: true,
        eligible: None,
    };
    match provider {
        ExternalIntegrationId::Openrouter => vec![AIModelPreset {
            model: model(
                "~typesafe/jev-latest",
                "Jev (latest)",
                "TypeSafe decision model, returns calibrated probabilities",
            ),
            tasks: &[AITask::Labeling],
        }],
        ExternalIntegrationId::Openai => vec![AIModelPreset {
            model: model(
                "gpt-6-luna",
                "GPT-6 Luna",
                "Fast and low cost OpenAI decision model, returns calibrated probabilities",
            ),
            tasks: &[AITask::Labeling],
        }],
        _ => Vec::new(),
    }
}

/// `GET /api/v1/ai/providers`: the AI providers, optionally for a task.
pub async fn get_ai_providers(State(state): State<AppState>, request: Request) -> Response {
    database::serve(&state, request, prepare).await
}

/// `AITask(task) if task else None`, answered with `400` for an unknown task.
fn task(query: &str) -> Result<Option<AITask>, ApiError> {
    match pycompat::query_values(query, "task").into_iter().next() {
        None => Ok(None),
        Some(raw) if raw.is_empty() => Ok(None),
        Some(raw) => AITask::from_value(&raw)
            .map(Some)
            .ok_or_else(|| ApiError::InvalidRequest("Invalid task".to_owned())),
    }
}

fn prepare(
    state: &AppState,
    parts: &Parts,
) -> Result<impl FnOnce(&Database) -> Reply + Send + use<>, ApiError> {
    let task = task(parts.uri.query().unwrap_or_default())?;
    let clients: Vec<AIClient> = CLIENTS
        .into_iter()
        .filter(|client| {
            client.id != ExternalIntegrationId::ClaudeAgent
                || state
                    .connectable_integrations
                    .contains(&ExternalIntegrationId::ClaudeAgent)
        })
        .collect();
    Ok(move |database: &Database| {
        let repository = ExternalIntegrationRepository::new(database);
        match GetAIProviders::new(&repository, &clients, presets).execute(task) {
            Ok(providers) => Reply::Answer(respond(&json!({
                "providers": providers.iter().map(provider_json).collect::<Vec<_>>(),
            }))),
            Err(ReadError::Unreadable(reason)) => Reply::PassOn(reason),
            Err(ReadError::Failed(error)) => {
                tracing::error!(%error, "reading the AI providers failed");
                Reply::Answer(ApiError::Unexpected(error.0).into_response())
            }
        }
    })
}

/// `asdict(AICatalogModel)` of a preset model.
fn model_json(model: &AICatalogModel) -> Value {
    json!({
        "id": model.id,
        "name": model.name,
        "description": model.description,
        "probabilistic": model.probabilistic,
        "size": null,
        "loaded": false,
        "load_failed": false,
        "pricing": null,
        "input_modalities": null,
        "eligible": model.eligible,
    })
}

fn provider_json(provider: &AIProviderDetails) -> Value {
    json!({
        "id": provider.id.as_str(),
        "connected": provider.connected,
        "recommended_models": provider.recommended_models.iter().map(model_json).collect::<Vec<_>>(),
        "custom_models": provider.custom_models,
        "upstream_providers": provider.upstream_providers,
        "dynamic_models": provider.dynamic_models,
        "attachments": provider.attachments,
    })
}
