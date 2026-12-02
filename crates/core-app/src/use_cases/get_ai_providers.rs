// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/application/use_cases/get_ai_providers.py`.

use core_domain::ai::{AIClientFeature, AIModelPreset, AIProviderDetails, AITask};
use core_domain::external_integration::ExternalIntegrationId;

use crate::ports::{ExternalIntegrationPort, ReadError};

/// An AI client the server sets up: its provider and the features it declares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AIClient {
    pub id: ExternalIntegrationId,
    pub features: &'static [AIClientFeature],
}

/// `GetAIProviders`: the AI providers the server has a client for.
#[derive(Debug, Clone, Copy)]
pub struct GetAIProviders<'a> {
    integrations: &'a dyn ExternalIntegrationPort,
    clients: &'a [AIClient],
    presets: fn(ExternalIntegrationId) -> Vec<AIModelPreset>,
}

impl<'a> GetAIProviders<'a> {
    pub fn new(
        integrations: &'a dyn ExternalIntegrationPort,
        clients: &'a [AIClient],
        presets: fn(ExternalIntegrationId) -> Vec<AIModelPreset>,
    ) -> Self {
        GetAIProviders {
            integrations,
            clients,
            presets,
        }
    }

    /// The providers in the order of the clients, each with the recommended
    /// models for the task, or all of them without one.
    pub fn execute(&self, task: Option<AITask>) -> Result<Vec<AIProviderDetails>, ReadError> {
        let mut details = Vec::with_capacity(self.clients.len());
        for client in self.clients {
            let connected = self.integrations.has_payload(client.id)?;
            let recommended_models = (self.presets)(client.id)
                .into_iter()
                .filter(|preset| task.is_none_or(|task| preset.tasks.contains(&task)))
                .map(|preset| {
                    let mut model = preset.model;
                    model.eligible = task.map(|task| preset.tasks.contains(&task));
                    model
                })
                .collect();
            let has = |feature| client.features.contains(&feature);
            details.push(AIProviderDetails {
                id: client.id,
                connected,
                recommended_models,
                custom_models: has(AIClientFeature::CustomModels),
                upstream_providers: has(AIClientFeature::UpstreamProviders),
                dynamic_models: has(AIClientFeature::ModelListing),
                attachments: has(AIClientFeature::Attachments),
            });
        }
        Ok(details)
    }
}
