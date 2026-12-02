// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/application/use_cases/get_available_entities.py`.

use core_domain::Uuid;
use core_domain::available_sources::{
    AvailableSource, AvailableSources, EntityAccountInfo, FinancialEntityStatus,
};
use core_domain::datetime::DateTime;
use core_domain::entity::{Entity, EntityOrigin, EntityType, Feature, TransactionKind};
use core_domain::external_entity::{
    EXTERNAL_ENTITY_FEATURES, EXTERNAL_ENTITY_TRANSACTION_KINDS, ExternalEntityStatus,
};
use core_domain::external_integration::{ExternalIntegrationId, ExternalIntegrationType};
use core_domain::global_position::ProductType;
use core_domain::native_entities::native_by_id;
use core_domain::native_entity::{
    CredentialType, EntitySessionCategory, EntitySetupLoginType, NativeEntity,
    NativeFinancialEntity, PinDetails,
};
use core_domain::virtual_data::VirtualDataImport;

use crate::ports::{
    Clock, CredentialsPort, CryptoWalletPort, EntityAccountPort, EntityPort, ExternalEntityPort,
    ExternalIntegrationPort, LastFetchesPort, ReadError, VirtualImportRegistry,
};

/// `LISTED_ENTITY_TYPES`: the entities the list shows.
pub const LISTED_ENTITY_TYPES: [EntityType; 3] = [
    EntityType::FinancialInstitution,
    EntityType::CryptoExchange,
    EntityType::CryptoWallet,
];

/// `EXTERNAL_ENTITY_PRODUCTS`.
pub const EXTERNAL_ENTITY_PRODUCTS: [ProductType; 1] = [ProductType::Account];

/// `CRYPTO_WALLET_PRODUCTS`.
pub const CRYPTO_WALLET_PRODUCTS: [ProductType; 1] = [ProductType::Crypto];

/// The fetchers the server is set up with; only whether there is one counts.
#[derive(Debug, Clone, Copy)]
pub struct EntityFetchers<'a> {
    /// The native banks, brokers and exchanges with a fetcher (`entity_fetchers`).
    pub financial: &'a [Uuid],
    /// The native blockchains with a fetcher (`crypto_entity_fetchers`).
    pub crypto: &'a [Uuid],
    /// The providers with a fetcher of external entities (`external_entity_fetchers`).
    pub external: &'a [ExternalIntegrationId],
}

/// The ports the use case reads.
#[derive(Debug, Clone, Copy)]
pub struct AvailableEntitiesPorts<'a> {
    pub entities: &'a dyn EntityPort,
    pub external_entities: &'a dyn ExternalEntityPort,
    pub external_integrations: &'a dyn ExternalIntegrationPort,
    pub credentials: &'a dyn CredentialsPort,
    pub crypto_wallets: &'a dyn CryptoWalletPort,
    pub last_fetches: &'a dyn LastFetchesPort,
    pub virtual_imports: &'a dyn VirtualImportRegistry,
    pub entity_accounts: &'a dyn EntityAccountPort,
}

/// `GetAvailableEntities`: every listed entity with its connection state.
#[derive(Debug, Clone, Copy)]
pub struct GetAvailableEntities<'a> {
    ports: AvailableEntitiesPorts<'a>,
    fetchers: EntityFetchers<'a>,
    clock: &'a dyn Clock,
}

/// `asdict(native_entity or entity)`, the fields an entity contributes to its
/// `AvailableSource`. `features` is `None` where the dict has no such key.
struct EntityFields {
    entity: Entity,
    features: Option<Vec<Feature>>,
    transaction_kinds: Option<Vec<TransactionKind>>,
    setup_login_type: Option<EntitySetupLoginType>,
    session_category: Option<EntitySessionCategory>,
    credentials_template: Option<Vec<(String, CredentialType)>>,
    pin: Option<PinDetails>,
    required_external_integrations: Vec<ExternalIntegrationId>,
    allows_hd_wallet: Option<bool>,
    products: Option<Vec<ProductType>>,
    fetchable: bool,
}

impl EntityFields {
    fn of_entity(entity: Entity) -> Self {
        EntityFields {
            entity,
            features: None,
            transaction_kinds: None,
            setup_login_type: None,
            session_category: None,
            credentials_template: None,
            pin: None,
            required_external_integrations: Vec::new(),
            allows_hd_wallet: None,
            products: None,
            fetchable: true,
        }
    }

