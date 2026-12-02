// SPDX-License-Identifier: AGPL-3.0-only

//! `GET /api/v1/settings` and `POST /api/v1/settings`, ported from
//! `ferrofolio/infrastructure/controller/routes/get_settings.py` and
//! `update_settings.py`.
//!
//! Python reads the settings from the database on every request and keeps no copy,
//! as Rust does, so a change either writes is read by the next request to either.
//! A section is read from the request with the lax rules of pydantic that the
//! stored sections are read with (`infra_db::settings::mapper`); a section either
//! rejects goes to Python, which answers with pydantic's message.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::http::header::CONTENT_TYPE;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use core_app::use_cases::get_settings::GetSettings;
use core_app::use_cases::update_settings::UpdateSettings;
use core_domain::settings::{PartialSettings, SectionConfig, SettingsSection};
use infra_db::Database;
use infra_db::settings::SettingsRepository;
use infra_db::settings::mapper::parse_section;
use infra_db::settings::writer::SettingsWriter;
use serde_json::{Value, json};

use crate::app::AppState;
use crate::error::ApiError;
use crate::pycompat;
use crate::routes::database::{self, Access, Prepared, Reply, WriteReply, json_value};
use crate::routes::writes::{json_answer, no_content, refused};

pub const PATH: &str = "/api/v1/settings";

/// `GET /api/v1/settings`: the sections named by `key`, all without one.
pub async fn get_settings(State(state): State<AppState>, request: Request) -> Response {
    database::serve(&state, request, prepare).await
}

fn prepare(
    state: &AppState,
    parts: &Parts,
) -> Result<impl FnOnce(&Database) -> Reply + Send + use<>, ApiError> {
    let sections = sections(parts.uri.query().unwrap_or_default())?;
    let base = Arc::clone(&state.settings_base);
    let time_zone = state.time_zone.clone();
    Ok(move |database: &Database| {
        let repository = SettingsRepository::new(database, &base, &time_zone);
        let response = match GetSettings::new(&repository).execute(&sections) {
            Ok(settings) => respond(&settings),
            Err(error) => {
                tracing::error!(%error, "reading the settings failed");
                ApiError::Unexpected(error.0).into_response()
            }
        };
        Reply::from(response)
    })
}

/// `{SettingsSection(key) for key in request.args.getlist("key")}`: the first
/// value that is not a section fails with Python's `ValueError` message.
fn sections(query: &str) -> Result<BTreeSet<SettingsSection>, ApiError> {
    pycompat::query_values(query, "key")
        .iter()
        .map(|value| {
            SettingsSection::from_value(value).ok_or_else(|| {
                ApiError::InvalidRequest(format!(
                    "{} is not a valid SettingsSection",
                    pycompat::repr_str(value)
                ))
            })
        })
        .collect()
}

/// `jsonify` of the settings without the sections not asked for: sorted keys and a
/// newline.
fn respond(settings: &PartialSettings) -> Response {
    match serde_json::to_value(settings) {
        Ok(body) => ([(CONTENT_TYPE, "application/json")], format!("{body}\n")).into_response(),
        Err(error) => {
            tracing::error!(%error, "could not serialize the settings");
            ApiError::Unexpected("Could not serialize the settings".to_owned()).into_response()
        }
    }
}

/// `POST /api/v1/settings`: stores the sections of the body.
pub async fn update_settings(State(state): State<AppState>, request: Request) -> Response {
    database::serve_body(&state, request, Access::Write, prepare_update).await
}

/// `_invalid(message)`.
fn invalid_settings(message: &str) -> Response {
    json_answer(
        StatusCode::BAD_REQUEST,
        &json!({"code": "INVALID_SETTINGS", "message": message}),
    )
}

/// What `update_settings` makes of a body: the sections to store, the answer of an
/// invalid body, or `Err` for one pydantic reads, which Python answers.
fn read_sections(body: Option<&Value>) -> Result<Result<Vec<SectionConfig>, Response>, String> {
    let Some(Value::Object(fields)) = body else {
        return Ok(Err(invalid_settings("Settings body must be an object")));
    };
    let mut unknown: Vec<&str> = fields
        .keys()
        .map(String::as_str)
        .filter(|key| {
            SettingsSection::from_value(key).is_none() && *key != "lastUpdate" && *key != "version"
        })
        .collect();
    if !unknown.is_empty() {
        unknown.sort_unstable();
        return Ok(Err(invalid_settings(&format!(
            "Unknown settings sections: {}",
            unknown.join(", ")
        ))));
    }
    let mut sections = Vec::new();
    for section in SettingsSection::ALL {
        match fields.get(section.value()) {
            // `Optional[...]`: a section given as `null` is not included.
            None | Some(Value::Null) => {}
            Some(value) => sections.push(
                parse_section(*section, value)
                    .map_err(|error| format!("a settings section pydantic rejects: {error}"))?,
            ),
        }
    }
    if sections.is_empty() {
        return Ok(Err(invalid_settings("No settings sections provided")));
    }
    Ok(Ok(sections))
}

fn prepare_update(
    _state: &AppState,
    parts: &Parts,
    body: &[u8],
) -> Prepared<impl FnOnce(&Database, &str) -> WriteReply + Send + use<>> {
    let body = match json_value(&parts.headers, body) {
        Ok(body) => body,
        Err(reason) => return Prepared::PassOn(reason),
    };
    let sections = match read_sections(body.as_ref()) {
        Ok(Ok(sections)) => sections,
        Ok(Err(response)) => return Prepared::answer(response),
        Err(reason) => return Prepared::PassOn(reason),
    };
    Prepared::Work(move |database: &Database, now: &str| {
        let writer = SettingsWriter::at(database, now);
        match UpdateSettings::new(&writer).execute(&sections) {
            Ok(true) => WriteReply::Commit(no_content()),
            // Nothing changed: Python opens no transaction.
            Ok(false) => WriteReply::Answer(no_content()),
            Err(refusal) => refused(refusal),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_sections_like_the_python_route() {
        let all = sections("").unwrap();
        assert!(all.is_empty());
        let read = sections("key=ai&other=1&key=%67eneral&key=ai").unwrap();
        assert_eq!(
            read.into_iter().collect::<Vec<_>>(),
            [SettingsSection::General, SettingsSection::Ai]
        );
        assert_eq!(
            sections("key=general&key=it%27s&key=x"),
            Err(ApiError::InvalidRequest(
                "\"it's\" is not a valid SettingsSection".to_owned()
            ))
        );
    }
}
