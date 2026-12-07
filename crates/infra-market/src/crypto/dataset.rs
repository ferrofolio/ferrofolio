// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `crypto_dataset_client.py` and `file_crypto_dataset_store.py`:
//! snapshots of the coin lists of CoinGecko (`cg`) and CoinMarketCap (`cmc`) with
//! prices, sorted by market cap, from `CRYPTO_DATASET_URL` (none by default) and
//! the copies kept in the data directory (`coingecko.json`, `cmc.json`). They
//! resolve a ticker to its dominant coin and are the fallback of the prices.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use core_domain::Dezimal;
use core_domain::datetime::DateTime;
use indexmap::IndexMap;
use infra_http::{Client, Request};
use serde_json::Value;

use core_domain::pyjson::{self, PyJson};

/// `LIST_MAX_AGE`: how old the coin list may be.
pub const LIST_MAX_AGE: Duration = Duration::from_secs(5 * 24 * 60 * 60);
/// `PRICE_MAX_AGE`: how old the prices of the fallback may be.
pub const PRICE_MAX_AGE: Duration = Duration::from_secs(6 * 60 * 60);
/// `REFRESH_COOLDOWN`: between two downloads of a dataset.
const REFRESH_COOLDOWN: Duration = Duration::from_secs(60 * 60);
/// `CryptoDatasetClient.TIMEOUT`.
const TIMEOUT: Duration = Duration::from_secs(10);
/// The bound on a dataset's size.
const MAX_DATASET_BYTES: usize = 128 * 1024 * 1024;

/// `COINGECKO` and `COINMARKETCAP`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DatasetKey {
    CoinGecko,
    CoinMarketCap,
}

impl DatasetKey {
    fn as_str(self) -> &'static str {
        match self {
            DatasetKey::CoinGecko => "cg",
            DatasetKey::CoinMarketCap => "cmc",
        }
    }

    /// `DATASET_FILENAMES`.
    fn filename(self) -> &'static str {
        match self {
            DatasetKey::CoinGecko => "coingecko.json",
            DatasetKey::CoinMarketCap => "cmc.json",
        }
    }
}

/// The microseconds since 1970 now.
pub(crate) fn now_micros() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_micros()).unwrap_or(i64::MAX)
        })
}

fn micros(duration: Duration) -> i64 {
    i64::try_from(duration.as_micros()).unwrap_or(i64::MAX)
}

/// `CryptoDatasetCoin`, its platforms in the order of the text.
#[derive(Debug, Clone, PartialEq)]
pub struct DatasetCoin {
    pub id: String,
    pub symbol: String,
    pub name: String,
    pub icon_url: Option<String>,
    pub platforms: IndexMap<String, String>,
    pub prices: IndexMap<String, Dezimal>,
}

/// `CryptoDatasetPlatform`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatasetPlatform {
    pub provider_id: String,
    pub name: String,
    pub icon_url: Option<String>,
}

/// `CryptoDataset`.
#[derive(Debug, Clone, PartialEq)]
pub struct CryptoDataset {
    pub updated_at_micros: i64,
    pub coins: Vec<DatasetCoin>,
    pub platforms: IndexMap<String, DatasetPlatform>,
    by_id: HashMap<String, usize>,
    by_symbol: HashMap<String, Vec<usize>>,
    by_address: HashMap<String, usize>,
}

impl CryptoDataset {
    fn new(
        updated_at_micros: i64,
        coins: Vec<DatasetCoin>,
        platforms: IndexMap<String, DatasetPlatform>,
    ) -> Self {
        let mut by_id: HashMap<String, usize> = HashMap::new();
        let mut by_symbol: HashMap<String, Vec<usize>> = HashMap::new();
        let mut by_address: HashMap<String, usize> = HashMap::new();
        for (index, coin) in coins.iter().enumerate() {
            by_id.entry(coin.id.clone()).or_insert(index);
            by_symbol
                .entry(coin.symbol.to_uppercase())
                .or_default()
                .push(index);
            for address in coin.platforms.values() {
                if !address.is_empty() {
                    by_address
                        .entry(address.trim().to_lowercase())
                        .or_insert(index);
                }
            }
        }
        CryptoDataset {
            updated_at_micros,
            coins,
            platforms,
            by_id,
            by_symbol,
            by_address,
        }
    }

