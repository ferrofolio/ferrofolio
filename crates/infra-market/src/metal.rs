// SPDX-License-Identifier: AGPL-3.0-only

//! Ports of `ferrofolio/infrastructure/client/rates/metal`: the current prices of
//! the metals from gold-api.com, then the Royal Mint, with Python's caches, and
//! the historic prices from the source `METAL_RATES_URL` names.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use core_app::ports::market::{
    BoxFuture, HistoricMetalPriceProvider, MetalPriceProvider, ProviderError,
};
use core_domain::Dezimal;
use core_domain::commodity::{CommodityType, WeightUnit};
use core_domain::dates::{Date, iso_date};
use core_domain::exchange_rate::{CommodityExchangeRate, HistoricMetalRates};
use indexmap::IndexMap;
use infra_http::{Client, Error, Request};
use serde_json::Value;

use crate::cache::TtlCache;
use core_domain::pyjson;

/// `PRICE_CACHE_TTL`.
const PRICE_CACHE_TTL: Duration = Duration::from_secs(20 * 60);
/// `NONE_PRICE_CACHE_TTL`.
const NONE_PRICE_CACHE_TTL: Duration = Duration::from_secs(30);
/// The timeout of the clients of current prices when none is given.
const PRICE_TIMEOUT: Duration = Duration::from_secs(3);
/// `HistoricMetalPriceClient.TIMEOUT`.
const HISTORIC_TIMEOUT: Duration = Duration::from_secs(10);
/// `HistoricMetalPriceClient.CACHE_TTL`.
const HISTORIC_CACHE_TTL: Duration = Duration::from_secs(12 * 60 * 60);

/// What a source of current prices gives: `Ok(None)` where the request got no
/// answer (Python catches `RequestError` and `TimeoutError` and tries the next
/// source); every other failure ends the lookup.
type SourceResult = Result<Option<CommodityExchangeRate>, ProviderError>;

fn failure(error: impl std::fmt::Display) -> ProviderError {
    ProviderError(error.to_string())
}

/// `_fetch` of the clients: the JSON of a `2xx` answer; a request without an
/// answer is `Ok(None)`, anything else fails.
async fn fetch_json(http: &Client, request: &Request) -> Result<Option<Value>, ProviderError> {
    let response = match http.send(request).await {
        Ok(response) => response,
        Err(error) if error.is_transport() => {
            tracing::error!(%error, "fetching a metal price failed");
            return Ok(None);
        }
        Err(error) => return Err(failure(error)),
    };
    if !response.is_success() {
        tracing::error!(status = response.status, url = %response.url, "error response from a metal price API");
    }
    let response = response.error_for_status().map_err(failure)?;
    response.json_value().map(Some).map_err(failure)
}

fn troy_ounce_in_eur(price: Dezimal) -> CommodityExchangeRate {
    CommodityExchangeRate {
        unit: WeightUnit::TroyOunce,
        currency: "EUR".to_owned(),
        price,
    }
}

/// `GoldApiPriceClient`: gold, silver, platinum and palladium.
#[derive(Debug, Clone)]
pub struct GoldApiPriceClient {
    http: Client,
    base_url: String,
}

impl GoldApiPriceClient {
    pub fn new(http: Client, base_url: String) -> Self {
        GoldApiPriceClient { http, base_url }
    }

    pub async fn get_price(
        &self,
        commodity: CommodityType,
        timeout: Option<Duration>,
    ) -> SourceResult {
        let url = format!(
            "{}/{}/EUR",
            self.base_url,
            commodity.symbol().to_uppercase()
        );
        let request = Request::get(url).timeout(timeout.unwrap_or(PRICE_TIMEOUT));
        let Some(data) = fetch_json(&self.http, &request).await? else {
            return Ok(None);
        };
        // `Dezimal(str(data["price"]))`.
        let price = data
            .get("price")
            .and_then(pyjson::dezimal_of_str)
            .ok_or_else(|| ProviderError("no price in the answer of gold-api".to_owned()))?;
        Ok(Some(troy_ounce_in_eur(price)))
    }
}

