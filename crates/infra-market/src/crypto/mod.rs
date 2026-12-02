// SPDX-License-Identifier: AGPL-3.0-only

//! The price half of `ferrofolio/infrastructure/client/rates/crypto`
//! (`CryptoAssetInfoClient`): a single DIA-listed coin from DIA in US dollars,
//! converted with the fiat rates; everything else from CoinGecko; the datasets of
//! CoinGecko, then CoinMarketCap, where CoinGecko gives nothing. Results are
//! cached for 20 minutes. Since slice P8b also the search half
//! (`asset_lookup`, `get_asset_details`, `get_native_entity_by_platform`):
//! CoinGecko's coin list and details, the datasets where CoinGecko fails.

pub mod coingecko;
pub mod dataset;

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use core_app::ports::market::{
    AssetDetailsError, BoxFuture, CryptoAssetInfoProvider, CryptoPriceProvider, PriceMap,
    ProviderError,
};
use core_domain::Dezimal;
use core_domain::crypto::{
    AvailableCryptoAsset, CryptoAssetDetails, CryptoAssetPlatform, CryptoCurrencyType,
};
use core_domain::entity::Entity;
use core_domain::exchange_rate::ExchangeRates;
use core_domain::external_integration::ExternalIntegrationId;
use core_domain::native_entities::{BITCOIN, BSC, ETHEREUM, LITECOIN, TRON};
use indexmap::IndexMap;

use crate::cache::TtlCache;
use crate::crypto::coingecko::{COINGECKO_TIMEOUT, CoinGeckoClient, DiaClient};
use crate::crypto::dataset::{CryptoDatasetClient, DatasetKey, LIST_MAX_AGE, PRICE_MAX_AGE};

/// `PRICE_CACHE_TTL`.
const PRICE_CACHE_TTL: Duration = Duration::from_secs(20 * 60);

/// `CryptoAssetInfoClient`, its prices.
#[derive(Debug)]
pub struct CryptoAssetInfoClient {
    dia: DiaClient,
    coingecko: CoinGeckoClient,
    dataset: Arc<CryptoDatasetClient>,
    base_fiat_matrix: Mutex<ExchangeRates>,
    by_symbol: TtlCache<String, PriceMap>,
    by_address: TtlCache<String, PriceMap>,
    details: TtlCache<String, CryptoAssetDetails>,
}

/// The time the details of an asset are kept.
const DETAILS_TTL: Duration = Duration::from_secs(3_600);

/// `','.join(sorted(items))`.
fn sorted_join(items: impl Iterator<Item = String>) -> String {
    let mut items: Vec<String> = items.collect();
    items.sort();
    items.join(",")
}

impl CryptoAssetInfoClient {
    pub fn new(
        dia: DiaClient,
        coingecko: CoinGeckoClient,
        dataset: Arc<CryptoDatasetClient>,
    ) -> Self {
        CryptoAssetInfoClient {
            dia,
            coingecko,
            dataset,
            base_fiat_matrix: Mutex::new(ExchangeRates::new()),
            by_symbol: TtlCache::default(),
            by_address: TtlCache::default(),
            details: TtlCache::default(),
        }
    }

