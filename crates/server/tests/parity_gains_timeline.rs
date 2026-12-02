// SPDX-License-Identifier: AGPL-3.0-only

//! Parity of `GET /api/v1/gains-timeline` with the Python route, from the fixtures
//! `tests/parity/generate_db_route_fixtures.py` records against the fixture
//! databases on the recording's day (`tests/parity/db_routes/timelines.py`).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::sync::Arc;

use common::database::fixture;
use common::market::SliceMarket;
use core_app::ports::FixedClock;
use core_domain::dates::Date;
use serde_json::Value;
use server::app::AppState;

/// The recording's day as the server's clock, and the market data of the slice:
/// the rates of the refresh at startup against the recorded upstream.
fn configure(fixtures: &Value, market: &SliceMarket) -> impl Fn(&mut AppState) + use<> {
    let today: Date = fixtures["context"]["today"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let with_market = market.configure();
    move |state: &mut AppState| {
        state.clock = Arc::new(FixedClock(today));
        with_market(state);
    }
}

async fn assert_replays(sessions: bool) {
    assert_slice_replays("gains_timeline.json", sessions, 25).await;
}

async fn assert_slice_replays(name: &str, sessions: bool, at_least: usize) {
    let fixtures = fixture(name);
    let market = SliceMarket::start(&fixtures).await;
    let (replayed, failures) =
        common::database::replay(&fixtures, sessions, configure(&fixtures, &market)).await;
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
async fn the_gains_timeline_answers_like_the_python_backend() {
    assert_replays(true).await;
}

#[tokio::test]
async fn without_api_sessions_too() {
    assert_replays(false).await;
}

#[tokio::test]
async fn commodities_are_revalued_with_historic_metal_prices() {
    // The slice sets a source of historic metal prices on the fake upstream.
    assert_slice_replays("gains_timeline_metals.json", true, 7).await;
    assert_slice_replays("gains_timeline_metals.json", false, 7).await;
}
