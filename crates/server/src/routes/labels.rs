// SPDX-License-Identifier: AGPL-3.0-only

//! The labels: `GET /api/v1/labels`, `POST /api/v1/labels`,
//! `PUT /api/v1/labels/<label_id>` and `DELETE /api/v1/labels/<label_id>`, ported
//! from `ferrofolio/infrastructure/controller/routes/get_labels.py`,
//! `create_label.py`, `update_label.py` and `delete_label.py`.
//!
//! Python reads the labels and their usage from the database on every request, as
//! Rust does, so a label either creates, changes or deletes is read by the next
//! request to either.

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::http::header::CONTENT_TYPE;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use core_app::use_cases::get_labels::GetLabels;
use core_app::use_cases::write_labels::{CreateLabel, DeleteLabel, UpdateLabel};
use core_domain::labeling::{Label, LabelCategory, LabelSubcategory};
use infra_db::Database;
use infra_db::labeling::LabelRepository;
use infra_db::labeling_rules::LabelingRuleRepository;
use serde_json::{Value, json};

use crate::app::AppState;
use crate::error::ApiError;
use crate::gateway::forward;
use crate::pycompat;
use crate::routes::database::{self, Access, Prepared, Reply, WriteReply, json_value};
use crate::routes::writes::{
    Unsupported, invalid_request, json_answer, new_id, no_content, optional_str, path_param,
    python_uuid, refused,
};

pub const PATH: &str = "/api/v1/labels";
/// The path of one label.
pub const LABEL_PATH: &str = "/api/v1/labels/<label_id>";

/// `GET /api/v1/labels`: every label with the number of transactions carrying it.
pub async fn get_labels(State(state): State<AppState>, request: Request) -> Response {
    database::serve(&state, request, prepare).await
}

fn prepare(
    _state: &AppState,
    _parts: &Parts,
) -> Result<impl FnOnce(&Database) -> Reply + Send + use<>, ApiError> {
    Ok(|database: &Database| {
        let repository = LabelRepository::new(database);
        let response = match GetLabels::new(&repository).execute() {
            Ok(labels) => respond(&labels),
            Err(error) => {
                tracing::error!(%error, "reading the labels failed");
                ApiError::Unexpected(error.0).into_response()
            }
        };
        Reply::from(response)
    })
}

/// A label as `jsonify` writes the dataclass.
pub(crate) fn label_json(label: &Label) -> Value {
    json!({
        "id": label.id,
        "key": label.key,
        "name": label.name,
        "description": label.description,
        "color": label.color,
        "icon": label.icon,
        "category": label.category.value(),
        "subcategory": label.subcategory.value(),
        "usage": label.usage,
        "protected": label.protected(),
    })
}

/// `jsonify(Labels(labels=...))`: sorted keys and a newline.
fn respond(labels: &[Label]) -> Response {
    let body = json!({ "labels": labels.iter().map(label_json).collect::<Vec<_>>() });
    ([(CONTENT_TYPE, "application/json")], format!("{body}\n")).into_response()
}

/// What `map_label` makes of a body, or Python's error message.
enum Mapped {
    Label {
        label: Label,
        subcategory_provided: bool,
    },
    Invalid(String),
}

/// `map_label(body)`: the label of a request body, with the subcategory
/// `__post_init__` gives a label without one.
fn map_label(body: Option<&Value>) -> Result<Mapped, Unsupported> {
    let Some(Value::Object(body)) = body else {
        return Ok(Mapped::Invalid("Body must be a JSON object".to_owned()));
    };
    let field = |name: &str| optional_str(body.get(name));
    let (name, description, color, icon) = (
        field("name")?,
        field("description")?,
        field("color")?,
        field("icon")?,
    );
    let category = match body.get("category") {
        Some(value) if pycompat::truthy(value) => match value {
            Value::String(text) => match LabelCategory::parse(text) {
                Ok(category) => category,
                Err(message) => return Ok(Mapped::Invalid(message)),
            },
            _ => return Err(Unsupported::new("a category that is not a string")),
        },
        _ => LabelCategory::Expense,
    };
    let subcategory = match body.get("subcategory") {
        None => None,
        Some(Value::String(text)) => match LabelSubcategory::parse(text) {
            Ok(subcategory) => Some(subcategory),
            Err(message) => return Ok(Mapped::Invalid(message)),
        },
        Some(Value::Null) => {
            return Ok(Mapped::Invalid(
                "None is not a valid LabelSubcategory".to_owned(),
            ));
        }
        Some(_) => return Err(Unsupported::new("a subcategory that is not a string")),
    };
    Ok(Mapped::Label {
        label: Label {
            id: String::new(),
            key: None,
            name,
            description,
            color,
            icon,
            category,
            subcategory: subcategory.unwrap_or_else(|| category.default_subcategory()),
            usage: None,
        },
        subcategory_provided: body.contains_key("subcategory"),
    })
}

