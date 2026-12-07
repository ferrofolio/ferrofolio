// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `yfinance_client.py`, talking to Yahoo Finance's endpoints directly
//! as yfinance 1.8 does for the calls Ferrofolio makes:
//!
//! - the cookie of `fc.yahoo.com` and the crumb of `/v1/test/getcrumb`, sent with
//!   every request (yfinance's "basic" cookie strategy; a request answered with an
//!   error status is sent once more with a new crumb, and `429` then fails);
//! - `Lookup(query).get_stock()/get_etf()/get_mutualfund()`: `/v1/finance/lookup`;
//! - `Ticker.history(start, end, auto_adjust=False)`: the exchange's time zone from
//!   `/v8/finance/chart/{symbol}?range=1d`, then the daily chart between the
//!   midnights of the two days in that zone, with yfinance's cleaning of daily
//!   rows (a row Yahoo appends past the end dropped, times just before midnight
//!   moved to the next day, events merged into the row of their day or added as
//!   rows of their own, the last of two rows of one day kept, rows without any
//!   value dropped);
//! - `fast_info.get("currency")`: the metadata of the chart of five days
//!   (`range=5d`). `fast_info.get("last_price")` and `get("quote_type")`, which
//!   Python also asks for, are always `None`: `FastInfo.get` knows only the
//!   camel-case spellings of keys with an underscore, so the price of the details
//!   is `info`'s;
//! - `Ticker.info`: `/v10/finance/quoteSummary/{symbol}` with yfinance's modules
//!   and `/v7/finance/quote`, flattened as yfinance flattens them. yfinance's
//!   complementary request for the trailing PEG ratio is not made: nothing reads
//!   it.
//!
//! Python reads the lookup documents through a pandas frame; Rust reads the same
//! fields of each document, a column some documents lack being NaN in the others
//! as in pandas, which fails pydantic's validation (an error, upon which the
//! adapter falls back).

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use core_app::ports::market::HistoryAnswer;
use core_domain::Dezimal;
use core_domain::dates::Date;
use core_domain::instrument::{
    InstrumentDataRequest, InstrumentInfo, InstrumentOverview, InstrumentPricePoint,
    InstrumentSplit, InstrumentType, looks_like_isin,
};
use core_domain::pyrepr::repr_float;
use infra_http::{Client, Request, Response};
use jiff::tz::TimeZone;
use serde_json::Value;

use super::common::{Failure, Result, py_str};
use crate::cache::TtlCache;
use core_domain::pyjson::{self, PyJson};

/// The browser yfinance's curl_cffi session impersonates.
const CHROME: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/146.0.0.0 Safari/537.36";
/// `Lookup`'s timeout.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(30);
/// `history`'s timeout.
const HISTORY_TIMEOUT: Duration = Duration::from_secs(10);
const CANDIDATES_TTL: Duration = Duration::from_secs(86_400);
const INFO_TTL: Duration = Duration::from_secs(60);
/// `_LIQUID_EXCHANGES` and `_STALE_EXCHANGES`.
const LIQUID_EXCHANGES: [&str; 9] = ["MC", "MI", "XD", "XC", "F", "DE", "AS", "VI", "L"];
const STALE_EXCHANGES: [&str; 7] = ["MU", "HA", "HM", "DU", "SG", "OQX", "MX"];
/// The quoteSummary modules of `Ticker.info`.
const INFO_MODULES: &str =
    "financialData,quoteType,defaultKeyStatistics,assetProfile,summaryDetail";

/// `YFinanceClient` with yfinance's session.
#[derive(Debug)]
pub struct YahooClient {
    http: Client,
    query1: String,
    query2: String,
    cookie_url: String,
    session: tokio::sync::Mutex<Session>,
    time_zones: Mutex<HashMap<String, String>>,
    candidates: TtlCache<(String, InstrumentType), Vec<String>>,
    info: TtlCache<(String, InstrumentType), Option<InstrumentInfo>>,
}

/// The cookie and crumb of yfinance's `YfData`.
#[derive(Debug, Default)]
struct Session {
    cookie: Option<String>,
    crumb: Option<String>,
}

/// A value of a lookup document as pandas gives it from the frame.
#[derive(Debug, Clone, PartialEq)]
enum Cell {
    /// The column does not exist: `row.get` gives `None`.
    Absent,
    /// The document lacks the key, or a numeric column has a null: NaN.
    NaN,
    /// JSON null in a column of objects.
    Null,
    Value(Value),
}

impl Cell {
    /// Python's truth value; NaN is true.
    fn truthy(&self) -> bool {
        match self {
            Cell::Absent | Cell::Null => false,
            Cell::NaN => true,
            Cell::Value(value) => crate::crypto::dataset::truthy(value),
        }
    }
}

/// A daily row after yfinance's cleaning.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    date: Date,
    close: Option<f64>,
    split: Option<f64>,
}

/// The chart of one request: its metadata, and its rows unless yfinance found
/// no prices in it.
#[derive(Debug, Default)]
struct Chart {
    meta: serde_json::Map<String, Value>,
    rows: Option<Vec<Row>>,
}

fn float(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(number) => number.to_string().parse().ok(),
        _ => None,
    }
}

fn failure(text: &str) -> Failure {
    Failure(text.to_owned())
}

/// `Dezimal(str(x))` of a float.
fn dezimal_of_float(value: f64) -> Option<Dezimal> {
    Dezimal::from_python_str(&repr_float(value)).ok()
}

