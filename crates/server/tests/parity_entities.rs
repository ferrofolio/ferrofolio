// SPDX-License-Identifier: AGPL-3.0-only

//! Parity of `GET /api/v1/entities` with the Python route, from the fixtures
//! `tests/parity/generate_db_route_fixtures.py` records against the fixture
//! databases.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::sync::Arc;

use common::database::fixture;
use core_app::ports::FixedClock;
use serde_json::Value;
use server::app::AppState;

fn fixtures() -> Value {
    fixture("entities.json")
}

/// The recording's day as the server's clock; the expirations of the fixtures lie
/// far from it.
fn recorded_today(fixtures: &Value) -> impl Fn(&mut AppState) {
    let today = fixtures["context"]["today"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    move |state: &mut AppState| state.clock = Arc::new(FixedClock(today))
}

fn assert_replays(replayed: usize, failures: &[String]) {
    assert!(replayed >= 4, "the fixtures look truncated");
    assert!(
        failures.is_empty(),
        "{} cases differ from Python:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[tokio::test]
async fn the_entities_route_answers_like_the_python_backend() {
    let fixtures = fixtures();
    let (replayed, failures) =
        common::database::replay(&fixtures, true, recorded_today(&fixtures)).await;
    assert_replays(replayed, &failures);
}

#[tokio::test]
async fn without_api_sessions_too() {
    let fixtures = fixtures();
    let (replayed, failures) =
        common::database::replay(&fixtures, false, recorded_today(&fixtures)).await;
    assert_replays(replayed, &failures);
}
