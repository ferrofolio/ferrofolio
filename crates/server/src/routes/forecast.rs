// SPDX-License-Identifier: AGPL-3.0-only

//! `POST /api/v1/forecast`, ported from
//! `ferrofolio/infrastructure/controller/routes/forecast.py` and
//! `application/use_cases/forecast.py`.
//!
//! The positions, the change of cash in each currency and the equity of the
//! properties at a future date, from the stored positions, flows, contributions
//! and properties. Every amount stays in its own currency, so no exchange rate is
//! needed. The route reads the clock, as `date.today()` does in Python, and only
//! reads the database. A request Python fails on in a way Rust does not
//! reproduce (date arithmetic beyond the calendar, a decimal signal, a value
//! pydantic reads) goes to Python.

use axum::extract::{Request, State};
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use core_app::use_cases::forecast::{Forecast, ForecastError};
use core_domain::Dezimal;
use core_domain::dates::Date;
use core_domain::forecast::{ForecastRequest, ForecastResult};
use core_domain::pyrepr::repr_float;
use infra_db::Database;
use infra_db::auto_contributions::AutoContributionsRepository;
use infra_db::entity::EntityRepository;
use infra_db::pending_flows::PendingFlowRepository;
use infra_db::periodic_flows::PeriodicFlowRepository;
use infra_db::position::PositionRepository;
use infra_db::real_estate::RealEstateRepository;
use serde_json::{Map, Value, json};

use crate::app::AppState;
use crate::error::ApiError;
use crate::pycompat;
use crate::routes::database::{self, Access, Prepared, WriteReply, json_value};
use crate::routes::positions::global_position_json;
use crate::routes::pyjson::{amount, respond};
use crate::routes::writes::invalid_request;

pub const PATH: &str = "/api/v1/forecast";

type Work = Box<dyn FnOnce(&Database, &str) -> WriteReply + Send>;

/// Why the body is not read.
enum Stop {
    /// `400 INVALID_REQUEST` with the route's message.
    Invalid(String),
    /// Python reads the value in a way Rust leaves to it.
    PassOn(&'static str),
}

/// `Dezimal(value)` of a rate: a float through `str(float)`, as Python's
/// `Dezimal` reads it; the route's message for a value `Dezimal` refuses.
fn rate(value: &Value) -> Result<Dezimal, Stop> {
    let refused = |error: String| Stop::Invalid(format!("Some number formats are wrong: {error}"));
    match value {
        Value::Number(number) if number.to_string().contains(['.', 'e', 'E']) => {
            let float = number
                .as_f64()
                .filter(|float| float.is_finite())
                .ok_or(Stop::PassOn("a rate beyond the float range"))?;
            Dezimal::from_python_str(&repr_float(float))
                .map_err(|_| Stop::PassOn("a rate Rust's Dezimal does not hold"))
        }
        // `Decimal(text)` also reads `NaN` and infinities, which Rust leaves to it.
        Value::String(text) => Dezimal::from_python_str(text)
            .map_err(|_| Stop::PassOn("a rate Python's Decimal reads")),
        Value::Bool(_) | Value::Number(_) | Value::Null | Value::Array(_) | Value::Object(_) => {
            pycompat::dezimal(value).map_err(refused)
        }
    }
}

/// `body.get(key)` read with `Dezimal` unless it is `None`.
fn optional_rate(body: &Map<String, Value>, key: &str) -> Result<Option<Dezimal>, Stop> {
    match body.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => rate(value).map(Some),
    }
}

/// The request as the route reads it, in its order: the target date, then the
/// three rates, then pydantic's validation of a target date that was no string.
fn read_request(parts: &Parts, body: &[u8]) -> Result<ForecastRequest, Stop> {
    // `await request.get_json() or {}`.
    let body = match json_value(&parts.headers, body) {
        Err(_) => return Err(Stop::PassOn("a body serde_json does not read")),
        Ok(None) => Map::new(),
        Ok(Some(Value::Object(body))) => body,
        Ok(Some(value)) if !pycompat::truthy(&value) => Map::new(),
        Ok(Some(_)) => return Err(Stop::PassOn("a body that is not a JSON object")),
    };
    let target_date: Option<Date> = match pycompat::required(&body, "target_date") {
        Err(message) => return Err(Stop::Invalid(message)),
        Ok(Value::String(text)) => Some(pycompat::iso_date(text).map_err(Stop::Invalid)?),
        // Validated by pydantic once the rates are read.
        Ok(_) => None,
    };
    let market = optional_rate(&body, "avg_annual_market_increase")?;
    let crypto = optional_rate(&body, "avg_annual_crypto_increase")?.unwrap_or(Dezimal::ZERO);
    let commodity = optional_rate(&body, "avg_annual_commodity_increase")?.unwrap_or(Dezimal::ZERO);
    let include_taxes = body
        .get("include_real_estate_taxes")
        .is_none_or(pycompat::truthy);
    let target_date = target_date.ok_or(Stop::PassOn("a target date pydantic reads"))?;
    Ok(ForecastRequest {
        target_date,
        avg_annual_market_increase: market,
        avg_annual_crypto_increase: crypto,
        avg_annual_commodity_increase: commodity,
        include_real_estate_taxes: include_taxes,
    })
}