/// `numerator / denominator` as a float, through exact decimals.
fn ratio(numerator: f64, denominator: f64) -> Option<f64> {
    let numerator = dezimal_of_float(numerator)?;
    let denominator = dezimal_of_float(denominator)?;
    if denominator.is_zero() {
        return None;
    }
    let quotient = (numerator / denominator).value().ok()?;
    Some(quotient.to_f64_for_api())
}

/// `_looks_like_ticker`.
fn looks_like_ticker(query: &str) -> bool {
    !query.is_empty()
        && query.chars().count() <= 12
        && !looks_like_isin(query)
        && query
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '^' | '='))
}

/// `_exchange_priority`.
fn exchange_priority(symbol: &str) -> u8 {
    let suffix = symbol
        .rsplit_once('.')
        .map(|(_, suffix)| suffix.to_uppercase())
        .unwrap_or_default();
    if LIQUID_EXCHANGES.contains(&suffix.as_str()) {
        0
    } else if STALE_EXCHANGES.contains(&suffix.as_str()) {
        2
    } else {
        1
    }
}

/// `_is_liquid`: fewer than five points, or at least half of them distinct.
fn is_liquid(points: &[InstrumentPricePoint]) -> bool {
    if points.len() < 5 {
        return true;
    }
    let mut prices: Vec<Dezimal> = Vec::new();
    for point in points {
        if !prices.contains(&point.price) {
            prices.push(point.price);
        }
    }
    prices.len() * 2 >= points.len()
}

fn lookup_type(r#type: InstrumentType) -> &'static str {
    match r#type {
        InstrumentType::MutualFund => "mutualfund",
        InstrumentType::Etf => "etf",
        InstrumentType::Stock => "equity",
    }
}

/// Midnight of `day` in the zone, as `_parse_user_dt` localises it, in seconds.
fn midnight(day: Date, zone: &TimeZone) -> Option<i64> {
    zone.to_zoned_datetime(day.at(0, 0, 0, 0))
        .ok()
        .map(|zoned| zoned.timestamp().as_second())
}

/// The date of a time in the zone, and the hour and minute there.
fn local(seconds: i64, zone: &TimeZone) -> Option<(jiff::ZonedDateTime, Date)> {
    let zoned = jiff::Timestamp::from_second(seconds)
        .ok()?
        .to_zoned_datetime(zone.clone());
    let date = zoned.date();
    Some((zoned, date))
}

impl YahooClient {
    pub fn new(http: Client, query1: String, query2: String, cookie_url: String) -> Self {
        YahooClient {
            http,
            query1,
            query2,
            cookie_url,
            session: tokio::sync::Mutex::new(Session::default()),
            time_zones: Mutex::new(HashMap::new()),
            candidates: TtlCache::default(),
            info: TtlCache::default(),
        }
    }

    /// `_get_cookie_and_crumb` of the basic strategy: Yahoo's cookie, then a
    /// crumb with it; `None` where Yahoo gives none.
    async fn crumb(&self, session: &mut Session) -> Option<String> {
        if session.crumb.is_some() {
            return session.crumb.clone();
        }
        if session.cookie.is_none() {
            let request = Request::get(&self.cookie_url).timeout(Duration::from_secs(30));
            match self
                .http
                .send(&request.header(
                    http::header::USER_AGENT,
                    http::HeaderValue::from_static(CHROME),
                ))
                .await
            {
                Ok(response) => {
                    let cookies: Vec<String> = response
                        .headers
                        .get_all(http::header::SET_COOKIE)
                        .iter()
                        .filter_map(|value| value.to_str().ok())
                        .filter_map(|value| value.split(';').next())
                        .map(|pair| pair.trim().to_owned())
                        .filter(|pair| pair.contains('='))
                        .collect();
                    if !cookies.is_empty() {
                        session.cookie = Some(cookies.join("; "));
                    }
                }
                Err(error) => {
                    tracing::debug!(%error, "Yahoo's cookie fetch failed, continuing without it");
                }
            }
        }
        let mut request = Request::get(format!("{}/v1/test/getcrumb", self.query1))
            .timeout(Duration::from_secs(30))
            .header(
                http::header::USER_AGENT,
                http::HeaderValue::from_static(CHROME),
            );
        if let Some(cookie) = session.cookie.as_deref()
            && let Ok(value) = http::HeaderValue::from_str(cookie)
        {
            request = request.header(http::header::COOKIE, value);
        }
        let response = self.http.send(&request).await.ok()?;
        let crumb = response.text();
        if response.status == 429
            || crumb.contains("Too Many Requests")
            || crumb.is_empty()
            || crumb.contains("<html>")
        {
            tracing::debug!("Yahoo gave no crumb");
            return None;
        }
        session.crumb = Some(crumb.clone());
        Some(crumb)
    }

    /// `YfData.get`: the request with the crumb and the cookie; an error status
    /// is retried once with a new crumb, and `429` then fails.
    async fn get(&self, url: &str, params: &[(&str, &str)], timeout: Duration) -> Result<Response> {
        let mut session = self.session.lock().await;
        let crumb = self.crumb(&mut session).await;
        let build = |crumb: Option<&str>, cookie: Option<&str>| {
            let mut request = Request::get(url).timeout(timeout);
            for (name, value) in params {
                request = request.query(name, value);
            }
            if let Some(crumb) = crumb {
                request = request.query("crumb", crumb);
            }
            request = request.header(
                http::header::USER_AGENT,
                http::HeaderValue::from_static(CHROME),
            );
            if let Some(cookie) = cookie.and_then(|cookie| http::HeaderValue::from_str(cookie).ok())
            {
                request = request.header(http::header::COOKIE, cookie);
            }
            request
        };
        let response = self
            .http
            .send(&build(crumb.as_deref(), session.cookie.as_deref()))
            .await?;
        if response.status < 400 {
            return Ok(response);
        }
        *session = Session::default();
        let crumb = self.crumb(&mut session).await;
        let response = self
            .http
            .send(&build(crumb.as_deref(), session.cookie.as_deref()))
            .await?;
        if response.status == 429 {
            return Err(failure("Yahoo rate-limited the request"));
        }
        Ok(response)
    }

