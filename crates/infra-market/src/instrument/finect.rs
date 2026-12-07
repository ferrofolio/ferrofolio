// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `finect_client.py`: Finect's search, product details and daily
//! prices of funds and ETFs.

use std::time::Duration;

use core_app::ports::market::HistoryAnswer;
use core_domain::dates::Date;
use core_domain::datetime::DateTime;
use core_domain::instrument::{
    InstrumentDataRequest, InstrumentInfo, InstrumentOverview, InstrumentPricePoint, InstrumentType,
};
use infra_http::{Client, Request};
use serde_json::Value;

use super::common::{self, FIREFOX, Failure, Result, get_in, header, optional_str};
use crate::cache::TtlCache;
use crate::crypto::dataset::truthy;
use core_domain::pyjson;

const SEARCH_TTL: Duration = Duration::from_secs(86_400);
const INFO_TTL: Duration = Duration::from_secs(43_200);

/// The public key of Finect's web app, not a user credential, stored as Python
/// stores it, in ROT13.
const API_KEY_ROT13: &str = "BtpdnaHkD4F6L5IIiajyWnlHhkrt8Nu5"; // gitleaks:allow

fn rot13(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            'a'..='m' | 'A'..='M' => char::from(u8::try_from(u32::from(c) + 13).unwrap_or(b'?')),
            'n'..='z' | 'N'..='Z' => char::from(u8::try_from(u32::from(c) - 13).unwrap_or(b'?')),
            other => other,
        })
        .collect()
}

/// `FinectClient`.
#[derive(Debug)]
pub struct FinectClient {
    http: Client,
    base: String,
    search_cache: TtlCache<String, Vec<Value>>,
    series_cache: TtlCache<(String, String, Date), Vec<Value>>,
    info_cache: TtlCache<(String, InstrumentType), Option<InstrumentInfo>>,
}

/// `_infer_type`.
fn infer_type(raw: Option<&Value>) -> Option<InstrumentType> {
    match raw.and_then(Value::as_str) {
        Some("etf") => Some(InstrumentType::Etf),
        Some("fund" | "plan") => Some(InstrumentType::MutualFund),
        _ => None,
    }
}

/// `item.get("entity") if isinstance(item.get("entity"), dict) else {}`.
fn entity(item: &serde_json::Map<String, Value>) -> serde_json::Map<String, Value> {
    match item.get("entity") {
        Some(Value::Object(entity)) => entity.clone(),
        _ => serde_json::Map::new(),
    }
}

fn product_path(r#type: InstrumentType) -> &'static str {
    if r#type == InstrumentType::MutualFund {
        "funds"
    } else {
        "etfs"
    }
}

impl FinectClient {
    pub fn new(http: Client, base: String) -> Self {
        FinectClient {
            http,
            base,
            search_cache: TtlCache::default(),
            series_cache: TtlCache::default(),
            info_cache: TtlCache::default(),
        }
    }

    fn headers() -> [(http::HeaderName, http::HeaderValue); 3] {
        [
            header("key", &rot13(API_KEY_ROT13)),
            header("user-agent", FIREFOX),
            header("accept", "application/json"),
        ]
    }

    /// `search`.
    pub async fn search(&self, request: &InstrumentDataRequest) -> Result<Vec<InstrumentOverview>> {
        let Some(query) = request.query() else {
            return Ok(Vec::new());
        };
        let mut results = Vec::new();
        for item in self.search_raw(query).await? {
            if let Some(overview) = process_item(&item, request)? {
                results.push(overview);
            }
        }
        Ok(results)
    }