/// `jsonify(result)`: the dataclass with its amounts as floats; `None` where one
/// is not finite, which Python writes as `Infinity`.
fn result_json(result: &ForecastResult) -> Option<Value> {
    let mut positions = Map::new();
    for (entity_id, position) in &result.positions {
        positions.insert(
            entity_id.clone(),
            Value::Array(vec![global_position_json(position)?]),
        );
    }
    let cash_delta = result
        .cash_delta
        .iter()
        .map(|delta| Some(json!({"currency": delta.currency, "amount": amount(delta.amount)?})))
        .collect::<Option<Vec<_>>>()?;
    let real_estate = result
        .real_estate
        .iter()
        .map(|equity| {
            Some(json!({
                "id": equity.id,
                "equity_now": amount(equity.equity_now)?,
                "equity_at_target": amount(equity.equity_at_target)?,
                "principal_outstanding_now": amount(equity.principal_outstanding_now)?,
                "principal_outstanding_at_target": amount(equity.principal_outstanding_at_target)?,
                "currency": equity.currency,
            }))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(json!({
        "target_date": result.target_date.to_string(),
        "positions": {"positions": positions},
        "cash_delta": cash_delta,
        "real_estate": real_estate,
        "crypto_appreciation": amount(result.crypto_appreciation)?,
        "commodity_appreciation": amount(result.commodity_appreciation)?,
    }))
}

/// `POST /api/v1/forecast`.
pub async fn forecast(State(state): State<AppState>, request: Request) -> Response {
    database::serve_body(&state, request, Access::Read, |state, parts, body| {
        let request = match read_request(parts, body) {
            Ok(request) => request,
            Err(Stop::Invalid(message)) => return Prepared::answer(invalid_request(&message)),
            Err(Stop::PassOn(reason)) => return Prepared::PassOn(reason.to_owned()),
        };
        let today = state.clock.today();
        Prepared::Work(Box::new(move |database: &Database, _: &str| {
            let positions = PositionRepository::new(database, today);
            let contributions = AutoContributionsRepository::new(database);
            let periodic_flows = PeriodicFlowRepository::new(database);
            let pending_flows = PendingFlowRepository::new(database);
            let real_estate = RealEstateRepository::new(database);
            let entities = EntityRepository::new(database);
            let forecast = Forecast {
                positions: &positions,
                contributions: &contributions,
                periodic_flows: &periodic_flows,
                pending_flows: &pending_flows,
                real_estate: &real_estate,
                entities: &entities,
                today,
            };
            match forecast.execute(&request) {
                Ok(result) => match result_json(&result) {
                    Some(body) => WriteReply::Answer(respond(&body)),
                    None => WriteReply::PassOn("an amount a float cannot hold".to_owned()),
                },
                Err(ForecastError::Invalid(message)) => {
                    WriteReply::Answer(invalid_request(&message))
                }
                Err(ForecastError::PassOn(reason)) => WriteReply::PassOn(reason),
                Err(ForecastError::Failed(error)) => {
                    tracing::error!(%error, "reading the data of the forecast failed");
                    WriteReply::Answer(ApiError::Unexpected(error.0).into_response())
                }
            }
        }) as Work)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_rates_as_python_s_dezimal_does() {
        let read = |value: Value| match rate(&value) {
            Ok(rate) => rate.to_string(),
            Err(Stop::Invalid(message)) => message,
            Err(Stop::PassOn(reason)) => format!("pass on: {reason}"),
        };
        assert_eq!(read(json!(0.07)), "0.07");
        assert_eq!(read(json!(5)), "5");
        assert_eq!(read(json!(true)), "1");
        assert_eq!(read(json!(" 0.05 ")), "0.05");
        assert_eq!(read(json!("x")), "pass on: a rate Python's Decimal reads");
        assert_eq!(
            read(json!([1])),
            "Some number formats are wrong: Invalid type <class 'list'>"
        );
    }
}
