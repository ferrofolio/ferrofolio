// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `extraetf_client.py`: extraETF's search and ETF details.
//!
//! Python joined its base URL, which ends with a slash, with
//! `/api-v3/search/full/`, so every search asked for `//api-v3/...`, which
//! extraETF answers with `404`, and fell back to the next provider. Since slice
//! P8b both ask for `api-v3/search/full/`.

use std::time::Duration;

use core_domain::instrument::{
    InstrumentDataRequest, InstrumentInfo, InstrumentOverview, InstrumentType,
};
use infra_http::{Client, Request};
use serde_json::Value;

use super::common::{self, FIREFOX, Result, header};
use crate::cache::TtlCache;
use core_domain::pyjson::{self, PyJson};

const SEARCH_TTL: Duration = Duration::from_secs(3_600);
const INFO_TTL: Duration = Duration::from_secs(43_200);

/// `ExtraEtfClient`.
#[derive(Debug)]
pub struct ExtraEtfClient {
    http: Client,
    base: String,
    search_cache: TtlCache<String, Vec<Value>>,
    info_cache: TtlCache<(String, InstrumentType), Option<InstrumentInfo>>,
}

/// `_safe_str`: a stripped string that is not empty.
fn safe_str(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

impl ExtraEtfClient {
    pub fn new(http: Client, base: String) -> Self {
        ExtraEtfClient {
            http,
            base,
            search_cache: TtlCache::default(),
            info_cache: TtlCache::default(),
        }
    }

    fn headers() -> [(http::HeaderName, http::HeaderValue); 2] {
        [
            header("user-agent", FIREFOX),
            header("accept", "application/json"),
        ]
    }

    /// `search`: ETFs only, one result per ISIN.
    pub async fn search(&self, request: &InstrumentDataRequest) -> Result<Vec<InstrumentOverview>> {
        if request.r#type != InstrumentType::Etf {
            return Ok(Vec::new());
        }
        let Some(query) = request.query() else {
            return Ok(Vec::new());
        };
        let docs = self.search_docs(query).await?;
        let mut seen = std::collections::HashSet::new();
        let mut results = Vec::new();
        for doc in &docs {
            let Value::Object(doc) = doc else {
                continue;
            };
            let Some(isin) = safe_str(doc.get("isin")) else {
                continue;
            };
            if !seen.insert(isin.clone()) {
                continue;
            }
            let name = safe_str(doc.get("fondname"))
                .or_else(|| safe_str(doc.get("name")))
                .unwrap_or_else(|| isin.clone());
            results.push(InstrumentOverview {
                isin: Some(isin),
                name: Some(name),
                currency: safe_str(doc.get("currency")),
                r#type: Some(InstrumentType::Etf),
                ..InstrumentOverview::default()
            });
        }
        Ok(results)
    }

    /// `_search`, cached for an hour where it answers.
    async fn search_docs(&self, query: &str) -> Result<Vec<Value>> {
        if let Some(cached) = self.search_cache.get(&query.to_owned()) {
            return Ok(cached);
        }
        let request = Request::get(format!("{}api-v3/search/full/", self.base))
            .query("limit", "50")
            .query("offset", "0")
            .query("leverage", "0")
            .query("product_type", "etf,etc")
            .query("query", query)
            .query("enable_promotions", "false")
            .timeout(Duration::from_secs(15));
        let response = common::send(&self.http, request, &Self::headers()).await?;
        if !response.is_success() {
            tracing::error!(status = response.status, "ExtraETF API error");
            return Err(common::status_failure(&response));
        }
        let docs = match common::json(&response)? {
            Value::Object(data) => match data.get("docs") {
                Some(Value::Array(docs)) => docs.clone(),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        };
        self.search_cache
            .set(query.to_owned(), docs.clone(), SEARCH_TTL);
        Ok(docs)
    }

    /// `get_instrument_info`, cached for twelve hours, `None` included.
    pub async fn get_instrument_info(
        &self,
        query: &str,
        r#type: InstrumentType,
    ) -> Result<Option<InstrumentInfo>> {
        if r#type != InstrumentType::Etf {
            return Ok(None);
        }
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
        let request = Request::get(format!("{}api-v2/detail/", self.base))
            .query("isin", query.trim())
            .query("extraetf_locale", "es")
            .timeout(Duration::from_secs(6));
        let response = common::send(&self.http, request, &Self::headers()).await?;
        if !response.is_success() {
            tracing::error!(
                status = response.status,
                "ExtraETF get_instrument_info error"
            );
            if response.status == 404 {
                return Ok(None);
            }
            return Err(common::status_failure(&response));
        }
        // The returns are taken in the order of the text.
        let data = PyJson::parse(&response.body)
            .map_err(|error| super::common::Failure(error.to_string()))?;
        let Some(item) = data
            .as_object()
            .and(data.get("results"))
            .and_then(PyJson::as_array)
            .and_then(|results| results.first())
            .filter(|item| item.as_object().is_some())
        else {
            return Ok(None);
        };
        let present =
            |value: Option<&PyJson>| value.filter(|value| !value.is_null()).map(PyJson::to_value);
        let name = present(item.get("fondname"));
        let mut currency = present(item.get("currency"));
        let mut price: Option<Value> = None;
        if let (Some(PyJson::Object(returns)), Some(wanted)) = (item.get("returns"), &currency) {
            for (_, data) in returns {
                if data.as_object().is_none() {
                    continue;
                }
                if data.get("price_currency").map(PyJson::to_value).as_ref() != Some(wanted) {
                    continue;
                }
                if let Some(close) = present(data.get("close_price")) {
                    price = Some(close);
                    break;
                }
            }
        }
        if price.is_none()
            && let Some(quote) = item
                .get("last_quote")
                .filter(|quote| quote.as_object().is_some())
        {
            price = present(quote.get("m"));
            currency = present(quote.get("c"));
        }
        let (Some(name), Some(currency), Some(price)) = (name, currency, price) else {
            return Ok(None);
        };
        let Some(price) = pyjson::dezimal_of_str(&price) else {
            tracing::error!("failed to parse an ExtraETF price");
            return Ok(None);
        };
        Ok(Some(InstrumentInfo {
            name: common::required_str(&name)?,
            currency: common::required_str(&currency)?,
            r#type,
            price,
            symbol: None,
            issuer: None,
        }))
    }
}
