// SPDX-License-Identifier: AGPL-3.0-only

//! The price half of `coingecko_client.py` and `dia_client.py`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use core_app::ports::market::{AssetDetailsError, PriceMap, ProviderError};
use core_domain::Dezimal;
use core_domain::crypto::{
    AvailableCryptoAsset, CryptoAssetDetails, CryptoAssetPlatform, CryptoCurrencyType,
    CryptoPlatform,
};
use core_domain::external_integration::ExternalIntegrationId;
use indexmap::IndexMap;
use infra_http::backoff::{Backoff, send_with_backoff};
use infra_http::{Client, Request};
use serde_json::Value;

use crate::crypto::dataset::{CryptoDatasetClient, DatasetKey, LIST_MAX_AGE, now_micros};
use core_domain::pyjson::{self, PyJson};

/// `DIAClient.SYMBOLS`.
const DIA_SYMBOLS: [&str; 21] = [
    "BTC", "ETH", "LTC", "TRX", "BNB", "USDT", "USDC", "SOL", "ADA", "DOGE", "DOT", "XRP", "XMR",
    "AVAX", "POL", "MATIC", "LINK", "ATOM", "UNI", "XLM", "FTM",
];
/// `DIAClient.DEFAULT_TIMEOUT`.
const DIA_TIMEOUT: Duration = Duration::from_secs(6);

/// `DIAClient`: quotations in US dollars.
#[derive(Debug, Clone)]
pub struct DiaClient {
    http: Client,
    base_url: String,
}

impl DiaClient {
    pub fn new(http: Client, base_url: String) -> Self {
        DiaClient { http, base_url }
    }

    /// `supports_symbol`.
    pub fn supports_symbol(symbol: &str) -> bool {
        DIA_SYMBOLS.contains(&symbol.to_uppercase().as_str())
    }

    /// `get_price`: the `Price` of the quotation.
    pub async fn get_price(
        &self,
        symbol: &str,
        timeout: Option<Duration>,
    ) -> Result<Dezimal, ProviderError> {
        let url = format!("{}/quotation/{}", self.base_url, symbol.to_uppercase());
        let failure = |error: infra_http::Error| ProviderError(error.to_string());
        let response = self
            .http
            .send(&Request::get(url).timeout(timeout.unwrap_or(DIA_TIMEOUT)))
            .await
            .map_err(failure)?;
        if !response.is_success() {
            tracing::error!(status = response.status, "error response from DIA");
        }
        let data = response
            .error_for_status()
            .map_err(failure)?
            .json_value()
            .map_err(failure)?;
        let price = data
            .as_object()
            .ok_or_else(|| ProviderError("unexpected DIA quotation".to_owned()))?
            .get("Price")
            .filter(|price| !price.is_null())
            .ok_or_else(|| {
                ProviderError(format!("DIA quotation for {symbol} missing Price field"))
            })?;
        pyjson::dezimal(price).ok_or_else(|| ProviderError("an invalid DIA price".to_owned()))
    }
}

/// `CoinGeckoClient.TIMEOUT`.
pub const COINGECKO_TIMEOUT: Duration = Duration::from_secs(10);
/// `CHUNK_SIZE`.
const CHUNK_SIZE: usize = 50;
/// `CACHE_MAX_AGE_DAYS`.
const COIN_LIST_MAX_AGE_MICROS: i64 = 5 * 24 * 60 * 60 * 1_000_000;
/// The bound on the coin list.
const MAX_COIN_LIST_BYTES: usize = 128 * 1024 * 1024;

/// The coin id of each address, and the time of the list it was built from.
type AddressIndex = (Arc<HashMap<String, String>>, Option<i64>);

#[derive(Debug, Default)]
struct CoinList {
    list: Option<Arc<Vec<PyJson>>>,
    updated_micros: Option<i64>,
    index: Option<AddressIndex>,
    platforms: Option<Arc<Vec<PyJson>>>,
    platforms_updated_micros: Option<i64>,
}

/// The price half of `CoinGeckoClient`.
#[derive(Debug)]
pub struct CoinGeckoClient {
    http: Client,
    base_url: String,
    cooldown: Duration,
    dataset: Arc<CryptoDatasetClient>,
    coin_list: Mutex<CoinList>,
}

