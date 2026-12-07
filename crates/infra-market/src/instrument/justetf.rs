// SPDX-License-Identifier: AGPL-3.0-only

//! Ports of `jetf_client` (the ETF details from justETF's profile page and its
//! live gettex quote over a WebSocket) and `justetf_history_client.py` (the
//! daily prices of justETF's performance chart).

use std::time::Duration;

use core_app::ports::market::HistoryAnswer;
use core_domain::dates::Date;
use core_domain::datetime::DateTime;
use core_domain::instrument::{
    InstrumentDataRequest, InstrumentInfo, InstrumentPricePoint, InstrumentType, looks_like_isin,
};
use infra_http::{Client, Request};
use serde_json::Value;

use super::common::{self, CHROME, Failure, JUSTETF_AGENT, Result, header};
use super::html::Document;
use crate::cache::TtlCache;
use crate::crypto::dataset::truthy;
use core_domain::pyjson;

const INFO_TTL: Duration = Duration::from_secs(43_200);
const CHART_TTL: Duration = Duration::from_secs(86_400);
/// `load_raw_live_quote`'s `asyncio.timeout(2)`.
const QUOTE_TIMEOUT: Duration = Duration::from_secs(2);

/// `JustEtfClient` and `JustEtfHistoryClient`.
#[derive(Debug)]
pub struct JustEtfClient {
    http: Client,
    profile: String,
    quotes: String,
    history: String,
    info_cache: TtlCache<(String, InstrumentType), Option<InstrumentInfo>>,
    chart_cache: TtlCache<(String, String, Date, Date), Vec<Value>>,
}

/// The fields of a raw quote `parse_quote` reads; a missing one fails.
const QUOTE_VALUES: [&str; 10] = [
    "ask",
    "bid",
    "mid",
    "last",
    "spreadAmt",
    "spreadDec",
    "spreadPrc",
    "dtdAmt",
    "dtdDec",
    "dtdPrc",
];

impl JustEtfClient {
    pub fn new(http: Client, profile: String, quotes: String, history: String) -> Self {
        JustEtfClient {
            http,
            profile,
            quotes,
            history,
            info_cache: TtlCache::default(),
            chart_cache: TtlCache::default(),
        }
    }

    /// `get_instrument_info`, cached for twelve hours, `None` included.
    pub async fn get_instrument_info(
        &self,
        query: &str,
        r#type: InstrumentType,
    ) -> Result<Option<InstrumentInfo>> {
        let key = (query.to_owned(), r#type);
        if let Some(cached) = self.info_cache.get(&key) {
            return Ok(cached);
        }
        let info = self.fetch_info(query, r#type).await?;
        self.info_cache.set(key, info.clone(), INFO_TTL);
        Ok(info)
    }

    async fn fetch_info(
        &self,
        query: &str,
        r#type: InstrumentType,
    ) -> Result<Option<InstrumentInfo>> {
        if r#type != InstrumentType::Etf {
            return Ok(None);
        }
        let isin = query.trim();
        if isin.is_empty() {
            return Ok(None);
        }
        let (name, fund_currency) = self.overview(isin).await?;
        let quote = self.live_quote(isin).await?;
        let mut currency = fund_currency.map(Value::String);
        let mut price = None;
        if let Some(quote) = quote {
            let mid = quote_value(&quote, "mid")?;
            price = Some(if truthy(&mid) {
                mid
            } else {
                quote_value(&quote, "last")?
            });
            if currency.is_none() {
                currency = quote.get("currency").cloned();
            }
        }
        let (Some(name), Some(currency), Some(price)) = (
            name,
            currency.filter(|c| !c.is_null()),
            price.filter(|p| !p.is_null()),
        ) else {
            return Ok(None);
        };
        let Some(price) = pyjson::dezimal_of_str(&price) else {
            return Ok(None);
        };
        Ok(Some(InstrumentInfo {
            name,
            currency: common::required_str(&currency)?,
            r#type,
            price,
            symbol: None,
            issuer: None,
        }))
    }

    /// `get_etf_overview(include_gettex=False, expand_allocations=False)`, what
    /// the details read of it: the name from the title and the fund currency of
    /// the second table.
    async fn overview(&self, isin: &str) -> Result<(Option<String>, Option<String>)> {
        let request = Request::get(&self.profile).query("isin", isin);
        let response = common::send(&self.http, request, &[header("user-agent", CHROME)]).await?;
        if response.status != 200 {
            return Err(Failure(format!(
                "Failed to fetch ETF page: status {}",
                response.status
            )));
        }
        let document = Document::parse(&response.text());
        let name = document.title().and_then(|title| {
            title.contains('|').then(|| {
                title
                    .split('|')
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .to_owned()
            })
        });
        let mut fund_currency = None;
        for row in document.table_rows(1).unwrap_or_default() {
            if let [key, value, ..] = row.as_slice()
                && key == "Fund currency"
            {
                fund_currency = Some(value.clone());
            }
        }
        Ok((name, fund_currency))
    }

    /// `load_raw_live_quote` and `parse_quote`: the first quote of the
    /// subscription, `None` when none arrives within two seconds.
    async fn live_quote(&self, isin: &str) -> Result<Option<serde_json::Map<String, Value>>> {
        let url = self.quotes.replace("{isin}", isin);
        let headers = [
            header("user-agent", JUSTETF_AGENT),
            header("origin", "https://www.justetf.com"),
        ];
        let text = match tokio::time::timeout(
            QUOTE_TIMEOUT,
            self.http.first_websocket_text(&url, &headers),
        )
        .await
        {
            Err(_) => return Ok(None),
            Ok(Err(infra_http::Error::Timeout { .. })) => return Ok(None),
            Ok(result) => result?,
        };
        let Some(text) = text else {
            return Err(Failure("the quote connection closed".to_owned()));
        };
        let Value::Object(quote) =
            serde_json::from_str::<Value>(&text).map_err(|error| Failure(error.to_string()))?
        else {
            return Err(Failure("a quote that is not an object".to_owned()));
        };
        for key in ["isin", "stockExchange", "currency", "trend"] {
            if !quote.contains_key(key) {
                return Err(Failure(format!("a quote without {key}")));
            }
        }
        let timestamp = quote
            .get("timestamp")
            .and_then(Value::as_str)
            .unwrap_or_default();
        DateTime::from_isoformat(timestamp)
            .map_err(|_| Failure("an invalid quote time".to_owned()))?;
        for key in QUOTE_VALUES {
            quote_value(&quote, key)?;
        }
        Ok(Some(quote))
    }

    /// `JustEtfHistoryClient.get_history`: ETFs by ISIN only.
    pub async fn get_history(
        &self,
        request: &InstrumentDataRequest,
        from_date: Date,
        to_date: Date,
        preferred_symbol: Option<&str>,
    ) -> Result<HistoryAnswer> {
        if request.r#type != InstrumentType::Etf {
            return Ok(HistoryAnswer::default());
        }
        let isin = preferred_symbol
            .filter(|symbol| !symbol.is_empty())
            .or(request.isin.as_deref().filter(|isin| !isin.is_empty()));
        let Some(isin) = isin.filter(|isin| looks_like_isin(isin)) else {
            return Ok(HistoryAnswer::default());
        };
        let currency = request
            .currency
            .clone()
            .filter(|currency| !currency.is_empty())
            .unwrap_or_else(|| "EUR".to_owned());
        let raw = self.chart(isin, &currency, from_date, to_date).await?;
        let points = parse_series(&raw, &currency, from_date, to_date);
        if points.is_empty() {
            return Ok(HistoryAnswer::default());
        }
        Ok(HistoryAnswer {
            points,
            symbol: Some(isin.to_owned()),
            source: Some("justetf".to_owned()),
        })
    }

