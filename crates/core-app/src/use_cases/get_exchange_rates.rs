// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/application/use_cases/get_exchange_rates.py`.
//!
//! The rates are a matrix `rates[base][quote]` for the supported currencies: the
//! fiat rates of the exchange-rate provider, merged into what was loaded, and the
//! inverse prices of the metals and of the crypto assets of the positions (or of a
//! few base coins before a login). A refresh fetches the fiat rates first, then
//! the metals and the crypto prices at once within one deadline
//! ([`JobScheduler`]); it runs when no matrix is loaded yet or the last refresh of
//! the fiat rates is five minutes old. The matrix is saved to the storage at most
//! once an hour.
//!
//! Python's storage keeps the very dictionary this use case goes on changing once
//! it has loaded or saved it, so the other use cases read the current rates from
//! the storage; Rust publishes each change to the storage instead
//! ([`ExchangeRateStorage::publish`]). The current matrix is also kept in a
//! [`MatrixCell`], from which a `cached` request reads without waiting for a
//! refresh, as Python's does.

use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use core_domain::Dezimal;
use core_domain::commodity::CommodityType;
use core_domain::constants::{PUSD_CONTRACT_ADDRESS, PUSD_SYMBOL, SUPPORTED_CURRENCIES};
use core_domain::crypto::CryptoCurrencyType;
use core_domain::entity::Entity;
use core_domain::exchange_rate::{CommodityExchangeRate, ExchangeRates};
use core_domain::global_position::{GlobalPosition, ProductPosition, ProductType};
use indexmap::{IndexMap, IndexSet};

use crate::ports::market::{
    CryptoPriceProvider, ExchangeRateProvider, ExchangeRateStorage, Job, JobResult, JobScheduler,
    MetalPriceProvider, PriceMap, ProviderError, UnixClock,
};

/// `BASE_CRYPTO_SYMBOLS`: the coins priced before a login.
pub const BASE_CRYPTO_SYMBOLS: [&str; 5] = ["BTC", "ETH", "LTC", "TRX", "BNB"];
/// `IGNORED_CRYPTO_SYMBOLS`.
const IGNORED_CRYPTO_SYMBOLS: [&str; 1] = ["BNFCR"];
/// `DEFAULT_TIMEOUT`: of each fetch and of the fetches together.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(8);
/// The timeout of the fiat refresh when the server starts with stored rates.
const INITIAL_TIMEOUT: Duration = Duration::from_secs(2);
/// `CACHE_TTL_SECONDS`: how old the fiat rates may get before a refresh.
pub const CACHE_TTL_SECONDS: i64 = 300;
/// `STORAGE_REFRESH_SECONDS`: how often the matrix is saved at most.
pub const STORAGE_REFRESH_SECONDS: i64 = 3600;
const MICROS: i64 = 1_000_000;

/// The commodities in the order of `COMMODITY_SYMBOLS`.
const COMMODITIES: [CommodityType; 4] = [
    CommodityType::Gold,
    CommodityType::Silver,
    CommodityType::Platinum,
    CommodityType::Palladium,
];

/// The crypto assets whose prices a refresh after a login fetches, read from the
/// positions before the refresh, or `Locked` where the data could not be read,
/// upon which Python's `DataEncryptedError` makes it price the base coins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CryptoHoldings {
    /// The upper-cased symbols of native coins and the lower-cased addresses of
    /// tokens, each once, in the order the positions name them.
    Known {
        native: Vec<String>,
        tokens: Vec<String>,
    },
    Locked,
}

