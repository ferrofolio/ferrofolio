// SPDX-License-Identifier: AGPL-3.0-only

//! Where the providers are reached: Python's fixed URLs, and the optional sources
//! its environment names. Tests point every source at a local fake upstream.

use std::time::Duration;

/// The base URLs of the market data providers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarketSources {
    /// `ExchangeRateClient.BASE_URLS`, tried in order.
    pub fiat: Vec<String>,
    /// `GoldApiPriceClient.BASE_URL`.
    pub gold_api: String,
    /// `RMintApiPriceClient.BASE_URL`.
    pub royal_mint: String,
    /// `DIAClient.BASE_URL`.
    pub dia: String,
    /// `CoinGeckoClient.BASE_URL`.
    pub coingecko: String,
    /// `ECB_BASE_URL`.
    pub ecb: String,
    /// `METAL_RATES_URL`: historic metal prices; none by default.
    pub metal_history: Option<String>,
    /// `CRYPTO_DATASET_URL`: snapshots of the coin lists; none by default.
    pub crypto_dataset: Option<String>,
    /// `CoinGeckoClient.COOLDOWN`, waited before every request to CoinGecko.
    pub coingecko_cooldown: Duration,
    /// The instrument providers.
    pub instruments: InstrumentSources,
}

/// Where the instrument providers are reached (`client/instrument`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstrumentSources {
    /// `TradingViewClient.SEARCH_URL`.
    pub tradingview: String,
    /// `FinectClient.BASE_URL`.
    pub finect: String,
    /// `ExtraEtfClient.BASE_URL`, with its trailing slash.
    pub extraetf: String,
    /// `etf_profile.BASE_URL`, justETF's profile page.
    pub justetf_profile: String,
    /// `live_quote.WEBSOCKET_URL`, with `{isin}` for the ISIN.
    pub justetf_quotes: String,
    /// `JustEtfHistoryClient.BASE_URL`, with `{isin}` for the ISIN.
    pub justetf_history: String,
    /// yfinance's `_QUERY1_URL_`.
    pub yahoo_query1: String,
    /// yfinance's `_BASE_URL_`.
    pub yahoo_query2: String,
    /// Where yfinance gets Yahoo's cookie (`https://fc.yahoo.com`).
    pub yahoo_cookie: String,
}

impl InstrumentSources {
    fn python() -> Self {
        InstrumentSources {
            tradingview: "https://symbol-search.tradingview.com/symbol_search/v3/".to_owned(),
            finect: "https://api.finect.com/v4".to_owned(),
            extraetf: "https://extraetf.com/".to_owned(),
            justetf_profile: "https://www.justetf.com/en/etf-profile.html".to_owned(),
            justetf_quotes: "wss://api.mobile.stock-data-subscriptions.justetf.com/?subscription=trend&parameters=isins:{isin}/currency:EUR/language:en".to_owned(),
            justetf_history: "https://www.justetf.com/api/etfs/{isin}/performance-chart".to_owned(),
            yahoo_query1: "https://query1.finance.yahoo.com".to_owned(),
            yahoo_query2: "https://query2.finance.yahoo.com".to_owned(),
            yahoo_cookie: "https://fc.yahoo.com".to_owned(),
        }
    }

    fn local(base: &str) -> Self {
        let ws = base.replacen("http://", "ws://", 1);
        InstrumentSources {
            tradingview: format!("{base}/tradingview/symbol_search/v3/"),
            finect: format!("{base}/finect/v4"),
            extraetf: format!("{base}/extraetf/"),
            justetf_profile: format!("{base}/justetf/en/etf-profile.html"),
            justetf_quotes: format!(
                "{ws}/justetf-quotes/?subscription=trend&parameters=isins:{{isin}}/currency:EUR/language:en"
            ),
            justetf_history: format!("{base}/justetf/api/etfs/{{isin}}/performance-chart"),
            yahoo_query1: format!("{base}/yahoo1"),
            yahoo_query2: format!("{base}/yahoo2"),
            yahoo_cookie: format!("{base}/yahoo-fc"),
        }
    }
}

impl MarketSources {
    /// Python's sources, with `METAL_RATES_URL` and `CRYPTO_DATASET_URL` from the
    /// environment (`os.getenv(name) or None`).
    pub fn from_env() -> Self {
        let optional = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
        MarketSources {
            metal_history: optional("METAL_RATES_URL"),
            crypto_dataset: optional("CRYPTO_DATASET_URL"),
            ..MarketSources::python()
        }
    }

    /// Python's fixed sources, without the optional ones.
    pub fn python() -> Self {
        MarketSources {
            fiat: vec![
                "https://cdn.jsdelivr.net/npm/@fawazahmed0/currency-api@latest/v1".to_owned(),
                "https://latest.currency-api.pages.dev/v1".to_owned(),
            ],
            gold_api: "https://api.gold-api.com/price".to_owned(),
            royal_mint: "https://www.royalmint.com/mvcApi/MetalPrice/GetChartData".to_owned(),
            dia: "https://api.diadata.org/v1".to_owned(),
            coingecko: "https://api.coingecko.com/api/v3".to_owned(),
            ecb: "https://data-api.ecb.europa.eu/service/data/FM".to_owned(),
            metal_history: None,
            crypto_dataset: None,
            coingecko_cooldown: Duration::from_secs(1),
            instruments: InstrumentSources::python(),
        }
    }

    /// Every source on one server, under the prefixes the parity fixtures use
    /// (`tests/parity/db_routes/upstream.py`).
    pub fn local(base: &str, metal_history: bool, crypto_dataset: bool) -> Self {
        MarketSources {
            fiat: vec![format!("{base}/jsdelivr/v1"), format!("{base}/pages/v1")],
            gold_api: format!("{base}/gold-api/price"),
            royal_mint: format!("{base}/royalmint/GetChartData"),
            dia: format!("{base}/dia/v1"),
            coingecko: format!("{base}/coingecko/api/v3"),
            ecb: format!("{base}/ecb/service/data/FM"),
            metal_history: metal_history.then(|| format!("{base}/metal")),
            crypto_dataset: crypto_dataset.then(|| format!("{base}/dataset")),
            coingecko_cooldown: Duration::from_secs(1),
            instruments: InstrumentSources::local(base),
        }
    }
}
