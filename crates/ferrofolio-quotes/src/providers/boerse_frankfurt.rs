//! Börse Frankfurt / Xetra via Deutsche Börse's public web API.
//!
//! No API key. Covers shares, ETFs/ETPs, funds and bonds by ISIN on Xetra
//! (`XETR`) and Frankfurt (`XFRA`). The endpoints are the ones the
//! boerse-frankfurt.de website uses; they are not a documented, contracted
//! API, so the registry falls back to other providers when they change.

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use serde::Deserialize;

use std::time::Duration;

use crate::{Error, Fetched, Kind, Lookup, Pacer, Provider, Quote, SearchHit, decimal, looks_like_isin};

pub const ID: &str = "boerse_frankfurt";
pub const DEFAULT_URL: &str = "https://api.live.deutsche-boerse.com/v1";
/// Venues tried in order: Xetra has the most liquidity, Frankfurt the widest coverage.
const VENUES: [&str; 2] = ["XETR", "XFRA"];

pub struct BoerseFrankfurt {
    http: reqwest::Client,
    base: String,
    pacer: Pacer,
}

impl BoerseFrankfurt {
    pub fn new(http: reqwest::Client, base: impl Into<String>) -> Self {
        Self {
            http,
            base: base.into().trim_end_matches('/').to_owned(),
            pacer: Pacer::new(Duration::from_millis(250)),
        }
    }

    async fn get<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<T, Error> {
        self.pacer.wait().await;
        let res = self
            .http
            .get(format!("{}{path}", self.base))
            .query(query)
            .send()
            .await?
            .error_for_status()?;
        let text = res.text().await?;
        Ok(serde_json::from_str(&text)?)
    }
}

/// History needs the flag itself: a response without it is no answer.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PercentFlag {
    traded_in_percent: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PriceInfo {
    last_price: Option<f64>,
    timestamp_last_price: Option<String>,
    day_high: Option<f64>,
    day_low: Option<f64>,
    #[serde(default)]
    traded_in_percent: bool,
    currency: Option<PriceCurrency>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PriceCurrency {
    original_value: String,
}

#[derive(Debug, Deserialize)]
struct History {
    // Some deployments answer `{}` instead of `{"s":"no_data"}`.
    #[serde(default)]
    s: String,
    #[serde(default)]
    t: Vec<i64>,
    // Thin trading days carry `null`s; one must not spoil the whole series.
    #[serde(default)]
    o: Vec<Option<f64>>,
    #[serde(default)]
    h: Vec<Option<f64>>,
    #[serde(default)]
    l: Vec<Option<f64>>,
    #[serde(default)]
    c: Vec<Option<f64>>,
    #[serde(default)]
    v: Vec<Option<f64>>,
}

#[derive(Debug, Deserialize)]
struct SearchResult {
    symbol: String,
    description: String,
    #[serde(default)]
    exchange: Option<String>,
    #[serde(rename = "type", default)]
    kind: String,
}

#[derive(Debug, Deserialize)]
struct SymbolInfo {
    #[serde(default)]
    currency_code: Option<String>,
}

fn asset_class(german: &str) -> Option<&'static str> {
    match german {
        "Aktie" => Some("stock"),
        "ETP" | "ETF" => Some("etf"),
        "Fonds" => Some("fund"),
        "Anleihe" => Some("bond"),
        _ => None,
    }
}

fn parse_latest(info: PriceInfo) -> Result<Quote, Error> {
    let scale = |v: f64| if info.traded_in_percent { v / 100.0 } else { v };
    let close = info
        .last_price
        .map(scale)
        .and_then(decimal)
        .ok_or(Error::NotFound)?;
    let time = info
        .timestamp_last_price
        .as_deref()
        .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
        .map(|t| t.with_timezone(&Utc))
        .unwrap_or_else(Utc::now);
    Ok(Quote {
        day: time.date_naive(),
        close,
        currency: info
            .currency
            .map(|c| c.original_value)
            .unwrap_or_else(|| "EUR".into()),
        time,
        open: None,
        high: info.day_high.map(scale).and_then(decimal),
        low: info.day_low.map(scale).and_then(decimal),
        volume: None,
    })
}

