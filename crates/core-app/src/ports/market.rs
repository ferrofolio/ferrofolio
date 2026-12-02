// SPDX-License-Identifier: AGPL-3.0-only

//! Ports of the market data: the providers of exchange rates, metal and crypto
//! prices and Euribor rates, which fetch from the network, and the storage of the
//! exchange rates (`ferrofolio/application/ports/exchange_rate_provider.py`,
//! `metal_price_provider.py`, `crypto_price_provider.py`, `exchange_rate_storage.py`,
//! `euribor_provider.py`, `historic_metal_price_provider.py`).
//!
//! The providers are asynchronous. The ports return boxed futures, so that they
//! are object safe without tying the application layer to a runtime; the runtime
//! is the adapters' business, and so is running several fetches at once with a
//! deadline ([`JobScheduler`]).

use std::fmt::Debug;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use core_domain::Dezimal;
use core_domain::commodity::CommodityType;
use core_domain::euribor::EuriborHistory;
use core_domain::exchange_rate::{CommodityExchangeRate, ExchangeRates, HistoricMetalRates};
use indexmap::IndexMap;

/// A future that can be sent between threads, boxed.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Why a provider failed: what Python logs, without credentials or query values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderError(pub String);

impl std::fmt::Display for ProviderError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for ProviderError {}

/// Prices by symbol or address, then by fiat currency.
pub type PriceMap = IndexMap<String, IndexMap<String, Dezimal>>;

/// `ExchangeRateProvider`: the fiat rates of the supported currencies.
pub trait ExchangeRateProvider: Send + Sync + Debug {
    /// `get_matrix(timeout=...)`.
    fn get_matrix(&self, timeout: Duration) -> BoxFuture<'_, Result<ExchangeRates, ProviderError>>;
}

/// `MetalPriceProvider`: the current price of a metal.
pub trait MetalPriceProvider: Send + Sync + Debug {
    /// `get_price(commodity, timeout=...)`: `None` where no source answered.
    fn get_price(
        &self,
        commodity: CommodityType,
        timeout: Option<Duration>,
    ) -> BoxFuture<'_, Result<Option<CommodityExchangeRate>, ProviderError>>;
}

/// `HistoricMetalPriceProvider`: the daily prices of a metal, from the source
/// `METAL_RATES_URL` names; `None` without one or where it fails.
pub trait HistoricMetalPriceProvider: Send + Sync + Debug {
    fn get_partial_historic_rates(
        &self,
        commodity: CommodityType,
    ) -> BoxFuture<'_, Option<HistoricMetalRates>>;
}

/// The price half of `CryptoAssetInfoProvider`.
pub trait CryptoPriceProvider: Send + Sync + Debug {
    /// `set_base_fiat_rates`: the fiat rates with which a price in US dollars is
    /// converted.
    fn set_base_fiat_rates(&self, rates: &ExchangeRates);

    /// `get_multiple_prices_by_symbol(symbols, fiat_isos, timeout=...)`.
    fn get_multiple_prices_by_symbol(
        &self,
        symbols: Vec<String>,
        fiat_isos: Vec<String>,
        timeout: Option<Duration>,
    ) -> BoxFuture<'_, Result<PriceMap, ProviderError>>;

    /// `get_prices_by_addresses(addresses, fiat_isos)`.
    fn get_prices_by_addresses(
        &self,
        addresses: Vec<String>,
        fiat_isos: Vec<String>,
        timeout: Option<Duration>,
    ) -> BoxFuture<'_, Result<PriceMap, ProviderError>>;
}

/// `EuriborProvider`.
pub trait EuriborProvider: Send + Sync + Debug {
    /// `get_yearly_euribor_rates`.
    fn get_yearly_euribor_rates(&self) -> BoxFuture<'_, Result<EuriborHistory, ProviderError>>;
}

/// When the stored rates were saved: the microseconds since 1970 (a time without
/// an offset read in the server's time zone, as `timestamp()` reads it) and
/// whether the stored time had an offset, without which Python cannot subtract it
/// from the current time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LastSaved {
    pub micros: i64,
    pub aware: bool,
}

