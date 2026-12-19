//! Yahoo Finance via the chart and search endpoints its website uses.
//!
//! No API key and broad coverage (shares and ETFs worldwide, crypto), but
//! not an official API: Yahoo throttles and changes it at will. ISINs are
//! turned into Yahoo symbols with the search endpoint; the registry's caller
//! stores the symbol so the search runs only once per instrument.

use async_trait::async_trait;
use chrono::{NaiveDate, TimeZone, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;

use std::time::Duration;

use crate::{Error, Fetched, Kind, Lookup, Pacer, Provider, Quote, SearchHit, decimal, looks_like_isin};

pub const ID: &str = "yahoo";
pub const DEFAULT_URL: &str = "https://query1.finance.yahoo.com";

pub struct Yahoo {
    http: reqwest::Client,
    base: String,
    pacer: Pacer,
}

impl Yahoo {
    pub fn new(http: reqwest::Client, base: impl Into<String>) -> Self {
        Self {
            http,
            base: base.into().trim_end_matches('/').to_owned(),
            pacer: Pacer::new(Duration::from_millis(500)),
        }
    }

    async fn chart(&self, symbol: &str, query: &[(&str, &str)]) -> Result<ChartResult, Error> {
        self.pacer.wait().await;
        let res = self
            .http
            .get(format!("{}/v8/finance/chart/{symbol}", self.base))
            .query(query)
            .send()
            .await?;
        if res.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(Error::NotFound);
        }
        let text = res.error_for_status()?.text().await?;
        let body: ChartBody = serde_json::from_str(&text).map_err(|e| Error::Parse(e.to_string()))?;
        body.chart
            .result
            .and_then(|mut r| (!r.is_empty()).then(|| r.remove(0)))
            .ok_or(Error::NotFound)
    }

    async fn raw_search(&self, query: &str) -> Result<Vec<SearchQuote>, Error> {
        self.pacer.wait().await;
        let text = self
            .http
            .get(format!("{}/v1/finance/search", self.base))
            .query(&[
                ("q", query),
                ("quotesCount", "10"),
                ("newsCount", "0"),
                ("listsCount", "0"),
            ])
            .send()
            .await?
            .error_for_status()?
            .text()
            .await?;
        let body: SearchBody = serde_json::from_str(&text).map_err(|e| Error::Parse(e.to_string()))?;
        Ok(body.quotes)
    }

    /// The Yahoo symbol for a lookup, searching by ISIN when needed.
    async fn symbol(&self, lookup: &Lookup) -> Result<String, Error> {
        if let Some(s) = lookup.provider_symbols.get(ID) {
            return Ok(s.clone());
        }
        let currency = lookup.currency.as_deref().unwrap_or("EUR");
        match lookup.kind {
            Kind::Crypto => {
                let code = lookup
                    .symbol
                    .as_deref()
                    .ok_or(Error::NotSupported)?
                    .to_ascii_uppercase();
                Ok(if code.contains('-') {
                    code
                } else {
                    format!("{code}-{currency}")
                })
            }
            Kind::Security => {
                if let Some(isin) = lookup.isin.as_deref().filter(|i| looks_like_isin(i)) {
                    let hits = self.raw_search(isin).await?;
                    return pick(&hits, currency).ok_or(Error::NotFound);
                }
                lookup.symbol.clone().ok_or(Error::NotSupported)
            }
        }
    }
}

#[derive(Debug, Deserialize)]
struct ChartBody {
    chart: Chart,
}

#[derive(Debug, Deserialize)]
struct Chart {
    result: Option<Vec<ChartResult>>,
}

