//! Performance of an investment over a period: the true time-weighted rate
//! of return (TTWROR), which ignores when and how much money was paid in,
//! and the internal rate of return (XIRR), which is the investor's own
//! yield including the timing of their payments.
//!
//! Inputs are a daily value series and the external flows: money paid in
//! (buys incl. fees) positive, money taken out (sales and dividends after
//! fees and taxes) negative.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use rust_decimal::prelude::{FromPrimitive, ToPrimitive};

/// Result for one period. Rates are fractions (0.05 = 5 %).
#[derive(Debug, Clone, PartialEq)]
pub struct Performance {
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub start_value: Decimal,
    pub end_value: Decimal,
    /// Paid in minus taken out within the period.
    pub net_inflow: Decimal,
    /// end − start − net inflow.
    pub gain: Decimal,
    pub ttwror: Option<f64>,
    pub xirr: Option<f64>,
}

impl Performance {
    /// TTWROR per year; only for periods of a year or more, since scaling up
    /// a few weeks says little.
    pub fn ttwror_annualized(&self) -> Option<f64> {
        let days = (self.to - self.from).num_days();
        if days < 365 {
            return None;
        }
        let t = self.ttwror?;
        (t > -1.0).then(|| (1.0 + t).powf(365.0 / days as f64) - 1.0)
    }
}

/// Performance from `from` (or the first value) to the last value.
///
/// `values` are end-of-day values, oldest first. A flow on a day without a
/// value counts on the next day that has one. Returns `None` without values
/// in the period, or if a sum is too large to represent.
pub fn performance(
    values: &[(NaiveDate, Decimal)],
    flows: &[(NaiveDate, Decimal)],
    from: Option<NaiveDate>,
) -> Option<Performance> {
    // Days before anything was held (quotes reach back further than the
    // first purchase) are not part of the investment.
    let first_flow = flows.iter().map(|(d, _)| *d).min();
    let skip = values
        .iter()
        .take_while(|(d, v)| v.is_zero() && first_flow.is_none_or(|f| *d < f))
        .count();
    let values = &values[skip..];
    let last = *values.last()?;
    let first = values.first()?.0;
    // The value at the start: the last one on or before `from`. Without
    // one (bought within the period, or no data back then) the period
    // starts with the first value.
    let at_from = from.and_then(|f| values.iter().rev().find(|(d, _)| *d <= f).map(|(_, v)| (f, *v)));
    // `opening`: flows up to the first value count as paid in on that day.
    let (start_day, start_value, opening) = match at_from {
        Some((day, value)) => (day, value, false),
        None if flows.iter().any(|(d, _)| *d <= first) => (first, Decimal::ZERO, true),
        // A position entered without its purchases: its first value is
        // where the period starts.
        None => (first, values[0].1, false),
    };
    if start_day > last.0 {
        return None;
    }
    let counts = |d: NaiveDate| if opening { true } else { d > start_day };
    let inside: Vec<&(NaiveDate, Decimal)> = values
        .iter()
        .filter(|(d, _)| if opening { *d >= start_day } else { *d > start_day })
        .collect();

    let mut by_day: BTreeMap<NaiveDate, Decimal> = BTreeMap::new();
    for (d, f) in flows {
        if counts(*d) && *d <= last.0 {
            // Onto the first valuation on or after the flow.
            let day = inside.iter().map(|(v, _)| *v).find(|v| v >= d).unwrap_or(last.0);
            let sum = by_day.entry(day).or_default();
            *sum = sum.checked_add(*f)?;
        }
    }
    let net_inflow = by_day
        .values()
        .try_fold(Decimal::ZERO, |sum, f| sum.checked_add(*f))?;
    let gain = last.1.checked_sub(start_value)?.checked_sub(net_inflow)?;

    // TTWROR: chain the daily returns. A buy counts at the start of its
    // day, a sale at its end.
    let mut product = 1.0f64;
    let mut previous = start_value;
    let mut any = false;
    for (d, v) in &inside {
        let f = by_day.get(d).copied().unwrap_or_default();
        let denominator = previous.checked_add(f.max(Decimal::ZERO))?;
        let numerator = v.checked_sub(f.min(Decimal::ZERO))?;
        if denominator > Decimal::ZERO
            && let Some(r) = numerator.checked_div(denominator)?.to_f64()
        {
            product *= r;
            any = true;
        }
        previous = *v;
    }
    let ttwror = any.then_some(product - 1.0);

    // XIRR from the investor's side: the start value as a payment in, the
    // end value as a payout.
    let mut cash: Vec<(NaiveDate, f64)> = Vec::new();
    if !start_value.is_zero() {
        cash.push((start_day, -start_value.to_f64()?));
    }
    for (d, f) in &by_day {
        cash.push((*d, -f.to_f64()?));
    }
    cash.push((last.0, last.1.to_f64()?));
    let xirr = if (last.0 - start_day).num_days() >= 1 {
        xirr(&cash)
    } else {
        None
    };

    Some(Performance {
        from: start_day,
        to: last.0,
        start_value,
        end_value: last.1,
        net_inflow,
        gain,
        ttwror,
        xirr,
    })
}

