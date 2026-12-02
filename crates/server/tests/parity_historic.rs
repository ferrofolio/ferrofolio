// SPDX-License-Identifier: AGPL-3.0-only

//! Parity of `GET /api/v1/historic` with the Python route, from the fixtures
//! `tests/parity/generate_db_route_fixtures.py` records against the fixture
//! databases.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::database::fixture;

fn assert_replays(replayed: usize, failures: &[String]) {
    assert!(replayed >= 10, "the fixtures look truncated");
    assert!(
        failures.is_empty(),
        "{} cases differ from Python:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[tokio::test]
async fn the_historic_route_answers_like_the_python_backend() {
    let (replayed, failures) =
        common::database::replay(&fixture("historic.json"), true, |_| {}).await;
    assert_replays(replayed, &failures);
}

#[tokio::test]
async fn without_api_sessions_too() {
    let (replayed, failures) =
        common::database::replay(&fixture("historic.json"), false, |_| {}).await;
    assert_replays(replayed, &failures);
}
