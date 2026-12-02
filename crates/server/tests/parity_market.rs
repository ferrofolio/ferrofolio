// SPDX-License-Identifier: AGPL-3.0-only

//! Parity of `GET /api/v1/exchange-rates` and `GET /api/v1/rates/euribor` with the
//! Python routes, from the fixtures `tests/parity/generate_db_route_fixtures.py`
//! records against a fake upstream (`tests/parity/db_routes/market.py`); the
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

async fn assert_replays(name: &str, sessions: bool, at_least: usize) {
    let fixtures = fixture(&format!("{name}.json"));
    let market = SliceMarket::start(&fixtures).await;
    let (replayed, failures) =
        common::database::replay(&fixtures, sessions, market.configure()).await;
    assert!(
        replayed >= at_least,
        "the fixtures of {name} look truncated"
    );
    assert!(
        failures.is_empty(),
        "{} cases of {name} differ from Python:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[tokio::test]
async fn the_exchange_rates_answer_like_the_python_backend() {
    assert_replays("exchange_rates", true, 14).await;
}

#[tokio::test]
async fn the_exchange_rates_without_api_sessions() {
    assert_replays("exchange_rates", false, 12).await;
}

#[tokio::test]
async fn stale_stored_rates_are_refreshed() {
    assert_replays("exchange_rates_stale", true, 3).await;
    assert_replays("exchange_rates_stale", false, 3).await;
}

#[tokio::test]
async fn fresh_stored_rates_are_the_answer() {
    assert_replays("exchange_rates_fresh", true, 3).await;
    assert_replays("exchange_rates_fresh", false, 3).await;
}

#[tokio::test]
async fn the_euribor_answers_like_the_python_backend() {
    assert_replays("euribor", true, 7).await;
    assert_replays("euribor", false, 5).await;
}

#[tokio::test]
async fn a_failing_ecb_is_an_unexpected_error() {
    assert_replays("euribor_failing", true, 2).await;
    assert_replays("euribor_failing", false, 2).await;
}
