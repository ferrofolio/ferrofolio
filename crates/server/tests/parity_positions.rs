// SPDX-License-Identifier: AGPL-3.0-only

//! Parity of `GET /api/v1/positions` with the Python route, from the fixtures
//! `tests/parity/generate_db_route_fixtures.py` records against the fixture
//! databases, and of the next payment date of loans for the days recorded from
//! Python.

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
use core_app::use_cases::get_position::next_loan_payment_date;
use core_domain::Dezimal;
use core_domain::dates::Date;
use core_domain::global_position::{Loan, LoanType};
use serde_json::Value;
use server::app::AppState;

fn fixtures() -> Value {
    fixture("positions.json")
}

fn date(value: &str) -> Date {
    value.parse().unwrap()
}

/// The recording's day as the server's clock.
fn recorded_today(fixtures: &Value) -> impl Fn(&mut AppState) {
    let today = date(fixtures["context"]["today"].as_str().unwrap());
    move |state: &mut AppState| state.clock = Arc::new(FixedClock(today))
}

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
async fn the_positions_route_answers_like_the_python_backend() {
    let fixtures = fixtures();
    let (replayed, failures) =
        common::database::replay(&fixtures, true, recorded_today(&fixtures)).await;
    assert_replays(replayed, &failures);
}

#[tokio::test]
async fn without_api_sessions_too() {
    let fixtures = fixtures();
    let (replayed, failures) =
        common::database::replay(&fixtures, false, recorded_today(&fixtures)).await;
    assert_replays(replayed, &failures);
}

#[test]
fn next_payment_dates_are_computed_like_python_computes_them() {
    let fixtures = fixtures();
    let recorded = fixtures["functions"]["next_payment_date"]
        .as_array()
        .unwrap();
    assert!(recorded.len() > 100, "the fixtures look truncated");
    let zero = Dezimal::from_python_str("0").unwrap();
    let mut failures = Vec::new();
    for entry in recorded {
        let loan = Loan {
            id: None,
            r#type: LoanType::Standard,
            currency: "EUR".to_owned(),
            current_installment: zero,
            interest_rate: zero,
            loan_amount: zero,
            creation: date(entry[0].as_str().unwrap()),
            maturity: date(entry[1].as_str().unwrap()),
            principal_outstanding: zero,
            principal_paid: None,
            interest_type: Default::default(),
            installment_frequency: Default::default(),
            installment_interests: None,
            fixed_interest_rate: None,
            next_payment_date: None,
            euribor_rate: None,
            fixed_years: None,
            name: None,
            unpaid: None,
            hash: String::new(),
            manual_data: None,
            source: Default::default(),
        };
        let today = date(entry[2].as_str().unwrap());
        let rust =
            next_loan_payment_date(&loan, today).map(|next| next.map(|next| next.to_string()));
        let python = &entry[3];
        let same = match (&rust, python.get("ok")) {
            (Ok(next), Some(expected)) => next.as_deref() == expected.as_str(),
            (Err(_), None) => true,
            _ => false,
        };
        if !same {
            failures.push(format!("{entry}: Rust {rust:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
