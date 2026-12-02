// SPDX-License-Identifier: AGPL-3.0-only

//! Parity of the instrument and crypto asset searches
//! (`GET /api/v1/assets/instruments`, `.../instruments/details`,
//! `GET /api/v1/assets/crypto` and `.../crypto/<asset_id>`) with the Python
//! routes, from the fixtures `tests/parity/generate_db_route_fixtures.py`
//! records against a fake upstream (`tests/parity/db_routes/assets.py`); the
//! test serves the same answers from a local server, so no request leaves the
//! machine.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::database::fixture;
use common::market::SliceMarket;

async fn assert_replays(sessions: bool, at_least: usize) {
    let fixtures = fixture("assets.json");
    let market = SliceMarket::start(&fixtures).await;
    let (replayed, failures) =
        common::database::replay(&fixtures, sessions, market.configure()).await;
    assert!(
        replayed >= at_least,
        "the fixtures of assets look truncated"
    );
    assert!(
        failures.is_empty(),
        "{} cases of assets differ from Python:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[tokio::test]
async fn the_asset_searches_answer_like_the_python_backend() {
    assert_replays(true, 60).await;
}

#[tokio::test]
async fn without_api_sessions_too() {
    assert_replays(false, 55).await;
}
