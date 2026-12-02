// SPDX-License-Identifier: AGPL-3.0-only

//! The writes of the periodic and pending flows: `POST`/`PUT /api/v1/flows/periodic`,
//! `DELETE /api/v1/flows/periodic/<flow_id>`, `POST`/`PUT /api/v1/flows/pending` and
//! `DELETE /api/v1/flows/pending/<flow_id>`, ported from
//! `ferrofolio/infrastructure/controller/routes/save_periodic_flow.py`,
//! `update_periodic_flow.py`, `delete_periodic_flow.py`, `save_pending_flow.py`,
//! `update_pending_flow.py` and `delete_pending_flow.py`.
//!
//! The routes read the body field by field in Python's order and answer the first
//! `KeyError`, `ValueError` or `TypeError` with `400` and Python's message. The
//! flows are pydantic dataclasses, which validate the fields after they have been
//! read: a value pydantic would coerce or reject with its own message (a name that
//! is not a string, a flag that is not a boolean) passes the request on.

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use core_app::use_cases::Refusal;
use core_app::use_cases::write_flows::{
    DeletePendingFlow, DeletePeriodicFlow, SavePendingFlow, SavePeriodicFlow, UpdatePendingFlow,
    UpdatePeriodicFlow,
};
use core_domain::Dezimal;
use core_domain::dates::Date;
use core_domain::datetime::DateTime;
use core_domain::earnings_expenses::{
    FlowFrequency, FlowStatus, FlowType, PendingFlow, PeriodicFlow,
};
use infra_db::Database;
use infra_db::labeling::LabelRepository;
use infra_db::pending_flows::PendingFlowRepository;
use infra_db::periodic_flows::PeriodicFlowRepository;
use serde_json::{Map, Value, json};

use crate::app::AppState;
use crate::gateway::forward;
use crate::pycompat;
use crate::routes::database::{self, Access, Prepared, WriteReply, json_value};
use crate::routes::writes::{
    Unsupported, invalid_request, json_answer, new_id, no_content, path_param, python_uuid, refused,
};

pub const PERIODIC_PATH: &str = "/api/v1/flows/periodic";
pub const PERIODIC_FLOW_PATH: &str = "/api/v1/flows/periodic/<flow_id>";
pub const PENDING_PATH: &str = "/api/v1/flows/pending";
pub const PENDING_FLOW_PATH: &str = "/api/v1/flows/pending/<flow_id>";

type Work = Box<dyn FnOnce(&Database, &str) -> WriteReply + Send>;

/// Why reading a body stopped.
#[derive(Debug)]
pub(crate) enum Stop {
    /// `400 INVALID_REQUEST` with Python's message.
    Invalid(String),
    /// A value Python reads in a way Rust leaves to it.
    PassOn(String),
}

impl From<Unsupported> for Stop {
    fn from(Unsupported(reason): Unsupported) -> Self {
        Stop::PassOn(reason)
    }
}

impl Stop {
    fn pass_on(reason: &str) -> Self {
        Stop::PassOn(reason.to_owned())
    }

    pub(crate) fn prepared<W>(self) -> Prepared<W> {
        match self {
            Stop::Invalid(message) => Prepared::answer(invalid_request(&message)),
            Stop::PassOn(reason) => Prepared::PassOn(reason),
        }
    }
}

/// The body of a request as `request.get_json()` gives it, when it is a JSON
/// object. A body that is missing or of another type fails in Python with
/// messages Rust leaves to it.
pub(crate) fn object_body(parts: &Parts, body: &[u8]) -> Result<Map<String, Value>, Stop> {
    match json_value(&parts.headers, body).map_err(Stop::PassOn)? {
        Some(Value::Object(object)) => Ok(object),
        _ => Err(Stop::pass_on("a body that is not a JSON object")),
    }
}

/// `body[key]`.
pub(crate) fn required<'b>(body: &'b Map<String, Value>, key: &str) -> Result<&'b Value, Stop> {
    pycompat::required(body, key).map_err(Stop::Invalid)
}

/// `date.fromisoformat(value)` of a string; any other type is left to pydantic.
pub(crate) fn iso_date(value: &Value) -> Result<Date, Stop> {
    match value {
        Value::String(text) => pycompat::iso_date(text).map_err(Stop::Invalid),
        _ => Err(Stop::pass_on("a date that is not a string")),
    }
}

