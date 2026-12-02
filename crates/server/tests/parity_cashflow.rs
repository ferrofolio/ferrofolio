// SPDX-License-Identifier: AGPL-3.0-only

//! Parity of `GET /api/v1/cashflow` and `GET /api/v1/cashflow/recurring` with the
//! Python routes, from the fixtures `tests/parity/generate_db_route_fixtures.py`
//! records against the fixture databases on the recording's day, and of the keys
//! `counterparty_key` gives names in many scripts.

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
use core_domain::cashflow::counterparty_key;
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
    let fixtures = fixture("cashflow.json");
    let market = SliceMarket::start(&fixtures).await;
    let (replayed, failures) =
        common::database::replay(&fixtures, sessions, configure(&fixtures, &market)).await;
    assert!(replayed >= 40, "the fixtures look truncated");
    assert!(
        failures.is_empty(),
        "{} cases differ from Python:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[tokio::test]
async fn the_cashflow_routes_answer_like_the_python_backend() {
    assert_replays(true).await;
}

#[tokio::test]
async fn without_api_sessions_too() {
    assert_replays(false).await;
}

#[test]
fn counterparty_keys_are_pythons() {
    let fixtures = fixture("cashflow.json");
    let keys = fixtures["functions"]["counterparty_keys"]
        .as_array()
        .unwrap();
    assert!(keys.len() > 100, "the fixtures look truncated");
    let mut failures = Vec::new();
    for entry in keys {
        let (counterparty, name, expected) = (
            entry[0].as_str(),
            entry[1].as_str(),
            entry[2].as_str().unwrap(),
        );
        let key = counterparty_key(counterparty, name);
        if key != expected {
            failures.push(format!("{entry}: Rust gives {key:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn label_sets_iterate_in_pythons_order() {
    let fixtures = fixture("cashflow.json");
    let orders = fixtures["functions"]["set_orders"].as_array().unwrap();
    assert!(orders.len() > 40, "the fixtures look truncated");
    for entry in orders {
        let ids: Vec<core_domain::Uuid> = entry[0]
            .as_array()
            .unwrap()
            .iter()
            .map(|id| id.as_str().unwrap().parse().unwrap())
            .collect();
        let expected: Vec<String> = entry[1]
            .as_array()
            .unwrap()
            .iter()
            .map(|id| id.as_str().unwrap().to_owned())
            .collect();
        let order: Vec<String> = core_domain::cashflow::python_set_order(&ids)
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(order, expected, "{entry}");
    }
}