/// The yearly rate at which the payments' present values add up to zero
/// (payments in negative, payouts positive). `None` if there is none, e.g.
/// when all payments have the same sign.
pub fn xirr(cash: &[(NaiveDate, f64)]) -> Option<f64> {
    let first = cash.iter().map(|c| c.0).min()?;
    if !(cash.iter().any(|c| c.1 > 0.0) && cash.iter().any(|c| c.1 < 0.0)) {
        return None;
    }
    let t: Vec<(f64, f64)> = cash
        .iter()
        .map(|(d, a)| ((*d - first).num_days() as f64 / 365.0, *a))
        .collect();
    let npv = |r: f64| t.iter().map(|(y, a)| a / (1.0 + r).powf(*y)).sum::<f64>();
    let d_npv = |r: f64| {
        t.iter()
            .map(|(y, a)| -y * a / (1.0 + r).powf(y + 1.0))
            .sum::<f64>()
    };
    // Newton first; it converges fast from a sensible start.
    let mut r = 0.1;
    for _ in 0..50 {
        let f = npv(r);
        let df = d_npv(r);
        if !f.is_finite() || !df.is_finite() || df == 0.0 {
            break;
        }
        let next = r - f / df;
        if !next.is_finite() || next <= -0.999_999 {
            break;
        }
        if (next - r).abs() < 1e-10 {
            return Some(next);
        }
        r = next;
    }
    // Else bisection over a wide range.
    let (mut lo, mut hi) = (-0.999_999, 1.0);
    while npv(hi).signum() == npv(lo).signum() {
        hi *= 2.0;
        if hi > 1e6 {
            return None;
        }
    }
    for _ in 0..200 {
        let mid = (lo + hi) / 2.0;
        if npv(mid).signum() == npv(lo).signum() {
            lo = mid;
        } else {
            hi = mid;
        }
        if hi - lo < 1e-12 {
            break;
        }
    }
    Some((lo + hi) / 2.0)
}