    /// `coin_by_id`.
    pub fn coin_by_id(&self, id: &str) -> Option<&DatasetCoin> {
        self.by_id.get(id).and_then(|index| self.coins.get(*index))
    }

    /// `to_coingecko_coin_list`, with the platforms in their order.
    pub fn to_coingecko_coins(&self) -> Vec<PyJson> {
        self.coins
            .iter()
            .map(|coin| {
                PyJson::Object(vec![
                    ("id".to_owned(), PyJson::String(coin.id.clone())),
                    ("symbol".to_owned(), PyJson::String(coin.symbol.clone())),
                    ("name".to_owned(), PyJson::String(coin.name.clone())),
                    (
                        "platforms".to_owned(),
                        PyJson::Object(
                            coin.platforms
                                .iter()
                                .map(|(id, address)| (id.clone(), PyJson::String(address.clone())))
                                .collect(),
                        ),
                    ),
                ])
            })
            .collect()
    }

    /// `to_coingecko_platforms`.
    pub fn to_coingecko_platforms(&self) -> Vec<PyJson> {
        self.platforms
            .values()
            .map(|platform| {
                let image = match &platform.icon_url {
                    Some(icon) => vec![("large".to_owned(), PyJson::String(icon.clone()))],
                    None => Vec::new(),
                };
                PyJson::Object(vec![
                    (
                        "id".to_owned(),
                        PyJson::String(platform.provider_id.clone()),
                    ),
                    ("name".to_owned(), PyJson::String(platform.name.clone())),
                    ("image".to_owned(), PyJson::Object(image)),
                ])
            })
            .collect()
    }

    /// `coins_by_symbol`.
    pub fn coins_by_symbol(&self, symbol: &str) -> impl Iterator<Item = &DatasetCoin> {
        self.by_symbol
            .get(&symbol.trim().to_uppercase())
            .into_iter()
            .flatten()
            .filter_map(|index| self.coins.get(*index))
    }

    /// `coin_by_address`.
    pub fn coin_by_address(&self, address: &str) -> Option<&DatasetCoin> {
        self.by_address
            .get(&address.trim().to_lowercase())
            .and_then(|index| self.coins.get(*index))
    }

    /// `_first_priced`: the dominant coin of a ticker that has prices.
    pub fn first_priced(&self, symbol: &str) -> Option<&DatasetCoin> {
        self.coins_by_symbol(symbol)
            .find(|coin| !coin.prices.is_empty())
    }

    fn wanted_prices(coin: &DatasetCoin, fiats: &[String]) -> IndexMap<String, Dezimal> {
        fiats
            .iter()
            .map(|fiat| fiat.to_uppercase())
            .filter_map(|fiat| coin.prices.get(&fiat).map(|price| (fiat, *price)))
            .collect()
    }

    /// `prices_by_symbols`.
    pub fn prices_by_symbols(
        &self,
        symbols: &[String],
        fiats: &[String],
    ) -> IndexMap<String, IndexMap<String, Dezimal>> {
        let mut result = IndexMap::new();
        for symbol in symbols {
            let Some(coin) = self.first_priced(symbol) else {
                continue;
            };
            let prices = Self::wanted_prices(coin, fiats);
            if !prices.is_empty() {
                result.insert(symbol.trim().to_uppercase(), prices);
            }
        }
        result
    }