    /// `asset_lookup`: CoinGecko's coin list, else the CoinMarketCap dataset.
    async fn lookup(
        &self,
        symbol: Option<String>,
        name: Option<String>,
    ) -> Vec<AvailableCryptoAsset> {
        match self
            .coingecko
            .asset_lookup(symbol.as_deref(), name.as_deref())
            .await
        {
            Ok(results) if !results.is_empty() => return results,
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "CoinGecko asset lookup failed"),
        }
        let symbol = symbol.filter(|symbol| !symbol.is_empty());
        let name = name.filter(|name| !name.is_empty());
        let Some(query) = symbol.as_deref().or(name.as_deref()) else {
            return Vec::new();
        };
        let Some(dataset) = self
            .dataset
            .load(DatasetKey::CoinMarketCap, LIST_MAX_AGE)
            .await
        else {
            return Vec::new();
        };
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        dataset
            .coins
            .iter()
            .filter(|coin| {
                let field = if symbol.is_some() {
                    &coin.symbol
                } else {
                    &coin.name
                };
                field.to_lowercase().starts_with(&query)
            })
            .map(|coin| AvailableCryptoAsset {
                name: coin.name.clone(),
                symbol: coin.symbol.to_uppercase(),
                platforms: dataset_platforms(&coin.platforms, |id| {
                    dataset
                        .platforms
                        .get(id)
                        .map(|platform| (platform.name.clone(), platform.icon_url.clone()))
                }),
                provider: ExternalIntegrationId::Coinmarketcap,
                provider_id: coin.id.clone(),
            })
            .collect()
    }

    /// `get_asset_details`, cached for an hour: CoinGecko's, else the CoinGecko
    /// dataset's; CoinMarketCap's from its dataset.
    async fn details(
        &self,
        provider_id: String,
        currencies: Vec<String>,
        provider: ExternalIntegrationId,
    ) -> Result<CryptoAssetDetails, AssetDetailsError> {
        let mut sorted = currencies.clone();
        sorted.sort();
        let key = format!(
            "crypto_asset_details:{}:{provider_id}_{}",
            provider.as_str(),
            sorted.join("_")
        );
        if let Some(cached) = self.details.get(&key) {
            return Ok(cached);
        }
        let details = match provider {
            ExternalIntegrationId::Coingecko => {
                match self
                    .coingecko
                    .get_asset_details(&provider_id, &currencies)
                    .await
                {
                    Ok(details) => details,
                    Err(error) => {
                        tracing::warn!(%error, "CoinGecko live asset details failed, falling back to the dataset");
                        match self.snapshot_details(&provider_id, &currencies).await {
                            Some(details) => details,
                            None => return Err(error),
                        }
                    }
                }
            }
            ExternalIntegrationId::Coinmarketcap => {
                let dataset = self
                    .dataset
                    .load(DatasetKey::CoinMarketCap, LIST_MAX_AGE)
                    .await;
                let details = dataset.and_then(|dataset| {
                    dataset_details(&dataset, &provider_id, &currencies, provider, |id| {
                        dataset
                            .platforms
                            .get(id)
                            .map(|platform| (platform.name.clone(), platform.icon_url.clone()))
                    })
                });
                match details {
                    Some(details) => details,
                    None => {
                        return Err(AssetDetailsError::InvalidValue(format!(
                            "CoinMarketCap asset details unavailable for {provider_id}"
                        )));
                    }
                }
            }
            other => {
                return Err(AssetDetailsError::Unexpected(format!(
                    "Asset details not implemented for provider ExternalIntegrationId.{}",
                    other.as_str()
                )));
            }
        };
        self.details.set(key, details.clone(), DETAILS_TTL);
        Ok(details)
    }

    /// `_coingecko_snapshot_details`.
    async fn snapshot_details(
        &self,
        provider_id: &str,
        currencies: &[String],
    ) -> Option<CryptoAssetDetails> {
        let dataset = self
            .dataset
            .load(DatasetKey::CoinGecko, LIST_MAX_AGE)
            .await?;
        dataset.coin_by_id(provider_id)?;
        let platforms = self
            .coingecko
            .get_asset_platforms()
            .await
            .unwrap_or_default();
        dataset_details(
            &dataset,
            provider_id,
            currencies,
            ExternalIntegrationId::Coingecko,
            |id| {
                platforms
                    .get(id)
                    .map(|platform| (platform.name.clone(), platform.icon_url.clone()))
            },
        )
    }

    /// `_convert_from_usd`.
    fn convert_from_usd(&self, amount: Dezimal, fiat_iso: &str) -> Option<Dezimal> {
        let fiat = fiat_iso.to_uppercase();
        if fiat == "USD" {
            return Some(amount);
        }
        let matrix = self
            .base_fiat_matrix
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let rate = *matrix.get("USD")?.get(&fiat)?;
        (amount * rate).value().ok()
    }

    /// The DIA path of `get_multiple_prices_by_symbol` for one coin; `None` where
    /// it fails, upon which CoinGecko is asked.
    async fn dia_prices(
        &self,
        symbol: &str,
        fiat_isos: &[String],
        timeout: Option<Duration>,
    ) -> Option<PriceMap> {
        let usd_price = match self.dia.get_price(symbol, timeout).await {
            Ok(price) if price > Dezimal::ZERO => price,
            Ok(_) => {
                tracing::warn!(symbol, "DIA returned a non-positive price");
                return None;
            }
            Err(error) => {
                tracing::warn!(symbol, %error, "DIA price fetch failed");
                return None;
            }
        };
        let mut prices = IndexMap::new();
        for fiat_iso in fiat_isos {
            let Some(converted) = self.convert_from_usd(usd_price, fiat_iso) else {
                tracing::warn!(symbol, fiat_iso, "no USD conversion available");
                return None;
            };
            prices.insert(fiat_iso.clone(), converted);
        }
        Some(IndexMap::from([(symbol.to_owned(), prices)]))
    }

    async fn multiple_prices_by_symbol(
        &self,
        symbols: Vec<String>,
        fiat_isos: Vec<String>,
        timeout: Option<Duration>,
    ) -> PriceMap {
        let key = format!(
            "crypto_multi_price:{}_{}",
            sorted_join(symbols.iter().cloned()).to_uppercase(),
            sorted_join(fiat_isos.iter().cloned()).to_uppercase()
        );
        if let Some(cached) = self.by_symbol.get(&key) {
            return cached;
        }
        let result = self.fetch_by_symbol(&symbols, &fiat_isos, timeout).await;
        if !result.is_empty() {
            self.by_symbol.set(key, result.clone(), PRICE_CACHE_TTL);
        }
        result
    }

    async fn fetch_by_symbol(
        &self,
        symbols: &[String],
        fiat_isos: &[String],
        timeout: Option<Duration>,
    ) -> PriceMap {
        if let [symbol] = symbols
            && DiaClient::supports_symbol(symbol)
            && let Some(prices) = self.dia_prices(symbol, fiat_isos, timeout).await
        {
            return prices;
        }
        let mut result = PriceMap::new();
        let unavailable = match self.coingecko.get_prices(symbols, fiat_isos, timeout).await {
            Ok(prices) => {
                let empty = prices.is_empty();
                result.extend(prices);
                empty
            }
            Err(error) => {
                tracing::warn!(%error, "CoinGecko prices fetch failed");
                true
            }
        };
        if unavailable {
            let fallback = match self
                .dataset
                .load(DatasetKey::CoinGecko, PRICE_MAX_AGE)
                .await
            {
                Some(dataset) => dataset.prices_by_symbols(symbols, fiat_isos),
                None => self
                    .dataset
                    .load(DatasetKey::CoinMarketCap, PRICE_MAX_AGE)
                    .await
                    .map(|dataset| dataset.prices_by_symbols(symbols, fiat_isos))
                    .unwrap_or_default(),
            };
            for (symbol, prices) in fallback {
                result.entry(symbol).or_insert(prices);
            }
        }
        result
    }

    async fn prices_by_addresses(
        &self,
        addresses: Vec<String>,
        fiat_isos: Vec<String>,
        timeout: Option<Duration>,
    ) -> PriceMap {
        let key = format!(
            "crypto_addr_price:{}_{}",
            sorted_join(addresses.iter().map(|address| address.to_lowercase())),
            sorted_join(fiat_isos.iter().map(|fiat| fiat.to_uppercase()))
        );
        if let Some(cached) = self.by_address.get(&key) {
            return cached;
        }
        let mut result = PriceMap::new();
        let unavailable = match self
            .coingecko
            .get_prices_by_addresses(&addresses, &fiat_isos, timeout.unwrap_or(COINGECKO_TIMEOUT))
            .await
        {
            Ok(prices) => {
                let empty = prices.is_empty();
                result = prices;
                empty
            }
            Err(error) => {
                tracing::warn!(%error, "CoinGecko address prices fetch failed");
                true
            }
        };
        if unavailable {
            let fallback = match self
                .dataset
                .load(DatasetKey::CoinGecko, PRICE_MAX_AGE)
                .await
            {
                Some(dataset) => dataset.prices_by_addresses(&addresses, &fiat_isos),
                None => self
                    .dataset
                    .load(DatasetKey::CoinMarketCap, PRICE_MAX_AGE)
                    .await
                    .map(|dataset| dataset.prices_by_addresses(&addresses, &fiat_isos))
                    .unwrap_or_default(),
            };
            for (address, prices) in fallback {
                result.entry(address).or_insert(prices);
            }
        }
        if !result.is_empty() {
            self.by_address.set(key, result.clone(), PRICE_CACHE_TTL);
        }
        result
    }
}