/// `_get_position_crypto_identifiers`: from the positions of crypto and accounts
/// as `get_last_grouped_by_entity` gives them.
pub fn crypto_holdings(positions: &IndexMap<Entity, GlobalPosition>) -> CryptoHoldings {
    let mut native: IndexSet<String> = IndexSet::new();
    let mut tokens: IndexSet<String> = IndexSet::new();
    for position in positions.values() {
        if let Some(ProductPosition::CryptoCurrencies(crypto)) =
            position.products.get(&ProductType::Crypto)
        {
            for wallet in &crypto.entries {
                for asset in &wallet.assets {
                    // Priced by the fetcher and not linked to an asset of the
                    // price provider: the provider cannot price it.
                    if asset.market_value.is_some() && asset.crypto_asset.is_none() {
                        continue;
                    }
                    if !asset.symbol.is_empty()
                        && IGNORED_CRYPTO_SYMBOLS.contains(&asset.symbol.to_uppercase().as_str())
                    {
                        continue;
                    }
                    match &asset.contract_address {
                        Some(address)
                            if asset.r#type == CryptoCurrencyType::Token && !address.is_empty() =>
                        {
                            tokens.insert(address.to_lowercase());
                        }
                        _ if !asset.symbol.is_empty() => {
                            native.insert(asset.symbol.to_uppercase());
                        }
                        _ => {}
                    }
                }
            }
        }
        if let Some(ProductPosition::Accounts(accounts)) =
            position.products.get(&ProductType::Account)
        {
            for account in &accounts.entries {
                if !account.currency.is_empty() && account.currency.to_uppercase() == PUSD_SYMBOL {
                    tokens.insert(PUSD_CONTRACT_ADDRESS.to_owned());
                }
            }
        }
    }
    CryptoHoldings::Known {
        native: native.into_iter().collect(),
        tokens: tokens.into_iter().collect(),
    }
}

/// The current matrix for readers that do not wait for a refresh; `None` until
/// one is loaded.
#[derive(Debug, Default)]
pub struct MatrixCell(RwLock<Option<Arc<ExchangeRates>>>);

impl MatrixCell {
    /// `self._fiat_matrix or {}`.
    pub fn cached(&self) -> Arc<ExchangeRates> {
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .unwrap_or_default()
    }

    fn set(&self, matrix: Option<&ExchangeRates>) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = matrix.cloned().map(Arc::new);
    }
}

/// The adapters the use case works with.
#[derive(Debug, Clone)]
pub struct ExchangeRatePorts {
    pub provider: Arc<dyn ExchangeRateProvider>,
    pub crypto: Arc<dyn CryptoPriceProvider>,
    pub metals: Arc<dyn MetalPriceProvider>,
    pub storage: Arc<dyn ExchangeRateStorage>,
    pub scheduler: Arc<dyn JobScheduler>,
    pub clock: Arc<dyn UnixClock>,
}

/// `GetExchangeRatesImpl`. One instance lives as long as the server; its caller
/// runs one `execute` at a time, as Python's lock does.
#[derive(Debug)]
pub struct GetExchangeRates {
    ports: ExchangeRatePorts,
    cell: Arc<MatrixCell>,
    fiat_matrix: Option<ExchangeRates>,
    last_base_refresh_ts: i64,
    /// Whether the storage holds this matrix, as Python's holds the same dict.
    shared_with_storage: bool,
}

/// `_valid_rate`: a positive rate (`Dezimal` is always finite).
fn valid_rate(rate: Dezimal) -> Option<Dezimal> {
    (rate > Dezimal::ZERO).then_some(rate)
}

/// `Decimal(1) / value` in the default context.
fn inverse(value: Dezimal) -> Option<Dezimal> {
    (Dezimal::ONE / value).value().ok()
}

impl GetExchangeRates {
    pub fn new(ports: ExchangeRatePorts) -> Self {
        GetExchangeRates {
            ports,
            cell: Arc::new(MatrixCell::default()),
            fiat_matrix: None,
            last_base_refresh_ts: 0,
            shared_with_storage: false,
        }
    }

    /// The matrix a `cached` request reads.
    pub fn cell(&self) -> Arc<MatrixCell> {
        Arc::clone(&self.cell)
    }

    fn now(&self) -> i64 {
        self.ports.clock.now_micros() / MICROS
    }

    /// Publishes the matrix after a change: to the readers of the cell, and to
    /// the storage where Python's storage would hold the same dictionary.
    fn changed(&self) {
        self.cell.set(self.fiat_matrix.as_ref());
        if self.shared_with_storage
            && let Some(matrix) = &self.fiat_matrix
        {
            self.ports.storage.publish(matrix);
        }
    }

    /// `self._fiat_matrix = stored`.
    fn adopt(&mut self, stored: &ExchangeRates) {
        self.fiat_matrix = Some(stored.clone());
        self.shared_with_storage = true;
        self.changed();
    }