/// `_dedupe_items(items, case_insensitive=True)`: stripped, not empty, the first
/// spelling of each.
fn dedupe(items: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    items
        .iter()
        .map(|item| item.trim())
        .filter(|item| !item.is_empty() && seen.insert(item.to_lowercase()))
        .map(str::to_owned)
        .collect()
}

/// `_convert_prices`: the prices of an object that `Dezimal` reads, by the
/// upper-cased currency.
fn convert_prices(prices: &Value) -> IndexMap<String, Dezimal> {
    let Some(prices) = prices.as_object() else {
        return IndexMap::new();
    };
    prices
        .iter()
        .filter_map(|(currency, value)| Some((currency.to_uppercase(), pyjson::dezimal(value)?)))
        .collect()
}

impl CoinGeckoClient {
    pub fn new(
        http: Client,
        base_url: String,
        cooldown: Duration,
        dataset: Arc<CryptoDatasetClient>,
    ) -> Self {
        CoinGeckoClient {
            http,
            base_url,
            cooldown,
            dataset,
            coin_list: Mutex::new(CoinList::default()),
        }
    }

    fn coin_list(&self) -> std::sync::MutexGuard<'_, CoinList> {
        self.coin_list
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The request of `_fetch` through the backoff (5 retries, base 2.75,
    /// factor 1.6, a second of cooldown before each attempt).
    async fn send(
        &self,
        path: &str,
        params: &[(&str, String)],
        timeout: Option<Duration>,
        max_body: Option<usize>,
    ) -> Result<infra_http::Response, infra_http::Error> {
        let mut request = Request::get(format!("{}{path}", self.base_url));
        for (name, value) in params {
            request = request.query(name, value);
        }
        if let Some(timeout) = timeout {
            request = request.timeout(timeout);
        }
        if let Some(limit) = max_body {
            request = request.max_body(limit);
        }
        let backoff = Backoff {
            max_retries: 5,
            exponent_base: 2.75,
            factor: 1.6,
            cooldown: Some(self.cooldown),
            ..Backoff::default()
        };
        send_with_backoff(&self.http, &request, &backoff, None).await
    }

    /// `_fetch`: an answer that is not `2xx` fails, as each of Python's
    /// exceptions does.
    async fn fetch_typed(
        &self,
        path: &str,
        params: &[(&str, String)],
        timeout: Option<Duration>,
        max_body: Option<usize>,
    ) -> Result<PyJson, AssetDetailsError> {
        let response = self
            .send(path, params, timeout, max_body)
            .await
            .map_err(|error| AssetDetailsError::Unexpected(error.to_string()))?;
        match response.status {
            200..=299 => PyJson::parse(&response.body)
                .map_err(|error| AssetDetailsError::InvalidValue(error.to_string())),
            429 => Err(AssetDetailsError::TooManyRequests),
            401 | 403 => Err(AssetDetailsError::InvalidCredentials),
            400 => Err(AssetDetailsError::InvalidValue(
                "Invalid request to CoinGecko API".to_owned(),
            )),
            status => {
                tracing::error!(status, "unexpected CoinGecko response");
                Err(AssetDetailsError::Unexpected(
                    infra_http::Error::Status {
                        url: response.url,
                        status,
                    }
                    .to_string(),
                ))
            }
        }
    }

    /// `_fetch` for the prices.
    async fn fetch(
        &self,
        path: &str,
        params: &[(&str, String)],
        timeout: Option<Duration>,
        max_body: Option<usize>,
    ) -> Result<Value, ProviderError> {
        self.fetch_typed(path, params, timeout, max_body)
            .await
            .map(|value| value.to_value())
            .map_err(|error| ProviderError(error.to_string()))
    }

    /// `_fetch_simple_price` of each chunk, merged (`_merge_prices_map`).
    async fn simple_prices(
        &self,
        values: &[String],
        vs_param: &str,
        timeout: Option<Duration>,
        identifier: &str,
        upper_keys: bool,
    ) -> Result<PriceMap, ProviderError> {
        let mut result = PriceMap::new();
        for chunk in values.chunks(CHUNK_SIZE) {
            let joined: Vec<String> = chunk.iter().map(|value| value.to_lowercase()).collect();
            let params = [
                ("vs_currencies", vs_param.to_owned()),
                (identifier, joined.join(",")),
                ("precision", "full".to_owned()),
            ];
            let raw = self.fetch("/simple/price", &params, timeout, None).await?;
            let raw = raw
                .as_object()
                .ok_or_else(|| ProviderError("unexpected CoinGecko prices".to_owned()))?;
            for (key, prices) in raw {
                let converted = convert_prices(prices);
                if !converted.is_empty() {
                    let key = if upper_keys {
                        key.to_uppercase()
                    } else {
                        key.clone()
                    };
                    result.insert(key, converted);
                }
            }
        }
        Ok(result)
    }

    /// `get_prices(symbols=None, coin_ids=...)`: `_aggregate_prices_by_ids`.
    async fn prices_by_ids(
        &self,
        ids: &[String],
        vs_currencies: &[String],
        timeout: Option<Duration>,
    ) -> Result<PriceMap, ProviderError> {
        let ids = dedupe(ids);
        if ids.is_empty() || vs_currencies.is_empty() {
            return Err(ProviderError("missing ids or currencies".to_owned()));
        }
        let vs_param = vs_param(vs_currencies);
        self.simple_prices(&ids, &vs_param, timeout, "ids", false)
            .await
    }

    /// `get_prices(symbols, vs_currencies)`: by the id of the dataset's dominant
    /// coin where the ticker is known, else by the `symbols` parameter.
    pub async fn get_prices(
        &self,
        symbols: &[String],
        vs_currencies: &[String],
        timeout: Option<Duration>,
    ) -> Result<PriceMap, ProviderError> {
        let deduped = dedupe(symbols);
        if deduped.is_empty() || vs_currencies.is_empty() {
            return Err(ProviderError("missing symbols or currencies".to_owned()));
        }
        let vs_param = vs_param(vs_currencies);
        let dataset = self.dataset.load(DatasetKey::CoinGecko, LIST_MAX_AGE).await;
        let mut symbol_by_id: IndexMap<String, String> = IndexMap::new();
        let mut unresolved = Vec::new();
        for symbol in &deduped {
            let coin_id = dataset.as_ref().and_then(|dataset| {
                dataset
                    .coins_by_symbol(symbol)
                    .find(|coin| !coin.prices.is_empty() && !coin.id.is_empty())
                    .map(|coin| coin.id.clone())
            });
            match coin_id {
                Some(id) => {
                    symbol_by_id
                        .entry(id.to_lowercase())
                        .or_insert_with(|| symbol.trim().to_uppercase());
                }
                None => unresolved.push(symbol.clone()),
            }
        }
        let mut result = PriceMap::new();
        if !symbol_by_id.is_empty() {
            let ids: Vec<String> = symbol_by_id.keys().cloned().collect();
            let by_id = self
                .simple_prices(&dedupe(&ids), &vs_param, timeout, "ids", false)
                .await?;
            for (coin_id, prices) in by_id {
                if let Some(symbol) = symbol_by_id.get(&coin_id.trim().to_lowercase()) {
                    result.insert(symbol.clone(), prices);
                }
            }
        }
        if !unresolved.is_empty() {
            let by_symbol = self
                .simple_prices(&unresolved, &vs_param, timeout, "symbols", true)
                .await?;
            result.extend(by_symbol);
        }
        Ok(result)
    }

    /// `_load_coin_list_cache` and `_load_platforms_cache`: the dataset's coin
    /// list or platforms, if there is a dataset.
    async fn load_from_dataset(&self, platforms: bool) {
        if let Some(dataset) = self.dataset.load(DatasetKey::CoinGecko, LIST_MAX_AGE).await {
            let mut state = self.coin_list();
            if platforms {
                state.platforms = Some(Arc::new(dataset.to_coingecko_platforms()));
                state.platforms_updated_micros = Some(dataset.updated_at_micros);
            } else {
                state.list = Some(Arc::new(dataset.to_coingecko_coins()));
                state.updated_micros = Some(dataset.updated_at_micros);
            }
        }
    }

    /// The cached coin list or platforms while not empty and younger than five
    /// days.
    fn valid(&self, platforms: bool) -> Option<Arc<Vec<PyJson>>> {
        let state = self.coin_list();
        let (list, updated) = if platforms {
            (&state.platforms, state.platforms_updated_micros)
        } else {
            (&state.list, state.updated_micros)
        };
        let list = list.as_ref().filter(|list| !list.is_empty())?;
        (now_micros() - updated? < COIN_LIST_MAX_AGE_MICROS).then(|| Arc::clone(list))
    }

    /// `_get_coin_list` and the list of `get_asset_platforms`: the cached one,
    /// else the dataset's, else CoinGecko's, else the stale one.
    async fn cached_list(&self, platforms: bool) -> Arc<Vec<PyJson>> {
        if let Some(list) = self.valid(platforms) {
            return list;
        }
        self.load_from_dataset(platforms).await;
        if let Some(list) = self.valid(platforms) {
            return list;
        }
        let stale = || {
            let state = self.coin_list();
            let list = if platforms {
                &state.platforms
            } else {
                &state.list
            };
            list.clone().unwrap_or_default()
        };
        let fetched = if platforms {
            self.fetch_typed("/asset_platforms", &[], Some(COINGECKO_TIMEOUT), None)
                .await
        } else {
            let params = [("include_platform", "true".to_owned())];
            self.fetch_typed(
                "/coins/list",
                &params,
                Some(COINGECKO_TIMEOUT),
                Some(MAX_COIN_LIST_BYTES),
            )
            .await
        };
        match fetched {
            Ok(PyJson::Array(list)) => {
                let list = Arc::new(list);
                let mut state = self.coin_list();
                if platforms {
                    state.platforms = Some(Arc::clone(&list));
                    state.platforms_updated_micros = Some(now_micros());
                } else {
                    state.list = Some(Arc::clone(&list));
                    state.updated_micros = Some(now_micros());
                }
                list
            }
            Ok(_) => {
                tracing::warn!(platforms, "unexpected CoinGecko list, expected a list");
                stale()
            }
            Err(error) => {
                tracing::error!(%error, platforms, "failed to fetch a list from CoinGecko");
                stale()
            }
        }
    }

    async fn get_coin_list(&self) -> Arc<Vec<PyJson>> {
        self.cached_list(false).await
    }

    /// `get_asset_platforms`: the platforms by id, the last of an id winning.
    pub async fn get_asset_platforms(
        &self,
    ) -> Result<HashMap<String, CryptoPlatform>, ProviderError> {
        let list = self.cached_list(true).await;
        let mut index = HashMap::new();
        for platform in list.iter() {
            let Some(id) = platform.get("id").filter(|id| id.truthy()) else {
                continue;
            };
            let id = id
                .as_str()
                .ok_or_else(|| ProviderError("a platform id that is not a string".to_owned()))?;
            let image = platform.get("image").filter(|image| image.truthy());
            let icon = image
                .and_then(|image| {
                    image
                        .get("large")
                        .filter(|icon| icon.truthy())
                        .or_else(|| image.get("small"))
                })
                .filter(|icon| !icon.is_null());
            let name = match platform.get("name") {
                None => id.to_owned(),
                Some(PyJson::String(name)) => name.clone(),
                Some(_) => {
                    return Err(ProviderError(
                        "a platform name that is not a string".to_owned(),
                    ));
                }
            };
            let icon_url = match icon {
                None => None,
                Some(PyJson::String(icon)) => Some(icon.clone()),
                Some(_) => {
                    return Err(ProviderError(
                        "a platform icon that is not a string".to_owned(),
                    ));
                }
            };
            index.insert(
                id.to_owned(),
                CryptoPlatform {
                    provider_id: id.to_owned(),
                    name,
                    icon_url,
                },
            );
        }
        Ok(index)
    }

    /// `_get_coin_address_index`: the coin id of each platform address, the first
    /// coin of an address winning.
    async fn coin_address_index(&self) -> Arc<HashMap<String, String>> {
        let list = self.get_coin_list().await;
        let mut state = self.coin_list();
        if let Some((index, built_from)) = &state.index
            && *built_from == state.updated_micros
        {
            return Arc::clone(index);
        }
        let mut index: HashMap<String, String> = HashMap::new();
        for coin in list.iter() {
            let Some(id) = coin
                .get("id")
                .and_then(PyJson::as_str)
                .filter(|id| !id.is_empty())
            else {
                continue;
            };
            let Some(platforms) = coin.get("platforms").and_then(PyJson::as_object) else {
                continue;
            };
            for address in platforms.iter().filter_map(|(_, address)| address.as_str()) {
                let normalized = address.trim().to_lowercase();
                if !normalized.is_empty() {
                    index.entry(normalized).or_insert_with(|| id.to_owned());
                }
            }
        }
        let index = Arc::new(index);
        state.index = Some((Arc::clone(&index), state.updated_micros));
        index
    }

    /// `asset_lookup`: the coins whose symbol, or else name, starts with the
    /// query, in the order of the coin list.
    pub async fn asset_lookup(
        &self,
        symbol: Option<&str>,
        name: Option<&str>,
    ) -> Result<Vec<AvailableCryptoAsset>, ProviderError> {
        let symbol = symbol.filter(|symbol| !symbol.is_empty());
        let name = name.filter(|name| !name.is_empty());
        let Some(query) = symbol.or(name) else {
            return Ok(Vec::new());
        };
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let list = self.get_coin_list().await;
        let platforms = self.get_asset_platforms().await?;
        let mut matches = Vec::new();
        let key = if symbol.is_some() { "symbol" } else { "name" };
        for coin in list.iter() {
            let field = match coin.get(key) {
                Some(value) if value.truthy() => value
                    .as_str()
                    .ok_or_else(|| ProviderError("a coin field that is not a string".to_owned()))?,
                _ => "",
            };
            if field.to_lowercase().starts_with(&query) {
                matches.push(available_asset(coin, &platforms)?);
            }
        }
        Ok(matches)
    }

    /// `get_asset_details`: `/coins/{id}` with its platforms and prices.
    pub async fn get_asset_details(
        &self,
        provider_id: &str,
        currencies: &[String],
    ) -> Result<CryptoAssetDetails, AssetDetailsError> {
        let params = [
            ("community_data", "false".to_owned()),
            ("developer_data", "false".to_owned()),
            ("tickers", "false".to_owned()),
            ("localization", "false".to_owned()),
        ];
        let data = self
            .fetch_typed(
                &format!("/coins/{provider_id}"),
                &params,
                Some(COINGECKO_TIMEOUT),
                None,
            )
            .await?;
        if data.as_object().is_none() {
            return Err(AssetDetailsError::Unexpected(
                "'list' object has no attribute 'get'".to_owned(),
            ));
        }
        let platforms = self
            .get_asset_platforms()
            .await
            .map_err(|error| AssetDetailsError::Unexpected(error.0))?;
        let unexpected = |what: &str| AssetDetailsError::Unexpected(what.to_owned());
        let enriched = platforms_of(data.get("platforms"), &platforms)
            .map_err(|error| AssetDetailsError::Unexpected(error.0))?;
        let image = data.get("image").filter(|image| image.truthy());
        let icon_url = match image.and_then(|image| {
            image
                .get("large")
                .filter(|icon| icon.truthy())
                .or_else(|| image.get("small").filter(|icon| icon.truthy()))
        }) {
            None => None,
            Some(PyJson::String(icon)) => Some(icon.clone()),
            Some(_) => return Err(unexpected("an icon that is not a string")),
        };
        let current = data
            .get("market_data")
            .filter(|market| market.truthy())
            .and_then(|market| market.get("current_price"))
            .filter(|prices| prices.truthy());
        let mut price = IndexMap::new();
        for currency in currencies {
            if let Some(value) = current.and_then(|prices| prices.get(&currency.to_lowercase()))
                && let Some(value) = pyjson::dezimal(&value.to_value())
            {
                price.insert(currency.to_uppercase(), value);
            }
        }
        let text = |value: Option<&PyJson>, default: &str| match value {
            None => Ok(default.to_owned()),
            Some(PyJson::String(text)) => Ok(text.clone()),
            Some(_) => Err(unexpected("a field that is not a string")),
        };
        let symbol = match data.get("symbol") {
            Some(value) if value.truthy() => text(Some(value), "")?,
            _ => String::new(),
        };
        Ok(CryptoAssetDetails {
            name: text(data.get("name"), "")?,
            symbol: symbol.to_uppercase(),
            r#type: if enriched.is_empty() {
                CryptoCurrencyType::Native
            } else {
                CryptoCurrencyType::Token
            },
            platforms: enriched,
            provider: ExternalIntegrationId::Coingecko,
            provider_id: text(data.get("id"), provider_id)?,
            price,
            icon_url,
        })
    }

