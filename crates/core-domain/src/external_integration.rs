// SPDX-License-Identifier: AGPL-3.0-only

//! External integrations from `ferrofolio/domain/external_integration.py`, ported as
//! they are needed: the enums, the integrations with their state, and the payload
//! schemas, optional fields and AI provider families of each.

use std::fmt;

use indexmap::IndexMap;

use crate::str_enum::str_enum;

str_enum! {
    /// `ExternalIntegrationId`: a third-party service the user can connect.
    pub enum ExternalIntegrationId {
        Etherscan = "ETHERSCAN",
        Ethplorer = "ETHPLORER",
        Zerion = "ZERION",
        Gocardless = "GOCARDLESS",
        EnableBanking = "ENABLE_BANKING",
        Coingecko = "COINGECKO",
        Coinmarketcap = "COINMARKETCAP",
        Cryptocompare = "CRYPTOCOMPARE",
        Openrouter = "OPENROUTER",
        Openai = "OPENAI",
        OpenaiCompatible = "OPENAI_COMPATIBLE",
        LocalModels = "LOCAL_MODELS",
        ClaudeAgent = "CLAUDE_AGENT",
        Chatgpt = "CHATGPT",
    }
}

str_enum! {
    /// `ExternalIntegrationType`: what an integration provides.
    pub enum ExternalIntegrationType {
        CryptoProvider = "CRYPTO_PROVIDER",
        EntityProvider = "ENTITY_PROVIDER",
        CryptoMarketProvider = "CRYPTO_MARKET_PROVIDER",
        AiProvider = "AI_PROVIDER",
    }
}

str_enum! {
    /// `ExternalIntegrationStatus`: whether an integration is connected.
    pub enum ExternalIntegrationStatus {
        On = "ON",
        Off = "OFF",
        Expired = "EXPIRED",
    }
}

str_enum! {
    /// `IntegrationSetupErrorCode`, from `domain/exception/exceptions.py`: why
    /// connecting an integration failed.
    pub enum IntegrationSetupErrorCode {
        Unknown = "UNKNOWN",
        InvalidCredentials = "INVALID_CREDENTIALS",
        InvalidPrivateKey = "INVALID_PRIVATE_KEY",
        InvalidUrl = "INVALID_URL",
        Unreachable = "UNREACHABLE",
        NotAModelRouter = "NOT_A_MODEL_ROUTER",
        MissingServerUrl = "MISSING_SERVER_URL",
        AuthorizationDenied = "AUTHORIZATION_DENIED",
        AuthorizationExpired = "AUTHORIZATION_EXPIRED",
        AuthorizationRetryRequired = "AUTHORIZATION_RETRY_REQUIRED",
        NotEntitled = "NOT_ENTITLED",
        RuntimeFailed = "RUNTIME_FAILED",
        RuntimeNotFound = "RUNTIME_NOT_FOUND",
        RuntimeOutdated = "RUNTIME_OUTDATED",
        RuntimeNotAuthenticated = "RUNTIME_NOT_AUTHENTICATED",
    }
}

impl IntegrationSetupErrorCode {
    /// The status `handle_integration_setup_error` answers with.
    pub const fn status(self) -> u16 {
        match self {
            IntegrationSetupErrorCode::InvalidCredentials
            | IntegrationSetupErrorCode::InvalidPrivateKey => 401,
            IntegrationSetupErrorCode::InvalidUrl
            | IntegrationSetupErrorCode::NotAModelRouter
            | IntegrationSetupErrorCode::MissingServerUrl
            | IntegrationSetupErrorCode::AuthorizationDenied
            | IntegrationSetupErrorCode::AuthorizationExpired
            | IntegrationSetupErrorCode::AuthorizationRetryRequired
            | IntegrationSetupErrorCode::NotEntitled
            | IntegrationSetupErrorCode::RuntimeNotFound
            | IntegrationSetupErrorCode::RuntimeOutdated
            | IntegrationSetupErrorCode::RuntimeNotAuthenticated => 400,
            IntegrationSetupErrorCode::Unreachable => 502,
            IntegrationSetupErrorCode::Unknown | IntegrationSetupErrorCode::RuntimeFailed => 500,
        }
    }
}

str_enum! {
    /// `AIProviderFamily`: the vendor family of an AI integration.
    pub enum AIProviderFamily {
        Openai = "OPENAI",
        Anthropic = "ANTHROPIC",
        Openrouter = "OPENROUTER",
        LocalModels = "LOCAL_MODELS",
        Custom = "CUSTOM",
    }
}

impl AIProviderFamily {
    /// `AI_PROVIDER_FAMILY_NAMES[family]`.
    pub const fn display_name(self) -> &'static str {
        match self {
            AIProviderFamily::Openai => "OpenAI",
            AIProviderFamily::Anthropic => "Anthropic",
            AIProviderFamily::Openrouter => "OpenRouter",
            AIProviderFamily::LocalModels => "Local Models",
            AIProviderFamily::Custom => "Custom AI",
        }
    }
}