/// A fraction as percent with two decimals: 0.0532 → 5.32.
pub fn percent(rate: f64) -> Option<Decimal> {
    Decimal::from_f64(rate * 100.0).map(|d| d.round_dp(2).normalize())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::dec;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn xirr_of_a_simple_investment() {
        // 1000 in, 1100 out a year later: 10 %.
        let r = xirr(&[(d(2025, 1, 1), -1000.0), (d(2026, 1, 1), 1100.0)]).unwrap();
        assert!(close(r, 0.1), "{r}");
        // Losing half in a year.
        let r = xirr(&[(d(2025, 1, 1), -1000.0), (d(2026, 1, 1), 500.0)]).unwrap();
        assert!(close(r, -0.5), "{r}");
        assert_eq!(xirr(&[(d(2025, 1, 1), -1000.0)]), None);
    }

    #[test]
    fn ttwror_ignores_the_size_of_payments() {
        // 1000 in, +10 % to 1100, then 10,000 more paid in, flat.
        let values = [
            (d(2025, 1, 1), dec!(1000)),
            (d(2025, 6, 30), dec!(1100)),
            (d(2025, 7, 1), dec!(11100)),
            (d(2026, 1, 1), dec!(11100)),
        ];
        let flows = [(d(2025, 1, 1), dec!(1000)), (d(2025, 7, 1), dec!(10000))];
        let p = performance(&values, &flows, None).unwrap();
        assert!(close(p.ttwror.unwrap(), 0.1), "{:?}", p.ttwror);
        assert_eq!(p.net_inflow, dec!(11000));
        assert_eq!(p.gain, dec!(100));
        // XIRR: the 10,000 earned nothing for half a year: well under 10 %.
        let x = p.xirr.unwrap();
        assert!(x > 0.0 && x < 0.1, "{x}");
        assert!(close(p.ttwror_annualized().unwrap(), 0.1));
    }

    #[test]
    fn dividends_and_sales_count_as_return() {
        // 1000 in; a dividend of 50 paid out; value stays 1000; then sold.
        let values = [
            (d(2025, 1, 1), dec!(1000)),
            (d(2025, 6, 1), dec!(1000)),
            (d(2026, 1, 1), dec!(0)),
        ];
        let flows = [
            (d(2025, 1, 1), dec!(1000)),
            (d(2025, 6, 1), dec!(-50)),
            (d(2026, 1, 1), dec!(-1000)),
        ];
        let p = performance(&values, &flows, None).unwrap();
        assert!(close(p.ttwror.unwrap(), 0.05), "{:?}", p.ttwror);
        assert_eq!(p.gain, dec!(50));
    }

    #[test]
    fn a_period_starts_from_the_value_then() {
        let values = [
            (d(2025, 1, 1), dec!(1000)),
            (d(2025, 12, 31), dec!(2000)),
            (d(2026, 6, 30), dec!(2200)),
        ];
        let flows = [(d(2025, 1, 1), dec!(1000))];
        let p = performance(&values, &flows, Some(d(2026, 1, 1))).unwrap();
        assert_eq!(p.start_value, dec!(2000));
        assert_eq!(p.net_inflow, Decimal::ZERO);
        assert!(close(p.ttwror.unwrap(), 0.1));
        assert!(p.ttwror_annualized().is_none());
        assert!(p.xirr.unwrap() > 0.2, "half a year of 10 % is more a year");
        assert_eq!(performance(&values, &flows, Some(d(2027, 1, 1))), None);
    }

    #[test]
    fn a_buy_within_the_period_is_paid_in_not_gained() {
        let values = [(d(2026, 3, 1), dec!(1000)), (d(2026, 6, 30), dec!(1100))];
        let flows = [(d(2026, 3, 1), dec!(1000))];
        let p = performance(&values, &flows, Some(d(2026, 1, 1))).unwrap();
        assert_eq!(p.from, d(2026, 3, 1));
        assert_eq!(p.start_value, Decimal::ZERO);
        assert_eq!(p.net_inflow, dec!(1000));
        assert_eq!(p.gain, dec!(100));
        assert!(close(p.ttwror.unwrap(), 0.1));
        assert!(p.xirr.unwrap() > 0.1);
    }

    #[test]
    fn quotes_before_the_first_buy_do_not_count() {
        let values = [
            (d(2026, 1, 1), Decimal::ZERO),
            (d(2026, 2, 1), Decimal::ZERO),
            (d(2026, 3, 1), dec!(1000)),
            (d(2026, 6, 30), dec!(1100)),
        ];
        let flows = [(d(2026, 3, 1), dec!(1000))];
        let p = performance(&values, &flows, None).unwrap();
        assert_eq!(p.from, d(2026, 3, 1));
        assert_eq!(p.gain, dec!(100));
        assert!(close(p.ttwror.unwrap(), 0.1));
    }

    #[test]
    fn selling_out_and_buying_again_keeps_the_chain() {
        let values = [
            (d(2025, 1, 1), dec!(1000)),
            (d(2025, 6, 1), Decimal::ZERO),
            (d(2025, 9, 1), dec!(500)),
            (d(2026, 1, 1), dec!(550)),
        ];
        let flows = [
            (d(2025, 1, 1), dec!(1000)),
            (d(2025, 6, 1), dec!(-1100)),
            (d(2025, 9, 1), dec!(500)),
        ];
        let p = performance(&values, &flows, None).unwrap();
        assert_eq!(p.gain, dec!(150));
        assert!(close(p.ttwror.unwrap(), 1.1 * 1.1 - 1.0));
    }

    #[test]
    fn without_payments_the_first_value_is_the_start() {
        let values = [(d(2025, 1, 1), dec!(1000)), (d(2026, 1, 1), dec!(1200))];
        let p = performance(&values, &[], None).unwrap();
        assert_eq!(p.start_value, dec!(1000));
        assert!(close(p.ttwror.unwrap(), 0.2));
        assert!(close(p.xirr.unwrap(), 0.2));
    }

    #[test]
    fn sums_too_large_to_represent_give_no_result() {
        let values = [(d(2025, 1, 2), dec!(1)), (d(2026, 1, 1), dec!(1))];
        let flows = [(d(2025, 1, 1), Decimal::MAX), (d(2025, 1, 1), dec!(1))];
        assert_eq!(performance(&values, &flows, None), None);
        let flows = [(d(2025, 1, 1), Decimal::MAX), (d(2025, 6, 1), dec!(1))];
        assert_eq!(performance(&values, &flows, None), None);
        let values = [(d(2025, 1, 1), Decimal::MIN), (d(2026, 1, 1), Decimal::MAX)];
        assert_eq!(performance(&values, &[], None), None);
    }

    #[test]
    fn percent_rounds() {
        assert_eq!(percent(0.053_21), Some(dec!(5.32)));
    }
}
