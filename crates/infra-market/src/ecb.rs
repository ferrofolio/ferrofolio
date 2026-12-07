// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/infrastructure/client/interests/ecb_client.py`: the
//! monthly 1-year Euribor from the ECB's data API, cached for a day.

use std::time::Duration;

use core_app::ports::market::{BoxFuture, EuriborProvider, ProviderError};
use core_domain::euribor::{EuriborHistory, EuriborRate};
use core_domain::pyrepr::{PyInt, py_int};
use infra_http::{Client, Request};
use serde_json::Value;

use crate::cache::TtlCache;
use core_domain::pyjson;

/// `EURIBOR_1Y_SERIES`.
const EURIBOR_1Y_SERIES: &str = "M.U2.EUR.RT.MM.EURIBOR1YD_.HSTA";
/// `OBSERVATIONS_COUNT`.
const OBSERVATIONS_COUNT: &str = "14";
/// `ECBClient.TIMEOUT`.
const TIMEOUT: Duration = Duration::from_secs(15);
/// `ECBClient.CACHE_TTL`.
const CACHE_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// The key of the one series the request asks for.
const SERIES_KEY: &str = "0:0:0:0:0:0:0";

/// `ECBClient`.
#[derive(Debug)]
pub struct EcbClient {
    http: Client,
    base_url: String,
    cache: TtlCache<(), EuriborHistory>,
}

impl EcbClient {
    pub fn new(http: Client, base_url: String) -> Self {
        EcbClient {
            http,
            base_url,
            cache: TtlCache::default(),
        }
    }

    async fn fetch(&self) -> Result<EuriborHistory, ProviderError> {
        if let Some(history) = self.cache.get(&()) {
            return Ok(history);
        }
        let request = Request::get(format!("{}/{EURIBOR_1Y_SERIES}", self.base_url))
            .query("lastNObservations", OBSERVATIONS_COUNT)
            .query("detail", "dataonly")
            .query("format", "jsondata")
            .timeout(TIMEOUT);
        let failure = |error: infra_http::Error| ProviderError(error.to_string());
        let response = self.http.send(&request).await.map_err(failure)?;
        if !response.is_success() {
            tracing::error!(status = response.status, "ECB API error");
        }
        let data = response
            .error_for_status()
            .map_err(failure)?
            .json_value()
            .map_err(failure)?;
        let history = parse_response(&data)?;
        // Python caches every answer, an empty history as well.
        self.cache.set((), history.clone(), CACHE_TTL);
        Ok(history)
    }
}

impl EuriborProvider for EcbClient {
    fn get_yearly_euribor_rates(&self) -> BoxFuture<'_, Result<EuriborHistory, ProviderError>> {
        Box::pin(self.fetch())
    }
}

/// `_parse_response`: the observations of the series with the months of the
/// structure, newest first. A response without them is an empty history; a
/// malformed observation fails the request, as in Python.
pub fn parse_response(data: &Value) -> Result<EuriborHistory, ProviderError> {
    let observations = data
        .get("dataSets")
        .and_then(|sets| sets.get(0))
        .and_then(|set| set.get("series"))
        .and_then(|series| series.get(SERIES_KEY))
        .and_then(|series| series.get("observations"));
    let time_periods = data
        .get("structure")
        .and_then(|structure| structure.get("dimensions"))
        .and_then(|dimensions| dimensions.get("observation"))
        .and_then(|observation| observation.get(0))
        .and_then(|observation| observation.get("values"));
    let (Some(observations), Some(time_periods)) = (observations, time_periods) else {
        tracing::error!("unexpected ECB response structure");
        return Ok(EuriborHistory::default());
    };
    let malformed = |what: &str| ProviderError(format!("malformed ECB observation: {what}"));
    let observations = observations
        .as_object()
        .ok_or_else(|| malformed("observations"))?;
    let periods = time_periods
        .as_array()
        .ok_or_else(|| malformed("periods"))?;
    let count = i64::try_from(periods.len()).unwrap_or(i64::MAX);
    let mut rates = Vec::new();
    for (index, values) in observations {
        let index = match py_int(index) {
            PyInt::Value(index) => index,
            // Beyond any list: skipped when positive, an `IndexError` when negative.
            PyInt::OutOfRange if !index.trim_start().starts_with('-') => continue,
            PyInt::OutOfRange | PyInt::Invalid => return Err(malformed("index")),
        };
        if index >= count || !pyjson_truthy(values) {
            continue;
        }
        // Python indexes from the end for a negative index.
        let position = if index < 0 { count + index } else { index };
        let period = usize::try_from(position)
            .ok()
            .and_then(|position| periods.get(position))
            .ok_or_else(|| malformed("index"))?
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| malformed("period"))?;
        let rate = values
            .as_array()
            .and_then(|values| values.first())
            .and_then(pyjson::dezimal)
            .ok_or_else(|| malformed("rate"))?;
        rates.push(EuriborRate {
            period: period.to_owned(),
            rate,
        });
    }
    // `sort(key=period, reverse=True)`: stable, equal periods keep their order.
    rates.sort_by(|a, b| b.period.cmp(&a.period));
    Ok(EuriborHistory { rates })
}

/// Python's truth value of a JSON value (`not values`).
fn pyjson_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number
            .to_string()
            .bytes()
            .any(|b| b.is_ascii_digit() && b != b'0'),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_observations_newest_first() {
        let data = json!({
            "dataSets": [{"series": {"0:0:0:0:0:0:0": {"observations": {
                "0": [3.5], "1": [3.25], "2": [], "5": [1.0], "-1": [2.75]
            }}}}],
            "structure": {"dimensions": {"observation": [{"values": [
                {"id": "2026-08"}, {"id": "2026-09"}, {"id": "2026-10"}
            ]}]}}
        });
        let history = parse_response(&data).unwrap();
        let periods: Vec<&str> = history.rates.iter().map(|r| r.period.as_str()).collect();
        assert_eq!(periods, ["2026-10", "2026-09", "2026-08"]);
        assert_eq!(history.rates[0].rate.to_string(), "2.75");
        assert_eq!(
            parse_response(&json!({})).unwrap(),
            EuriborHistory::default()
        );
        assert!(
            parse_response(&json!({
                "dataSets": [{"series": {"0:0:0:0:0:0:0": {"observations": {"x": [1]}}}}],
                "structure": {"dimensions": {"observation": [{"values": []}]}}
            }))
            .is_err()
        );
    }
}