impl ExternalIntegrationId {
    /// `AI_PROVIDER_FAMILIES.get(id)`: the family of an AI integration.
    pub const fn ai_provider_family(self) -> Option<AIProviderFamily> {
        match self {
            ExternalIntegrationId::Openai | ExternalIntegrationId::Chatgpt => {
                Some(AIProviderFamily::Openai)
            }
            ExternalIntegrationId::ClaudeAgent => Some(AIProviderFamily::Anthropic),
            ExternalIntegrationId::Openrouter => Some(AIProviderFamily::Openrouter),
            ExternalIntegrationId::LocalModels => Some(AIProviderFamily::LocalModels),
            ExternalIntegrationId::OpenaiCompatible => Some(AIProviderFamily::Custom),
            _ => None,
        }
    }

    /// `EXTERNAL_INTEGRATION_PAYLOAD_SCHEMAS.get(id)`: the fields of the payload
    /// with their labels, in Python's order. The crypto market providers have no
    /// entry, where Python raises `KeyError`.
    pub const fn payload_schema(self) -> Option<&'static [(&'static str, &'static str)]> {
        match self {
            ExternalIntegrationId::Etherscan
            | ExternalIntegrationId::Ethplorer
            | ExternalIntegrationId::Zerion
            | ExternalIntegrationId::Openrouter
            | ExternalIntegrationId::Openai => Some(&[("api_key", "API Key")]),
            ExternalIntegrationId::Gocardless => {
                Some(&[("secret_id", "Secret ID"), ("secret_key", "Secret Key")])
            }
            ExternalIntegrationId::EnableBanking => Some(&[
                ("application_id", "Application ID"),
                ("private_key", "Private Key (PEM)"),
            ]),
            ExternalIntegrationId::OpenaiCompatible => {
                Some(&[("base_url", "Base URL"), ("api_key", "API Key")])
            }
            ExternalIntegrationId::LocalModels => {
                Some(&[("server_url", "Server URL"), ("api_key", "API Key")])
            }
            ExternalIntegrationId::ClaudeAgent => Some(&[("cli_path", "Claude Code path")]),
            ExternalIntegrationId::Chatgpt => Some(&[]),
            ExternalIntegrationId::Coingecko
            | ExternalIntegrationId::Coinmarketcap
            | ExternalIntegrationId::Cryptocompare => None,
        }
    }

    /// `sorted(EXTERNAL_INTEGRATION_OPTIONAL_FIELDS[id])`: the fields of the payload
    /// that may be left out, sorted; `None` for an integration without any.
    pub const fn optional_fields(self) -> Option<&'static [&'static str]> {
        match self {
            ExternalIntegrationId::OpenaiCompatible => Some(&["api_key"]),
            ExternalIntegrationId::LocalModels => Some(&["api_key", "server_url"]),
            ExternalIntegrationId::ClaudeAgent => Some(&["cli_path"]),
            _ => None,
        }
    }
}

/// `ExternalIntegrationFamily`: the family of an AI integration as the API shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalIntegrationFamily {
    pub id: String,
    pub name: String,
}

/// `ExternalIntegration`: an integration with its state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalIntegration {
    pub id: ExternalIntegrationId,
    pub name: String,
    pub r#type: ExternalIntegrationType,
    pub status: ExternalIntegrationStatus,
    /// `True` by default.
    pub available: bool,
    /// A `dict[str, str]`, in the order it was given.
    pub payload_schema: Option<Vec<(String, String)>>,
    pub optional_fields: Option<Vec<String>>,
    pub family: Option<ExternalIntegrationFamily>,
}

impl ExternalIntegration {
    /// `ExternalIntegration(id, name, type, status)`: available, without a schema.
    pub fn new(
        id: ExternalIntegrationId,
        name: impl Into<String>,
        r#type: ExternalIntegrationType,
        status: ExternalIntegrationStatus,
    ) -> Self {
        ExternalIntegration {
            id,
            name: name.into(),
            r#type,
            status,
            available: true,
            payload_schema: None,
            optional_fields: None,
            family: None,
        }
    }
}

/// `AvailableExternalIntegrations`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvailableExternalIntegrations {
    pub integrations: Vec<ExternalIntegration>,
}

/// `ExternalIntegrationPayload`: what connects an integration, such as an API key.
///
/// Python's type is a plain `dict[str, str]`. The values are credentials, so the
/// `Debug` output of this map shows its keys only, and a payload cannot reach a log
/// through the `Debug` output of a type that holds it.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct ExternalIntegrationPayload(pub IndexMap<String, String>);

impl fmt::Debug for ExternalIntegrationPayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map()
            .entries(self.0.keys().map(|key| (key, "<redacted>")))
            .finish()
    }
}

/// `EnabledExternalIntegrations`: the payload of every connected integration.
pub type EnabledExternalIntegrations = IndexMap<ExternalIntegrationId, ExternalIntegrationPayload>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_output_hides_credentials() {
        let payload = ExternalIntegrationPayload(IndexMap::from([(
            "api_key".to_owned(),
            "secret-value".to_owned(),
        )]));
        let integrations =
            EnabledExternalIntegrations::from([(ExternalIntegrationId::Etherscan, payload)]);
        let printed = format!("{integrations:?}");
        assert!(printed.contains("api_key"));
        assert!(!printed.contains("secret-value"));
    }
}