/// `RMintApiPriceClient`: gold, silver and platinum.
#[derive(Debug, Clone)]
pub struct RoyalMintPriceClient {
    http: Client,
    base_url: String,
}

impl RoyalMintPriceClient {
    pub fn new(http: Client, base_url: String) -> Self {
        RoyalMintPriceClient { http, base_url }
    }

    pub fn supports(commodity: CommodityType) -> bool {
        commodity != CommodityType::Palladium
    }

    pub async fn get_price(
        &self,
        commodity: CommodityType,
        timeout: Option<Duration>,
    ) -> SourceResult {
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_millis());
        let request = Request::get(self.base_url.clone())
            .query("period", "Live")
            .query("currency", "eur")
            .query("commodity", &commodity.symbol().to_lowercase())
            .query("noCache", &millis.to_string())
            .timeout(timeout.unwrap_or(PRICE_TIMEOUT));
        let Some(data) = fetch_json(&self.http, &request).await? else {
            return Ok(None);
        };
        let unsuccessful = || ProviderError("API request was not successful".to_owned());
        let data = data.as_object().ok_or_else(unsuccessful)?;
        if !data.get("success").is_some_and(truthy) {
            return Err(unsuccessful());
        }
        let latest = data
            .get("chartData")
            .and_then(Value::as_array)
            .and_then(|points| points.last())
            .ok_or_else(|| ProviderError("No chart data available".to_owned()))?;
        let price = latest
            .get("Value")
            .and_then(pyjson::dezimal_of_str)
            .ok_or_else(|| ProviderError("no value in the chart data".to_owned()))?;
        Ok(Some(troy_ounce_in_eur(price)))
    }
}

/// Python's truth value of a JSON value.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// `MetalPriceClient`: the sources of each metal in order, a price cached for 20
/// minutes and a missing one for 30 seconds.
#[derive(Debug)]
pub struct MetalPriceClient {
    gold_api: GoldApiPriceClient,
    royal_mint: RoyalMintPriceClient,
    prices: TtlCache<CommodityType, CommodityExchangeRate>,
    missing: TtlCache<CommodityType, ()>,
}

impl MetalPriceClient {
    pub fn new(gold_api: GoldApiPriceClient, royal_mint: RoyalMintPriceClient) -> Self {
        MetalPriceClient {
            gold_api,
            royal_mint,
            prices: TtlCache::default(),
            missing: TtlCache::default(),
        }
    }

    async fn lookup(&self, commodity: CommodityType, timeout: Option<Duration>) -> SourceResult {
        if let Some(price) = self.prices.get(&commodity) {
            return Ok(Some(price));
        }
        if self.missing.get(&commodity).is_some() {
            return Ok(None);
        }
        let mut price = self.gold_api.get_price(commodity, timeout).await?;
        if price.is_none() && RoyalMintPriceClient::supports(commodity) {
            tracing::warn!(
                commodity = commodity.as_str(),
                "gold-api failed, trying the Royal Mint"
            );
            price = self.royal_mint.get_price(commodity, timeout).await?;
        }
        match &price {
            None => {
                tracing::error!(
                    commodity = commodity.as_str(),
                    "every source failed to give a metal price"
                );
                self.prices.delete(&commodity);
                self.missing.set(commodity, (), NONE_PRICE_CACHE_TTL);
            }
            Some(price) => {
                self.missing.delete(&commodity);
                self.prices.set(commodity, price.clone(), PRICE_CACHE_TTL);
            }
        }
        Ok(price)
    }
}

impl MetalPriceProvider for MetalPriceClient {
    fn get_price(
        &self,
        commodity: CommodityType,
        timeout: Option<Duration>,
    ) -> BoxFuture<'_, Result<Option<CommodityExchangeRate>, ProviderError>> {
        Box::pin(self.lookup(commodity, timeout))
    }
}

/// `HistoricMetalPriceClient`: `<METAL_RATES_URL>/<symbol>.json`, a JSON object of
/// days, each an object of prices by currency; cached for 12 hours.
#[derive(Debug)]
pub struct HistoricMetalPriceClient {
    http: Client,
    base_url: Option<String>,
    cache: TtlCache<CommodityType, HistoricMetalRates>,
}