    /// `prices_by_addresses`.
    pub fn prices_by_addresses(
        &self,
        addresses: &[String],
        fiats: &[String],
    ) -> IndexMap<String, IndexMap<String, Dezimal>> {
        let mut result = IndexMap::new();
        for raw in addresses {
            let Some(coin) = self.coin_by_address(raw) else {
                continue;
            };
            let prices = Self::wanted_prices(coin, fiats);
            if !prices.is_empty() {
                result.insert(raw.trim().to_lowercase(), prices);
            }
        }
        result
    }
}

/// `str(value)` of a JSON value that is a string or a number.
fn py_str(value: &PyJson) -> Option<String> {
    match value {
        PyJson::String(text) => Some(text.clone()),
        PyJson::Number(number) => {
            let text = number.to_string();
            if text.contains(['.', 'e', 'E']) {
                text.parse::<f64>()
                    .ok()
                    .map(core_domain::pyrepr::repr_float)
            } else {
                Some(text)
            }
        }
        PyJson::Bool(flag) => Some(if *flag { "True" } else { "False" }.to_owned()),
        _ => None,
    }
}

/// Python's truth value of a JSON value.
pub(crate) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number
            .to_string()
            .bytes()
            .take_while(|byte| !matches!(byte, b'e' | b'E'))
            .any(|byte| matches!(byte, b'1'..=b'9')),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// `_expand_icon`: the icon behind the base, `None` for anything but a
/// non-empty string.
fn expand_icon(icon: Option<&PyJson>, base: &str) -> Option<String> {
    let icon = icon?.as_str().filter(|icon| !icon.is_empty())?;
    Some(format!("{base}{icon}"))
}

/// `_build_coin`.
fn build_coin(entry: &PyJson, icon_base: &str) -> Option<DatasetCoin> {
    entry.as_object()?;
    let raw_id = entry.get("i").filter(|id| !id.is_null())?;
    let symbol = entry.get("s").filter(|symbol| symbol.truthy())?;
    let name = entry.get("n").filter(|name| name.truthy())?;
    let mut platforms = IndexMap::new();
    if let Some(PyJson::Object(raw)) = entry.get("pt") {
        for (platform, address) in raw {
            if let PyJson::String(address) = address
                && !platform.is_empty()
                && !address.trim().is_empty()
            {
                platforms.insert(platform.clone(), address.trim().to_owned());
            }
        }
    }
    let mut prices = IndexMap::new();
    if let Some(PyJson::Object(raw)) = entry.get("p") {
        for (fiat, value) in raw {
            if let Some(price) = pyjson::dezimal(&value.to_value()) {
                prices.insert(fiat.to_uppercase(), price);
            }
        }
    }
    Some(DatasetCoin {
        id: py_str(raw_id)?,
        symbol: py_str(symbol)?,
        name: py_str(name)?,
        icon_url: expand_icon(entry.get("ic"), icon_base),
        platforms,
        prices,
    })
}

/// `_parse_updated_at`: an ISO time, `Z` read as UTC and a time without an
/// offset as UTC; now where it is missing or unreadable.
fn parse_updated_at(raw: Option<&PyJson>) -> i64 {
    let parsed = raw
        .and_then(PyJson::as_str)
        .filter(|text| !text.is_empty())
        .and_then(|text| DateTime::from_isoformat(&text.replace('Z', "+00:00")).ok())
        .and_then(|time| match time.timestamp_micros() {
            Some(micros) => Some(micros),
            None => time
                .localize(&jiff::tz::TimeZone::UTC)
                .ok()?
                .timestamp_micros(),
        })
        .and_then(|micros| i64::try_from(micros).ok());
    parsed.unwrap_or_else(now_micros)
}

/// The base of the icons of a dataset: `raw.get(key) or ""`.
fn icon_base(raw: &PyJson, key: &str) -> String {
    match raw.get(key) {
        Some(PyJson::String(base)) => base.clone(),
        _ => String::new(),
    }
}