    /// `get_prices_by_addresses`: the coin of each address from the coin list,
    /// then the prices of those coins by id.
    pub async fn get_prices_by_addresses(
        &self,
        addresses: &[String],
        vs_currencies: &[String],
        timeout: Duration,
    ) -> Result<PriceMap, ProviderError> {
        let mut seen = HashSet::new();
        let normalized: Vec<String> = addresses
            .iter()
            .map(|address| address.trim().to_lowercase())
            .filter(|address| !address.is_empty() && seen.insert(address.clone()))
            .collect();
        if normalized.is_empty() {
            return Ok(PriceMap::new());
        }
        let index = self.coin_address_index().await;
        let mut id_to_addresses: IndexMap<String, Vec<String>> = IndexMap::new();
        for address in &normalized {
            if let Some(id) = index.get(address) {
                id_to_addresses
                    .entry(id.clone())
                    .or_default()
                    .push(address.clone());
            }
        }
        if id_to_addresses.is_empty() {
            return Ok(PriceMap::new());
        }
        let ids: Vec<String> = id_to_addresses.keys().cloned().collect();
        let prices_by_id = self
            .prices_by_ids(&ids, vs_currencies, Some(timeout))
            .await?;
        let mut result = PriceMap::new();
        for (id, addresses) in id_to_addresses {
            let Some(prices) = prices_by_id.get(&id).filter(|prices| !prices.is_empty()) else {
                continue;
            };
            for address in addresses {
                result.insert(address, prices.clone());
            }
        }
        Ok(result)
    }
}