type Work = Box<dyn FnOnce(&Database, &str) -> WriteReply + Send>;

/// The body of a request as `request.get_json()` gives it, or the pass-on.
fn body_of(parts: &Parts, body: &[u8]) -> Result<Option<Value>, Prepared<Work>> {
    json_value(&parts.headers, body).map_err(Prepared::PassOn)
}

/// `POST /api/v1/labels`.
pub async fn create_label(State(state): State<AppState>, request: Request) -> Response {
    database::serve_body(&state, request, Access::Write, |_, parts, body| {
        let body = match body_of(parts, body) {
            Ok(body) => body,
            Err(prepared) => return prepared,
        };
        let label = match map_label(body.as_ref()) {
            Ok(Mapped::Label { label, .. }) => label,
            Ok(Mapped::Invalid(message)) => return Prepared::answer(invalid_request(&message)),
            Err(Unsupported(reason)) => return Prepared::PassOn(reason),
        };
        let id = match new_id() {
            Ok(id) => id,
            Err(Unsupported(reason)) => return Prepared::PassOn(reason),
        };
        Prepared::Work(Box::new(move |database: &Database, now: &str| {
            let labels = LabelRepository::at(database, now);
            match CreateLabel::new(&labels).execute(label, id) {
                Ok(created) => {
                    WriteReply::Commit(json_answer(StatusCode::CREATED, &label_json(&created)))
                }
                Err(refusal) => refused(refusal),
            }
        }) as Work)
    })
    .await
}

/// The label id of the path, or `None` for a request Python routes.
fn label_id(request: &Request) -> Option<String> {
    path_param(request, 0)
}

/// `PUT /api/v1/labels/<label_id>`.
pub async fn update_label(State(state): State<AppState>, request: Request) -> Response {
    let Some(raw_id) = label_id(&request) else {
        return forward(State(state), request).await;
    };
    database::serve_body(&state, request, Access::Write, move |_, parts, body| {
        let body = match body_of(parts, body) {
            Ok(body) => body,
            Err(prepared) => return prepared,
        };
        // `map_label(body, UUID(label_id))`: the id is read first.
        let id = match python_uuid(&raw_id) {
            Ok(id) => id,
            Err(message) => return Prepared::answer(invalid_request(&message)),
        };
        let (label, subcategory_provided) = match map_label(body.as_ref()) {
            Ok(Mapped::Label {
                label,
                subcategory_provided,
            }) => (label, subcategory_provided),
            Ok(Mapped::Invalid(message)) => return Prepared::answer(invalid_request(&message)),
            Err(Unsupported(reason)) => return Prepared::PassOn(reason),
        };
        Prepared::Work(Box::new(move |database: &Database, now: &str| {
            let labels = LabelRepository::at(database, now);
            match UpdateLabel::new(&labels).execute(id, label, subcategory_provided) {
                Ok(()) => WriteReply::Commit(no_content()),
                Err(refusal) => refused(refusal),
            }
        }) as Work)
    })
    .await
}

/// `DELETE /api/v1/labels/<label_id>`.
pub async fn delete_label(State(state): State<AppState>, request: Request) -> Response {
    let Some(raw_id) = label_id(&request) else {
        return forward(State(state), request).await;
    };
    database::serve_body(&state, request, Access::Write, move |_, _, _| {
        let Ok(id) = python_uuid(&raw_id) else {
            return Prepared::answer(invalid_request("Invalid UUID format"));
        };
        Prepared::Work(Box::new(move |database: &Database, now: &str| {
            let labels = LabelRepository::at(database, now);
            let rules = LabelingRuleRepository::at(database, now);
            match DeleteLabel::new(&labels, &rules).execute(id) {
                Ok(()) => WriteReply::Commit(no_content()),
                Err(refusal) => refused(refusal),
            }
        }) as Work)
    })
    .await
}
