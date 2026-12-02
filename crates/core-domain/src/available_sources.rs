// SPDX-License-Identifier: AGPL-3.0-only

//! The entities the user can connect, from `ferrofolio/domain/available_sources.py`.

use indexmap::IndexMap;
use uuid::Uuid;

use crate::crypto::CryptoWallet;
use crate::datetime::DateTime;
use crate::entity::{EntityOrigin, EntityType, Feature, TransactionKind};
use crate::external_integration::ExternalIntegrationId;
use crate::global_position::ProductType;
use crate::native_entity::{
    CredentialType, EntitySessionCategory, EntitySetupLoginType, PinDetails,
};
use crate::str_enum::str_enum;

str_enum! {
    /// `FinancialEntityStatus`: whether Ferrofolio can fetch from an entity.
    pub enum FinancialEntityStatus {
        Connected = "CONNECTED",
        Disconnected = "DISCONNECTED",
        RequiresLogin = "REQUIRES_LOGIN",
    }
}

/// `EntityAccountInfo`: one login of the user at an entity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityAccountInfo {
    pub id: Uuid,
    pub name: Option<String>,
    pub status: FinancialEntityStatus,
}

/// `AvailableSource`: an entity with what the user has connected of it. Python's
/// class extends `Entity`; its fields come first here.
#[derive(Debug, Clone, PartialEq)]
pub struct AvailableSource {
    pub id: Option<Uuid>,
    pub name: String,
    pub natural_id: Option<String>,
    pub r#type: EntityType,
    pub origin: EntityOrigin,
    pub icon_url: Option<String>,
    pub features: Vec<Feature>,
    pub last_fetch: IndexMap<Feature, DateTime>,
    pub transaction_kinds: Option<Vec<TransactionKind>>,
    pub setup_login_type: Option<EntitySetupLoginType>,
    pub session_category: Option<EntitySessionCategory>,
    /// A `dict[str, CredentialType]`, in the order it was given.
    pub credentials_template: Option<Vec<(String, CredentialType)>>,
    pub pin: Option<PinDetails>,
    pub status: Option<FinancialEntityStatus>,
    pub connected: Option<Vec<CryptoWallet>>,
    /// Empty by default.
    pub required_external_integrations: Vec<ExternalIntegrationId>,
    pub external_entity_id: Option<Uuid>,
    pub provider: Option<ExternalIntegrationId>,
    /// Empty by default.
    pub virtual_features: IndexMap<Feature, DateTime>,
    pub natively_supported_products: Option<Vec<ProductType>>,
    /// `True` by default.
    pub fetchable: bool,
    pub allows_hd_wallet: Option<bool>,
    pub accounts: Option<Vec<EntityAccountInfo>>,
}

/// `AvailableSources`.
#[derive(Debug, Clone, PartialEq)]
pub struct AvailableSources {
    pub entities: Vec<AvailableSource>,
}
