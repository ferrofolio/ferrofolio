// SPDX-License-Identifier: AGPL-3.0-only

//! `Dezimal` against Python's `decimal` in the default context.
//!
//! The fixtures are recorded by `tests/parity/generate_decimal_fixtures.py`: seeded
//! random and hand-picked additions, subtractions, multiplications, divisions,
//! integer powers, roundings to cents and comparisons. Every result must be
//! written as Python's `str()` writes it, with the same digits, trailing zeros and
//! exponent, and every trapped signal must be the same.

// Test helpers outside #[test] functions may panic on broken fixtures.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use core_domain::dezimal::{ArithmeticError, Dezimal};
use serde_json::Value;

const FIXTURES: &str = include_str!("fixtures/decimal_parity.json");

fn parse(text: &str) -> Dezimal {
    Dezimal::from_python_str(text).unwrap_or_else(|_| panic!("cannot parse {text}"))
}

/// The outcome as Python's `str()` names it: a value, or the signal's name.
fn outcome(case: &Value) -> Result<String, ArithmeticError> {
    let a = parse(case["a"].as_str().unwrap());
    let b = || case["b"].as_str().unwrap();
    let result = match case["op"].as_str().unwrap() {
        "add" => (a + parse(b())).value(),
        "sub" => (a - parse(b())).value(),
        "neg" => (-a).value(),
        "mul" => (a * parse(b())).value(),
        "div" => (a / parse(b())).value(),
        "pow" => a.powi(b().parse().unwrap()).value(),
        "cents" => a.round_cents(),
        "cmp" => {
            return Ok(match a.cmp(&parse(b())) {
                std::cmp::Ordering::Less => "-1",
                std::cmp::Ordering::Equal => "0",
                std::cmp::Ordering::Greater => "1",
            }
            .to_owned());
        }
        other => panic!("unknown operation {other}"),
    };
    result.map(Dezimal::to_scientific_string)
}

fn matches(case: &Value, actual: &Result<String, ArithmeticError>) -> bool {
    let expected = case["result"].as_str().unwrap();
    match (expected, actual) {
        ("DivisionByZero", Err(ArithmeticError::DivisionByZero))
        | ("InvalidOperation", Err(ArithmeticError::InvalidOperation))
        | ("Overflow", Err(ArithmeticError::Overflow)) => true,
        // Python returns Infinity for 0 ** -n without trapping; there is no
        // infinite amount here (docs/rust-backend.md, known deviations).
        ("Infinity", Err(ArithmeticError::DivisionByZero)) => true,
        // The text `str()` gives, with the exponent Python keeps: `1.50`, not
        // `1.5`; `0E+2`, `2E+1`.
        (_, Ok(value)) => value == expected,
        _ => false,
    }
}

#[test]
fn dezimal_computes_like_python_decimal() {
    let cases: Vec<Value> = serde_json::from_str(FIXTURES).unwrap();
    assert!(cases.len() > 5000, "the fixtures look truncated");
    let failures: Vec<String> = cases
        .iter()
        .filter_map(|case| {
            let actual = outcome(case);
            (!matches(case, &actual)).then(|| format!("{case}\n  got {actual:?}"))
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{} of {} operations differ from Python:\n{}",
        failures.len(),
        cases.len(),
        failures
            .iter()
            .take(200)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}
