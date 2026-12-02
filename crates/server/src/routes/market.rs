// SPDX-License-Identifier: AGPL-3.0-only

//! `GET /api/v1/exchange-rates` and `GET /api/v1/rates/euribor`, ported from
//! `ferrofolio/infrastructure/controller/routes/exchange_rates.py` and
//! `get_euribor_rates.py`, and the refresh of the exchange rates when the server
//! starts (`server.py`, "Warming up exchange rates").
//!
//! Both answer from the market data of the server (`infra_market::Market`), which
//! fetches from the providers and caches as Python does. A request is answered
//! only where Python would answer it from unlocked data for the request, exactly
//! as for the routes that read the database; every other one goes to Python,
//! which answers from its own state. A refresh of the exchange rates after a login
//! prices the crypto assets of the positions, which Rust reads before the refresh;
//! where it cannot read them as Python does, the request goes to Python.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::HeaderMap;
use axum::http::header::ORIGIN;
use axum::response::{IntoResponse, Response};
use core_app::ports::{PositionPort, ReadError};
use core_app::use_cases::get_exchange_rates::{CryptoHoldings, crypto_holdings};
use core_domain::euribor::EuriborHistory;
use core_domain::exchange_rate::ExchangeRates;
use core_domain::global_position::{PositionQueryRequest, ProductType};
use infra_db::Database;
use infra_db::position::PositionRepository;
use infra_market::Market;
use serde_json::{Map, Value, json};

use crate::app::AppState;
use crate::error::ApiError;
use crate::gateway::forward;
use crate::pycompat;
use crate::routes::apply_cors;
use crate::routes::database::python_authorizes;
use crate::routes::pyjson::{amount, respond};
use crate::sessions::Sessions;
use crate::user_data::UnlockError;

pub const EXCHANGE_RATES_PATH: &str = "/api/v1/exchange-rates";
pub const EURIBOR_PATH: &str = "/api/v1/rates/euribor";

/// `request.args.get("cached", "false").lower() in ("true", "1", "yes")`.
fn cached(query: &str) -> bool {
    let value = pycompat::query_values(query, "cached")
        .into_iter()
        .next()
        .unwrap_or_else(|| "false".to_owned())
        .to_lowercase();
    matches!(value.as_str(), "true" | "1" | "yes")
}

/// `jsonify(rates)`: each rate as a float, the keys sorted.
fn rates_json(rates: &ExchangeRates) -> Option<Value> {
    let mut body = Map::new();
    for (base, quotes) in rates {
        let quotes = quotes
            .iter()
            .map(|(quote, rate)| Some((quote.clone(), amount(*rate)?)))
            .collect::<Option<Map<String, Value>>>()?;
        body.insert(base.clone(), Value::Object(quotes));
    }
    Some(Value::Object(body))
}

/// `jsonify(asdict(history))`.
fn euribor_json(history: &EuriborHistory) -> Option<Value> {
    let rates = history
        .rates
        .iter()
        .map(|rate| Some(json!({"period": rate.period, "rate": amount(rate.rate)?})))
        .collect::<Option<Vec<_>>>()?;
    Some(json!({ "rates": rates }))
}

/// `_get_position_crypto_identifiers`: the crypto assets of the positions.
fn read_holdings(
    database: &Database,
    today: core_domain::dates::Date,
) -> Result<CryptoHoldings, ReadError> {
    let positions = PositionRepository::new(database, today);
    let grouped = positions.get_last_grouped_by_entity(&PositionQueryRequest {
        products: Some(vec![ProductType::Crypto, ProductType::Account]),
        ..PositionQueryRequest::default()
    })?;
    Ok(crypto_holdings(&grouped))
}

/// Why the holdings could not be read for a request.
enum Holdings {
    Read(CryptoHoldings),
    /// Python reads the data differently or Rust cannot read it: the request
    /// goes to Python.
    PassOn(String),
    /// No permit for blocking work became free in time.
    Busy,
}

/// Reads the holdings with the request's access to the database, on the blocking
/// pool once a permit is free.
async fn holdings_for(state: &AppState, headers: &HeaderMap) -> Holdings {
    let wait = Arc::clone(&state.calculations).acquire_owned();
    let permit = match tokio::time::timeout(state.calculation_wait, wait).await {
        Ok(Ok(permit)) => permit,
        Ok(Err(_)) | Err(_) if !state.sessions.may_read(headers) => {
            return Holdings::PassOn("a database Rust lost meanwhile".to_owned());
        }
        Ok(Err(_)) | Err(_) => return Holdings::Busy,
    };
    let sessions = state.sessions.clone();
    let headers = headers.clone();
    let today = state.clock.today();
    let read = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        sessions.with_database_of(&headers, |database| read_holdings(database, today))
    })
    .await;
    match read {
        Ok(Ok(Ok(holdings))) => Holdings::Read(holdings),
        Ok(Ok(Err(ReadError::Unreadable(reason)))) => Holdings::PassOn(reason),
        Ok(Ok(Err(ReadError::Failed(error)))) => {
            Holdings::PassOn(format!("a failed read: {error}"))
        }
        Ok(Err(error)) => Holdings::PassOn(error.to_string()),
        Err(error) => Holdings::PassOn(format!("a read that did not complete: {error}")),
    }
}