/// `body.get(key) or None`, then `date.fromisoformat` of a string.
pub(crate) fn optional_date(body: &Map<String, Value>, key: &str) -> Result<Option<Date>, Stop> {
    match body.get(key) {
        Some(value) if pycompat::truthy(value) => iso_date(value).map(Some),
        _ => Ok(None),
    }
}

/// `Dezimal(value)` of an amount the repository stores as `str(Dezimal)`: the
/// errors of `Dezimal` for values of the wrong type are Python's; an amount Python
/// reads in another way, or whose text it keeps, is left to it.
pub(crate) fn amount(value: &Value) -> Result<Dezimal, Stop> {
    if matches!(value, Value::Null | Value::Array(_) | Value::Object(_)) {
        return Err(Stop::Invalid(format!(
            "Invalid type <class '{}'>",
            pycompat::type_name(value)
        )));
    }
    Ok(crate::routes::writes::amount(value)?)
}

/// `UUID(value)` of a string, or Python's message; any other type is left to it.
pub(crate) fn uuid_of(value: &Value) -> Result<String, Stop> {
    match value {
        Value::String(text) => python_uuid(text)
            .map(|id| id.to_string())
            .map_err(Stop::Invalid),
        _ => Err(Stop::pass_on("an id that is not a string")),
    }
}

/// `Enum(value)` of a string: the member, or Python's message.
pub(crate) fn member<T>(
    value: &Value,
    name: &str,
    parse: impl Fn(&str) -> Option<T>,
) -> Result<T, Stop> {
    match value {
        Value::String(text) => {
            parse(text).ok_or_else(|| Stop::Invalid(pycompat::invalid_enum(value, name)))
        }
        Value::Null | Value::Number(_) | Value::Bool(_) => {
            Err(Stop::Invalid(pycompat::invalid_enum(value, name)))
        }
        _ => Err(Stop::pass_on("an enum value of another type")),
    }
}

/// Fields pydantic validates once they have been read.
#[derive(Debug, Default)]
pub(crate) struct Validation {
    coerced: Option<&'static str>,
}

impl Validation {
    /// A `str` field.
    pub(crate) fn text(&mut self, value: &Value, what: &'static str) -> String {
        match value {
            Value::String(text) => text.clone(),
            _ => {
                self.coerced.get_or_insert(what);
                String::new()
            }
        }
    }

    /// An `Optional[str]` field.
    pub(crate) fn optional_text(
        &mut self,
        value: Option<&Value>,
        what: &'static str,
    ) -> Option<String> {
        match value {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) => Some(text.clone()),
            Some(_) => {
                self.coerced.get_or_insert(what);
                None
            }
        }
    }

    /// A `bool` field: only a JSON boolean, which pydantic keeps.
    pub(crate) fn flag(&mut self, value: &Value, what: &'static str) -> bool {
        match value {
            Value::Bool(flag) => *flag,
            _ => {
                self.coerced.get_or_insert(what);
                false
            }
        }
    }

    /// The pass-on for a field pydantic coerces or rejects.
    pub(crate) fn finish(self) -> Result<(), Stop> {
        match self.coerced {
            None => Ok(()),
            Some(what) => Err(Stop::PassOn(format!("a {what} pydantic validates"))),
        }
    }
}

/// `body.get(key) or None` of an `Optional[str]` field.
fn falsy_none(body: &Map<String, Value>, key: &str) -> Option<Value> {
    body.get(key)
        .filter(|value| pycompat::truthy(value))
        .cloned()
}

/// What the routes of a periodic flow read from the body.
struct PeriodicBody {
    flow: PeriodicFlow,
    label_id_provided: bool,
}

