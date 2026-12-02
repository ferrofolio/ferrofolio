// SPDX-License-Identifier: AGPL-3.0-only

//! The internal rate of return of the gains timeline, `_xirr` and
//! `_annualized_xirr` of `ferrofolio/application/use_cases/get_gains_timeline.py`.
//!
//! Python searches the rate on floats: the cash flows become floats, the present
//! value is a sum of `amount / (1 + rate) ** years`, and the rate is rounded to ten
//! places. Reproducing the same rate needs the same float operations, so this
//! module is the one place where the workspace allows float arithmetic. Only the
//! rate leaves it; no amount is computed or stored here.
#![expect(
    clippy::float_arithmetic,
    reason = "Python computes the rate of return on floats; the port must round identically"
)]

use core_domain::Dezimal;
use core_domain::dates::{Date, days_between};

/// An exception Python raises in the float arithmetic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloatError {
    /// `OverflowError` of `float ** float`.
    Overflow,
    /// `ZeroDivisionError`, where a power underflows to zero.
    DivisionByZero,
}

impl FloatError {
    /// What Python raises, for the reason a request is passed on.
    pub fn reason(self) -> &'static str {
        match self {
            FloatError::Overflow => "a float power that overflows",
            FloatError::DivisionByZero => "a float division by zero",
        }
    }
}

/// Python's `round(value, 10)` of a float, correctly rounded.
fn round10(value: f64) -> f64 {
    format!("{value:.10}").parse().unwrap_or(value)
}

/// `float ** float`: Python raises `OverflowError` where the result is too large
/// and returns zero where it underflows.
fn float_pow(base: f64, exponent: f64) -> Result<f64, FloatError> {
    let result = base.powf(exponent);
    if result.is_infinite() && base.is_finite() && exponent.is_finite() {
        return Err(FloatError::Overflow);
    }
    Ok(result)
}

/// `_xirr`: the rate at which the opening value, the net flows of each day after
/// the start and the closing value have a present value of zero, by bisection.
pub fn xirr(
    start: (Date, Dezimal),
    daily_net_flows: &[(Date, Dezimal)],
    end: (Date, Dezimal),
) -> Result<Option<f64>, FloatError> {
    let mut cash_flows: Vec<(Date, f64)> = Vec::new();
    let start_value = start.1.to_f64_for_api();
    if start_value > 0.0 {
        cash_flows.push((start.0, -start_value));
    }
    for (day, flow) in daily_net_flows {
        let amount = flow.to_f64_for_api();
        if amount != 0.0 && *day > start.0 {
            cash_flows.push((*day, -amount));
        }
    }
    let end_value = end.1.to_f64_for_api();
    if end_value > 0.0 {
        cash_flows.push((end.0, end_value));
    }
    if cash_flows.len() < 2 {
        return Ok(None);
    }
    let has_positive = cash_flows.iter().any(|(_, amount)| *amount > 0.0);
    let has_negative = cash_flows.iter().any(|(_, amount)| *amount < 0.0);
    if !has_positive || !has_negative {
        return Ok(None);
    }
    let origin = cash_flows.first().map_or(start.0, |(day, _)| *day);
    let npv = |rate: f64| -> Result<Option<f64>, FloatError> {
        if rate <= -0.999999999 {
            return Ok(None);
        }
        let base = 1.0 + rate;
        let mut total = 0.0;
        for (day, amount) in &cash_flows {
            let years = days_between(*day, origin) as f64 / 365.25;
            let discount = float_pow(base, years)?;
            if discount == 0.0 {
                return Err(FloatError::DivisionByZero);
            }
            total += amount / discount;
        }
        Ok(total.is_finite().then_some(total))
    };
    let mut low = -0.999999;
    let mut high = 10.0;
    let Some(mut npv_low) = npv(low)? else {
        return Ok(None);
    };
    let mut npv_high = npv(high)?;
    let mut expanded = 0;
    while let Some(value) = npv_high {
        if !(npv_low * value > 0.0 && expanded < 16) {
            break;
        }
        high *= 2.0;
        npv_high = npv(high)?;
        expanded += 1;
    }
    match npv_high {
        Some(value) if npv_low * value <= 0.0 => {}
        _ => return Ok(None),
    }
    for _ in 0..128 {
        let mid = (low + high) / 2.0;
        let Some(npv_mid) = npv(mid)? else {
            return Ok(None);
        };
        if npv_mid.abs() < 1e-7 || (high - low).abs() < 1e-10 {
            return Ok(Some(round10(mid)));
        }
        if npv_low * npv_mid > 0.0 {
            low = mid;
            npv_low = npv_mid;
        } else {
            high = mid;
        }
    }
    Ok(None)
}

/// `_annualized_xirr`: the rate over `days`, compounded to a year; none for less
/// than 30 days or a factor beyond the floats.
pub fn annualized_xirr(xirr: Option<f64>, days: i64) -> Result<Option<f64>, FloatError> {
    let Some(xirr) = xirr else {
        return Ok(None);
    };
    if days < 30 {
        return Ok(None);
    }
    let years = days as f64 / 365.25;
    let factor = float_pow(1.0 + xirr, years)?;
    if !factor.is_finite() {
        return Ok(None);
    }
    Ok(Some(round10(factor - 1.0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(text: &str) -> Dezimal {
        Dezimal::from_python_str(text).unwrap()
    }

    #[test]
    fn finds_the_rate_of_a_doubling_over_a_year() {
        let start = (Date::constant(2025, 1, 1), d("100"));
        let end = (Date::constant(2026, 1, 1), d("200"));
        let rate = xirr(start, &[], end).unwrap().unwrap();
        assert!((rate - 1.0).abs() < 1e-3, "{rate}");
        assert_eq!(xirr(start, &[], (end.0, d("0"))), Ok(None));
    }
}