#[derive(Debug, Deserialize)]
struct ChartResult {
    meta: Meta,
    #[serde(default)]
    timestamp: Vec<i64>,
    #[serde(default)]
    indicators: Indicators,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Meta {
    currency: Option<String>,
    symbol: String,
    regular_market_price: Option<f64>,
    regular_market_time: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
struct Indicators {
    #[serde(default)]
    quote: Vec<Bars>,
}

#[derive(Debug, Default, Deserialize)]
struct Bars {
    #[serde(default)]
    open: Vec<Option<f64>>,
    #[serde(default)]
    high: Vec<Option<f64>>,
    #[serde(default)]
    low: Vec<Option<f64>>,
    #[serde(default)]
    close: Vec<Option<f64>>,
    #[serde(default)]
    volume: Vec<Option<f64>>,
}

#[derive(Debug, Deserialize)]
struct SearchBody {
    #[serde(default)]
    quotes: Vec<SearchQuote>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchQuote {
    symbol: String,
    #[serde(default)]
    quote_type: Option<String>,
    #[serde(default)]
    shortname: Option<String>,
    #[serde(default)]
    longname: Option<String>,
    #[serde(default)]
    exch_disp: Option<String>,
}

/// Yahoo quotes London in pence and Johannesburg in cents.
fn currency_scale(currency: &str) -> (String, Decimal) {
    match currency {
        "GBp" | "GBX" => ("GBP".into(), Decimal::new(1, 2)),
        "ZAc" => ("ZAR".into(), Decimal::new(1, 2)),
        "ILA" => ("ILS".into(), Decimal::new(1, 2)),
        other => (other.to_ascii_uppercase(), Decimal::ONE),
    }
}

fn asset_class(quote_type: Option<&str>) -> Option<&'static str> {
    match quote_type? {
        "EQUITY" => Some("stock"),
        "ETF" => Some("etf"),
        "MUTUALFUND" => Some("fund"),
        "CRYPTOCURRENCY" => Some("crypto"),
        "BOND" => Some("bond"),
        _ => None,
    }
}

/// Venues by preference for each quote currency.
fn preferred_suffixes(currency: &str) -> &'static [&'static str] {
    match currency {
        "EUR" => &[".DE", ".F", ".AS", ".PA", ".MI", ".MC", ".BR", ".VI"],
        "GBP" => &[".L"],
        "CHF" => &[".SW"],
        "USD" => &[""],
        _ => &[],
    }
}

/// Best search hit: a tradable type, preferably on a venue in `currency`.
fn pick(hits: &[SearchQuote], currency: &str) -> Option<String> {
    let tradable: Vec<&SearchQuote> = hits
        .iter()
        .filter(|h| asset_class(h.quote_type.as_deref()).is_some())
        .collect();
    for suffix in preferred_suffixes(currency) {
        let found = tradable.iter().find(|h| {
            if suffix.is_empty() {
                !h.symbol.contains('.')
            } else {
                h.symbol.ends_with(suffix)
            }
        });
        if let Some(h) = found {
            return Some(h.symbol.clone());
        }
    }
    tradable.first().map(|h| h.symbol.clone())
}

fn parse_latest(r: &ChartResult) -> Result<Quote, Error> {
    let (currency, scale) = currency_scale(r.meta.currency.as_deref().ok_or(Error::NotFound)?);
    let bars = r.indicators.quote.first();
    // The newest bar with a close, as (timestamp, close) of the same index.
    let last_bar = bars.and_then(|b| {
        b.close
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, c)| c.map(|c| (r.timestamp.get(i).copied(), c)))
    });
    let (price, stamp) = match (r.meta.regular_market_price, last_bar) {
        (Some(price), _) => (
            price,
            r.meta.regular_market_time.or_else(|| r.timestamp.last().copied()),
        ),
        (None, Some((stamp, close))) => (close, stamp),
        (None, None) => return Err(Error::NotFound),
    };
    let time = stamp
        .and_then(|t| Utc.timestamp_opt(t, 0).single())
        .unwrap_or_else(Utc::now);
    Ok(Quote {
        day: time.date_naive(),
        close: decimal(price).ok_or(Error::NotFound)? * scale,
        currency,
        time,
        open: None,
        high: None,
        low: None,
        volume: None,
    })
}

fn parse_history(r: &ChartResult) -> Result<Vec<Quote>, Error> {
    let (currency, scale) = currency_scale(r.meta.currency.as_deref().ok_or(Error::NotFound)?);
    let Some(bars) = r.indicators.quote.first() else {
        return Ok(Vec::new());
    };
    let at = |v: &Vec<Option<f64>>, i: usize| v.get(i).copied().flatten().and_then(decimal);
    Ok(r.timestamp
        .iter()
        .enumerate()
        .filter_map(|(i, ts)| {
            let close = at(&bars.close, i)? * scale;
            let time = Utc.timestamp_opt(*ts, 0).single()?;
            Some(Quote {
                day: time.date_naive(),
                close: close.normalize(),
                currency: currency.clone(),
                time,
                open: at(&bars.open, i).map(|v| (v * scale).normalize()),
                high: at(&bars.high, i).map(|v| (v * scale).normalize()),
                low: at(&bars.low, i).map(|v| (v * scale).normalize()),
                volume: at(&bars.volume, i),
            })
        })
        .collect())
}