/// `_build`: `None` for a payload without coins.
pub fn build_dataset(raw: &PyJson) -> Option<CryptoDataset> {
    raw.as_object()?;
    let coins_raw = raw
        .get("coins")?
        .as_array()
        .filter(|coins| !coins.is_empty())?;
    let coin_base = icon_base(raw, "coin_icon_base");
    let platform_base = icon_base(raw, "platform_icon_base");
    let updated_at = parse_updated_at(raw.get("updated_at"));
    let coins: Vec<DatasetCoin> = coins_raw
        .iter()
        .filter_map(|coin| build_coin(coin, &coin_base))
        .collect();
    if coins.is_empty() {
        return None;
    }
    let mut platforms = IndexMap::new();
    if let Some(PyJson::Object(raw_platforms)) = raw.get("platforms") {
        for (id, data) in raw_platforms {
            if id.is_empty() || data.as_object().is_none() {
                continue;
            }
            let name = data
                .get("n")
                .filter(|name| name.truthy())
                .and_then(py_str)
                .unwrap_or_else(|| id.clone());
            platforms.insert(
                id.clone(),
                DatasetPlatform {
                    provider_id: id.clone(),
                    name,
                    icon_url: expand_icon(data.get("ic"), &platform_base),
                },
            );
        }
    }
    Some(CryptoDataset::new(updated_at, coins, platforms))
}

#[derive(Debug, Default)]
struct State {
    datasets: HashMap<DatasetKey, Arc<CryptoDataset>>,
    last_attempt: HashMap<DatasetKey, i64>,
}

/// `CryptoDatasetClient` with its file store.
#[derive(Debug)]
pub struct CryptoDatasetClient {
    http: Client,
    base_url: Option<String>,
    store: Option<PathBuf>,
    state: Mutex<State>,
    refresh: tokio::sync::Mutex<()>,
}