    /// `Lookup._fetch_lookup` and `_parse_response`: the documents, each with the
    /// fields of the frame pandas builds of them.
    async fn lookup_documents(
        &self,
        query: &str,
        r#type: InstrumentType,
    ) -> Result<Vec<HashMap<&'static str, Cell>>> {
        let params = [
            ("query", query),
            ("type", lookup_type(r#type)),
            ("start", "0"),
            ("count", "25"),
            ("formatted", "false"),
            ("fetchPricingData", "true"),
            ("lang", "en-US"),
            ("region", "US"),
        ];
        let response = self
            .get(
                &format!("{}/v1/finance/lookup", self.query1),
                &params,
                LOOKUP_TIMEOUT,
            )
            .await?;
        let text = response.text();
        if text.contains("Will be right back") {
            return Err(failure("Yahoo Finance is down"));
        }
        let Ok(data) = serde_json::from_str::<Value>(&text) else {
            tracing::error!("Yahoo's lookup gave faulty data");
            return Ok(Vec::new());
        };
        let Value::Object(data) = data else {
            return Err(failure("a lookup answer that is not an object"));
        };
        let finance = match data.get("finance") {
            None => serde_json::Map::new(),
            Some(Value::Object(finance)) => finance.clone(),
            Some(_) => return Err(failure("a lookup answer without finance")),
        };
        if finance
            .get("error")
            .is_some_and(crate::crypto::dataset::truthy)
        {
            return Err(failure("Yahoo's lookup returned an error"));
        }
        let documents = match finance.get("result") {
            None => Vec::new(),
            Some(Value::Array(result)) => match result.first() {
                None => Vec::new(),
                Some(Value::Object(first)) => match first.get("documents") {
                    None => Vec::new(),
                    Some(Value::Array(documents)) => documents.clone(),
                    Some(_) => return Err(failure("lookup documents that are not a list")),
                },
                Some(_) => return Err(failure("a lookup result that is not an object")),
            },
            Some(_) => return Err(failure("a lookup result that is not a list")),
        };
        let mut rows = Vec::new();
        let objects: Vec<&serde_json::Map<String, Value>> =
            documents.iter().filter_map(Value::as_object).collect();
        if objects.len() != documents.len() {
            return Err(failure("a lookup document that is not an object"));
        }
        let has_column = |key: &str| objects.iter().any(|document| document.contains_key(key));
        if !has_column("symbol") {
            return Ok(Vec::new());
        }
        let fields = [
            "symbol",
            "shortName",
            "longName",
            "name",
            "currency",
            "exchange",
            "regularMarketPrice",
        ];
        let numeric: HashMap<&str, bool> = fields
            .iter()
            .map(|key| {
                let present: Vec<&Value> = objects
                    .iter()
                    .filter_map(|document| document.get(*key))
                    .collect();
                let numeric = !present.is_empty()
                    && present
                        .iter()
                        .all(|value| value.is_number() || value.is_null());
                (*key, numeric)
            })
            .collect();
        for document in objects.iter() {
            let mut row = HashMap::new();
            for key in fields {
                let cell = if !has_column(key) {
                    Cell::Absent
                } else {
                    match document.get(key) {
                        None => Cell::NaN,
                        Some(Value::Null) if numeric.get(key) == Some(&true) => Cell::NaN,
                        Some(Value::Null) => Cell::Null,
                        Some(value) => Cell::Value(value.clone()),
                    }
                };
                row.insert(key, cell);
            }
            rows.push(row);
        }
        // An integer column stays integral unless a value is missing or a float.
        let integral = |key: &str| {
            rows.iter().all(|row| match row.get(key) {
                Some(Cell::Value(Value::Number(number))) => {
                    !number.to_string().contains(['.', 'e', 'E'])
                }
                _ => false,
            })
        };
        if !integral("regularMarketPrice") {
            for row in &mut rows {
                if let Some(Cell::Value(Value::Number(number))) =
                    row.get("regularMarketPrice").cloned()
                    && let Some(value) = number.to_string().parse::<f64>().ok()
                    && let Some(number) = serde_json::Number::from_f64(value)
                {
                    row.insert("regularMarketPrice", Cell::Value(Value::Number(number)));
                }
            }
        }
        Ok(rows)
    }

    /// `lookup`: the overviews of the lookup.
    pub async fn lookup(&self, request: &InstrumentDataRequest) -> Result<Vec<InstrumentOverview>> {
        let Some(query) = request.query() else {
            return Ok(Vec::new());
        };
        let mut results = Vec::new();
        for row in self.lookup_documents(query, request.r#type).await? {
            let cell = |key: &str| row.get(key).cloned().unwrap_or(Cell::Absent);
            let string = |cell: Cell| match cell {
                Cell::Absent | Cell::Null => Ok(None),
                Cell::Value(Value::String(text)) => Ok(Some(text)),
                _ => Err(failure("a lookup field pydantic rejects")),
            };
            let name = ["shortName", "longName", "name"]
                .into_iter()
                .map(cell)
                .find(Cell::truthy)
                .unwrap_or(cell("name"));
            let name = match name {
                Cell::Value(Value::String(text)) if text.is_empty() => None,
                other => string(other)?,
            };
            let currency = cell("currency");
            let currency = if currency.truthy() {
                Some(match currency {
                    Cell::NaN => "nan".to_owned(),
                    Cell::Value(value) => py_str(&value),
                    _ => String::new(),
                })
            } else {
                None
            };
            let price = match cell("regularMarketPrice") {
                Cell::Absent | Cell::Null => None,
                Cell::NaN => return Err(failure("a lookup price that is NaN")),
                Cell::Value(value) => Some(
                    pyjson::dezimal(&value)
                        .and_then(|price| price.round(2).ok())
                        .ok_or_else(|| failure("a lookup price that is not a number"))?,
                ),
            };
            results.push(InstrumentOverview {
                isin: None,
                name,
                currency,
                symbol: string(cell("symbol"))?,
                r#type: Some(request.r#type),
                market: string(cell("exchange"))?,
                price,
            });
        }
        Ok(results)
    }

    /// The symbols of the lookup in their order (`df.index`).
    async fn lookup_symbols(&self, query: &str, r#type: InstrumentType) -> Result<Vec<String>> {
        let mut symbols = Vec::new();
        for row in self.lookup_documents(query, r#type).await? {
            match row.get("symbol") {
                Some(Cell::Value(Value::String(symbol))) => symbols.push(symbol.clone()),
                _ => return Err(failure("a lookup symbol that is not a string")),
            }
        }
        Ok(symbols)
    }

    /// `_resolve_symbol_candidates`, cached for a day: the symbols of the lookup,
    /// liquid exchanges first, or the query where it looks like a ticker.
    async fn candidates(&self, query: &str, r#type: InstrumentType) -> Result<Vec<String>> {
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let key = (query.to_owned(), r#type);
        if let Some(cached) = self.candidates.get(&key) {
            return Ok(cached);
        }
        let mut symbols = self.lookup_symbols(query, r#type).await?;
        if symbols.is_empty() {
            symbols = if looks_like_ticker(query) {
                vec![query.to_owned()]
            } else {
                Vec::new()
            };
        } else {
            symbols.sort_by_key(|symbol| exchange_priority(symbol));
        }
        self.candidates.set(key, symbols.clone(), CANDIDATES_TTL);
        Ok(symbols)
    }

    /// `_resolve_symbol`: the first symbol of the lookup, or the query where it
    /// looks like a ticker.
    async fn resolve_symbol(&self, query: &str, r#type: InstrumentType) -> Result<Option<String>> {
        if query.is_empty() {
            return Ok(None);
        }
        if let Some(first) = self.lookup_symbols(query, r#type).await?.into_iter().next() {
            return Ok(Some(first));
        }
        Ok(looks_like_ticker(query).then(|| query.to_owned()))
    }

    /// The chart endpoint; a request that fails or answers no JSON is no data,
    /// as yfinance hides those errors, but a rate limit fails.
    async fn chart_json(&self, symbol: &str, params: &[(&str, &str)]) -> Result<Option<Value>> {
        let url = format!("{}/v8/finance/chart/{symbol}", self.query2);
        let response = match self.get(&url, params, HISTORY_TIMEOUT).await {
            Ok(response) => response,
            Err(error) if error.0.contains("rate-limited") => return Err(error),
            Err(error) => {
                tracing::error!(%error, "a Yahoo chart request failed");
                return Ok(None);
            }
        };
        let text = response.text();
        if text.contains("Will be right back") {
            return Ok(None);
        }
        Ok(serde_json::from_str(&text).ok())
    }

    /// `_get_ticker_tz`: the exchange's zone, kept once known.
    async fn time_zone(&self, symbol: &str) -> Result<Option<(String, TimeZone)>> {
        let known = self
            .time_zones
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(symbol)
            .cloned();
        let name = match known {
            Some(name) => Some(name),
            None => {
                let data = self
                    .chart_json(symbol, &[("range", "1d"), ("interval", "1d")])
                    .await?;
                data.as_ref()
                    .filter(|data| {
                        !data
                            .get("chart")
                            .and_then(|chart| chart.get("error"))
                            .is_some_and(|error| !error.is_null())
                    })
                    .and_then(|data| {
                        data.get("chart")?
                            .get("result")?
                            .get(0)?
                            .get("meta")?
                            .get("exchangeTimezoneName")?
                            .as_str()
                            .map(str::to_owned)
                    })
            }
        };
        let Some(name) = name else {
            return Ok(None);
        };
        let Ok(zone) = TimeZone::get(&name) else {
            return Ok(None);
        };
        self.time_zones
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(symbol.to_owned(), name.clone());
        Ok(Some((name, zone)))
    }

    /// `PriceHistory.history(start, end, auto_adjust=False)` of daily rows:
    /// between the midnights of `start` and `end` in the exchange's zone.
    async fn history(&self, symbol: &str, start: Date, end: Date) -> Result<Chart> {
        let Some((_, zone)) = self.time_zone(symbol).await? else {
            tracing::error!("{symbol}: possibly delisted; no timezone found");
            return Ok(Chart::default());
        };
        let (Some(period1), Some(period2)) = (midnight(start, &zone), midnight(end, &zone)) else {
            return Ok(Chart::default());
        };
        let (first, second) = (period1.to_string(), period2.to_string());
        // curl_cffi writes Python's booleans in lower case.
        let params = [
            ("period1", first.as_str()),
            ("period2", second.as_str()),
            ("interval", "1d"),
            ("includePrePost", "false"),
            ("events", "div,splits,capitalGains"),
        ];
        let data = self.chart_json(symbol, &params).await?;
        parse_chart(data.as_ref(), Some((period1, period2)), false)
    }

    /// `_fetch_history`: the finite closes of the days, without a currency yet.
    async fn fetch_history(
        &self,
        symbol: &str,
        from: Date,
        to: Date,
    ) -> Result<Vec<InstrumentPricePoint>> {
        let chart = self.history(symbol, from, to).await?;
        let mut points = Vec::new();
        for row in chart.rows.unwrap_or_default() {
            let Some(close) = row.close.filter(|close| close.is_finite()) else {
                continue;
            };
            let Some(price) = dezimal_of_float(close) else {
                continue;
            };
            points.push(InstrumentPricePoint {
                date: row.date,
                price,
                currency: String::new(),
            });
        }
        Ok(points)
    }

    /// `fast_info["currency"]` of a new ticker: the currency of the metadata of
    /// five days' chart, which yfinance reads whether or not the chart has
    /// prices; a missing key fails.
    async fn metadata_currency(&self, symbol: &str) -> Result<Value> {
        let data = self
            .chart_json(
                symbol,
                &[
                    ("range", "5d"),
                    ("interval", "1d"),
                    ("includePrePost", "true"),
                    ("events", "div,splits,capitalGains"),
                ],
            )
            .await?;
        let meta = parse_chart(data.as_ref(), None, false)
            .map(|chart| chart.meta)
            .unwrap_or_else(|_| {
                data.as_ref()
                    .and_then(|data| {
                        data.get("chart")?
                            .get("result")?
                            .get(0)?
                            .get("meta")?
                            .as_object()
                            .cloned()
                    })
                    .unwrap_or_default()
            });
        meta.get("currency")
            .cloned()
            .ok_or_else(|| failure("history metadata without a currency"))
    }

    /// `_fetch_currency`: `fast_info["currency"]`, else `info["currency"]`.
    async fn fetch_currency(&self, symbol: &str) -> Result<Option<String>> {
        let currency = self.metadata_currency(symbol).await?;
        if crate::crypto::dataset::truthy(&currency) {
            return Ok(Some(py_str(&currency)));
        }
        let Ok(info) = self.ticker_info(symbol).await else {
            return Ok(None);
        };
        Ok(info
            .get("currency")
            .filter(|currency| crate::crypto::dataset::truthy(currency))
            .map(py_str))
    }

    /// `get_history`: the prices of the first liquid candidate in the requested
    /// currency, else of the first candidate with prices.
    pub async fn get_history(
        &self,
        request: &InstrumentDataRequest,
        from: Date,
        to: Date,
        preferred_symbol: Option<&str>,
    ) -> std::result::Result<HistoryAnswer, HistoryFailure> {
        let Some(query) = request.query() else {
            return Ok(HistoryAnswer::default());
        };
        let mut candidates = self.candidates(query, request.r#type).await?;
        if let Some(preferred) = preferred_symbol.filter(|symbol| !symbol.is_empty()) {
            candidates.insert(0, preferred.to_owned());
        }
        if let Some(name) = request
            .name
            .as_deref()
            .filter(|name| !name.is_empty() && *name != query)
        {
            for candidate in self.candidates(name, request.r#type).await? {
                if !candidates.contains(&candidate) {
                    candidates.push(candidate);
                }
            }
        }
        let mut seen: Vec<String> = Vec::new();
        let mut fallback: Option<(Vec<InstrumentPricePoint>, String)> = None;
        let mut failed = false;
        for candidate in candidates {
            if candidate.is_empty() || seen.contains(&candidate) {
                continue;
            }
            seen.push(candidate.clone());
            let mut points = match self.fetch_history(&candidate, from, to).await {
                Ok(points) => points,
                Err(error) => {
                    tracing::error!(%error, "_fetch_history failed for {candidate}");
                    failed = true;
                    continue;
                }
            };
            if points.is_empty() {
                continue;
            }
            let Some(currency) = self.fetch_currency(&candidate).await? else {
                failed = true;
                continue;
            };
            if let Some(wanted) = request.currency.as_deref().filter(|c| !c.is_empty())
                && currency != wanted
            {
                continue;
            }
            for point in &mut points {
                point.currency = currency.clone();
            }
            if is_liquid(&points) {
                return Ok(answer(points, candidate));
            }
            if fallback.is_none() {
                fallback = Some((points, candidate));
            }
        }
        if let Some((points, candidate)) = fallback {
            return Ok(answer(points, candidate));
        }
        if failed {
            return Err(HistoryFailure::Unavailable);
        }
        Ok(HistoryAnswer::default())
    }

    /// `get_splits`: the splits of the preferred symbol or the first candidate;
    /// `None` where the history fails.
    pub async fn get_splits(
        &self,
        request: &InstrumentDataRequest,
        from: Date,
        to: Date,
        preferred_symbol: Option<&str>,
    ) -> Result<Option<Vec<InstrumentSplit>>> {
        let symbol = match preferred_symbol.filter(|symbol| !symbol.is_empty()) {
            Some(symbol) => Some(symbol.to_owned()),
            None => {
                let Some(query) = request.query() else {
                    return Ok(Some(Vec::new()));
                };
                self.candidates(query, request.r#type)
                    .await?
                    .into_iter()
                    .next()
            }
        };
        let Some(symbol) = symbol else {
            return Ok(Some(Vec::new()));
        };
        let chart = match self.history(&symbol, from, to).await {
            Ok(chart) => chart,
            Err(error) => {
                tracing::error!(%error, "get_splits failed for {symbol}");
                return Ok(None);
            }
        };
        let mut splits = Vec::new();
        for row in chart.rows.unwrap_or_default() {
            if let Some(split) = row.split.filter(|split| *split > 0.0)
                && let Some(ratio) = dezimal_of_float(split)
            {
                splits.push(InstrumentSplit {
                    date: row.date,
                    ratio,
                });
            }
        }
        Ok(Some(splits))
    }

    /// `Ticker.info`: quoteSummary and the quote, flattened.
    async fn ticker_info(&self, symbol: &str) -> Result<serde_json::Map<String, Value>> {
        let summary_url = format!("{}/v10/finance/quoteSummary/{symbol}", self.query2);
        let summary = self
            .raw_json(
                &summary_url,
                &[
                    ("modules", INFO_MODULES),
                    ("corsDomain", "finance.yahoo.com"),
                    ("formatted", "false"),
                    ("symbol", symbol),
                    ("lang", "en-US"),
                    ("region", "US"),
                ],
            )
            .await?;
        let quote = self
            .raw_json(
                &format!("{}/v7/finance/quote", self.query1),
                &[
                    ("symbols", symbol),
                    ("formatted", "false"),
                    ("lang", "en-US"),
                    ("region", "US"),
                ],
            )
            .await?;
        let mut merged: Vec<(String, PyJson)> = Vec::new();
        for (key, data) in [("quoteSummary", summary), ("quoteResponse", quote)] {
            let Some(first) = data
                .as_ref()
                .and_then(|data| data.get(key))
                .and_then(|section| section.get("result"))
                .and_then(PyJson::as_array)
                .and_then(<[PyJson]>::first)
                .and_then(PyJson::as_object)
            else {
                continue;
            };
            for (name, value) in first {
                let value = if name == "symbol" {
                    PyJson::String(symbol.to_owned())
                } else {
                    value.clone()
                };
                match merged.iter_mut().find(|(known, _)| known == name) {
                    Some(entry) => entry.1 = value,
                    None => merged.push((name.clone(), value)),
                }
            }
            if !first.iter().any(|(name, _)| name == "symbol") {
                merged.push(("symbol".to_owned(), PyJson::String(symbol.to_owned())));
            }
        }
        let mut info = serde_json::Map::new();
        for (key, value) in merged {
            match value {
                PyJson::Object(entries) => {
                    for (inner, value) in entries {
                        if value.is_null() {
                            continue;
                        }
                        info.insert(inner, unwrap_raw(value.to_value()));
                    }
                }
                PyJson::Null => {}
                other => {
                    info.insert(key, unwrap_raw(other.to_value()));
                }
            }
        }
        Ok(info)
    }

    /// `get_raw_json`: `None` for an error status, a failure for text that is no
    /// JSON.
    async fn raw_json(&self, url: &str, params: &[(&str, &str)]) -> Result<Option<PyJson>> {
        let response = self.get(url, params, Duration::from_secs(30)).await?;
        if !response.is_success() {
            tracing::error!(status = response.status, "a Yahoo info request failed");
            return Ok(None);
        }
        PyJson::parse(&response.body)
            .map(Some)
            .map_err(|error| Failure(error.to_string()))
    }

    /// `get_instrument_info`, cached for a minute, `None` included.
    pub async fn get_instrument_info(
        &self,
        query: &str,
        r#type: InstrumentType,
    ) -> Result<Option<InstrumentInfo>> {
        let key = (query.to_owned(), r#type);
        if let Some(cached) = self.info.get(&key) {
            return Ok(cached);
        }
        let info = self.fetch_info(query, r#type).await?;
        self.info.set(key, info.clone(), INFO_TTL);
        Ok(info)
    }

    /// The details as `get_instrument_info` reads them: `fast_info` answers only
    /// its keys without an underscore, so `get("last_price")` and
    /// `get("quote_type")` give `None` and the price comes from `info`.
    async fn fetch_info(
        &self,
        query: &str,
        r#type: InstrumentType,
    ) -> Result<Option<InstrumentInfo>> {
        let Some(symbol) = self.resolve_symbol(query, r#type).await? else {
            return Ok(None);
        };
        let mut currency = self.metadata_currency(&symbol).await?;
        let info = self.ticker_info(&symbol).await?;
        let price = match info.get("regularMarketPrice") {
            Some(price) if crate::crypto::dataset::truthy(price) => Some(price.clone()),
            _ => info.get("previousClose").cloned(),
        };
        if !crate::crypto::dataset::truthy(&currency) {
            currency = info.get("currency").cloned().unwrap_or(Value::Null);
        }
        let name = ["longName", "shortName"]
            .into_iter()
            .filter_map(|key| info.get(key))
            .find(|value| crate::crypto::dataset::truthy(value))
            .cloned()
            .unwrap_or_else(|| Value::String(symbol.clone()));
        let (Some(price), false) = (price.filter(|price| !price.is_null()), currency.is_null())
        else {
            return Ok(None);
        };
        let price = pyjson::dezimal(&price).ok_or_else(|| failure("a price Dezimal rejects"))?;
        Ok(Some(InstrumentInfo {
            name: super::common::required_str(&name)?,
            currency: py_str(&currency),
            r#type,
            price,
            symbol: Some(symbol),
            issuer: None,
        }))
    }
}

/// yfinance's `_format` of an info value: `{"raw": x, "fmt": y}` becomes `x`.
fn unwrap_raw(value: Value) -> Value {
    match value {
        Value::Object(map) if map.contains_key("raw") && map.contains_key("fmt") => {
            map.get("raw").cloned().unwrap_or(Value::Null)
        }
        Value::String(text) => Value::String(text.replace('\u{a0}', " ")),
        other => other,
    }
}

fn answer(points: Vec<InstrumentPricePoint>, symbol: String) -> HistoryAnswer {
    HistoryAnswer {
        points,
        symbol: Some(symbol),
        source: Some("yfinance".to_owned()),
    }
}

/// Why `get_history` gave nothing.
#[derive(Debug)]
pub enum HistoryFailure {
    /// `InstrumentProviderUnavailable`: a candidate failed and none had prices.
    Unavailable,
    /// Another exception, which the adapter logs as a failure of the provider.
    Failed(Failure),
}

impl From<Failure> for HistoryFailure {
    fn from(failure: Failure) -> Self {
        HistoryFailure::Failed(failure)
    }
}

/// A daily row before the events are merged.
#[derive(Debug, Clone)]
struct RawRow {
    date: Date,
    values: [Option<f64>; 6],
    close: Option<f64>,
    split: Option<f64>,
    other_event: bool,
}

/// `history()` from the chart answer: the failure checks, the quotes, the
/// events and the cleaning of daily rows.
fn parse_chart(data: Option<&Value>, bounds: Option<(i64, i64)>, keepna: bool) -> Result<Chart> {
    let meta = data
        .and_then(|data| data.get("chart"))
        .and_then(|chart| chart.get("result"))
        .and_then(Value::as_array)
        .and_then(|result| result.first())
        .and_then(|first| first.get("meta"))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let Some(Value::Object(data)) = data else {
        return Ok(Chart { meta, rows: None });
    };
    if data.contains_key("status_code") {
        return Ok(Chart { meta, rows: None });
    }
    let chart = match data.get("chart") {
        Some(chart) if crate::crypto::dataset::truthy(chart) => chart,
        _ => return Ok(Chart { meta, rows: None }),
    };
    let error = chart
        .get("error")
        .ok_or_else(|| failure("a chart without an error field"))?;
    if crate::crypto::dataset::truthy(error) {
        return Ok(Chart { meta, rows: None });
    }
    let result = match chart
        .get("result")
        .ok_or_else(|| failure("a chart without a result"))?
    {
        Value::Array(result) if !result.is_empty() => result,
        Value::Null | Value::Array(_) => return Ok(Chart { meta, rows: None }),
        _ => return Err(failure("a chart result that is not a list")),
    };
    let first = result
        .first()
        .ok_or_else(|| failure("an empty chart result"))?;
    let quote = first
        .get("indicators")
        .and_then(|indicators| indicators.get("quote"))
        .and_then(|quote| quote.get(0))
        .ok_or_else(|| failure("a chart without quotes"))?;
    if !crate::crypto::dataset::truthy(quote) {
        return Ok(Chart { meta, rows: None });
    }
    for key in ["instrumentType", "exchangeTimezoneName", "currency"] {
        if !meta.contains_key(key) {
            return Err(failure("chart metadata without a field yfinance reads"));
        }
    }
    let expect_capital_gains = matches!(
        meta.get("instrumentType").and_then(Value::as_str),
        Some("MUTUALFUND" | "ETF")
    );
    let zone = meta
        .get("exchangeTimezoneName")
        .and_then(Value::as_str)
        .and_then(|name| TimeZone::get(name).ok())
        .ok_or_else(|| failure("a chart of an unknown zone"))?;
    let timestamps = first
        .get("timestamp")
        .and_then(Value::as_array)
        .ok_or_else(|| failure("a chart without timestamps"))?;
    let column = |name: &str| -> Vec<Option<f64>> {
        quote
            .get(name)
            .and_then(Value::as_array)
            .map(|values| values.iter().map(|value| float(Some(value))).collect())
            .unwrap_or_default()
    };
    let closes = column("close");
    let adjclose: Vec<Option<f64>> = match first
        .get("indicators")
        .and_then(|indicators| indicators.get("adjclose"))
        .and_then(|adj| adj.get(0))
        .and_then(|adj| adj.get("adjclose"))
        .and_then(Value::as_array)
    {
        Some(values) => values.iter().map(|value| float(Some(value))).collect(),
        None => closes.clone(),
    };
    let columns = [
        column("open"),
        column("high"),
        column("low"),
        closes.clone(),
        adjclose,
        column("volume"),
    ];
    let mut quotes: Vec<(i64, [Option<f64>; 6])> = Vec::new();
    for (index, timestamp) in timestamps.iter().enumerate() {
        let seconds = timestamp
            .as_i64()
            .ok_or_else(|| failure("a timestamp that is not an integer"))?;
        let mut values = [None; 6];
        for (value, column) in values.iter_mut().zip(&columns) {
            *value = column.get(index).copied().flatten();
        }
        quotes.push((seconds, values));
    }
    quotes.sort_by_key(|(seconds, _)| *seconds);
    if let (Some((_, end)), Some((last, _))) = (bounds, quotes.last())
        && *last >= end
    {
        quotes.pop();
    }
    // `set_df_tz` and `fix_Yahoo_dst_issue`.
    let mut rows: Vec<RawRow> = Vec::new();
    let mut first_moment: Option<jiff::ZonedDateTime> = None;
    for (seconds, values) in &quotes {
        let (zoned, _) =
            local(*seconds, &zone).ok_or_else(|| failure("a time beyond the calendar"))?;
        let zoned = if zoned.minute() == 0 && matches!(zoned.hour(), 22 | 23) {
            zoned
                .checked_add(jiff::Span::new().hours(24 - i64::from(zoned.hour())))
                .map_err(|_| failure("a time beyond the calendar"))?
        } else {
            zoned
        };
        if first_moment.is_none() {
            first_moment = Some(zoned.clone());
        }
        rows.push(RawRow {
            date: zoned.date(),
            values: *values,
            close: values[3],
            split: None,
            other_event: false,
        });
    }
    // The events, within the range of the rows.
    let start_floor = match (bounds, &first_moment) {
        (Some(_), Some(first)) => Some(
            first
                .start_of_day()
                .map_err(|_| failure("a day beyond the calendar"))?
                .timestamp()
                .as_second(),
        ),
        _ => None,
    };
    let events = |name: &str| -> Vec<(i64, Option<f64>)> {
        let Some(Value::Object(map)) = first.get("events").and_then(|events| events.get(name))
        else {
            return Vec::new();
        };
        let mut list: Vec<(i64, Option<f64>)> = map
            .values()
            .filter_map(|event| {
                let date = event.get("date")?.as_i64()?;
                let value = match name {
                    "splits" => float(event.get("numerator"))
                        .zip(float(event.get("denominator")))
                        .and_then(|(numerator, denominator)| ratio(numerator, denominator)),
                    _ => float(event.get("amount")),
                };
                Some((date, value))
            })
            .collect();
        list.sort_by_key(|(date, _)| *date);
        list.retain(|(date, _)| {
            start_floor.is_none_or(|floor| *date >= floor)
                && bounds.is_none_or(|(_, end)| *date < end)
        });
        list
    };
    let mut kinds = vec![
        ("dividends", events("dividends")),
        ("splits", events("splits")),
    ];
    if expect_capital_gains {
        kinds.push(("capitalGains", events("capitalGains")));
    }
    for (kind, list) in kinds {
        if rows.is_empty() {
            break;
        }
        for (seconds, value) in list {
            let (_, date) =
                local(seconds, &zone).ok_or_else(|| failure("a time beyond the calendar"))?;
            let first_date = rows.first().map(|row| row.date);
            let last_date = rows.last().map(|row| row.date);
            let in_range = first_date.is_some_and(|first| date >= first)
                && last_date.is_some_and(|last| date <= last);
            let target = if in_range {
                rows.iter().rposition(|row| row.date <= date)
            } else {
                rows.push(RawRow {
                    date,
                    values: [None, None, None, None, None, Some(0.0)],
                    close: None,
                    split: None,
                    other_event: false,
                });
                rows.sort_by_key(|row| row.date);
                rows.iter().rposition(|row| row.date == date)
            };
            if let Some(row) = target.and_then(|index| rows.get_mut(index)) {
                if kind == "splits" {
                    row.split = value;
                } else if value.is_none_or(|value| value != 0.0) {
                    // A dividend or capital gain, or one pandas reads as NaN.
                    row.other_event = true;
                }
            }
        }
    }
    // `fix_Yahoo_returning_live_separate`, then the first of each day.
    if rows.len() > 1
        && let [.., second_last, last] = rows.as_slice()
        && second_last.date == last.date
    {
        let index = rows.len() - 2;
        rows.remove(index);
    }
    let mut seen: Vec<Date> = Vec::new();
    rows.retain(|row| {
        if seen.contains(&row.date) {
            false
        } else {
            seen.push(row.date);
            true
        }
    });
    if !keepna {
        rows.retain(|row| {
            let volume = row.values[5].unwrap_or(0.0);
            let prices = row.values[..5]
                .iter()
                .any(|value| value.is_some_and(|value| !value.is_nan() && value != 0.0));
            prices
                || (volume != 0.0 && !volume.is_nan())
                || row.split.is_some_and(|split| split != 0.0)
                || row.other_event
        });
    }
    Ok(Chart {
        meta,
        rows: Some(
            rows.into_iter()
                .map(|row| Row {
                    date: row.date,
                    close: row.close,
                    split: row.split,
                })
                .collect(),
        ),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn orders_candidates_by_exchange() {
        let mut symbols = vec!["A.MU", "A", "A.DE", "A.L"];
        symbols.sort_by_key(|symbol| exchange_priority(symbol));
        assert_eq!(symbols, ["A.DE", "A.L", "A", "A.MU"]);
        assert!(looks_like_ticker("BRK-B"));
        assert!(!looks_like_ticker("IE00B4L5Y983"));
        assert!(!looks_like_ticker("Apple Inc"));
    }

    #[test]
    fn cleans_daily_rows_like_yfinance() {
        // 2026-03-02..05 at 08:00 UTC in Berlin, a split on the 4th, a row past
        // the end, and a row at 23:00 the day before the 5th.
        let day = |d: i64| 1_772_438_400 + (d - 2) * 86_400 + 8 * 3600;
        let data = json!({"chart": {"error": null, "result": [{
            "meta": {"instrumentType": "EQUITY", "exchangeTimezoneName": "Europe/Berlin", "currency": "EUR"},
            "timestamp": [day(2), day(3), day(4), 1_772_665_200, day(9)],
            "indicators": {"quote": [{"close": [10.5, null, 12.0, 13.0, 99.0], "open": [1, null, 1, 1, 1],
                "high": [1, null, 1, 1, 1], "low": [1, null, 1, 1, 1], "volume": [5, null, 5, 5, 5]}]},
            "events": {"splits": {"x": {"date": day(4), "numerator": 2, "denominator": 1}}}
        }]}});
        let end = 1_772_665_200 + 3 * 86_400;
        let chart = parse_chart(
            Some(&data),
            Some((day(2) - 8 * 3600, end - 86_400 + 3600)),
            false,
        )
        .unwrap();
        let rows = chart.rows.unwrap();
        let dates: Vec<String> = rows.iter().map(|row| row.date.to_string()).collect();
        assert_eq!(dates, ["2026-03-02", "2026-03-04", "2026-03-05"]);
        assert_eq!(rows[1].split, Some(2.0));
        assert_eq!(rows[2].close, Some(13.0));
        assert_eq!(ratio(2.0, 3.0), Some(0.6666666666666666));
    }
}
