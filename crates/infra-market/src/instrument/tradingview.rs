// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `tradingview_client.py`: TradingView's symbol search, for stocks.

use std::time::Duration;

use core_domain::instrument::{InstrumentDataRequest, InstrumentOverview, InstrumentType};
use infra_http::{Client, Request};
use serde_json::Value;

use super::common::{self, FIREFOX, Result, header, optional_str};
use crate::cache::TtlCache;

const TTL: Duration = Duration::from_secs(86_400);

/// `TradingViewClient`.
#[derive(Debug)]
pub struct TradingViewClient {
    http: Client,
    url: String,
    cache: TtlCache<String, Vec<Value>>,
}

impl TradingViewClient {
    pub fn new(http: Client, url: String) -> Self {
        TradingViewClient {
            http,
            url,
            cache: TtlCache::default(),
        }
    }

    /// `search`: the stocks of the answer with a description.
    pub async fn search(&self, request: &InstrumentDataRequest) -> Result<Vec<InstrumentOverview>> {
        if request.r#type != InstrumentType::Stock {
            return Ok(Vec::new());
        }
        let Some(query) = request.query() else {
            return Ok(Vec::new());
        };
        let mut results = Vec::new();
        for item in self.search_raw(query).await {
            if let Some(overview) = process_item(&item)? {
                results.push(overview);
            }
        }
        Ok(results)
    }

    /// `_search_raw`, cached for a day whatever it gives; a failure gives an
    /// empty list.
    async fn search_raw(&self, query: &str) -> Vec<Value> {
        if let Some(cached) = self.cache.get(&query.to_owned()) {
            return cached;
        }
        let symbols = match self.fetch(query).await {
            Ok(symbols) => symbols,
            Err(error) => {
                tracing::error!(%error, "TradingView search request failed");
                Vec::new()
            }
        };
        self.cache.set(query.to_owned(), symbols.clone(), TTL);
        symbols
    }

    async fn fetch(&self, query: &str) -> Result<Vec<Value>> {
        let request = Request::get(&self.url)
            .query("text", query)
            .query("domain", "production")
            .query("search_type", "stocks")
            .timeout(Duration::from_secs(10));
        let headers = [
            header("origin", "https://es.tradingview.com"),
            header("user-agent", FIREFOX),
            header("accept", "application/json"),
        ];
        let response = common::send(&self.http, request, &headers).await?;
        if !response.is_success() {
            return Err(common::status_failure(&response));
        }
        Ok(match common::json(&response)? {
            Value::Object(data) => match data.get("symbols") {
                Some(Value::Array(symbols)) => symbols.clone(),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        })
    }
}

/// `_process_raw_item`: a stock with a description.
fn process_item(item: &Value) -> Result<Option<InstrumentOverview>> {
    let Value::Object(item) = item else {
        return Ok(None);
    };
    if item.get("type") != Some(&Value::String("stock".to_owned())) {
        return Ok(None);
    }
    let name = optional_str(item.get("description"))?;
    if name.is_none() {
        return Ok(None);
    }
    Ok(Some(InstrumentOverview {
        isin: optional_str(item.get("isin"))?,
        name,
        currency: optional_str(item.get("currency_code"))?,
        symbol: optional_str(item.get("symbol"))?,
        r#type: Some(InstrumentType::Stock),
        market: optional_str(item.get("exchange"))?,
        price: None,
    }))
}