    /// `_get_chart`, cached for a day whatever it gives; an error status is no
    /// prices.
    async fn chart(&self, isin: &str, currency: &str, from: Date, to: Date) -> Result<Vec<Value>> {
        let key = (isin.to_owned(), currency.to_owned(), from, to);
        if let Some(cached) = self.chart_cache.get(&key) {
            return Ok(cached);
        }
        let request = Request::get(self.history.replace("{isin}", isin))
            .query("locale", "en")
            .query("currency", currency)
            .query("valuesType", "MARKET_VALUE")
            .query("reduceData", "false")
            .query("includeDividends", "false")
            .query("features", "DIVIDENDS")
            .query("dateFrom", &from.to_string())
            .query("dateTo", &to.to_string())
            .timeout(Duration::from_secs(30));
        let response =
            common::send(&self.http, request, &[header("user-agent", JUSTETF_AGENT)]).await?;
        let series = if response.is_success() {
            match common::json(&response)? {
                Value::Object(data) => match data.get("series") {
                    Some(Value::Array(series)) => series.clone(),
                    _ => Vec::new(),
                },
                _ => Vec::new(),
            }
        } else {
            if response.status != 404 {
                tracing::error!(status = response.status, "JustETF chart error");
            }
            Vec::new()
        };
        self.chart_cache.set(key, series.clone(), CHART_TTL);
        Ok(series)
    }
}

/// `raw_quote[key]["raw"]`.
fn quote_value(quote: &serde_json::Map<String, Value>, key: &str) -> Result<Value> {
    quote
        .get(key)
        .and_then(|value| value.get("raw"))
        .cloned()
        .ok_or_else(|| Failure(format!("a quote without {key}")))
}

/// `_parse_series`: the nonzero points within the range, by date.
fn parse_series(raw: &[Value], currency: &str, from: Date, to: Date) -> Vec<InstrumentPricePoint> {
    let mut points = Vec::new();
    for item in raw {
        let Value::Object(item) = item else {
            continue;
        };
        let raw_value = match item.get("value") {
            Some(Value::Object(value)) => value.get("raw").filter(|raw| !raw.is_null()),
            _ => None,
        };
        let (Some(day), Some(raw_value)) = (item.get("date").filter(|day| truthy(day)), raw_value)
        else {
            continue;
        };
        let parsed = common::py_str(day)
            .parse::<Date>()
            .ok()
            .filter(|_| day.is_string())
            .zip(pyjson::dezimal_of_str(raw_value));
        let Some((day, price)) = parsed else {
            tracing::error!("failed to parse a JustETF point");
            continue;
        };
        if day < from || day > to || price.is_zero() {
            continue;
        }
        points.push(InstrumentPricePoint {
            date: day,
            price,
            currency: currency.to_owned(),
        });
    }
    points.sort_by_key(|point| point.date);
    points
}