    /// `_search_raw`, cached for a day where it answers.
    async fn search_raw(&self, query: &str) -> Result<Vec<Value>> {
        if let Some(cached) = self.search_cache.get(&query.to_owned()) {
            return Ok(cached);
        }
        let request = Request::get(format!("{}/search", self.base))
            .query("q", query)
            .timeout(Duration::from_secs(10));
        let response = common::send(&self.http, request, &Self::headers()).await?;
        if !response.is_success() {
            tracing::error!(status = response.status, "Finect client error");
            return Err(common::status_failure(&response));
        }
        let items = match common::json(&response)? {
            Value::Object(data) => match data.get("data") {
                Some(Value::Array(items)) => items.clone(),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        };
        self.search_cache
            .set(query.to_owned(), items.clone(), SEARCH_TTL);
        Ok(items)
    }

    /// `get_history`: the daily prices from `from_date` within the range, in the
    /// requested currency or euros.
    pub async fn get_history(
        &self,
        request: &InstrumentDataRequest,
        from_date: Date,
        to_date: Date,
        preferred_symbol: Option<&str>,
    ) -> Result<HistoryAnswer> {
        let (product_id, path) = match preferred_symbol.filter(|symbol| !symbol.is_empty()) {
            Some(symbol) => (symbol.to_owned(), product_path(request.r#type)),
            None => match self.resolve_product(request).await? {
                Some(found) => found,
                None => return Ok(HistoryAnswer::default()),
            },
        };
        let raw = self.timeseries(path, &product_id, from_date).await?;
        let points = parse_timeseries(&raw, request, from_date, to_date)?;
        if points.is_empty() {
            return Ok(HistoryAnswer::default());
        }
        Ok(HistoryAnswer {
            points,
            symbol: Some(product_id),
            source: Some("finect".to_owned()),
        })
    }

    /// `_resolve_product`: the first search result of the type (and ISIN) with
    /// an id.
    async fn resolve_product(
        &self,
        request: &InstrumentDataRequest,
    ) -> Result<Option<(String, &'static str)>> {
        let Some(query) = request.query() else {
            return Ok(None);
        };
        for item in self.search_raw(query).await? {
            let Value::Object(item) = item else {
                continue;
            };
            let Some(inferred) = infer_type(item.get("type")) else {
                continue;
            };
            if inferred != request.r#type {
                continue;
            }
            let entity = entity(&item);
            let isin = optional_str(entity.get("isin"))?;
            if let (Some(wanted), Some(isin)) = (
                request.isin.as_deref().filter(|isin| !isin.is_empty()),
                &isin,
            ) && isin.to_uppercase() != wanted.to_uppercase()
            {
                continue;
            }
            let id = item
                .get("id")
                .filter(|id| truthy(id))
                .or_else(|| entity.get("id").filter(|id| truthy(id)));
            let Some(id) = id else {
                continue;
            };
            return Ok(Some((common::py_str(id), product_path(inferred))));
        }
        Ok(None)
    }

    /// `_get_timeseries`, cached for a day where it answers; `404` is no prices.
    async fn timeseries(
        &self,
        path: &str,
        product_id: &str,
        from_date: Date,
    ) -> Result<Vec<Value>> {
        let key = (path.to_owned(), product_id.to_owned(), from_date);
        if let Some(cached) = self.series_cache.get(&key) {
            return Ok(cached);
        }
        let request = Request::get(format!(
            "{}/products/collectives/{path}/{product_id}/timeseries",
            self.base
        ))
        .query("start", &from_date.to_string())
        .timeout(Duration::from_secs(30));
        let response = common::send(&self.http, request, &Self::headers()).await?;
        let items = if response.is_success() {
            match common::json(&response)? {
                Value::Object(data) => match data.get("data") {
                    Some(Value::Array(items)) => items.clone(),
                    _ => Vec::new(),
                },
                _ => Vec::new(),
            }
        } else if response.status == 404 {
            Vec::new()
        } else {
            tracing::error!(status = response.status, "Finect timeseries error");
            return Err(common::status_failure(&response));
        };
        self.series_cache.set(key, items.clone(), SEARCH_TTL);
        Ok(items)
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
        let isin = query.trim();
        let request = Request::get(format!(
            "{}/products/collectives/{}/{isin}",
            self.base,
            product_path(r#type)
        ))
        .query("expand", "documents,breakdown,stats/performance")
        .timeout(Duration::from_secs(10));
        let response = common::send(&self.http, request, &Self::headers()).await?;
        if !response.is_success() {
            tracing::error!(status = response.status, "Finect get_instrument_info error");
            if response.status == 404 {
                return Ok(None);
            }
            return Err(common::status_failure(&response));
        }
        let Value::Object(data) = common::json(&response)? else {
            return Ok(None);
        };
        let Some(Value::Object(item)) = data.get("data") else {
            return Ok(None);
        };
        let name = match get_in(item.get("class"), "name")?.filter(|name| truthy(name)) {
            Some(name) => Some(name),
            None => item.get("name"),
        };
        let currency = get_in(item.get("currency"), "code")?;
        let price = match item.get("lastQuote") {
            Some(Value::Object(quote)) => quote.get("price"),
            _ => None,
        };
        fn present(value: Option<&Value>) -> Option<&Value> {
            value.filter(|value| !value.is_null())
        }
        let (Some(name), Some(currency), Some(price)) =
            (present(name), present(currency), present(price))
        else {
            return Ok(None);
        };
        let Some(price) = pyjson::dezimal(price) else {
            tracing::error!("failed to parse a Finect price");
            return Ok(None);
        };
        Ok(Some(InstrumentInfo {
            name: common::required_str(name)?,
            currency: common::required_str(currency)?,
            r#type,
            price,
            symbol: None,
            issuer: None,
        }))
    }
}

/// `_process_item`.
fn process_item(
    item: &Value,
    request: &InstrumentDataRequest,
) -> Result<Option<InstrumentOverview>> {
    let Value::Object(item) = item else {
        return Ok(None);
    };
    let Some(inferred) = infer_type(item.get("type")) else {
        return Ok(None);
    };
    let entity = entity(item);
    let isin = optional_str(entity.get("isin"))?;
    let title = optional_str(item.get("title"))?;
    let class_name = optional_str(entity.get("fund_class_name"))?;
    let fund_name = optional_str(entity.get("fund_name"))?;
    if inferred != request.r#type {
        return Ok(None);
    }
    let Some(name) = title.or(class_name).or(fund_name) else {
        return Ok(None);
    };
    Ok(Some(InstrumentOverview {
        isin,
        name: Some(name),
        r#type: Some(inferred),
        ..InstrumentOverview::default()
    }))
}

/// `_parse_timeseries`: the points within the range, sorted by date.
fn parse_timeseries(
    raw: &[Value],
    request: &InstrumentDataRequest,
    from_date: Date,
    to_date: Date,
) -> Result<Vec<InstrumentPricePoint>> {
    let currency = request
        .currency
        .clone()
        .filter(|currency| !currency.is_empty())
        .unwrap_or_else(|| "EUR".to_owned());
    let mut points = Vec::new();
    for item in raw {
        let Value::Object(item) = item else {
            continue;
        };
        let (Some(moment), Some(price)) = (
            item.get("datetime").filter(|value| truthy(value)),
            item.get("price").filter(|value| !value.is_null()),
        ) else {
            continue;
        };
        let parsed = DateTime::from_isoformat(&common::py_str(moment).replace('Z', "+00:00"))
            .ok()
            .zip(pyjson::dezimal_of_str(price));
        let Some((day, price)) = parsed.and_then(|(moment, price)| Some((moment.date()?, price)))
        else {
            tracing::error!("failed to parse a Finect timeseries point");
            continue;
        };
        if day < from_date || day > to_date {
            continue;
        }
        points.push(InstrumentPricePoint {
            date: day,
            price,
            currency: currency.clone(),
        });
    }
    points.sort_by_key(|point| point.date);
    Ok(points)
}

impl From<Failure> for core_app::ports::market::ProviderError {
    fn from(failure: Failure) -> Self {
        core_app::ports::market::ProviderError(failure.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_the_key_as_python() {
        assert_eq!(rot13("Abc-Nop"), "Nop-Abc");
    }
}
