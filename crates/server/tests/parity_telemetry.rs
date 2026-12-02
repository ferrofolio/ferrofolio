// SPDX-License-Identifier: AGPL-3.0-only

//! Parity of `GET /api/v1/telemetry/consent` with the Python route, from the
//! fixtures `tests/parity/generate_db_route_fixtures.py` records. Each case names
//! in its query the version of `telemetry.json` the recording wrote into the data
//! directory before the request, which the test writes too.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::database::fixture;
use serde_json::Value;
use server::app::AppState;

/// Writes the version of the file the case names, or removes the file.
fn write_file(files: &Value) -> impl Fn(&AppState, &Value) + '_ {
    move |state: &AppState, case: &Value| {
        let query = case["query"].as_str().unwrap();
        let name = server::pycompat::query_values(query, "file").remove(0);
        let path = state
            .data_dir
            .as_ref()
            .unwrap()
            .path()
            .join("telemetry.json");
        match files[&name].as_str() {
            Some(content) => std::fs::write(&path, content).unwrap(),
            None => {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
}

async fn assert_replays(sessions: bool) {
    let fixtures = fixture("telemetry.json");
    let files = &fixtures["context"]["files"];
    let (replayed, failures) =
        common::database::replay_with(&fixtures, sessions, |_| {}, write_file(files)).await;
    assert!(replayed >= 10, "the fixtures look truncated");
    assert!(
        failures.is_empty(),
        "{} cases differ from Python:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[tokio::test]
async fn the_telemetry_consent_route_answers_like_the_python_backend() {
    assert_replays(true).await;
}

#[tokio::test]
async fn without_api_sessions_too() {
    assert_replays(false).await;
}