#[async_trait]
impl Provider for Yahoo {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Yahoo Finance"
    }

    fn supports(&self, lookup: &Lookup) -> bool {
        lookup.provider_symbols.contains_key(ID) || lookup.isin.is_some() || lookup.symbol.is_some()
    }

    async fn latest(&self, lookup: &Lookup) -> Result<Fetched, Error> {
        let symbol = self.symbol(lookup).await?;
        let r = self
            .chart(&symbol, &[("interval", "1d"), ("range", "5d")])
            .await?;
        let q = parse_latest(&r)?;
        Ok(Fetched {
            source: ID,
            symbol: Some(r.meta.symbol),
            quotes: vec![q],
        })
    }

    async fn history(&self, lookup: &Lookup, from: NaiveDate, to: NaiveDate) -> Result<Fetched, Error> {
        let symbol = self.symbol(lookup).await?;
        let p1 = from
            .and_hms_opt(0, 0, 0)
            .expect("midnight")
            .and_utc()
            .timestamp()
            .to_string();
        let p2 = to
            .and_hms_opt(23, 59, 59)
            .expect("end of day")
            .and_utc()
            .timestamp()
            .to_string();
        let r = self
            .chart(&symbol, &[("interval", "1d"), ("period1", &p1), ("period2", &p2)])
            .await?;
        Ok(Fetched {
            source: ID,
            symbol: Some(r.meta.symbol.clone()),
            quotes: parse_history(&r)?,
        })
    }

    async fn search(&self, query: &str) -> Result<Vec<SearchHit>, Error> {
        let isin = looks_like_isin(query).then(|| query.to_owned());
        Ok(self
            .raw_search(query)
            .await?
            .into_iter()
            .filter_map(|h| {
                let class = asset_class(h.quote_type.as_deref())?;
                Some(SearchHit {
                    source: ID.into(),
                    name: h.longname.or(h.shortname).unwrap_or_else(|| h.symbol.clone()),
                    isin: isin.clone(),
                    symbol: Some(h.symbol),
                    asset_class: Some(class.into()),
                    exchange: h.exch_disp,
                    currency: None,
                })
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::dec;

    const CHART: &str = r#"{"chart":{"result":[{"meta":{"currency":"EUR","symbol":"VWCE.DE",
        "regularMarketPrice":125.4,"regularMarketTime":1797611700,"instrumentType":"ETF"},
        "timestamp":[1797408000,1797494400,1797580800],
        "indicators":{"quote":[{"open":[124.0,null,125.0],"high":[124.9,null,125.8],"low":[123.5,null,124.7],
        "close":[124.6,null,125.4],"volume":[10000,null,12000]}]}}],"error":null}}"#;

    fn chart(s: &str) -> ChartResult {
        serde_json::from_str::<ChartBody>(s)
            .unwrap()
            .chart
            .result
            .unwrap()
            .remove(0)
    }

    #[test]
    fn latest_and_history() {
        let r = chart(CHART);
        let q = parse_latest(&r).unwrap();
        assert_eq!(q.close, dec!(125.4));
        assert_eq!(q.currency, "EUR");
        let h = parse_history(&r).unwrap();
        assert_eq!(h.len(), 2);
        assert_eq!(h[0].open, Some(dec!(124)));
    }

    #[test]
    fn pence_become_pounds() {
        let r = chart(
            r#"{"chart":{"result":[{"meta":{"currency":"GBp","symbol":"VWRL.L","regularMarketPrice":11250.0},
            "timestamp":[],"indicators":{"quote":[{}]}}]}}"#,
        );
        let q = parse_latest(&r).unwrap();
        assert_eq!(q.currency, "GBP");
        assert_eq!(q.close, dec!(112.5));
    }

    #[test]
    fn fallback_close_keeps_its_own_date() {
        // 2024-12-16 and 2024-12-18; the newer bar has no close yet.
        let r = chart(
            r#"{"chart":{"result":[{"meta":{"currency":"EUR","symbol":"X"},
            "timestamp":[1734343200,1734516000],"indicators":{"quote":[{"close":[42.0,null]}]}}]}}"#,
        );
        let q = parse_latest(&r).unwrap();
        assert_eq!(q.close, dec!(42));
        assert_eq!(q.day.to_string(), "2024-12-16");
    }

    #[test]
    fn picks_a_venue_in_the_wanted_currency() {
        let hits: SearchBody = serde_json::from_str(
            r#"{"quotes":[{"symbol":"VWRA.L","quoteType":"ETF","exchDisp":"London"},
                          {"symbol":"VWCE.MI","quoteType":"ETF","exchDisp":"Milan"},
                          {"symbol":"VWCE.DE","quoteType":"ETF","exchDisp":"XETRA"},
                          {"symbol":"^X","quoteType":"INDEX"}]}"#,
        )
        .unwrap();
        assert_eq!(pick(&hits.quotes, "EUR").as_deref(), Some("VWCE.DE"));
        assert_eq!(pick(&hits.quotes, "GBP").as_deref(), Some("VWRA.L"));
        assert_eq!(pick(&hits.quotes, "JPY").as_deref(), Some("VWRA.L"));
        assert_eq!(pick(&[], "EUR"), None);
    }
}