impl HistoricMetalPriceClient {
    pub fn new(http: Client, base_url: Option<String>) -> Self {
        HistoricMetalPriceClient {
            http,
            base_url,
            cache: TtlCache::default(),
        }
    }

    /// Whether a source is configured; without one there are no historic prices.
    pub fn configured(&self) -> bool {
        self.base_url.is_some()
    }

    async fn fetch(&self, commodity: CommodityType) -> Option<HistoricMetalRates> {
        let base_url = self.base_url.as_ref()?;
        if let Some(rates) = self.cache.get(&commodity) {
            return Some(rates);
        }
        let url = format!("{base_url}/{}.json", commodity.symbol().to_lowercase());
        let response = match self
            .http
            .send(&Request::get(url).timeout(HISTORIC_TIMEOUT))
            .await
        {
            Ok(response) => response,
            Err(error) => {
                log_failure(commodity, &error);
                return None;
            }
        };
        if !response.is_success() {
            tracing::error!(
                commodity = commodity.as_str(),
                status = response.status,
                "error fetching historic rates"
            );
            return None;
        }
        let rates = match response.json_value() {
            Ok(raw) => build_historic(&raw),
            Err(error) => {
                log_failure(commodity, &error);
                None
            }
        };
        match rates {
            Some(rates) => {
                self.cache.set(commodity, rates.clone(), HISTORIC_CACHE_TTL);
                Some(rates)
            }
            None => {
                tracing::error!(commodity = commodity.as_str(), "invalid historic rates");
                None
            }
        }
    }
}

fn log_failure(commodity: CommodityType, error: &Error) {
    tracing::error!(commodity = commodity.as_str(), %error, "failed fetching historic rates");
}

impl HistoricMetalPriceProvider for HistoricMetalPriceClient {
    fn get_partial_historic_rates(
        &self,
        commodity: CommodityType,
    ) -> BoxFuture<'_, Option<HistoricMetalRates>> {
        Box::pin(self.fetch(commodity))
    }
}

/// `_build`: the days in ascending order, each currency's prices aligned to them;
/// `None` for an empty or malformed payload, a price that is not finite, or a
/// currency without a price on every day.
pub fn build_historic(raw: &Value) -> Option<HistoricMetalRates> {
    let days_by_text = raw.as_object()?;
    if days_by_text.is_empty() {
        return None;
    }
    let mut ordered: Vec<(&String, &Value)> = days_by_text.iter().collect();
    ordered.sort_by_key(|(day, _)| *day);
    let mut days: Vec<Date> = Vec::with_capacity(ordered.len());
    let mut series: IndexMap<String, Vec<Dezimal>> = IndexMap::new();
    for (day, by_currency) in ordered {
        days.push(iso_date(day).ok()?);
        for (currency, value) in by_currency.as_object()? {
            series
                .entry(currency.clone())
                .or_default()
                .push(pyjson::dezimal_of_str(value)?);
        }
    }
    if series.values().any(|prices| prices.len() != days.len()) {
        return None;
    }
    Some(HistoricMetalRates {
        unit: WeightUnit::TroyOunce,
        days,
        prices: series,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn builds_aligned_series() {
        let raw: Value = serde_json::from_str(
            r#"{"2026-01-02": {"EUR": 2001.5, "USD": "2100"}, "2026-01-01": {"EUR": 2000, "USD": 2099.25}}"#,
        )
        .unwrap();
        let rates = build_historic(&raw).unwrap();
        assert_eq!(rates.days.len(), 2);
        assert!(rates.days[0] < rates.days[1]);
        assert_eq!(rates.prices["EUR"][1].to_string(), "2001.5");
        let gap: Value =
            serde_json::from_str(r#"{"2026-01-01": {"EUR": 1}, "2026-01-02": {"USD": 1}}"#)
                .unwrap();
        assert!(build_historic(&gap).is_none());
        assert!(build_historic(&serde_json::json!({})).is_none());
        assert!(build_historic(&serde_json::json!({"x": {"EUR": 1}})).is_none());
        assert!(build_historic(&serde_json::json!({"2026-01-01": {"EUR": "NaN"}})).is_none());
    }
}
