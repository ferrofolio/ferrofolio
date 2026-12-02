// SPDX-License-Identifier: AGPL-3.0-only

//! Parity of `GET /api/v1/events` with the Python route, from the fixtures
//! `tests/parity/generate_db_route_fixtures.py` records against the fixture
//! databases on three days, each set as the server's clock.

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
use core_domain::dates::Date;
use serde_json::Value;
use server::app::AppState;

const SLICES: [&str; 3] = [
    "money_events.json",
    "money_events_on_maturity.json",
    "money_events_on_extension_end.json",
];

/// The recording's day as the server's clock.
fn recorded_today(fixtures: &Value) -> impl Fn(&mut AppState) {
    let today: Date = fixtures["context"]["today"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    move |state: &mut AppState| state.clock = Arc::new(FixedClock(today))
}

async fn replay_all(sessions: bool) {
    let mut failures = Vec::new();
    for slice in SLICES {
        let fixtures = fixture(slice);
        let (replayed, differences) =
            common::database::replay(&fixtures, sessions, recorded_today(&fixtures)).await;
        assert!(replayed >= 10, "{slice}: the fixtures look truncated");
        failures.extend(
            differences
                .into_iter()
                .map(|failure| format!("{slice}: {failure}")),
        );
    }
    assert!(
        failures.is_empty(),
        "{} cases differ from Python:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[tokio::test]
async fn the_money_events_route_answers_like_the_python_backend() {
    replay_all(true).await;
}

#[tokio::test]
async fn without_api_sessions_too() {
    replay_all(false).await;
}