/// The platforms of a dataset coin with an address, named by `info`.
fn dataset_platforms(
    platforms: &IndexMap<String, String>,
    info: impl Fn(&str) -> Option<(String, Option<String>)>,
) -> Vec<CryptoAssetPlatform> {
    platforms
        .iter()
        .filter(|(id, address)| !id.is_empty() && !address.is_empty())
        .map(|(id, address)| {
            let known = info(id);
            CryptoAssetPlatform {
                provider_id: id.clone(),
                name: known
                    .as_ref()
                    .map_or_else(|| id.clone(), |(name, _)| name.clone()),
                contract_address: Some(address.clone()),
                icon_url: known.and_then(|(_, icon)| icon),
                related_entity_id: None,
            }
        })
        .collect()
}

/// The details of a dataset coin, as `_coingecko_snapshot_details` and
/// `CoinMarketCapDatasetClient.get_asset_details` build them.
fn dataset_details(
    dataset: &dataset::CryptoDataset,
    provider_id: &str,
    currencies: &[String],
    provider: ExternalIntegrationId,
    info: impl Fn(&str) -> Option<(String, Option<String>)>,
) -> Option<CryptoAssetDetails> {
    let coin = dataset.coin_by_id(provider_id)?;
    let platforms = dataset_platforms(&coin.platforms, info);
    let price = currencies
        .iter()
        .map(|currency| currency.to_uppercase())
        .filter_map(|currency| coin.prices.get(&currency).map(|price| (currency, *price)))
        .collect();
    Some(CryptoAssetDetails {
        name: coin.name.clone(),
        symbol: coin.symbol.to_uppercase(),
        r#type: if platforms.is_empty() {
            CryptoCurrencyType::Native
        } else {
            CryptoCurrencyType::Token
        },
        platforms,
        provider,
        provider_id: coin.id.clone(),
        price,
        icon_url: coin.icon_url.clone(),
    })
}

