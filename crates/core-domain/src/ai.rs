// SPDX-License-Identifier: AGPL-3.0-only

//! The AI providers, the types of `ferrofolio/domain/ai.py` their list needs.

use crate::external_integration::ExternalIntegrationId;
use crate::str_enum::str_enum;

str_enum! {
    /// `AIClientFeature`: what an AI client can do.
    pub enum AIClientFeature {
        Generation = "GENERATION",
        Decisions = "DECISIONS",
        UpstreamProviders = "UPSTREAM_PROVIDERS",
        ModelListing = "MODEL_LISTING",
        CustomModels = "CUSTOM_MODELS",
        ServerInfo = "SERVER_INFO",
        Attachments = "ATTACHMENTS",
        OptionalFields = "OPTIONAL_FIELDS",
    }
}

str_enum! {
    /// `AITask`: what a model is used for.
    pub enum AITask {
        Labeling = "LABELING",
        Importing = "IMPORTING",
    }
}

/// `AICatalogModel` as the presets define it: no size, pricing or modalities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AICatalogModel {
    pub id: &'static str,
    pub name: &'static str,
    pub description: Option<&'static str>,
    pub probabilistic: bool,
    pub eligible: Option<bool>,
}

/// `AIModelPreset`: a recommended model and the tasks it suits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AIModelPreset {
    pub model: AICatalogModel,
    pub tasks: &'static [AITask],
}

/// `AIProviderDetails`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AIProviderDetails {
    pub id: ExternalIntegrationId,
    pub connected: bool,
    pub recommended_models: Vec<AICatalogModel>,
    pub custom_models: bool,
    pub upstream_providers: bool,
    pub dynamic_models: bool,
    pub attachments: bool,
}
