// SPDX-License-Identifier: AGPL-3.0-only

//! `POST /api/v1/cashflow/recurring/ignored` and
//! `DELETE /api/v1/cashflow/recurring/ignored/<ignored_id>`, ported from
//! `ferrofolio/infrastructure/controller/routes/ignore_recurring_movement.py` and
//! `restore_recurring_movement.py`.
//!
//! Python reads the ignored movements on every request for the recurring
//! movements and keeps no copy, so an entry either writes counts at once in both.

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use core_app::use_cases::ignored_recurring_movements::{
    IgnoreRecurringMovement, RestoreRecurringMovement,
};
use core_domain::cashflow::{ACCOUNT_MOVEMENT_TYPES, IgnoredRecurringMovement};
use core_domain::transactions::TxType;
use core_domain::{Dezimal, text};
use infra_db::Database;
use infra_db::ignored_recurring_movements::IgnoredRecurringMovementRepository;
use serde_json::{Map, Value, json};

use crate::app::AppState;
use crate::gateway::forward;
use crate::pycompat;
use crate::routes::database::{self, Access, Prepared, WriteReply, json_value};
use crate::routes::pyjson::amount as float_amount;
use crate::routes::writes::{
    Unsupported, amount, invalid_request, json_answer, new_id, no_content, path_param, python_uuid,
    refused,
};

pub const PATH: &str = "/api/v1/cashflow/recurring/ignored";
/// The path of one entry.
pub const ENTRY_PATH: &str = "/api/v1/cashflow/recurring/ignored/<ignored_id>";

/// `(body.get(name) or "").strip()`, or Python's message for a value without
/// `strip`.
fn stripped(body: &Map<String, Value>, name: &str) -> Result<String, String> {
    match body.get(name) {
        Some(value) if pycompat::truthy(value) => match value {
            Value::String(value) => Ok(text::strip(value).to_owned()),
            other => Err(format!(
                "'{}' object has no attribute 'strip'",
                pycompat::type_name(other)
            )),
        },
        _ => Ok(String::new()),
    }
}

/// The movement of the body, or Python's message; values Python reads with its
/// own coercions are left to it.
fn map_movement(
    body: Option<&Value>,
) -> Result<Result<IgnoredRecurringMovement, String>, Unsupported> {
    let Some(Value::Object(body)) = body else {
        let name = body.map_or("NoneType", pycompat::type_name);
        return Ok(Err(format!("'{name}' object has no attribute 'get'")));
    };
    let key = match stripped(body, "key") {
        Ok(key) => key,
        Err(message) => return Ok(Err(message)),
    };
    let currency = match stripped(body, "currency") {
        Ok(currency) => currency.to_uppercase(),
        Err(message) => return Ok(Err(message)),
    };
    let tx_type = match body.get("type") {
        None => return Ok(Err(pycompat::key_error("type"))),
        Some(value @ (Value::String(_) | Value::Null)) => {
            match value.as_str().and_then(TxType::from_value) {
                Some(tx_type) => tx_type,
                None => return Ok(Err(pycompat::invalid_enum(value, TxType::NAME))),
            }
        }
        Some(_) => return Err(Unsupported::new("a type that is not a string")),
    };
    let amount = match body.get("amount") {
        None => return Ok(Err(pycompat::key_error("amount"))),
        Some(value @ (Value::Null | Value::Array(_) | Value::Object(_))) => {
            return Ok(Err(format!(
                "Invalid type <class '{}'>",
                pycompat::type_name(value)
            )));
        }
        Some(value) => amount(value)?,
    };
    if key.is_empty() || currency.is_empty() {
        return Ok(Err("key and currency are required.".to_owned()));
    }
    if !ACCOUNT_MOVEMENT_TYPES.contains(&tx_type) {
        return Ok(Err(format!("Unsupported type {}", tx_type.as_str())));
    }
    if amount <= Dezimal::ZERO {
        return Ok(Err("amount must be positive.".to_owned()));
    }
    Ok(Ok(IgnoredRecurringMovement {
        key,
        r#type: tx_type,
        currency,
        amount,
        id: None,
    }))
}

/// `jsonify(IgnoredRecurringMovement)`.
fn movement_json(movement: &IgnoredRecurringMovement) -> Option<Value> {
    Some(json!({
        "id": movement.id.map(|id| id.to_string()),
        "key": movement.key,
        "type": movement.r#type.as_str(),
        "currency": movement.currency,
        "amount": float_amount(movement.amount)?,
    }))
}

type Work = Box<dyn FnOnce(&Database, &str) -> WriteReply + Send>;

/// `POST /api/v1/cashflow/recurring/ignored`.
pub async fn ignore_recurring_movement(
    State(state): State<AppState>,
    request: Request,
) -> Response {
    database::serve_body(&state, request, Access::Write, |_, parts, body| {
        let body = match json_value(&parts.headers, body) {
            Ok(body) => body,
            Err(reason) => return Prepared::PassOn(reason),
        };
        let movement = match map_movement(body.as_ref()) {
            Ok(Ok(movement)) => movement,
            Ok(Err(message)) => return Prepared::answer(invalid_request(&message)),
            Err(Unsupported(reason)) => return Prepared::PassOn(reason),
        };
        let id = match new_id() {
            Ok(id) => id,
            Err(Unsupported(reason)) => return Prepared::PassOn(reason),
        };
        Prepared::Work(Box::new(move |database: &Database, now: &str| {
            let ignored = IgnoredRecurringMovementRepository::at(database, now);
            match IgnoreRecurringMovement::new(&ignored).execute(movement, id) {
                Ok(saved) => match movement_json(&saved) {
                    Some(body) => WriteReply::Commit(json_answer(StatusCode::CREATED, &body)),
                    None => WriteReply::PassOn("an amount a float cannot hold".to_owned()),
                },
                Err(refusal) => refused(refusal),
            }
        }) as Work)
    })
    .await
}

/// `DELETE /api/v1/cashflow/recurring/ignored/<ignored_id>`.
pub async fn restore_recurring_movement(
    State(state): State<AppState>,
    request: Request,
) -> Response {
    let Some(raw_id) = path_param(&request, 0) else {
        return forward(State(state), request).await;
    };
    database::serve_body(&state, request, Access::Write, move |_, _, _| {
        let Ok(id) = python_uuid(&raw_id) else {
            return Prepared::answer(invalid_request("Invalid UUID format"));
        };
        Prepared::Work(Box::new(move |database: &Database, now: &str| {
            let ignored = IgnoredRecurringMovementRepository::at(database, now);
            match RestoreRecurringMovement::new(&ignored).execute(id) {
                Ok(()) => WriteReply::Commit(no_content()),
                Err(refusal) => refused(refusal),
            }
        }) as Work)
    })
    .await
}
