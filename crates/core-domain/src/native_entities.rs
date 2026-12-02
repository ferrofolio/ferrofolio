// SPDX-License-Identifier: AGPL-3.0-only

//! The entities defined in code, from `ferrofolio/domain/native_entities.py`.
//!
//! The genesis migration stores the same entities in the database; the lists of
//! entities read them from there and their details from here.

use uuid::Uuid;

use crate::entity::{EntityOrigin, EntityType, Feature, TransactionKind};
use crate::external_integration::ExternalIntegrationId;
use crate::global_position::ProductType;
use crate::native_entity::{
    CredentialType, DEFAULT_TRANSACTION_KINDS, EntitySessionCategory, EntitySetupLoginType,
    NativeCryptoExchangeEntity, NativeCryptoWalletEntity, NativeEntity, NativeFinancialEntity,
    PinChannel, PinDetails, StaticEntity,
};

/// `TRADE_REPUBLIC`.
pub const TRADE_REPUBLIC: NativeFinancialEntity = NativeFinancialEntity {
    id: Uuid::from_u128(0xe000_0000_0000_0000_0000_0000_0000_0003),
    name: "Trade Republic",
    natural_id: Some("TRBKDEBB"),
    r#type: EntityType::FinancialInstitution,
    origin: EntityOrigin::Native,
    icon_url: None,
    setup_login_type: EntitySetupLoginType::Manual,
    session_category: EntitySessionCategory::Short,
    credentials_template: &[
        ("phone", CredentialType::Phone),
        ("password", CredentialType::Pin),
        ("awsWafToken", CredentialType::InternalTemp),
    ],
    features: &[
        Feature::Position,
        Feature::Transactions,
        Feature::AutoContributions,
    ],
    products: &[
        ProductType::Account,
        ProductType::StockEtf,
        ProductType::Fund,
        ProductType::Crypto,
    ],
    pin: Some(PinDetails {
        positions: 4,
        channel: Some(PinChannel::Sms),
        pattern: None,
    }),
    transaction_kinds: &[TransactionKind::Account, TransactionKind::Investment],
};

/// `_create_crypto_entity(num, name, ...)`: a blockchain with the id
/// `c0000000-0000-0000-0000-000000000<num>`.
const fn crypto_entity(
    num: u128,
    name: &'static str,
    required_external_integrations: &'static [ExternalIntegrationId],
    allows_hd_wallet: bool,
) -> NativeCryptoWalletEntity {
    NativeCryptoWalletEntity {
        // The number is written in decimal digits within the hexadecimal id.
        id: Uuid::from_u128(
            0xc000_0000_0000_0000_0000_0000_0000_0000
                + (num / 100) * 0x100
                + (num / 10 % 10) * 0x10
                + num % 10,
        ),
        name,
        natural_id: None,
        r#type: EntityType::CryptoWallet,
        origin: EntityOrigin::Native,
        icon_url: None,
        features: &[Feature::Position],
        required_external_integrations,
        allows_hd_wallet,
    }
}

/// `BITCOIN`.
pub const BITCOIN: NativeCryptoWalletEntity = crypto_entity(1, "Bitcoin", &[], true);
/// `ETHEREUM`.
pub const ETHEREUM: NativeCryptoWalletEntity = crypto_entity(2, "Ethereum", &[], false);
/// `LITECOIN`.
pub const LITECOIN: NativeCryptoWalletEntity = crypto_entity(3, "Litecoin", &[], true);
/// `TRON`.
pub const TRON: NativeCryptoWalletEntity = crypto_entity(4, "Tron", &[], false);
/// `BSC`.
pub const BSC: NativeCryptoWalletEntity = crypto_entity(5, "Binance Smart Chain", &[], false);
/// `ZERION`, which needs the Zerion integration.
pub const ZERION: NativeCryptoWalletEntity =
    crypto_entity(6, "Zerion", &[ExternalIntegrationId::Zerion], false);