/// The body of `save_periodic_flow`, or with `with_id` of `update_periodic_flow`.
fn periodic_flow(body: &Map<String, Value>, with_id: bool) -> Result<PeriodicBody, Stop> {
    let since = iso_date(required(body, "since")?)?;
    let until = optional_date(body, "until")?;
    let label_id = body.get("label_id").filter(|value| !value.is_null());
    if label_id.is_some_and(|value| !value.is_string()) {
        return Err(Stop::Invalid(
            "label_id must be a UUID string or null".to_owned(),
        ));
    }
    let id = if with_id {
        Some(uuid_of(required(body, "id")?)?)
    } else {
        None
    };
    let name = required(body, "name")?;
    let amount = amount(required(body, "amount")?)?;
    let currency = required(body, "currency")?;
    let flow_type = member(required(body, "flow_type")?, "FlowType", FlowType::parse)?;
    let frequency = member(
        required(body, "frequency")?,
        "FlowFrequency",
        FlowFrequency::from_value,
    )?;
    let category = falsy_none(body, "category");
    let enabled = body.get("enabled").cloned().unwrap_or(Value::Bool(true));
    let icon = body.get("icon");
    let max_amount = match body.get("max_amount") {
        Some(value) if pycompat::truthy(value) => Some(self::amount(value)?),
        _ => None,
    };
    let label_id = label_id.map(uuid_of).transpose()?;
    let mut validation = Validation::default();
    let flow = PeriodicFlow {
        id: id.unwrap_or_default(),
        name: validation.text(name, "name"),
        amount,
        currency: validation.text(currency, "currency"),
        flow_type,
        frequency,
        category: validation.optional_text(category.as_ref(), "category"),
        enabled: validation.flag(&enabled, "flag"),
        since,
        until,
        icon: validation.optional_text(icon, "icon"),
        linked: None,
        real_estate_flow: None,
        next_date: None,
        max_amount,
        label_id,
    };
    validation.finish()?;
    Ok(PeriodicBody {
        flow,
        label_id_provided: body.contains_key("label_id"),
    })
}

/// The body of `save_pending_flow`, or with `with_id` of `update_pending_flow`.
fn pending_flow(body: &Map<String, Value>, with_id: bool) -> Result<PendingFlow, Stop> {
    let date = optional_date(body, "date")?;
    let id = if with_id {
        Some(uuid_of(required(body, "id")?)?)
    } else {
        None
    };
    let name = required(body, "name")?;
    let amount = amount(required(body, "amount")?)?;
    let currency = required(body, "currency")?;
    let flow_type = member(required(body, "flow_type")?, "FlowType", FlowType::parse)?;
    let category = falsy_none(body, "category");
    let status = member(
        body.get("status")
            .unwrap_or(&Value::String("ACTIVE".to_owned())),
        "FlowStatus",
        FlowStatus::parse,
    )?;
    let icon = body.get("icon");
    let mut validation = Validation::default();
    let flow = PendingFlow {
        id: id.unwrap_or_default(),
        name: validation.text(name, "name"),
        amount,
        currency: validation.text(currency, "currency"),
        flow_type,
        category: validation.optional_text(category.as_ref(), "category"),
        status,
        date,
        icon: validation.optional_text(icon, "icon"),
        status_changed_at: None,
    };
    validation.finish()?;
    Ok(flow)
}

/// The answer of a refusal of the pending flows' routes, which catch
/// `FlowNotFound` themselves.
fn pending_refused(refusal: Refusal) -> WriteReply {
    match refusal {
        Refusal::FlowNotFound => WriteReply::Answer(json_answer(
            StatusCode::NOT_FOUND,
            &json!({"code": "NOT_FOUND", "message": "Flow not found"}),
        )),
        other => refused(other),
    }
}

/// `datetime.now(tzlocal())` of the write.
pub(crate) fn now_of(now: &str) -> Result<DateTime, String> {
    DateTime::from_isoformat(now).map_err(|_| "a time Rust cannot read".to_owned())
}

fn created() -> Response {
    StatusCode::CREATED.into_response()
}

/// `POST /api/v1/flows/periodic`.
pub async fn save_periodic_flow(State(state): State<AppState>, request: Request) -> Response {
    database::serve_body(&state, request, Access::Write, |_, parts, body| {
        let read = object_body(parts, body).and_then(|body| periodic_flow(&body, false));
        let mut flow = match read {
            Ok(read) => read.flow,
            Err(stop) => return stop.prepared(),
        };
        match new_id() {
            Ok(id) => flow.id = id.to_string(),
            Err(Unsupported(reason)) => return Prepared::PassOn(reason),
        }
        Prepared::Work(Box::new(move |database: &Database, now: &str| {
            let flows = PeriodicFlowRepository::new(database);
            let labels = LabelRepository::at(database, now);
            match SavePeriodicFlow::new(&flows, &labels).execute(&flow) {
                Ok(()) => WriteReply::Commit(created()),
                Err(refusal) => refused(refusal),
            }
        }) as Work)
    })
    .await
}