    /// `execute(initial_load=...)`. Only the start with stored rates can fail, when
    /// the fiat rates cannot be fetched (Python's startup fails then).
    pub async fn execute(
        &mut self,
        initial_load: bool,
        holdings: CryptoHoldings,
    ) -> Result<ExchangeRates, ProviderError> {
        if initial_load {
            self.initial_exchange_rates().await
        } else {
            Ok(self.exchange_rates(false, holdings).await)
        }
    }

    fn needs_base_refresh(&self) -> bool {
        self.fiat_matrix.is_none() || self.now() - self.last_base_refresh_ts >= CACHE_TTL_SECONDS
    }

    fn sync_base_fiat_rates_to_crypto_provider(&self) {
        if let Some(matrix) = self
            .fiat_matrix
            .as_ref()
            .filter(|matrix| !matrix.is_empty())
        {
            self.ports.crypto.set_base_fiat_rates(matrix);
        }
    }

    /// `_init_empty_matrix`.
    fn empty_matrix() -> ExchangeRates {
        SUPPORTED_CURRENCIES
            .iter()
            .map(|currency| ((*currency).to_owned(), IndexMap::new()))
            .collect()
    }

    /// `_normalize_matrix`: without the rates that are not positive.
    fn normalize(mut matrix: ExchangeRates) -> ExchangeRates {
        for quotes in matrix.values_mut() {
            quotes.retain(|_, rate| valid_rate(*rate).is_some());
        }
        matrix
    }

    /// `_merge_matrix`.
    fn merge(&mut self, updates: ExchangeRates) {
        let matrix = self.fiat_matrix.get_or_insert_with(Self::empty_matrix);
        for (base, quotes) in updates {
            let target = matrix.entry(base).or_default();
            for (quote, rate) in quotes {
                if let Some(rate) = valid_rate(rate) {
                    target.insert(quote, rate);
                }
            }
        }
    }

    /// `_get_initial_exchange_rates`.
    async fn initial_exchange_rates(&mut self) -> Result<ExchangeRates, ProviderError> {
        let stored = self.ports.storage.get();
        if stored.is_empty() {
            return Ok(self.exchange_rates(true, CryptoHoldings::Locked).await);
        }
        self.adopt(&stored);
        // Python fails without a time of the last save; Rust refreshes.
        self.last_base_refresh_ts = self
            .ports
            .storage
            .last_saved()
            .map_or(0, |saved| saved.micros / MICROS);
        if self.now() - self.last_base_refresh_ts >= CACHE_TTL_SECONDS {
            let base_rates = self.ports.provider.get_matrix(INITIAL_TIMEOUT).await?;
            self.merge(Self::normalize(base_rates));
            self.changed();
        }
        self.sync_base_fiat_rates_to_crypto_provider();
        Ok(self.fiat_matrix.clone().unwrap_or_default())
    }