    fn of_financial(native: &NativeFinancialEntity) -> Self {
        EntityFields {
            features: Some(native.features.to_vec()),
            transaction_kinds: Some(native.transaction_kinds.to_vec()),
            setup_login_type: Some(native.setup_login_type),
            session_category: Some(native.session_category),
            credentials_template: Some(
                native
                    .credentials_template
                    .iter()
                    .map(|(name, kind)| ((*name).to_owned(), *kind))
                    .collect(),
            ),
            pin: native.pin,
            products: Some(native.products.to_vec()),
            ..EntityFields::of_entity(native.entity())
        }
    }

    fn of_native(native: &NativeEntity) -> Self {
        match native {
            NativeEntity::Financial(native) | NativeEntity::CryptoExchange(native) => {
                EntityFields::of_financial(native)
            }
            NativeEntity::CryptoWallet(native) => EntityFields {
                features: Some(native.features.to_vec()),
                required_external_integrations: native.required_external_integrations.to_vec(),
                allows_hd_wallet: Some(native.allows_hd_wallet),
                ..EntityFields::of_entity(native.entity())
            },
            NativeEntity::Entity(native) => EntityFields::of_entity(native.entity()),
        }
    }
}

/// `{feature: date ...}` of records in their order: a later record of a feature
/// replaces the date of an earlier one at its place.
fn by_feature<'r>(
    records: impl IntoIterator<Item = (Feature, &'r DateTime)>,
) -> Vec<(Feature, DateTime)> {
    let mut map: Vec<(Feature, DateTime)> = Vec::new();
    for (feature, date) in records {
        match map.iter_mut().find(|(known, _)| *known == feature) {
            Some(entry) => entry.1 = *date,
            None => map.push((feature, *date)),
        }
    }
    map
}

fn unreadable(reason: &str) -> ReadError {
    ReadError::Unreadable(reason.to_owned())
}

/// The features of virtual imports; a record without one, which Python cannot
/// write as a key of the answer, is left to Python.
fn import_features(imports: &[&VirtualDataImport]) -> Result<Vec<(Feature, DateTime)>, ReadError> {
    let mut records = Vec::new();
    for import in imports {
        let feature = import
            .feature
            .ok_or_else(|| unreadable("a virtual import without a feature"))?;
        records.push((feature, &import.date));
    }
    Ok(by_feature(records))
}

impl<'a> GetAvailableEntities<'a> {
    pub fn new(
        ports: AvailableEntitiesPorts<'a>,
        fetchers: EntityFetchers<'a>,
        clock: &'a dyn Clock,
    ) -> Self {
        GetAvailableEntities {
            ports,
            fetchers,
            clock,
        }
    }

