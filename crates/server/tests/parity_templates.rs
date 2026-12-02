// SPDX-License-Identifier: AGPL-3.0-only

//! Parity of `GET /api/v1/templates` and `GET /api/v1/templates/fields` with the Python
//! routes, from the fixtures `tests/parity/generate_db_route_fixtures.py` records
//! against the fixture databases.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::database::fixture;

async fn assert_replays(sessions: bool) {
    let fixtures = fixture("templates.json");
    let (replayed, failures) = common::database::replay(&fixtures, sessions, |_| {}).await;
    assert!(replayed >= 4, "the fixtures look truncated");
    assert!(
        failures.is_empty(),
        "{} cases differ from Python:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[tokio::test]
async fn the_route_answers_like_the_python_backend() {
    assert_replays(true).await;
}

#[tokio::test]
async fn without_api_sessions_too() {
    assert_replays(false).await;
}