impl CryptoDatasetClient {
    pub fn new(http: Client, base_url: Option<String>, store: Option<PathBuf>) -> Self {
        CryptoDatasetClient {
            http,
            base_url,
            store,
            state: Mutex::new(State::default()),
            refresh: tokio::sync::Mutex::new(()),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_fresh(dataset: &CryptoDataset, max_age: Duration) -> bool {
        now_micros() - dataset.updated_at_micros < micros(max_age)
    }

    /// `load_coingecko` and `load_coinmarketcap`: the dataset in memory if fresh,
    /// else the stored copy if fresh, else a download, else whatever is known.
    pub async fn load(&self, key: DatasetKey, max_age: Duration) -> Option<Arc<CryptoDataset>> {
        let mut cached = self.state().datasets.get(&key).cloned();
        if let Some(dataset) = &cached
            && Self::is_fresh(dataset, max_age)
        {
            return cached;
        }
        if cached.is_none()
            && let Some(stored) = self.load_from_store(key)
        {
            let stored = Arc::new(stored);
            self.state().datasets.insert(key, Arc::clone(&stored));
            if Self::is_fresh(&stored, max_age) {
                return Some(stored);
            }
            cached = Some(stored);
        }
        self.refresh(key, max_age, cached).await
    }

    async fn refresh(
        &self,
        key: DatasetKey,
        max_age: Duration,
        current: Option<Arc<CryptoDataset>>,
    ) -> Option<Arc<CryptoDataset>> {
        let _guard = self.refresh.lock().await;
        let latest = self.state().datasets.get(&key).cloned().or(current);
        if let Some(dataset) = &latest
            && Self::is_fresh(dataset, max_age)
        {
            return latest;
        }
        let now = now_micros();
        {
            let mut state = self.state();
            if state
                .last_attempt
                .get(&key)
                .is_some_and(|last| now - last < micros(REFRESH_COOLDOWN))
            {
                return latest;
            }
            state.last_attempt.insert(key, now);
        }
        if let Some((text, raw)) = self.fetch_remote(key).await
            && let Some(dataset) = build_dataset(&raw)
        {
            let dataset = Arc::new(dataset);
            self.state().datasets.insert(key, Arc::clone(&dataset));
            self.persist(key, &text);
            return Some(dataset);
        }
        self.state().datasets.get(&key).cloned().or(latest)
    }

    async fn fetch_remote(&self, key: DatasetKey) -> Option<(String, PyJson)> {
        let base_url = self.base_url.as_ref()?;
        let url = format!("{base_url}/{}/list.json", key.as_str());
        let request = Request::get(url)
            .timeout(TIMEOUT)
            .max_body(MAX_DATASET_BYTES);
        let response = match self.http.send(&request).await {
            Ok(response) => response,
            Err(error) => {
                tracing::error!(%error, dataset = key.as_str(), "failed fetching a crypto dataset");
                return None;
            }
        };
        if !response.is_success() {
            tracing::error!(
                status = response.status,
                dataset = key.as_str(),
                "error fetching a crypto dataset"
            );
            return None;
        }
        match PyJson::parse(&response.body) {
            Ok(raw) => Some((response.text(), raw)),
            Err(error) => {
                tracing::error!(%error, dataset = key.as_str(), "failed decoding a crypto dataset");
                None
            }
        }
    }

    fn path(&self, key: DatasetKey) -> Option<PathBuf> {
        self.store
            .as_ref()
            .map(|directory| directory.join(key.filename()))
    }

    fn persist(&self, key: DatasetKey, text: &str) {
        let Some(path) = self.path(key) else {
            return;
        };
        let temporary = path.with_extension("json.tmp");
        if let Err(error) =
            std::fs::write(&temporary, text).and_then(|()| std::fs::rename(&temporary, &path))
        {
            tracing::warn!(%error, dataset = key.as_str(), "failed to persist a crypto dataset");
            let _ = std::fs::remove_file(&temporary);
        }
    }

    fn load_from_store(&self, key: DatasetKey) -> Option<CryptoDataset> {
        let text = std::fs::read(self.path(key)?).ok()?;
        if text.is_empty() {
            return None;
        }
        match PyJson::parse(&text) {
            Ok(raw) => build_dataset(&raw),
            Err(error) => {
                tracing::warn!(%error, dataset = key.as_str(), "failed to decode a stored crypto dataset");
                None
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn resolves_symbols_to_the_first_priced_coin() {
        let raw = json!({
            "updated_at": "2026-12-01T00:00:00Z",
            "coins": [
                {"i": "fake-btc", "s": "btc", "n": "Fake", "p": {}},
                {"i": "bitcoin", "s": "BTC", "n": "Bitcoin", "p": {"eur": 90000.5, "usd": "95000"}},
                {"i": "usd-coin", "s": "usdc", "n": "USDC", "pt": {"ethereum": " 0xA0b8 ", "x": ""}, "p": {"eur": 0.95}},
                {"i": null, "s": "x", "n": "y"},
                {"i": 7, "s": "", "n": "no symbol"}
            ]
        });
        let dataset = build_dataset(&PyJson::parse(raw.to_string().as_bytes()).unwrap()).unwrap();
        assert_eq!(dataset.coins.len(), 3);
        assert_eq!(dataset.updated_at_micros, 1_796_083_200_000_000);
        assert_eq!(dataset.first_priced(" btc ").unwrap().id, "bitcoin");
        let fiats = vec!["eur".to_owned(), "GBP".to_owned()];
        let by_symbol = dataset.prices_by_symbols(&["btc".to_owned()], &fiats);
        assert_eq!(by_symbol["BTC"]["EUR"].to_string(), "90000.5");
        assert!(!by_symbol["BTC"].contains_key("GBP"));
        let by_address = dataset.prices_by_addresses(&["0xa0B8".to_owned()], &fiats);
        assert_eq!(by_address["0xa0b8"]["EUR"].to_string(), "0.95");
        assert!(build_dataset(&PyJson::parse(br#"{"coins": []}"#).unwrap()).is_none());
    }
}
