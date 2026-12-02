// SPDX-License-Identifier: AGPL-3.0-only

//! `GET /api/v1/entities`, ported from
//! `ferrofolio/infrastructure/controller/routes/get_available_sources.py`.
//!
//! Every bank, exchange and wallet with its connection state: the logins and their
//! expiry, the links through providers, the connected wallets, the last fetches and
//! the last import of virtual data, read from the database on every request as in
//! Python. The credentials themselves and the payloads of integrations are never
//! read into the answer. A stored value in a form Python reads differently, or
//! fails on, goes to Python.

use axum::extract::{Request, State};
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use core_app::ports::ReadError;
use core_app::use_cases::get_available_entities::{
    AvailableEntitiesPorts, EntityFetchers, GetAvailableEntities,
};
use core_domain::Uuid;
use core_domain::available_sources::{AvailableSource, AvailableSources};
use core_domain::crypto::CryptoWallet;
use core_domain::datetime::DateTime;
use core_domain::entity::Feature;
use core_domain::external_integration::ExternalIntegrationId;
use core_domain::native_entities::{
    BINANCE, BITCOIN, BSC, ETHEREUM, LITECOIN, TRADE_REPUBLIC, TRON, ZERION,
};
use infra_db::Database;
use infra_db::credentials::CredentialsRepository;
use infra_db::crypto_wallets::CryptoWalletRepository;
use infra_db::entity::EntityRepository;
use infra_db::entity_accounts::EntityAccountRepository;
use infra_db::external_entities::ExternalEntityRepository;
use infra_db::external_integrations::ExternalIntegrationRepository;
use infra_db::last_fetches::LastFetchesRepository;
use infra_db::virtual_imports::VirtualImportRepository;
use serde_json::{Map, Value, json};

use crate::app::AppState;
use crate::error::ApiError;
use crate::routes::database::{self, Reply};
use crate::routes::positions::hd_wallet_json;
use crate::routes::pyjson::{respond, uuid};

pub const PATH: &str = "/api/v1/entities";

/// The native banks and exchanges `server.py` sets up a fetcher for.
const FINANCIAL_FETCHERS: [Uuid; 2] = [TRADE_REPUBLIC.id, BINANCE.id];
/// The native blockchains `server.py` sets up a fetcher for.
const CRYPTO_FETCHERS: [Uuid; 6] = [
    BITCOIN.id,
    ETHEREUM.id,
    LITECOIN.id,
    TRON.id,
    BSC.id,
    ZERION.id,
];
/// The providers `server.py` sets up a fetcher of external entities for.
const EXTERNAL_FETCHERS: [ExternalIntegrationId; 2] = [
    ExternalIntegrationId::Gocardless,
    ExternalIntegrationId::EnableBanking,
];

/// The fetchers of `server.py`, which the list of entities reports as `fetchable`.
pub const FETCHERS: EntityFetchers<'static> = EntityFetchers {
    financial: &FINANCIAL_FETCHERS,
    crypto: &CRYPTO_FETCHERS,
    external: &EXTERNAL_FETCHERS,
};

/// `GET /api/v1/entities`: the entities the user can connect, with their state.
pub async fn get_entities(State(state): State<AppState>, request: Request) -> Response {
    database::serve(&state, request, prepare).await
}

fn prepare(
    state: &AppState,
    _parts: &Parts,
) -> Result<impl FnOnce(&Database) -> Reply + Send + use<>, ApiError> {
    let clock = state.clock.clone();
    Ok(move |database: &Database| {
        let entities = EntityRepository::new(database);
        let external_entities = ExternalEntityRepository::new(database);
        let external_integrations = ExternalIntegrationRepository::new(database);
        let credentials = CredentialsRepository::new(database);
        let crypto_wallets = CryptoWalletRepository::new(database);
        let last_fetches = LastFetchesRepository::new(database);
        let virtual_imports = VirtualImportRepository::new(database);
        let entity_accounts = EntityAccountRepository::new(database);
        let ports = AvailableEntitiesPorts {
            entities: &entities,
            external_entities: &external_entities,
            external_integrations: &external_integrations,
            credentials: &credentials,
            crypto_wallets: &crypto_wallets,
            last_fetches: &last_fetches,
            virtual_imports: &virtual_imports,
            entity_accounts: &entity_accounts,
        };
        match GetAvailableEntities::new(ports, FETCHERS, clock.as_ref()).execute() {
            Ok(result) => match available_sources_json(&result) {
                Some(body) => Reply::Answer(respond(&body)),
                None => Reply::PassOn("an amount a float cannot hold".to_owned()),
            },
            Err(ReadError::Unreadable(reason)) => Reply::PassOn(reason),
            Err(ReadError::Failed(error)) => {
                tracing::error!(%error, "reading the entities failed");
                Reply::Answer(ApiError::Unexpected(error.0).into_response())
            }
        }
    })
}