/// `ExchangeRateStorage`: the rates saved in the data directory, read once when
/// the server starts and kept in memory.
pub trait ExchangeRateStorage: Send + Sync + Debug {
    /// `get()`: the rates in memory.
    fn get(&self) -> std::sync::Arc<ExchangeRates>;

    /// `get_last_saved()`.
    fn last_saved(&self) -> Option<LastSaved>;

    /// `save(rates)`: writes the file and keeps the rates in memory; `false` when
    /// the file could not be written, which leaves both as they were.
    fn save(&self, rates: &ExchangeRates) -> bool;

    /// Replaces the rates in memory without writing the file. Python's storage
    /// keeps the very dictionary the use case goes on changing once it has saved
    /// or loaded it, so its later changes show without a save; Rust publishes
    /// them.
    fn publish(&self, rates: &ExchangeRates);
}

/// The microseconds since 1970, of `time.time()` and `datetime.now(tzlocal())`.
pub trait UnixClock: Send + Sync + Debug {
    fn now_micros(&self) -> i64;
}

/// What a fetch of the refresh gives.
#[derive(Debug, Clone, PartialEq)]
pub enum JobResult {
    /// The price of a metal.
    Commodity(
        CommodityType,
        Result<Option<CommodityExchangeRate>, ProviderError>,
    ),
    /// Prices of crypto assets by symbol or address.
    CryptoBatch(Result<PriceMap, ProviderError>),
}

/// A fetch of the refresh.
pub type Job = BoxFuture<'static, JobResult>;

/// `_default_job_scheduler`: runs the fetches at once and gives the results of
/// those that finished within `timeout`; the others are cancelled.
pub trait JobScheduler: Send + Sync + Debug {
    fn run(&self, jobs: Vec<Job>, timeout: Duration) -> BoxFuture<'static, Vec<JobResult>>;
}

/// The answer of a history provider: the prices, and the symbol and source that
/// gave them, which the caller keeps to ask the same source first next time.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HistoryAnswer {
    pub points: Vec<core_domain::instrument::InstrumentPricePoint>,
    pub symbol: Option<String>,
    pub source: Option<String>,
}

/// `InstrumentProviderUnavailable`: a provider failed (throttled or down), which
/// says nothing about the instrument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderUnavailable(pub String);

impl std::fmt::Display for ProviderUnavailable {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "instrument provider unavailable for {}", self.0)
    }
}

impl std::error::Error for ProviderUnavailable {}

/// `InstrumentInfoProvider`: the search and the details of instruments. Neither
/// fails: a provider that fails gives what the next one has, at the end nothing.
pub trait InstrumentInfoProvider: Send + Sync + Debug {
    /// `lookup(request)`.
    fn lookup(
        &self,
        request: core_domain::instrument::InstrumentDataRequest,
    ) -> BoxFuture<'_, Vec<core_domain::instrument::InstrumentOverview>>;

    /// `get_info(request)`.
    fn get_info(
        &self,
        request: core_domain::instrument::InstrumentDataRequest,
    ) -> BoxFuture<'_, Option<core_domain::instrument::InstrumentInfo>>;
}

/// `InstrumentHistoryProvider`: daily prices and splits of instruments.
pub trait InstrumentHistoryProvider: Send + Sync + Debug {
    /// `get_history(request, from_date, to_date, preferred_symbol,
    /// preferred_source)`: the prices from the first provider that has some,
    /// the preferred source first; `ProviderUnavailable` when none had any and
    /// one failed.
    fn get_history(
        &self,
        request: core_domain::instrument::InstrumentDataRequest,
        from_date: core_domain::dates::Date,
        to_date: core_domain::dates::Date,
        preferred_symbol: Option<String>,
        preferred_source: Option<String>,
    ) -> BoxFuture<'_, Result<HistoryAnswer, ProviderUnavailable>>;