/// `BINANCE`.
pub const BINANCE: NativeCryptoExchangeEntity = NativeFinancialEntity {
    id: Uuid::from_u128(0xce00_0000_0000_0000_0000_0000_0000_0001),
    name: "Binance",
    natural_id: None,
    r#type: EntityType::CryptoExchange,
    origin: EntityOrigin::Native,
    icon_url: None,
    setup_login_type: EntitySetupLoginType::Automated,
    session_category: EntitySessionCategory::Undefined,
    credentials_template: &[
        ("apiKey", CredentialType::ApiToken),
        ("secretKey", CredentialType::ApiToken),
    ],
    features: &[Feature::Position, Feature::Transactions],
    products: &[ProductType::Crypto, ProductType::Derivative],
    pin: None,
    transaction_kinds: DEFAULT_TRANSACTION_KINDS,
};

/// `COMMODITIES`: the source of the precious metals the user enters.
pub const COMMODITIES: StaticEntity = StaticEntity {
    id: Uuid::from_u128(0xcccc_dddd_0000_0000_0000_0000_0000_0000),
    name: "Commodity Source",
    natural_id: None,
    r#type: EntityType::Commodity,
    origin: EntityOrigin::Internal,
    icon_url: None,
};

/// `NATIVE_ENTITIES`, in Python's order.
pub const NATIVE_ENTITIES: [NativeEntity; 9] = [
    NativeEntity::Financial(TRADE_REPUBLIC),
    NativeEntity::CryptoWallet(BITCOIN),
    NativeEntity::CryptoWallet(ETHEREUM),
    NativeEntity::CryptoWallet(LITECOIN),
    NativeEntity::CryptoWallet(TRON),
    NativeEntity::CryptoWallet(BSC),
    NativeEntity::CryptoWallet(ZERION),
    NativeEntity::CryptoExchange(BINANCE),
    NativeEntity::Entity(COMMODITIES),
];

/// `get_native_by_id(entity_id, *entity_types)`: the native entity with the id, if
/// it has one of the types.
pub fn get_native_by_id(entity_id: Uuid, entity_types: &[EntityType]) -> Option<NativeEntity> {
    NATIVE_ENTITIES
        .iter()
        .find(|native| native.id() == entity_id && entity_types.contains(&native.r#type()))
        .copied()
}

/// The native entity with the id, of any type: `{e.id: e for e in NATIVE_ENTITIES}`.
pub fn native_by_id(entity_id: Uuid) -> Option<NativeEntity> {
    NATIVE_ENTITIES
        .iter()
        .find(|native| native.id() == entity_id)
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crypto_entities_have_python_ids() {
        assert_eq!(
            BITCOIN.id.to_string(),
            "c0000000-0000-0000-0000-000000000001"
        );
        assert_eq!(
            ZERION.id.to_string(),
            "c0000000-0000-0000-0000-000000000006"
        );
        assert_eq!(
            crypto_entity(123, "x", &[], false).id.to_string(),
            "c0000000-0000-0000-0000-000000000123"
        );
        assert_eq!(
            TRADE_REPUBLIC.id.to_string(),
            "e0000000-0000-0000-0000-000000000003"
        );
        assert_eq!(
            COMMODITIES.id.to_string(),
            "ccccdddd-0000-0000-0000-000000000000"
        );
    }

    #[test]
    fn natives_are_found_by_id_and_type() {
        assert_eq!(
            get_native_by_id(BINANCE.id, &[EntityType::CryptoExchange]),
            Some(NativeEntity::CryptoExchange(BINANCE))
        );
        assert_eq!(
            get_native_by_id(BINANCE.id, &[EntityType::FinancialInstitution]),
            None
        );
        assert_eq!(
            native_by_id(COMMODITIES.id),
            Some(NativeEntity::Entity(COMMODITIES))
        );
    }
}