    pub fn execute(&self) -> Result<AvailableSources, ReadError> {
        let ports = &self.ports;
        let logged = ports.credentials.get_available_entities()?;
        let account_ids: Vec<Uuid> = logged
            .iter()
            .filter_map(|entry| entry.entity_account_id)
            .collect();
        let accounts = if account_ids.is_empty() {
            Vec::new()
        } else {
            ports.entity_accounts.get_by_ids(&account_ids)?
        };
        let all_entities = ports.entities.get_all()?;
        let last_imports = ports.virtual_imports.get_last_import_records()?;
        let enabled_providers = ports
            .external_integrations
            .get_connected_by_type(ExternalIntegrationType::EntityProvider)?;

        let mut entities = Vec::new();
        for entity in all_entities {
            if !LISTED_ENTITY_TYPES.contains(&entity.r#type) {
                continue;
            }
            let entity_id = entity
                .id
                .ok_or_else(|| unreadable("an entity without an id"))?;
            let native = native_by_id(entity_id);
            let imports: Vec<&VirtualDataImport> = last_imports
                .iter()
                .filter(|import| import.entity_id == Some(entity_id))
                .collect();
            let virtual_features = import_features(&imports)?;

            let mut fields = match &native {
                Some(native) => EntityFields::of_native(native),
                None => EntityFields::of_entity(entity.clone()),
            };
            let mut status = None;
            let mut wallets = None;
            let mut external_entity_id = None;
            let mut provider = None;
            let products;
            let mut accounts_info = None;

            if entity.origin == EntityOrigin::ExternallyProvided {
                products = Some(EXTERNAL_ENTITY_PRODUCTS.to_vec());
                fields.transaction_kinds = Some(EXTERNAL_ENTITY_TRANSACTION_KINDS.to_vec());
                match ports.external_entities.get_by_entity_id(entity_id)? {
                    None => {
                        status = Some(FinancialEntityStatus::Disconnected);
                        fields.features = Some(Vec::new());
                        fields.fetchable = !self.fetchers.external.is_empty();
                    }
                    Some(external) => {
                        status = Some(if external.status == ExternalEntityStatus::Linked {
                            FinancialEntityStatus::Connected
                        } else {
                            FinancialEntityStatus::RequiresLogin
                        });
                        external_entity_id = Some(external.id);
                        provider = Some(external.provider);
                        fields.features = Some(EXTERNAL_ENTITY_FEATURES.to_vec());
                        fields.fetchable = enabled_providers.contains(&external.provider)
                            && self.fetchers.external.contains(&external.provider);
                    }
                }
            } else if matches!(
                entity.r#type,
                EntityType::FinancialInstitution | EntityType::CryptoExchange
            ) {
                status = Some(FinancialEntityStatus::Disconnected);
                products = fields.products.clone();
                if entity.origin != EntityOrigin::Manual {
                    fields.fetchable = native
                        .as_ref()
                        .is_none_or(|native| self.fetchers.financial.contains(&native.id()));
                    let entries: Vec<_> = logged
                        .iter()
                        .filter(|entry| entry.entity_id == entity_id)
                        .collect();
                    if !entries.is_empty() {
                        let now = self
                            .clock
                            .now()
                            .ok_or_else(|| unreadable("the clock is out of range"))?;
                        let mut infos = Vec::new();
                        let mut any_connected = false;
                        let mut any_requires_login = false;
                        for entry in entries {
                            let expired = match entry.expiration {
                                None => false,
                                // Python cannot compare a naive time with an aware one.
                                Some(expiration) => {
                                    match (expiration.timestamp_micros(), now.timestamp_micros()) {
                                        (Some(expiration), Some(now)) => expiration < now,
                                        _ => {
                                            return Err(unreadable(
                                                "a naive expiration of credentials",
                                            ));
                                        }
                                    }
                                }
                            };
                            let account_status = if expired {
                                any_requires_login = true;
                                FinancialEntityStatus::RequiresLogin
                            } else {
                                any_connected = true;
                                FinancialEntityStatus::Connected
                            };
                            let id = entry
                                .entity_account_id
                                .ok_or_else(|| unreadable("credentials without an account"))?;
                            // `accounts_by_id`: the last account with the id.
                            let name = accounts
                                .iter()
                                .rev()
                                .find(|account| account.id == id)
                                .and_then(|account| account.name.clone());
                            infos.push(EntityAccountInfo {
                                id,
                                name,
                                status: account_status,
                            });
                        }
                        accounts_info = Some(infos);
                        if any_connected {
                            status = Some(FinancialEntityStatus::Connected);
                        } else if any_requires_login {
                            status = Some(FinancialEntityStatus::RequiresLogin);
                        }
                    }
                } else if !virtual_features.is_empty() {
                    status = Some(FinancialEntityStatus::Connected);
                }
            } else {
                wallets = Some(ports.crypto_wallets.get_by_entity_id(entity_id)?);
                products = Some(CRYPTO_WALLET_PRODUCTS.to_vec());
                fields.fetchable = native
                    .as_ref()
                    .is_none_or(|native| self.fetchers.crypto.contains(&native.id()));
            }

            let mut last_fetch = Vec::new();
            if entity.origin != EntityOrigin::Manual {
                if status != Some(FinancialEntityStatus::Disconnected) {
                    let records = ports.last_fetches.get_by_entity_id(entity_id)?;
                    last_fetch =
                        by_feature(records.iter().map(|record| (record.feature, &record.date)));
                }
            } else {
                fields.features = Some(Vec::new());
            }
            if !imports.is_empty() && entity.origin == EntityOrigin::Manual {
                fields.features = Some(
                    virtual_features
                        .iter()
                        .map(|(feature, _)| *feature)
                        .collect(),
                );
                last_fetch.clone_from(&virtual_features);
            }

            let features = fields
                .features
                .ok_or_else(|| unreadable("an entity without features"))?;
            entities.push(AvailableSource {
                id: fields.entity.id,
                name: fields.entity.name,
                natural_id: fields.entity.natural_id,
                r#type: fields.entity.r#type,
                origin: fields.entity.origin,
                icon_url: fields.entity.icon_url,
                features,
                last_fetch: last_fetch.into_iter().collect(),
                transaction_kinds: fields.transaction_kinds,
                setup_login_type: fields.setup_login_type,
                session_category: fields.session_category,
                credentials_template: fields.credentials_template,
                pin: fields.pin,
                status,
                connected: wallets,
                required_external_integrations: fields.required_external_integrations,
                external_entity_id,
                provider,
                virtual_features: virtual_features.into_iter().collect(),
                natively_supported_products: products,
                fetchable: fields.fetchable,
                allows_hd_wallet: fields.allows_hd_wallet,
                accounts: accounts_info,
            });
        }
        Ok(AvailableSources { entities })
    }
}
