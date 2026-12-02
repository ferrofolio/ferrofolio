// SPDX-License-Identifier: AGPL-3.0-only

//! The entities Ferrofolio connects to itself, from `ferrofolio/domain/native_entity.py`.
//!
//! Python's dataclasses extend `Entity`. Their instances are defined in code
//! (`native_entities.rs`), so the Rust structs hold `'static` data and can be
//! constants; [`entity`](NativeFinancialEntity::entity) gives the `Entity` part.

use uuid::Uuid;

use crate::datetime::DateTime;
use crate::entity::{Entity, EntityOrigin, EntityType, Feature, TransactionKind};
use crate::external_integration::ExternalIntegrationId;
use crate::global_position::ProductType;
use crate::str_enum::str_enum;

str_enum! {
    /// `PinChannel`: where the user receives a one-time PIN.
    pub enum PinChannel {
        Sms = "SMS",
    }
}

/// `PinDetails`: the one-time PIN a login asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinDetails {
    pub positions: i64,
    pub channel: Option<PinChannel>,
    pub pattern: Option<&'static str>,
}

str_enum! {
    /// `CredentialType`: what a credential of a login is. `INTERNAL_TEMP` values,
    /// such as cookies of an external login, are never stored.
    pub enum CredentialType {
        Pin = "PIN",
        Phone = "PHONE",
        ApiToken = "API_TOKEN",
        InternalTemp = "INTERNAL_TEMP",
    }
}

str_enum! {
    /// `EntitySetupLoginType`: whether the user or Ferrofolio completes a login.
    pub enum EntitySetupLoginType {
        Manual = "MANUAL",
        Automated = "AUTOMATED",
    }
}

str_enum! {
    /// `EntitySessionCategory`: how long a session of the entity lasts.
    pub enum EntitySessionCategory {
        /// No session that needs the user to renew it, or one of minutes.
        None = "NONE",
        /// A session of a few hours.
        Short = "SHORT",
        /// A session of some days.
        Medium = "MEDIUM",
        /// No session, a renewable one or one of weeks.
        Undefined = "UNDEFINED",
    }
}

/// `NativeFinancialEntity`: a bank or broker Ferrofolio logs in to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeFinancialEntity {
    pub id: Uuid,
    pub name: &'static str,
    pub natural_id: Option<&'static str>,
    pub r#type: EntityType,
    pub origin: EntityOrigin,
    pub icon_url: Option<&'static str>,
    pub setup_login_type: EntitySetupLoginType,
    pub session_category: EntitySessionCategory,
    /// A `dict[str, CredentialType]`, in the order Python defines it.
    pub credentials_template: &'static [(&'static str, CredentialType)],
    pub features: &'static [Feature],
    pub products: &'static [ProductType],
    pub pin: Option<PinDetails>,
    /// `[INVESTMENT]` unless given.
    pub transaction_kinds: &'static [TransactionKind],
}

/// The default `transaction_kinds` of a native financial entity.
pub const DEFAULT_TRANSACTION_KINDS: &[TransactionKind] = &[TransactionKind::Investment];

/// `NativeCryptoWalletEntity`: a blockchain whose addresses Ferrofolio reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeCryptoWalletEntity {
    pub id: Uuid,
    pub name: &'static str,
    pub natural_id: Option<&'static str>,
    pub r#type: EntityType,
    pub origin: EntityOrigin,
    pub icon_url: Option<&'static str>,
    pub features: &'static [Feature],
    pub required_external_integrations: &'static [ExternalIntegrationId],
    pub allows_hd_wallet: bool,
}

/// `NativeCryptoExchangeEntity`: an exchange, a native financial entity without
/// fields of its own.
pub type NativeCryptoExchangeEntity = NativeFinancialEntity;

/// An `Entity` defined in code, such as the source of the commodities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StaticEntity {
    pub id: Uuid,
    pub name: &'static str,
    pub natural_id: Option<&'static str>,
    pub r#type: EntityType,
    pub origin: EntityOrigin,
    pub icon_url: Option<&'static str>,
}

/// One of `NATIVE_ENTITIES`, by its Python class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeEntity {
    Financial(NativeFinancialEntity),
    CryptoExchange(NativeCryptoExchangeEntity),
    CryptoWallet(NativeCryptoWalletEntity),
    Entity(StaticEntity),
}

fn entity(
    id: Uuid,
    name: &str,
    natural_id: Option<&str>,
    r#type: EntityType,
    origin: EntityOrigin,
    icon_url: Option<&str>,
) -> Entity {
    Entity {
        id: Some(id),
        name: name.to_owned(),
        natural_id: natural_id.map(str::to_owned),
        r#type,
        origin,
        icon_url: icon_url.map(str::to_owned),
    }
}

impl NativeFinancialEntity {
    /// The `Entity` part.
    pub fn entity(&self) -> Entity {
        entity(
            self.id,
            self.name,
            self.natural_id,
            self.r#type,
            self.origin,
            self.icon_url,
        )
    }
}

impl NativeCryptoWalletEntity {
    /// The `Entity` part.
    pub fn entity(&self) -> Entity {
        entity(
            self.id,
            self.name,
            self.natural_id,
            self.r#type,
            self.origin,
            self.icon_url,
        )
    }
}

impl StaticEntity {
    /// As an `Entity`.
    pub fn entity(&self) -> Entity {
        entity(
            self.id,
            self.name,
            self.natural_id,
            self.r#type,
            self.origin,
            self.icon_url,
        )
    }
}

impl NativeEntity {
    pub const fn id(&self) -> Uuid {
        match self {
            NativeEntity::Financial(native) | NativeEntity::CryptoExchange(native) => native.id,
            NativeEntity::CryptoWallet(native) => native.id,
            NativeEntity::Entity(native) => native.id,
        }
    }

    pub const fn r#type(&self) -> EntityType {
        match self {
            NativeEntity::Financial(native) | NativeEntity::CryptoExchange(native) => native.r#type,
            NativeEntity::CryptoWallet(native) => native.r#type,
            NativeEntity::Entity(native) => native.r#type,
        }
    }

    /// The `Entity` part.
    pub fn entity(&self) -> Entity {
        match self {
            NativeEntity::Financial(native) | NativeEntity::CryptoExchange(native) => {
                native.entity()
            }
            NativeEntity::CryptoWallet(native) => native.entity(),
            NativeEntity::Entity(native) => native.entity(),
        }
    }
}

/// `FinancialEntityCredentialsEntry`: a stored login, without the credentials.
#[derive(Debug, Clone, PartialEq)]
pub struct FinancialEntityCredentialsEntry {
    pub entity_id: Uuid,
    pub entity_account_id: Option<Uuid>,
    pub created_at: Option<DateTime>,
    pub last_used_at: Option<DateTime>,
    pub expiration: Option<DateTime>,
}