/// `GET /api/v1/exchange-rates`: the matrix of the last refresh with `cached`,
/// else after a refresh where one is due.
pub async fn get_exchange_rates(State(state): State<AppState>, request: Request) -> Response {
    let has_origin = request.headers().contains_key(ORIGIN);
    let answer = |mut response: Response| {
        apply_cors(response.headers_mut(), has_origin);
        response
    };
    match python_authorizes(&state, request.headers()).await {
        Ok(true) => {}
        Ok(false) => return forward(State(state.clone()), request).await,
        Err(error) => return answer(error.into_response()),
    }
    if !state.sessions.may_read(request.headers()) {
        return forward(State(state.clone()), request).await;
    }
    let market = Arc::clone(&state.market);
    let rates = if cached(request.uri().query().unwrap_or_default()) {
        market.cached_rates.cached()
    } else {
        let holdings = match holdings_for(&state, request.headers()).await {
            Holdings::Read(holdings) => holdings,
            Holdings::PassOn(reason) => {
                tracing::info!(%reason, "passing an exchange rate request on");
                return forward(State(state.clone()), request).await;
            }
            Holdings::Busy => return answer(ApiError::Busy.into_response()),
        };
        // A refresh after a login never fails.
        let mut use_case = market.exchange_rates.lock().await;
        Arc::new(use_case.execute(false, holdings).await.unwrap_or_default())
    };
    match rates_json(&rates) {
        Some(body) => answer(respond(&body)),
        // Python writes `Infinity`, which is not JSON.
        None => forward(State(state.clone()), request).await,
    }
}

/// `GET /api/v1/rates/euribor`: the yearly Euribor of the last months; a failure
/// of the ECB is answered with `500` as in Python.
pub async fn get_euribor_rates(State(state): State<AppState>, request: Request) -> Response {
    let has_origin = request.headers().contains_key(ORIGIN);
    let answer = |mut response: Response| {
        apply_cors(response.headers_mut(), has_origin);
        response
    };
    match python_authorizes(&state, request.headers()).await {
        Ok(true) => {}
        Ok(false) => return forward(State(state.clone()), request).await,
        Err(error) => return answer(error.into_response()),
    }
    match state.market.euribor.execute().await {
        Ok(history) => match euribor_json(&history) {
            Some(body) => answer(respond(&body)),
            None => forward(State(state.clone()), request).await,
        },
        Err(error) => answer(ApiError::Unexpected(error.to_string()).into_response()),
    }
}

/// The refresh `server.py` runs when it starts: with stored rates the fiat rates
/// only, where they are older than five minutes; without, everything, with the
/// crypto assets of the positions after the automatic login (`USERNAME` and
/// `PASSWORD`) or the base coins before any login. Python fails to start when
/// stored rates cannot be refreshed; Rust logs it and keeps the stored rates.
pub async fn warm_up(
    market: Arc<Market>,
    sessions: Sessions,
    logged_in: bool,
    today: core_domain::dates::Date,
) {
    tracing::info!("warming up exchange rates");
    let holdings = if logged_in {
        let read = tokio::task::spawn_blocking(move || {
            sessions.with_database(|database| read_holdings(database, today))
        })
        .await;
        match read {
            Ok(Ok(Ok(holdings))) => holdings,
            Ok(Ok(Err(error))) => {
                tracing::warn!(%error, "the positions could not be read for the crypto prices");
                CryptoHoldings::Locked
            }
            Ok(Err(UnlockError::Locked)) | Ok(Err(_)) | Err(_) => CryptoHoldings::Locked,
        }
    } else {
        CryptoHoldings::Locked
    };
    let mut use_case = market.exchange_rates.lock().await;
    match use_case.execute(!logged_in, holdings).await {
        Ok(_) => tracing::info!("exchange rates warmed up"),
        Err(error) => tracing::error!(%error, "the stored exchange rates could not be refreshed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_cached_flag_as_python() {
        assert!(!cached(""));
        assert!(cached("cached=TRUE"));
        assert!(cached("cached=1&cached=0"));
        assert!(cached("cached=Yes"));
        assert!(!cached("cached=no"));
        assert!(!cached("cached="));
        assert!(!cached("cached=0&cached=1"));
    }
}