    /// `get_splits(...)`: `None` where the provider failed.
    fn get_splits(
        &self,
        request: core_domain::instrument::InstrumentDataRequest,
        from_date: core_domain::dates::Date,
        to_date: core_domain::dates::Date,
        preferred_symbol: Option<String>,
        preferred_source: Option<String>,
    ) -> BoxFuture<'_, Option<Vec<core_domain::instrument::InstrumentSplit>>>;
}

/// Why the details of a crypto asset could not be given, as Python's error
/// handler answers each.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssetDetailsError {
    /// `TooManyRequests`: `429 TOO_MANY_REQUESTS`.
    TooManyRequests,
    /// `InvalidProvidedCredentials`: `400 INVALID_CREDENTIALS`.
    InvalidCredentials,
    /// `ValueError(message)`, which Python answers as an unexpected error.
    InvalidValue(String),
    /// Any other failure: `500 UNEXPECTED_ERROR` with the message.
    Unexpected(String),
}

impl std::fmt::Display for AssetDetailsError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AssetDetailsError::TooManyRequests => formatter.write_str("too many requests"),
            AssetDetailsError::InvalidCredentials => formatter.write_str("invalid credentials"),
            AssetDetailsError::InvalidValue(message) | AssetDetailsError::Unexpected(message) => {
                formatter.write_str(message)
            }
        }
    }
}

impl std::error::Error for AssetDetailsError {}

/// The search and details half of `CryptoAssetInfoProvider`.
pub trait CryptoAssetInfoProvider: Send + Sync + Debug {
    /// `asset_lookup(symbol, name)`: every coin whose symbol, or else name,
    /// starts with the query; nothing where no source answers.
    fn asset_lookup(
        &self,
        symbol: Option<String>,
        name: Option<String>,
    ) -> BoxFuture<'_, Vec<core_domain::crypto::AvailableCryptoAsset>>;

    /// `get_asset_details(provider_id, currencies, provider)`.
    fn get_asset_details(
        &self,
        provider_id: String,
        currencies: Vec<String>,
        provider: core_domain::external_integration::ExternalIntegrationId,
    ) -> BoxFuture<'_, Result<core_domain::crypto::CryptoAssetDetails, AssetDetailsError>>;

    /// `get_native_entity_by_platform(provider_id, provider)`: the native entity
    /// of a chain, for CoinGecko's platforms.
    fn get_native_entity_by_platform(
        &self,
        provider_id: &str,
        provider: core_domain::external_integration::ExternalIntegrationId,
    ) -> Option<core_domain::entity::Entity>;
}

/// What the writes of positions ask the market for, called from the blocking
/// thread of the request, which waits for the answer (Python awaits the same
/// providers inside the use case).
pub trait PositionMarket: Debug {
    /// `ExchangeRateClient.get_matrix()`: the fiat rates, cached as Python caches
    /// them.
    fn fiat_matrix(&self) -> Result<ExchangeRates, ProviderError>;

    /// `exchange_rate_storage.get()`: the rates the server keeps.
    fn stored_rates(&self) -> std::sync::Arc<ExchangeRates>;

    /// `MetalPriceClient.get_price(commodity)`.
    fn metal_price(
        &self,
        commodity: CommodityType,
    ) -> Result<Option<CommodityExchangeRate>, ProviderError>;

    /// `InstrumentInfoProvider.get_info(request)`.
    fn instrument_info(
        &self,
        request: core_domain::instrument::InstrumentDataRequest,
    ) -> Option<core_domain::instrument::InstrumentInfo>;

    /// `CryptoAssetInfoProvider.get_asset_details(provider_id, currencies,
    /// provider)` with the supported currencies.
    fn crypto_asset_details(
        &self,
        provider_id: &str,
        provider: core_domain::external_integration::ExternalIntegrationId,
    ) -> Result<core_domain::crypto::CryptoAssetDetails, AssetDetailsError>;

    /// `HistoricMetalPriceProvider.get_partial_historic_rates` of each metal, as
    /// Python gathers them.
    fn historic_metal_rates(
        &self,
        types: &[CommodityType],
    ) -> IndexMap<CommodityType, Option<HistoricMetalRates>>;
}
