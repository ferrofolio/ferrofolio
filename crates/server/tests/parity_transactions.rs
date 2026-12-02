// SPDX-License-Identifier: AGPL-3.0-only

//! Parity of `GET /api/v1/transactions` with the Python route, from the fixtures
//! `tests/parity/generate_db_route_fixtures.py` records against the fixture
//! databases, of the dates of the query as pydantic reads them, and of the search
//! patterns.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::database::fixture;
use serde_json::Value;
use server::pycompat::pydantic_datetime;

fn fixtures() -> Value {
    fixture("transactions.json")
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
async fn the_transactions_route_answers_like_the_python_backend() {
    let (replayed, failures) = common::database::replay(&fixtures(), true, |_| {}).await;
    assert_replays(replayed, &failures);
}

#[tokio::test]
async fn without_api_sessions_too() {
    let (replayed, failures) = common::database::replay(&fixtures(), false, |_| {}).await;
    assert_replays(replayed, &failures);
}

/// Rust reads a date only where it reads it as pydantic does; every other form is
/// passed on to Python.
#[test]
fn dates_are_read_like_pydantic_reads_them() {
    let fixtures = fixtures();
    let recorded = fixtures["functions"]["dates"].as_array().unwrap();
    let mut read = 0;
    let mut failures = Vec::new();
    for entry in recorded {
        let text = entry[0].as_str().unwrap();
        let rust = pydantic_datetime(text);
        if let Some(rust) = &rust {
            read += 1;
            if entry[1].as_str() != Some(rust.as_str()) {
                failures.push(format!("{text:?}: Rust {rust}, Python {}", entry[1]));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(read >= 20, "Rust reads only {read} of the recorded dates");
}

#[test]
fn search_patterns_are_built_like_python_builds_them() {
    let fixtures = fixtures();
    for entry in fixtures["functions"]["patterns"].as_array().unwrap() {
        let text = entry[0].as_str().unwrap();
        assert_eq!(
            infra_db::glob::glob_pattern(text),
            entry[1].as_str().unwrap(),
            "{text:?}"
        );
        assert_eq!(
            infra_db::glob::like_pattern(text),
            entry[2].as_str().unwrap(),
            "{text:?}"
        );
    }
}
