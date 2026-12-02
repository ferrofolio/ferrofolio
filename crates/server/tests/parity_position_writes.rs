// SPDX-License-Identifier: AGPL-3.0-only

//! Parity of the writes of whole position snapshots (slice P8c) with the Python
//! routes: the manual positions, settling, amortising and unsettling manual
//! investments, settling a pending flow, the commodities, the tracked quotes and
//! loans, and the net worth timeline that computes its points. Each case compares
//! the answer and what the request changed in the database (`common::writes`).
//! The slices were recorded at noon of the day their `context` names, with the
//! market data of the fake upstream their context holds, which the tests serve
//! and warm up as the recording did.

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
use core_app::ports::Clock;
use core_domain::dates::Date;
use core_domain::datetime::DateTime;
use serde_json::Value;
use server::app::AppState;

/// Noon of a day in the recording's time zone (winter time).
#[derive(Debug, Clone, Copy)]
struct NoonClock(Date);

impl Clock for NoonClock {
    fn today(&self) -> Date {
        self.0
    }

    fn now(&self) -> Option<DateTime> {
        DateTime::from_isoformat(&format!("{}T12:00:00+01:00", self.0)).ok()
    }
}

async fn assert_slice(name: &str) {
    let fixtures = fixture(&format!("{name}.json"));
    let today: Date = fixtures["context"]["today"]
        .as_str()
        .and_then(|today| today.parse().ok())
        .expect("the slice names its day");
    for sessions in [true, false] {
        // Fresh market data for each pass, as a fresh server has.
        let market = SliceMarket::start(&fixtures).await;
        let configure_market = market.configure();
        let (replayed, failures) =
            common::writes::replay(&fixtures, sessions, |state: &mut AppState| {
                configure_market(state);
                state.clock = Arc::new(NoonClock(today));
            })
            .await;
        assert!(replayed >= 5, "{name}: the fixtures look truncated");
        assert!(
            failures.is_empty(),
            "{name} ({sessions}): {} cases differ from Python:\n{}",
            failures.len(),
            failures.join("\n")
        );
        drop(market);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn whole_positions_are_written_like_python_writes_them() {
    assert_slice("position_writes").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_networth_timeline_is_computed_like_python_computes_it() {
    assert_slice("networth_writes").await;
}

#[test]
fn the_contexts_name_their_day() {
    for name in ["position_writes", "networth_writes"] {
        let fixtures = fixture(&format!("{name}.json"));
        assert!(
            fixtures["context"]
                .get("today")
                .and_then(Value::as_str)
                .is_some()
        );
    }
}
