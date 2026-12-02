// SPDX-License-Identifier: AGPL-3.0-only

//! Parity of `POST /api/v1/forecast` with the Python route (slice P7). The cases
//! are recorded like writes, so that each also shows that the forecast changes
//! nothing in the database (`common::writes`); the clock is the recorded day.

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

#[tokio::test]
async fn the_forecast_is_computed_like_python_computes_it() {
    let fixtures = fixture("forecast.json");
    let today: Date = fixtures["context"]["today"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    for sessions in [true, false] {
        let (replayed, failures) =
            common::writes::replay(&fixtures, sessions, |state: &mut AppState| {
                state.clock = Arc::new(FixedClock(today));
            })
            .await;
        assert!(replayed >= 20, "the fixtures look truncated ({sessions})");
        assert!(
            failures.is_empty(),
            "forecast ({sessions}): {} cases differ from Python:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }
}