    /// `_get_exchange_rates`.
    async fn exchange_rates(
        &mut self,
        mut initial_load: bool,
        holdings: CryptoHoldings,
    ) -> ExchangeRates {
        let timeout = DEFAULT_TIMEOUT;
        let stored = self.ports.storage.get();
        if self.fiat_matrix.is_none() && !stored.is_empty() {
            self.adopt(&stored);
            if let Some(saved) = self.ports.storage.last_saved() {
                self.last_base_refresh_ts = saved.micros / MICROS;
            }
        }
        if !self.needs_base_refresh() {
            return self.fiat_matrix.clone().unwrap_or_default();
        }
        if self.fiat_matrix.is_none() {
            self.last_base_refresh_ts = self.now();
            self.fiat_matrix = Some(Self::empty_matrix());
            self.changed();
        }
        self.sync_base_fiat_rates_to_crypto_provider();
        self.fetch_and_sync_base_matrix(timeout, initial_load).await;

        let mut jobs = self.commodity_jobs(timeout);
        if initial_load {
            jobs.extend(self.base_crypto_jobs(timeout));
        } else {
            match holdings {
                CryptoHoldings::Locked => {
                    initial_load = true;
                    jobs.extend(self.base_crypto_jobs(timeout));
                }
                CryptoHoldings::Known { native, tokens } => {
                    if !native.is_empty() || !tokens.is_empty() {
                        jobs.push(self.crypto_batch_job(native, tokens));
                    }
                }
            }
        }
        let outcomes = self.ports.scheduler.run(jobs, timeout).await;
        let mut commodity_rates: IndexMap<CommodityType, CommodityExchangeRate> = IndexMap::new();
        let mut crypto_rates: IndexMap<String, IndexMap<String, Dezimal>> = IndexMap::new();
        for outcome in outcomes {
            match outcome {
                JobResult::Commodity(commodity, Ok(Some(rate))) => {
                    commodity_rates.insert(commodity, rate);
                }
                JobResult::Commodity(_, Ok(None) | Err(_)) | JobResult::CryptoBatch(Err(_)) => {}
                JobResult::CryptoBatch(Ok(prices)) => {
                    for (symbol, fiat_map) in prices {
                        for (fiat, price) in fiat_map {
                            crypto_rates
                                .entry(fiat)
                                .or_default()
                                .insert(symbol.clone(), price);
                        }
                    }
                }
            }
        }
        self.apply_rates(&commodity_rates, &crypto_rates);
        self.changed();
        if !initial_load || stored.is_empty() {
            self.save_rates_to_storage();
        }
        self.fiat_matrix.clone().unwrap_or_default()
    }

    /// `_save_rates_to_storage`: at most once an hour.
    fn save_rates_to_storage(&mut self) {
        let Some(matrix) = self
            .fiat_matrix
            .as_ref()
            .filter(|matrix| !matrix.is_empty())
        else {
            return;
        };
        let due = match self.ports.storage.last_saved() {
            None => true,
            // Python cannot subtract a time without an offset and logs the error.
            Some(saved) if !saved.aware => false,
            Some(saved) => {
                self.ports.clock.now_micros() - saved.micros >= STORAGE_REFRESH_SECONDS * MICROS
            }
        };
        if due && self.ports.storage.save(matrix) {
            self.shared_with_storage = true;
        }
    }

    /// `_fetch_and_sync_base_matrix`.
    async fn fetch_and_sync_base_matrix(&mut self, timeout: Duration, initial_load: bool) {
        let base_rates = match self.ports.provider.get_matrix(timeout).await {
            Ok(rates) => rates,
            Err(_) => return,
        };
        if base_rates.is_empty() {
            return;
        }
        self.merge(Self::normalize(base_rates));
        if !initial_load {
            self.last_base_refresh_ts = self.now();
        }
        self.changed();
        self.sync_base_fiat_rates_to_crypto_provider();
    }

    /// `_schedule_commodity_rates`.
    fn commodity_jobs(&self, timeout: Duration) -> Vec<Job> {
        COMMODITIES
            .iter()
            .map(|commodity| {
                let metals = Arc::clone(&self.ports.metals);
                let commodity = *commodity;
                let job: Job = Box::pin(async move {
                    JobResult::Commodity(
                        commodity,
                        metals.get_price(commodity, Some(timeout)).await,
                    )
                });
                job
            })
            .collect()
    }

    /// `_schedule_crypto_rates` before a login: each base coin on its own.
    fn base_crypto_jobs(&self, timeout: Duration) -> Vec<Job> {
        BASE_CRYPTO_SYMBOLS
            .iter()
            .map(|symbol| {
                let crypto = Arc::clone(&self.ports.crypto);
                let symbols = vec![(*symbol).to_owned()];
                let job: Job = Box::pin(async move {
                    JobResult::CryptoBatch(
                        crypto
                            .get_multiple_prices_by_symbol(symbols, fiats(), Some(timeout))
                            .await,
                    )
                });
                job
            })
            .collect()
    }

    /// `_get_crypto_price_map` as one job.
    fn crypto_batch_job(&self, native: Vec<String>, tokens: Vec<String>) -> Job {
        let crypto = Arc::clone(&self.ports.crypto);
        Box::pin(async move {
            JobResult::CryptoBatch(crypto_price_map(crypto.as_ref(), native, tokens).await)
        })
    }

