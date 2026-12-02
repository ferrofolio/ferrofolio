// SPDX-License-Identifier: AGPL-3.0-only

//! Parity of `GET /api/v1/real-estate` with the Python route, from the fixtures
//! `tests/parity/generate_db_route_fixtures.py` records against the fixture
//! databases on the recording's day.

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
use server::app::AppState;

async fn assert_replays(sessions: bool) {
    let fixtures = fixture("real_estate.json");
    let today: Date = fixtures["context"]["today"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let (replayed, failures) =
        common::database::replay(&fixtures, sessions, |state: &mut AppState| {
            state.clock = Arc::new(FixedClock(today));
        })
        .await;
    assert!(replayed >= 4, "the fixtures look truncated");
    assert!(
        failures.is_empty(),
        "{} cases differ from Python:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[tokio::test]
async fn the_real_estate_route_answers_like_the_python_backend() {
    assert_replays(true).await;
}

#[tokio::test]
async fn without_api_sessions_too() {
    assert_replays(false).await;
}