fn by_feature<'a>(dates: impl IntoIterator<Item = (&'a Feature, &'a DateTime)>) -> Value {
    Value::Object(
        dates
            .into_iter()
            .map(|(feature, date)| (feature.as_str().to_owned(), Value::String(date.isoformat())))
            .collect(),
    )
}

/// A `CryptoWallet`.
fn crypto_wallet_json(wallet: &CryptoWallet) -> Option<Value> {
    Some(json!({
        "id": wallet.id.to_string(),
        "entity_id": wallet.entity_id.to_string(),
        "addresses": wallet.addresses,
        "name": wallet.name,
        "address_source": wallet.address_source.as_str(),
        "hd_wallet": match &wallet.hd_wallet {
            None => Value::Null,
            Some(hd_wallet) => hd_wallet_json(hd_wallet)?,
        },
        "include_wallet_tokens": wallet.include_wallet_tokens,
    }))
}

fn available_source_json(source: &AvailableSource) -> Option<Value> {
    Some(json!({
        "id": uuid(source.id),
        "name": source.name,
        "natural_id": source.natural_id,
        "type": source.r#type.as_str(),
        "origin": source.origin.as_str(),
        "icon_url": source.icon_url,
        "features": source.features.iter().map(|feature| feature.as_str()).collect::<Vec<_>>(),
        "last_fetch": by_feature(&source.last_fetch),
        "transaction_kinds": source
            .transaction_kinds
            .as_ref()
            .map(|kinds| kinds.iter().map(|kind| kind.as_str()).collect::<Vec<_>>()),
        "setup_login_type": source.setup_login_type.map(|login| login.as_str()),
        "session_category": source.session_category.map(|category| category.as_str()),
        "credentials_template": source.credentials_template.as_ref().map(|template| {
            template
                .iter()
                .map(|(name, kind)| (name.clone(), Value::String(kind.as_str().to_owned())))
                .collect::<Map<_, _>>()
        }),
        "pin": source.pin.map(|pin| json!({
            "positions": pin.positions,
            "channel": pin.channel.map(|channel| channel.as_str()),
            "pattern": pin.pattern,
        })),
        "status": source.status.map(|status| status.as_str()),
        "connected": match &source.connected {
            None => Value::Null,
            Some(wallets) => Value::Array(
                wallets.iter().map(crypto_wallet_json).collect::<Option<_>>()?,
            ),
        },
        "required_external_integrations": source
            .required_external_integrations
            .iter()
            .map(|integration| integration.as_str())
            .collect::<Vec<_>>(),
        "external_entity_id": uuid(source.external_entity_id),
        "provider": source.provider.map(|provider| provider.as_str()),
        "virtual_features": by_feature(&source.virtual_features),
        "natively_supported_products": source
            .natively_supported_products
            .as_ref()
            .map(|products| products.iter().map(|product| product.as_str()).collect::<Vec<_>>()),
        "fetchable": source.fetchable,
        "allows_hd_wallet": source.allows_hd_wallet,
        "accounts": source.accounts.as_ref().map(|accounts| {
            accounts
                .iter()
                .map(|account| json!({
                    "id": account.id.to_string(),
                    "name": account.name,
                    "status": account.status.as_str(),
                }))
                .collect::<Vec<_>>()
        }),
    }))
}

/// `jsonify(AvailableSources(...))`.
fn available_sources_json(sources: &AvailableSources) -> Option<Value> {
    Some(json!({
        "entities": sources
            .entities
            .iter()
            .map(available_source_json)
            .collect::<Option<Vec<_>>>()?,
    }))
}
