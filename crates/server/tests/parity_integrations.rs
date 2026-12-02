// SPDX-License-Identifier: AGPL-3.0-only

//! Parity of `GET /api/v1/integrations` with the Python route, outside a container
//! and inside one, from the fixtures `tests/parity/generate_db_route_fixtures.py`
//! records against the fixture databases.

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
use server::routes::integrations::connectable;

/// The server set up as the recording names it: in a container or not, with the
/// path of the Claude CLI or without.
fn recorded_environment(fixtures: &Value) -> impl Fn(&mut AppState) {
    let in_container = fixtures["context"]["in_container"].as_bool().unwrap();
    let claude_cli_path = fixtures["context"]["claude_cli_path"].as_bool().unwrap();
    move |state: &mut AppState| {
        state.connectable_integrations = connectable(in_container, claude_cli_path).into();
    }
}

async fn assert_replays(name: &str, sessions: bool) {
    let fixtures = fixture(name);
    let (replayed, failures) =
        common::database::replay(&fixtures, sessions, recorded_environment(&fixtures)).await;
    assert!(replayed >= 4, "{name}: the fixtures look truncated");
    assert!(
        failures.is_empty(),
        "{name}: {} cases differ from Python:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[tokio::test]
async fn the_integrations_route_answers_like_the_python_backend() {
    assert_replays("integrations.json", true).await;
    assert_replays("integrations_container.json", true).await;
}

#[tokio::test]
async fn without_api_sessions_too() {
    assert_replays("integrations.json", false).await;
    assert_replays("integrations_container.json", false).await;
}