    /// `_apply_rates`.
    fn apply_rates(
        &mut self,
        commodity_rates: &IndexMap<CommodityType, CommodityExchangeRate>,
        crypto_rates: &IndexMap<String, IndexMap<String, Dezimal>>,
    ) {
        let Some(matrix) = self.fiat_matrix.as_mut() else {
            return;
        };
        for base in SUPPORTED_CURRENCIES {
            apply_commodity_rates(matrix, base, commodity_rates);
            apply_crypto_rates(matrix, base, crypto_rates);
            apply_pusd_fallback(matrix, base);
        }
    }
}

/// `SUPPORTED_CURRENCIES` as a list.
fn fiats() -> Vec<String> {
    SUPPORTED_CURRENCIES
        .iter()
        .map(|c| (*c).to_owned())
        .collect()
}

/// `_get_crypto_price_map`.
async fn crypto_price_map(
    crypto: &dyn CryptoPriceProvider,
    native: Vec<String>,
    tokens: Vec<String>,
) -> Result<PriceMap, ProviderError> {
    let mut price_map = PriceMap::new();
    if !native.is_empty() {
        let prices = crypto
            .get_multiple_prices_by_symbol(native.clone(), fiats(), None)
            .await?;
        let normalized: IndexMap<String, IndexMap<String, Dezimal>> = prices
            .into_iter()
            .map(|(symbol, prices)| (symbol.to_uppercase(), prices))
            .collect();
        for symbol in native {
            if let Some(prices) = normalized.get(&symbol).filter(|prices| !prices.is_empty()) {
                price_map.insert(symbol, prices.clone());
            }
        }
    }
    if !tokens.is_empty() {
        let prices = crypto
            .get_prices_by_addresses(tokens, fiats(), None)
            .await?;
        for (address, prices) in prices {
            price_map.insert(address.to_lowercase(), prices);
        }
    }
    if let Some(prices) = price_map
        .get(PUSD_CONTRACT_ADDRESS)
        .filter(|prices| !prices.is_empty())
        .cloned()
    {
        price_map.insert(PUSD_SYMBOL.to_owned(), prices);
    }
    Ok(price_map)
}

/// `_apply_commodity_rates`: the inverse price of each metal, through the fiat
/// rate where the price is in another currency.
fn apply_commodity_rates(
    matrix: &mut ExchangeRates,
    base: &str,
    commodity_rates: &IndexMap<CommodityType, CommodityExchangeRate>,
) {
    for (commodity, rate_data) in commodity_rates {
        if rate_data.price <= Dezimal::ZERO {
            continue;
        }
        let Some(quotes) = matrix.get(base) else {
            continue;
        };
        let rate = if base == rate_data.currency {
            inverse(rate_data.price)
        } else {
            match quotes.get(&rate_data.currency) {
                Some(base_to_rate) if *base_to_rate > Dezimal::ZERO => {
                    (*base_to_rate / rate_data.price).value().ok()
                }
                _ => continue,
            }
        };
        let Some(rate) = rate.and_then(valid_rate) else {
            continue;
        };
        if let Some(quotes) = matrix.get_mut(base) {
            quotes.insert(commodity.symbol().to_uppercase(), rate);
        }
    }
}

/// `_apply_crypto_rates`: the inverse of each price in the base currency.
fn apply_crypto_rates(
    matrix: &mut ExchangeRates,
    base: &str,
    crypto_rates: &IndexMap<String, IndexMap<String, Dezimal>>,
) {
    let Some(prices) = crypto_rates.get(base) else {
        return;
    };
    for (key, price) in prices {
        if *price <= Dezimal::ZERO {
            continue;
        }
        let Some(rate) = inverse(*price).and_then(valid_rate) else {
            continue;
        };
        if let Some(quotes) = matrix.get_mut(base) {
            quotes.insert(key.clone(), rate);
        }
    }
}

/// `_apply_pusd_fallback`: PUSD at the rate of USDC where it has none.
fn apply_pusd_fallback(matrix: &mut ExchangeRates, base: &str) {
    let Some(quotes) = matrix.get_mut(base) else {
        return;
    };
    if quotes.contains_key(PUSD_SYMBOL) {
        return;
    }
    if let Some(usdc) = quotes.get("USDC").copied() {
        quotes.insert(PUSD_SYMBOL.to_owned(), usdc);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
