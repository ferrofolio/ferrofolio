// SPDX-License-Identifier: AGPL-3.0-only

//! Parity of the writes of manual data (slice P6) with the Python routes: the
//! periodic and pending flows, the crypto wallets, the manual transactions and the
//! manual history. Each case compares the answer and what the request changed in
//! the database (`common::writes`). The slices that read the clock were recorded at
//! noon of the day their `context` names, which the tests set as the server's
//! clock.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::sync::Arc;

use common::database::fixture;
use core_app::ports::Clock;
use core_domain::dates::Date;
use core_domain::datetime::DateTime;
use serde_json::Value;
use server::app::AppState;

/// Noon of a day in the recording's time zone, as `datetime.now(tzlocal())` of the
/// recording answers; the fixtures' days are in winter time.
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
    let today: Option<Date> = fixtures["context"]
        .get("today")
        .and_then(Value::as_str)
        .map(|today| today.parse().unwrap());
    for sessions in [true, false] {
        let (replayed, failures) =
            common::writes::replay(&fixtures, sessions, |state: &mut AppState| {
                if let Some(today) = today {
                    state.clock = Arc::new(NoonClock(today));
                }
            })
            .await;
        assert!(
            replayed >= 5,
            "{name}: the fixtures look truncated ({sessions})"
        );
        assert!(
            failures.is_empty(),
            "{name} ({sessions}): {} cases differ from Python:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }
}

#[tokio::test]
async fn the_periodic_flows_are_written_like_python_writes_them() {
    assert_slice("periodic_flow_writes").await;
}

#[tokio::test]
async fn the_pending_flows_are_written_like_python_writes_them() {
    assert_slice("pending_flow_writes").await;
}

#[tokio::test]
async fn the_crypto_wallets_are_written_like_python_writes_them() {
    assert_slice("crypto_wallet_writes").await;
}

#[tokio::test]
async fn the_manual_transactions_and_history_are_written_like_python_writes_them() {
    assert_slice("manual_data_writes").await;
}

#[tokio::test]
async fn the_manual_contributions_are_written_like_python_writes_them() {
    assert_slice("contribution_writes").await;
}

#[tokio::test]
async fn the_real_estate_is_deleted_like_python_deletes_it() {
    assert_slice("real_estate_writes").await;
}