fn parse_history(h: History, currency: &str, percent: bool) -> Result<Vec<Quote>, Error> {
    if h.s == "no_data" || (h.s.is_empty() && h.t.is_empty()) {
        return Err(Error::NotFound);
    }
    if h.s != "ok" {
        return Err(Error::Parse("unknown status".into()));
    }
    let scale = |v: Option<f64>| v.map(|v| if percent { v / 100.0 } else { v }).and_then(decimal);
    let at = |v: &Vec<Option<f64>>, i: usize| v.get(i).copied().flatten();
    Ok(h.t
        .iter()
        .enumerate()
        .filter_map(|(i, ts)| {
            let close = scale(at(&h.c, i))?;
            let time = Utc.timestamp_opt(*ts, 0).single()?;
            Some(Quote {
                day: time.date_naive(),
                close,
                currency: currency.to_owned(),
                time,
                open: scale(at(&h.o, i)),
                high: scale(at(&h.h, i)),
                low: scale(at(&h.l, i)),
                volume: at(&h.v, i).and_then(decimal),
            })
        })
        .collect())
}

fn isin(lookup: &Lookup) -> Option<&str> {
    lookup.isin.as_deref().filter(|i| looks_like_isin(i))
}

#[async_trait]
impl Provider for BoerseFrankfurt {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Börse Frankfurt"
    }

    fn supports(&self, lookup: &Lookup) -> bool {
        lookup.kind == Kind::Security && isin(lookup).is_some()
    }

    async fn latest(&self, lookup: &Lookup) -> Result<Fetched, Error> {
        let isin = isin(lookup).ok_or(Error::NotSupported)?;
        let mut last = Error::NotFound;
        for mic in VENUES {
            let info: Result<PriceInfo, Error> = self
                .get("/data/price_information/single", &[("isin", isin), ("mic", mic)])
                .await;
            match info.and_then(parse_latest) {
                Ok(q) => {
                    return Ok(Fetched {
                        source: ID,
                        symbol: Some(format!("{mic}:{isin}")),
                        quotes: vec![q],
                    });
                }
                Err(Error::NotFound) => {}
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    async fn history(&self, lookup: &Lookup, from: NaiveDate, to: NaiveDate) -> Result<Fetched, Error> {
        let isin = isin(lookup).ok_or(Error::NotSupported)?;
        let start = from
            .and_hms_opt(0, 0, 0)
            .expect("midnight")
            .and_utc()
            .timestamp()
            .to_string();
        let end = to
            .and_hms_opt(23, 59, 59)
            .expect("end of day")
            .and_utc()
            .timestamp()
            .to_string();
        let mut last = Error::NotFound;
        for mic in VENUES {
            let symbol = format!("{mic}:{isin}");
            // Without the currency and the percent flag the closes can't be
            // read correctly, so a failed lookup skips this venue (and lets
            // the registry try another provider) instead of guessing.
            let meta = async {
                let info = self
                    .get::<SymbolInfo>("/tradingview/symbols", &[("symbol", &symbol)])
                    .await?;
                let currency = info.currency_code.ok_or(Error::NotFound)?;
                // Bonds are quoted in percent of nominal; the latest-price call says so.
                let price = self
                    .get::<PercentFlag>("/data/price_information/single", &[("isin", isin), ("mic", mic)])
                    .await?;
                Ok::<_, Error>((currency, price.traded_in_percent))
            };
            let (currency, percent) = match meta.await {
                Ok(m) => m,
                Err(Error::NotFound) => continue,
                Err(e) => {
                    last = e;
                    continue;
                }
            };
            let history: Result<History, Error> = self
                .get(
                    "/tradingview/history",
                    &[
                        ("symbol", &symbol),
                        ("resolution", "1D"),
                        ("from", &start),
                        ("to", &end),
                    ],
                )
                .await;
            match history.and_then(|h| parse_history(h, &currency, percent)) {
                Ok(quotes) if !quotes.is_empty() => {
                    return Ok(Fetched {
                        source: ID,
                        symbol: Some(symbol),
                        quotes,
                    });
                }
                Ok(_) | Err(Error::NotFound) => {}
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    async fn search(&self, query: &str) -> Result<Vec<SearchHit>, Error> {
        let results: Vec<SearchResult> = self
            .get("/tradingview/search", &[("query", query), ("limit", "10")])
            .await?;
        Ok(results
            .into_iter()
            .filter_map(|r| {
                let class = asset_class(&r.kind)?;
                let (mic, isin) = r.symbol.split_once(':')?;
                Some(SearchHit {
                    source: ID.into(),
                    name: r.description,
                    isin: looks_like_isin(isin).then(|| isin.to_owned()),
                    symbol: None,
                    asset_class: Some(class.into()),
                    exchange: r.exchange.or_else(|| Some(mic.to_owned())),
                    currency: Some("EUR".into()),
                })
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::dec;

    #[test]
    fn latest_price() {
        let info: PriceInfo = serde_json::from_str(
            r#"{"isin":"IE00BK5BQT80","lastPrice":125.4,"timestampLastPrice":"2026-12-18T17:35:00+01:00",
                "dayHigh":126.1,"dayLow":124.9,"tradedInPercent":false,"currency":{"originalValue":"EUR"}}"#,
        )
        .unwrap();
        let q = parse_latest(info).unwrap();
        assert_eq!(q.close, dec!(125.4));
        assert_eq!(q.day, NaiveDate::from_ymd_opt(2026, 12, 18).unwrap());
        assert_eq!(q.time.to_rfc3339(), "2026-12-18T16:35:00+00:00");
        assert_eq!(q.high, Some(dec!(126.1)));
    }

    #[test]
    fn bonds_are_quoted_in_percent() {
        let info: PriceInfo = serde_json::from_str(
            r#"{"lastPrice":97.025,"tradedInPercent":true,"currency":{"originalValue":"EUR"}}"#,
        )
        .unwrap();
        assert_eq!(parse_latest(info).unwrap().close, dec!(0.97025));
    }

    #[test]
    fn missing_price_means_not_found() {
        let info: PriceInfo = serde_json::from_str(r#"{"lastPrice":null}"#).unwrap();
        assert_eq!(parse_latest(info), Err(Error::NotFound));
    }

    #[test]
    fn history_skips_bars_without_close() {
        let h: History = serde_json::from_str(
            r#"{"s":"ok","t":[1781600400,1781686800,1781773200],"o":[1,null,3],"h":[1.2,2,3.3],
                "l":[0.9,1.8,2.9],"c":[1.1,null,3.1],"v":[100,null,300]}"#,
        )
        .unwrap();
        let q = parse_history(h, "EUR", false).unwrap();
        assert_eq!(q.len(), 2);
        assert_eq!(q[1].close, dec!(3.1));
        assert_eq!(q[0].volume, Some(dec!(100)));
        let none: History = serde_json::from_str(r#"{"s":"no_data"}"#).unwrap();
        assert_eq!(parse_history(none, "EUR", false), Err(Error::NotFound));
        let unknown: History = serde_json::from_str(r#"{"s":"no symbol US0378331005"}"#).unwrap();
        assert_eq!(
            parse_history(unknown, "EUR", false),
            Err(Error::Parse("unknown status".into()))
        );
        let empty: History = serde_json::from_str("{}").unwrap();
        assert_eq!(parse_history(empty, "EUR", false), Err(Error::NotFound));
    }

    #[test]
    fn search_types() {
        let r: Vec<SearchResult> = serde_json::from_str(
            r#"[{"symbol":"XETR:DE0007164600","full_name":"XETR:DE0007164600","description":"SAP SE","exchange":"Xetra","type":"Aktie"},
                {"symbol":"XETR:DAX","description":"DAX","exchange":"Xetra","type":"Index"}]"#,
        )
        .unwrap();
        assert_eq!(asset_class(&r[0].kind), Some("stock"));
        assert_eq!(asset_class(&r[1].kind), None);
    }
}
