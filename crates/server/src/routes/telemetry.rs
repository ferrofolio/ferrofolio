// SPDX-License-Identifier: AGPL-3.0-only

//! `GET /api/v1/telemetry/consent`, ported from
//! `ferrofolio/infrastructure/controller/routes/get_telemetry_consent.py` and the
//! reading half of `ferrofolio/infrastructure/telemetry/file_telemetry_consent.py`.
//!
//! The consent is not in the user's database but in `telemetry.json` in the data
//! directory, which Python reads on every request and writes when it is missing,
//! not JSON or without an install id. Rust reads a file that holds a consent with
//! an install id, as Python reads it, and leaves every other request to Python,
//! which writes the file; it never writes it. The route is guarded like the
//! routes that read the database: Python lets it through also while the data is
//! locked, and Rust passes those requests on.

use std::path::PathBuf;

use axum::extract::{Request, State};
use axum::http::request::Parts;
use axum::response::Response;
use core_app::ports::{ReadError, TelemetryConsentPort};
use core_app::use_cases::get_telemetry_consent::GetTelemetryConsent;
use core_domain::datetime::DateTime;
use core_domain::telemetry::TelemetryConsent;
use core_domain::template::json_truthy;
use core_domain::{Uuid, pyuuid};
use infra_db::Database;
use serde_json::{Value, json};

use crate::app::AppState;
use crate::error::ApiError;
use crate::routes::database::{self, Reply};
use crate::routes::pyjson::respond;

pub const PATH: &str = "/api/v1/telemetry/consent";
/// `FILE_NAME` of `file_telemetry_consent.py`.
const FILE_NAME: &str = "telemetry.json";

/// `FileTelemetryConsent`, the reading half: the consent in a file.
#[derive(Debug)]
pub struct FileTelemetryConsent {
    path: Option<PathBuf>,
}

fn left_to_python(reason: &str) -> ReadError {
    ReadError::Unreadable(reason.to_owned())
}

/// The consent of the file's content as `get()` reads it, or why Python, which
/// writes a new consent or fails, answers it.
fn read_consent(text: &str) -> Result<TelemetryConsent, ReadError> {
    let raw: Value = serde_json::from_str(text)
        .map_err(|_| left_to_python("a consent file that is not JSON"))?;
    let Value::Object(raw) = raw else {
        return Err(left_to_python("a consent file that is not an object"));
    };
    let error_reporting = raw.get("error_reporting").is_some_and(json_truthy);
    let install_id = match raw.get("install_id") {
        Some(Value::String(text)) if !text.is_empty() => {
            let canonical = pyuuid::parse(text).map_err(|_| left_to_python("an install id"))?;
            Uuid::parse_str(&canonical).map_err(|_| left_to_python("an install id"))?
        }
        Some(value) if json_truthy(value) => return Err(left_to_python("an install id")),
        // Python writes a new install id.
        _ => return Err(left_to_python("no install id")),
    };
    match raw.get("updated_at") {
        Some(Value::String(text)) if !text.is_empty() => {
            DateTime::from_isoformat(text).map_err(|_| left_to_python("an update time"))?;
        }
        Some(value) if json_truthy(value) => return Err(left_to_python("an update time")),
        _ => {}
    }
    Ok(TelemetryConsent {
        error_reporting,
        install_id: Some(install_id),
    })
}

impl TelemetryConsentPort for FileTelemetryConsent {
    fn get(&self) -> Result<TelemetryConsent, ReadError> {
        let path = self
            .path
            .as_ref()
            .ok_or_else(|| left_to_python("no data directory"))?;
        let bytes = std::fs::read(path).map_err(|_| left_to_python("no consent file"))?;
        let text = String::from_utf8(bytes)
            .map_err(|_| left_to_python("a consent file that is not UTF-8"))?;
        read_consent(&text)
    }
}

/// `GET /api/v1/telemetry/consent`: whether errors are reported, and the install id.
pub async fn get_telemetry_consent(State(state): State<AppState>, request: Request) -> Response {
    database::serve(&state, request, prepare).await
}

fn prepare(
    state: &AppState,
    _parts: &Parts,
) -> Result<impl FnOnce(&Database) -> Reply + Send + use<>, ApiError> {
    let consent = FileTelemetryConsent {
        path: state
            .data_dir
            .as_ref()
            .map(|data_dir| data_dir.path().join(FILE_NAME)),
    };
    Ok(
        move |_: &Database| match GetTelemetryConsent::new(&consent).execute() {
            Ok(consent) => Reply::Answer(respond(&json!({
                "errorReporting": consent.error_reporting,
                "installId": consent.install_id.map(|id| id.to_string()),
            }))),
            Err(ReadError::Unreadable(reason)) => Reply::PassOn(reason),
            Err(ReadError::Failed(error)) => Reply::PassOn(error.0),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_consent_like_python() {
        let id = "2f1e6c0a-9b8d-4c7e-8f6a-5b4c3d2e1f00";
        let consent = read_consent(&format!(
            r#"{{"error_reporting": "no", "install_id": "{{{id}}}"}}"#
        ))
        .unwrap();
        assert!(consent.error_reporting);
        assert_eq!(consent.install_id.unwrap().to_string(), id);
        for text in [
            "[]".to_owned(),
            "null".to_owned(),
            "{}".to_owned(),
            r#"{"install_id": ""}"#.to_owned(),
            r#"{"install_id": 5}"#.to_owned(),
            format!(r#"{{"install_id": "{id}", "updated_at": "yesterday"}}"#),
            format!(r#"{{"install_id": "{id}", "updated_at": 5}}"#),
        ] {
            assert!(read_consent(&text).is_err(), "{text}");
        }
    }
}
