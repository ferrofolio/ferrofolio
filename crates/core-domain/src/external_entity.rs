// SPDX-License-Identifier: AGPL-3.0-only

//! Entities connected through a provider such as GoCardless, from
//! `ferrofolio/domain/external_entity.py`, ported as far as the list of entities
//! needs it.

use std::fmt;

use uuid::Uuid;

use crate::datetime::DateTime;
use crate::entity::{Feature, TransactionKind};
use crate::external_integration::ExternalIntegrationId;
use crate::str_enum::str_enum;

str_enum! {
    /// `ExternalEntityStatus`: whether the provider's link to the entity holds.
    pub enum ExternalEntityStatus {
        Unlinked = "UNLINKED",
        Linked = "LINKED",
        Orphan = "ORPHAN",
    }
}

str_enum! {
    /// `PsuType`: whether the account belongs to a person or a business.
    pub enum PsuType {
        Personal = "personal",
        Business = "business",
    }
}

str_enum! {
    /// `ExternalEntitySetupResponseCode`.
    pub enum ExternalEntitySetupResponseCode {
        AlreadyLinked = "ALREADY_LINKED",
        ContinueWithLink = "CONTINUE_WITH_LINK",
    }
}

/// `ExternalEntity`: an entity's link through a provider.
///
/// The payload is what the provider returned when the link was made, a `dict`
/// without types in Python, held as its JSON text. Its `Debug` output leaves it out.
#[derive(Clone, PartialEq)]
pub struct ExternalEntity {
    pub id: Uuid,
    pub entity_id: Uuid,
    pub status: ExternalEntityStatus,
    pub provider: ExternalIntegrationId,
    pub date: Option<DateTime>,
    pub provider_instance_id: Option<String>,
    pub payload: Option<String>,
}

impl fmt::Debug for ExternalEntity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExternalEntity")
            .field("id", &self.id)
            .field("entity_id", &self.entity_id)
            .field("status", &self.status)
            .field("provider", &self.provider)
            .field("date", &self.date)
            .field("provider_instance_id", &self.provider_instance_id)
            .field("payload", &self.payload.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// `ProviderExternalEntityDetails`: an institution a provider can connect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderExternalEntityDetails {
    pub id: String,
    pub name: String,
    pub bic: String,
    pub r#type: crate::entity::EntityType,
    pub icon: Option<String>,
    pub psu_types: Option<Vec<String>>,
}

/// `ExternalEntityConnectionResult`. The payload is what the provider answered,
/// as JSON text in the order Python's dict keeps it (`json.dumps`), and is never
/// logged.
#[derive(Clone, PartialEq, Eq)]
pub struct ExternalEntityConnectionResult {
    pub code: ExternalEntitySetupResponseCode,
    pub link: Option<String>,
    pub provider_instance_id: Option<String>,
    pub payload: Option<String>,
    pub id: Option<Uuid>,
}

impl ExternalEntityConnectionResult {
    /// `ExternalEntityConnectionResult(code)`.
    pub fn code(code: ExternalEntitySetupResponseCode) -> Self {
        ExternalEntityConnectionResult {
            code,
            link: None,
            provider_instance_id: None,
            payload: None,
            id: None,
        }
    }
}

impl fmt::Debug for ExternalEntityConnectionResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExternalEntityConnectionResult")
            .field("code", &self.code)
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

/// `ExternalEntityLinkCompletion`; the payload as JSON text, never logged.
#[derive(Clone, PartialEq, Eq)]
pub struct ExternalEntityLinkCompletion {
    pub linked: bool,
    pub provider_instance_id: Option<String>,
    pub payload: Option<String>,
}

impl fmt::Debug for ExternalEntityLinkCompletion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExternalEntityLinkCompletion")
            .field("linked", &self.linked)
            .finish_non_exhaustive()
    }
}

str_enum! {
    /// `FetchResultCode`, the codes an external fetch answers with.
    pub enum FetchResultCode {
        Completed = "COMPLETED",
        PartiallyCompleted = "PARTIALLY_COMPLETED",
        Cooldown = "COOLDOWN",
        FeatureNotSupported = "FEATURE_NOT_SUPPORTED",
        LinkExpired = "LINK_EXPIRED",
        RemoteFailed = "REMOTE_FAILED",
        CodeRequested = "CODE_REQUESTED",
        ManualLogin = "MANUAL_LOGIN",
        NotLogged = "NOT_LOGGED",
        InvalidCode = "INVALID_CODE",
        InvalidCredentials = "INVALID_CREDENTIALS",
        NoCredentialsAvailable = "NO_CREDENTIALS_AVAILABLE",
        NotConnected = "NOT_CONNECTED",
        LoginRequired = "LOGIN_REQUIRED",
        CurrentlyUnavailable = "CURRENTLY_UNAVAILABLE",
        UnexpectedLoginError = "UNEXPECTED_LOGIN_ERROR",
    }
}

/// `EXTERNAL_ENTITY_FEATURES`: what can be fetched through a provider.
pub const EXTERNAL_ENTITY_FEATURES: [Feature; 2] = [Feature::Position, Feature::Transactions];

/// `EXTERNAL_ENTITY_TRANSACTION_KINDS`.
pub const EXTERNAL_ENTITY_TRANSACTION_KINDS: [TransactionKind; 1] = [TransactionKind::Account];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_output_hides_the_payload() {
        let entity = ExternalEntity {
            id: Uuid::nil(),
            entity_id: Uuid::nil(),
            status: ExternalEntityStatus::Linked,
            provider: ExternalIntegrationId::Gocardless,
            date: None,
            provider_instance_id: None,
            payload: Some("{\"requisition\": \"secret-value\"}".to_owned()),
        };
        assert!(!format!("{entity:?}").contains("secret-value"));
    }
}