/// `PUT /api/v1/flows/periodic`.
pub async fn update_periodic_flow(State(state): State<AppState>, request: Request) -> Response {
    database::serve_body(&state, request, Access::Write, |_, parts, body| {
        let read = object_body(parts, body).and_then(|body| periodic_flow(&body, true));
        let PeriodicBody {
            flow,
            label_id_provided,
        } = match read {
            Ok(read) => read,
            Err(stop) => return stop.prepared(),
        };
        Prepared::Work(Box::new(move |database: &Database, now: &str| {
            let flows = PeriodicFlowRepository::new(database);
            let labels = LabelRepository::at(database, now);
            match UpdatePeriodicFlow::new(&flows, &labels).execute(flow, label_id_provided) {
                Ok(()) => WriteReply::Commit(no_content()),
                Err(refusal) => refused(refusal),
            }
        }) as Work)
    })
    .await
}

/// `DELETE /api/v1/flows/periodic/<flow_id>`.
pub async fn delete_periodic_flow(State(state): State<AppState>, request: Request) -> Response {
    let Some(raw_id) = path_param(&request, 0) else {
        return forward(State(state), request).await;
    };
    database::serve_body(&state, request, Access::Write, move |_, _, _| {
        let Ok(id) = python_uuid(&raw_id) else {
            return Prepared::answer(invalid_request("Invalid UUID format"));
        };
        Prepared::Work(Box::new(move |database: &Database, _now: &str| {
            let flows = PeriodicFlowRepository::new(database);
            match DeletePeriodicFlow::new(&flows).execute(id) {
                Ok(()) => WriteReply::Commit(no_content()),
                Err(refusal) => refused(refusal),
            }
        }) as Work)
    })
    .await
}

/// `POST /api/v1/flows/pending`.
pub async fn save_pending_flow(State(state): State<AppState>, request: Request) -> Response {
    database::serve_body(&state, request, Access::Write, |_, parts, body| {
        let mut flow = match object_body(parts, body).and_then(|body| pending_flow(&body, false)) {
            Ok(flow) => flow,
            Err(stop) => return stop.prepared(),
        };
        match new_id() {
            Ok(id) => flow.id = id.to_string(),
            Err(Unsupported(reason)) => return Prepared::PassOn(reason),
        }
        Prepared::Work(Box::new(move |database: &Database, now: &str| {
            let now = match now_of(now) {
                Ok(now) => now,
                Err(reason) => return WriteReply::PassOn(reason),
            };
            let flows = PendingFlowRepository::new(database);
            match SavePendingFlow::new(&flows).execute(flow, now) {
                Ok(()) => WriteReply::Commit(created()),
                Err(refusal) => pending_refused(refusal),
            }
        }) as Work)
    })
    .await
}

/// `PUT /api/v1/flows/pending`.
pub async fn update_pending_flow(State(state): State<AppState>, request: Request) -> Response {
    database::serve_body(&state, request, Access::Write, |_, parts, body| {
        let flow = match object_body(parts, body).and_then(|body| pending_flow(&body, true)) {
            Ok(flow) => flow,
            Err(stop) => return stop.prepared(),
        };
        Prepared::Work(Box::new(move |database: &Database, now: &str| {
            let now = match now_of(now) {
                Ok(now) => now,
                Err(reason) => return WriteReply::PassOn(reason),
            };
            let flows = PendingFlowRepository::new(database);
            match UpdatePendingFlow::new(&flows).execute(flow, now) {
                Ok(()) => WriteReply::Commit(no_content()),
                Err(refusal) => pending_refused(refusal),
            }
        }) as Work)
    })
    .await
}

/// `DELETE /api/v1/flows/pending/<flow_id>`.
pub async fn delete_pending_flow(State(state): State<AppState>, request: Request) -> Response {
    let Some(raw_id) = path_param(&request, 0) else {
        return forward(State(state), request).await;
    };
    database::serve_body(&state, request, Access::Write, move |_, _, _| {
        let Ok(id) = python_uuid(&raw_id) else {
            return Prepared::answer(invalid_request("Invalid UUID format"));
        };
        Prepared::Work(Box::new(move |database: &Database, _now: &str| {
            let flows = PendingFlowRepository::new(database);
            match DeletePendingFlow::new(&flows).execute(id) {
                Ok(()) => WriteReply::Commit(no_content()),
                Err(refusal) => pending_refused(refusal),
            }
        }) as Work)
    })
    .await
}