impl CryptoAssetInfoProvider for CryptoAssetInfoClient {
    fn asset_lookup(
        &self,
        symbol: Option<String>,
        name: Option<String>,
    ) -> BoxFuture<'_, Vec<AvailableCryptoAsset>> {
        Box::pin(self.lookup(symbol, name))
    }

    fn get_asset_details(
        &self,
        provider_id: String,
        currencies: Vec<String>,
        provider: ExternalIntegrationId,
    ) -> BoxFuture<'_, Result<CryptoAssetDetails, AssetDetailsError>> {
        Box::pin(self.details(provider_id, currencies, provider))
    }

    fn get_native_entity_by_platform(
        &self,
        provider_id: &str,
        provider: ExternalIntegrationId,
    ) -> Option<Entity> {
        if provider != ExternalIntegrationId::Coingecko {
            return None;
        }
        let native = match provider_id {
            "bitcoin" => BITCOIN,
            "ethereum" => ETHEREUM,
            "binance-smart-chain" => BSC,
            "tron" => TRON,
            "litecoin" => LITECOIN,
            _ => return None,
        };
        Some(native.entity())
    }
}

impl CryptoPriceProvider for CryptoAssetInfoClient {
    fn set_base_fiat_rates(&self, rates: &ExchangeRates) {
        *self
            .base_fiat_matrix
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = rates.clone();
    }

    fn get_multiple_prices_by_symbol(
        &self,
        symbols: Vec<String>,
        fiat_isos: Vec<String>,
        timeout: Option<Duration>,
    ) -> BoxFuture<'_, Result<PriceMap, ProviderError>> {
        Box::pin(async move {
            Ok(self
                .multiple_prices_by_symbol(symbols, fiat_isos, timeout)
                .await)
        })
    }

    fn get_prices_by_addresses(
        &self,
        addresses: Vec<String>,
        fiat_isos: Vec<String>,
        timeout: Option<Duration>,
    ) -> BoxFuture<'_, Result<PriceMap, ProviderError>> {
        Box::pin(async move {
            Ok(self
                .prices_by_addresses(addresses, fiat_isos, timeout)
                .await)
        })
    }
}