/// `_map_coin_to_available_asset` and `_extract_platforms`: the platforms with
/// an address, in their order, named by the index.
pub(crate) fn platforms_of(
    raw: Option<&PyJson>,
    index: &HashMap<String, CryptoPlatform>,
) -> Result<Vec<CryptoAssetPlatform>, ProviderError> {
    let Some(raw) = raw.filter(|raw| raw.truthy()) else {
        return Ok(Vec::new());
    };
    let entries = raw
        .as_object()
        .ok_or_else(|| ProviderError("platforms that are not an object".to_owned()))?;
    let mut platforms = Vec::new();
    for (id, address) in entries {
        if id.is_empty() || !address.truthy() {
            continue;
        }
        let address = address
            .as_str()
            .ok_or_else(|| ProviderError("an address that is not a string".to_owned()))?;
        let info = index.get(id);
        platforms.push(CryptoAssetPlatform {
            provider_id: id.clone(),
            name: info.map_or_else(|| id.clone(), |info| info.name.clone()),
            contract_address: Some(address.to_owned()),
            icon_url: info.and_then(|info| info.icon_url.clone()),
            related_entity_id: None,
        });
    }
    Ok(platforms)
}

/// `_map_coin_to_available_asset`.
fn available_asset(
    coin: &PyJson,
    index: &HashMap<String, CryptoPlatform>,
) -> Result<AvailableCryptoAsset, ProviderError> {
    let text = |key: &str| match coin.get(key) {
        None => Ok(String::new()),
        Some(PyJson::String(text)) => Ok(text.clone()),
        Some(_) => Err(ProviderError(
            "a coin field that is not a string".to_owned(),
        )),
    };
    let symbol = match coin.get("symbol") {
        Some(value) if value.truthy() => text("symbol")?,
        _ => String::new(),
    };
    Ok(AvailableCryptoAsset {
        name: text("name")?,
        symbol: symbol.to_uppercase(),
        platforms: platforms_of(coin.get("platforms"), index)?,
        provider: ExternalIntegrationId::Coingecko,
        provider_id: text("id")?,
    })
}

/// `",".join(c.lower() for c in vs_currencies)`.
fn vs_param(vs_currencies: &[String]) -> String {
    vs_currencies
        .iter()
        .map(|currency| currency.to_lowercase())
        .collect::<Vec<_>>()
        .join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedupes_case_insensitively() {
        let items = vec![
            " btc".to_owned(),
            "BTC".to_owned(),
            String::new(),
            "Eth".to_owned(),
        ];
        assert_eq!(dedupe(&items), vec!["btc".to_owned(), "Eth".to_owned()]);
        assert!(DiaClient::supports_symbol("matic"));
        assert!(!DiaClient::supports_symbol("FXC"));
    }
}
