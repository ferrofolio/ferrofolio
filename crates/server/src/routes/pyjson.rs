// SPDX-License-Identifier: AGPL-3.0-only

//! Values as Quart's `jsonify` writes them with the backend's `FJSONProvider`:
//! a dataclass as `dataclasses.asdict`, a `Dezimal` as a float, a `datetime` or
//! `date` with `isoformat()`, a `UUID` as its text, keys sorted.

use axum::http::header::CONTENT_TYPE;
use axum::response::{IntoResponse, Response};
use core_domain::Dezimal;
use core_domain::Uuid;
use core_domain::dates::Date;
use core_domain::datetime::DateTime;
use core_domain::entity::Entity;
use serde_json::{Value, json};

/// A `Dezimal` as a float; `None` where the float is not finite and Python would
/// write `Infinity`, which is not JSON, so that the route leaves the answer to
/// Python.
pub(crate) fn amount(value: Dezimal) -> Option<Value> {
    let float = value.to_f64_for_api();
    float.is_finite().then(|| json!(float))
}

/// An optional `Dezimal`: `null` for `None`.
pub(crate) fn optional_amount(value: Option<Dezimal>) -> Option<Value> {
    match value {
        None => Some(Value::Null),
        Some(value) => amount(value),
    }
}

/// A `UUID` or `None`.
pub(crate) fn uuid(value: Option<Uuid>) -> Value {
    value.map_or(Value::Null, |id| Value::String(id.to_string()))
}

/// A `date` or `None`.
pub(crate) fn date(value: Option<Date>) -> Value {
    value.map_or(Value::Null, |date| Value::String(date.to_string()))
}

/// A `datetime` or `None`.
pub(crate) fn datetime(value: Option<&DateTime>) -> Value {
    value.map_or(Value::Null, |datetime| Value::String(datetime.isoformat()))
}

/// An `Entity`.
pub(crate) fn entity(entity: &Entity) -> Value {
    json!({
        "id": uuid(entity.id),
        "name": entity.name,
        "natural_id": entity.natural_id,
        "type": entity.r#type.as_str(),
        "origin": entity.origin.as_str(),
        "icon_url": entity.icon_url,
    })
}

/// `jsonify(...)`, `200` with the body and a newline; serde_json sorts the keys of
/// an object as Python's `sort_keys` does.
pub(crate) fn respond(body: &Value) -> Response {
    ([(CONTENT_TYPE, "application/json")], format!("{body}\n")).into_response()
}
