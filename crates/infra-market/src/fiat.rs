// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/infrastructure/client/rates/exchange_rate_client.py`: the
//! fiat rates of EUR and USD from the currency API, cached for two hours.

use std::time::Duration;

use core_app::ports::market::{BoxFuture, ExchangeRateProvider, ProviderError};
use core_domain::Dezimal;
use core_domain::exchange_rate::ExchangeRates;
use indexmap::IndexMap;
use infra_http::{Client, Request};
use serde_json::Value;
use tokio::sync::Mutex;

use crate::cache::TtlCache;
use core_domain::pyjson;

/// `AVAILABLE_CURRENCIES`.
const AVAILABLE_CURRENCIES: [&str; 2] = ["EUR", "USD"];
/// `MATRIX_CACHE_TTL`.
const MATRIX_CACHE_TTL: Duration = Duration::from_secs(2 * 60 * 60);

/// `_parse_rates`: the positive rates, keyed by the upper-cased currency.
fn parse_rates(rates: &serde_json::Map<String, Value>) -> IndexMap<String, Dezimal> {
    rates
        .iter()
        .filter_map(|(currency, rate)| {
            let value = pyjson::dezimal(rate)?;
            (value > Dezimal::ZERO).then(|| (currency.to_uppercase(), value))
        })
        .collect()
}

/// `datetime.strptime(text, "%Y-%m-%d")`: four digits of year, one or two of
/// month and day, an existing date.
fn valid_date(text: &str) -> bool {
    let mut parts = text.split('-');
    let (Some(year), Some(month), Some(day), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let digits = |part: &str, lengths: std::ops::RangeInclusive<usize>| {
        lengths.contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_digit())
    };
    if !digits(year, 4..=4) || !digits(month, 1..=2) || !digits(day, 1..=2) {
        return false;
    }
    match (year.parse::<i16>(), month.parse::<i8>(), day.parse::<i8>()) {
        (Ok(year), Ok(month), Ok(day)) => jiff::civil::Date::new(year, month, day).is_ok(),
        _ => false,
    }
}

/// `ExchangeRateClient`.
#[derive(Debug)]
pub struct ExchangeRateClient {
    http: Client,
    base_urls: Vec<String>,
    /// `self._rates`: the last matrix loaded.
    rates: Mutex<ExchangeRates>,
    cache: TtlCache<(), ExchangeRates>,
}

impl ExchangeRateClient {
    pub fn new(http: Client, base_urls: Vec<String>) -> Self {
        ExchangeRateClient {
            http,
            base_urls,
            rates: Mutex::new(ExchangeRates::new()),
            cache: TtlCache::default(),
        }
    }

    /// `_fetch`: the JSON of a `2xx` answer; anything else fails.
    async fn fetch(&self, url: &str, timeout: Duration) -> Result<Value, ProviderError> {
        let response = self
            .http
            .send(&Request::get(url).timeout(timeout))
            .await
            .map_err(|error| ProviderError(error.to_string()))?;
        if !response.is_success() {
            tracing::error!(status = response.status, url = %response.url, "error response from the exchange rate API");
        }
        let response = response
            .error_for_status()
            .map_err(|error| ProviderError(error.to_string()))?;
        response
            .json_value()
            .map_err(|error| ProviderError(error.to_string()))
    }

    /// `_fetch_with_fallback`: each base URL in turn; the last error if all fail.
    async fn fetch_with_fallback(
        &self,
        path: &str,
        timeout: Duration,
    ) -> Result<Value, ProviderError> {
        let mut last_error = ProviderError("no exchange rate source".to_owned());
        for base_url in &self.base_urls {
            let url = format!("{base_url}{path}");
            match self.fetch(&url, timeout).await {
                Ok(value) => return Ok(value),
                Err(error) => {
                    tracing::warn!(%error, "fetching exchange rates failed");
                    last_error = error;
                }
            }
        }
        Err(last_error)
    }

    /// `_load_rate_matrix`: both currencies or, where one has no rates, the
    /// previous matrix.
    async fn load_rate_matrix(&self, timeout: Duration) -> Result<(), ProviderError> {
        let mut loaded = ExchangeRates::new();
        for currency in AVAILABLE_CURRENCIES {
            let lower = currency.to_lowercase();
            let result = self
                .fetch_with_fallback(&format!("/currencies/{lower}.min.json"), timeout)
                .await?;
            let malformed = || ProviderError(format!("unexpected rates of {currency}"));
            let quotes = result
                .get(&lower)
                .ok_or_else(malformed)?
                .as_object()
                .ok_or_else(malformed)?;
            let rates = parse_rates(quotes);
            if rates.is_empty() {
                tracing::warn!(
                    currency,
                    "empty rate set received, keeping the previous matrix"
                );
                return Ok(());
            }
            let date = result
                .get("date")
                .and_then(Value::as_str)
                .ok_or_else(malformed)?;
            if !valid_date(date) {
                return Err(malformed());
            }
            loaded.insert(currency.to_owned(), rates);
        }
        *self.rates.lock().await = loaded;
        Ok(())
    }
}

impl ExchangeRateProvider for ExchangeRateClient {
    /// `get_matrix`: from the cache, else loaded anew (Python compares the date of
    /// the loaded rates as a `datetime` with today's as a string, which never
    /// matches, so it always loads); an empty matrix is not cached.
    fn get_matrix(&self, timeout: Duration) -> BoxFuture<'_, Result<ExchangeRates, ProviderError>> {
        Box::pin(async move {
            if let Some(cached) = self.cache.get(&()) {
                return Ok(cached);
            }
            self.load_rate_matrix(timeout).await?;
            let rates = self.rates.lock().await.clone();
            if !rates.is_empty() {
                self.cache.set((), rates.clone(), MATRIX_CACHE_TTL);
            }
            Ok(rates)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_follow_strptime() {
        assert!(valid_date("2026-12-01"));
        assert!(valid_date("2026-1-5"));
        assert!(!valid_date("2026-02-30"));
        assert!(!valid_date("26-12-01"));
        assert!(!valid_date("2026-12-01T00"));
    }
}
