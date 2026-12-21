//! Interest on cash accounts (Tagesgeld, Festgeld, Girokonto): how often it
//! is credited, how much a balance history earns in a period, and the
//! effective yield.
//!
//! Interest accrues daily on the end-of-day balance, actual/365, and is
//! credited at the end of each calendar period (month, quarter, half-year
//! or year). A balance history is a step function: a snapshot holds until
//! the next one, and before the first snapshot the balance is zero.

use std::collections::BTreeMap;

use chrono::{Datelike, Months, NaiveDate};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// How often interest is credited.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum InterestInterval {
    Monthly,
    Quarterly,
    HalfYearly,
    Yearly,
}

impl InterestInterval {
    /// Length of a period in months.
    pub fn months(self) -> u32 {
        match self {
            Self::Monthly => 1,
            Self::Quarterly => 3,
            Self::HalfYearly => 6,
            Self::Yearly => 12,
        }
    }

    /// Credits per year.
    pub fn per_year(self) -> u32 {
        12 / self.months()
    }

    /// First day of the calendar period that contains `day`.
    pub fn period_start(self, day: NaiveDate) -> NaiveDate {
        let m = self.months();
        let month0 = (day.month0() / m) * m;
        NaiveDate::from_ymd_opt(day.year(), month0 + 1, 1).expect("valid first of month")
    }

    /// Last day of the calendar period that contains `day`: the day the
    /// interest for it is credited.
    pub fn period_end(self, day: NaiveDate) -> NaiveDate {
        let start = self.period_start(day);
        start
            .checked_add_months(Months::new(self.months()))
            .and_then(|next| next.pred_opt())
            .unwrap_or(NaiveDate::MAX)
    }
}

/// End-of-day balance on `day`: the last snapshot on or before it, else 0.
pub fn balance_on(balances: &BTreeMap<NaiveDate, Decimal>, day: NaiveDate) -> Decimal {
    balances
        .range(..=day)
        .next_back()
        .map_or(Decimal::ZERO, |(_, b)| *b)
}

/// Sum of the end-of-day balances from `from` to `to`, both included
/// (balance-days). Negative balances count as zero: an overdraft earns no
/// credit interest. `None` when the sum is too large for a decimal.
pub fn balance_days(
    balances: &BTreeMap<NaiveDate, Decimal>,
    from: NaiveDate,
    to: NaiveDate,
) -> Option<Decimal> {
    if to < from {
        return Some(Decimal::ZERO);
    }
    let mut total = Decimal::ZERO;
    let mut day = from;
    let mut current = balance_on(balances, from).max(Decimal::ZERO);
    // Walk the snapshots inside the range instead of every day.
    let next_day = |d: NaiveDate| d.succ_opt().unwrap_or(NaiveDate::MAX);
    let changes = if from < to {
        balances.range(next_day(from)..=to)
    } else {
        balances.range(from..from)
    };
    for (&change, &value) in changes {
        let days = (change - day).num_days();
        total = total.checked_add(current.checked_mul(Decimal::from(days))?)?;
        day = change;
        current = value.max(Decimal::ZERO);
    }
    total.checked_add(current.checked_mul(Decimal::from((to - day).num_days() + 1))?)
}

/// Interest earned from `from` to `to` (both included) at `rate` percent
/// a year, actual/365, rounded to cents. `None` when the amounts are too
/// large to compute.
pub fn interest(
    balances: &BTreeMap<NaiveDate, Decimal>,
    rate: Decimal,
    from: NaiveDate,
    to: NaiveDate,
) -> Option<Decimal> {
    let earned = balance_days(balances, from, to)?
        .checked_mul(rate)?
        .checked_div(Decimal::from(36_500))?;
    Some(earned.round_dp_with_strategy(2, rust_decimal::RoundingStrategy::MidpointAwayFromZero))
}

/// Effective yield in percent a year: `earned` over the average balance from
/// `from` to `to`, scaled to a year. `None` when the window is shorter than
/// four weeks or the average balance is not positive.
pub fn effective_rate(
    balances: &BTreeMap<NaiveDate, Decimal>,
    earned: Decimal,
    from: NaiveDate,
    to: NaiveDate,
) -> Option<Decimal> {
    let days = (to - from).num_days() + 1;
    if days < 28 {
        return None;
    }
    let balance_days = balance_days(balances, from, to)?;
    if balance_days <= Decimal::ZERO {
        return None;
    }
    // earned / (balance_days / days) * (365 / days) * 100
    let rate = earned
        .checked_mul(Decimal::from(36_500))?
        .checked_div(balance_days)?;
    Some(rate.round_dp(2))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::dec;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn calendar_periods() {
        let day = d(2026, 5, 17);
        assert_eq!(InterestInterval::Monthly.period_start(day), d(2026, 5, 1));
        assert_eq!(InterestInterval::Monthly.period_end(day), d(2026, 5, 31));
        assert_eq!(InterestInterval::Quarterly.period_start(day), d(2026, 4, 1));
        assert_eq!(InterestInterval::Quarterly.period_end(day), d(2026, 6, 30));
        assert_eq!(InterestInterval::HalfYearly.period_end(day), d(2026, 6, 30));
        assert_eq!(
            InterestInterval::HalfYearly.period_end(d(2026, 7, 1)),
            d(2026, 12, 31)
        );
        assert_eq!(InterestInterval::Yearly.period_start(day), d(2026, 1, 1));
        assert_eq!(InterestInterval::Yearly.period_end(day), d(2026, 12, 31));
        assert_eq!(
            InterestInterval::Monthly.period_end(d(2028, 2, 3)),
            d(2028, 2, 29)
        );
        assert_eq!(InterestInterval::Quarterly.per_year(), 4);
    }

    #[test]
    fn balance_days_follow_the_snapshots() {
        let mut b = BTreeMap::new();
        b.insert(d(2026, 1, 10), dec!(1000));
        b.insert(d(2026, 1, 20), dec!(2000));
        // 1–9: nothing, 10–19: 10 × 1000, 20–31: 12 × 2000.
        assert_eq!(balance_days(&b, d(2026, 1, 1), d(2026, 1, 31)), Some(dec!(34000)));
        // Starting between snapshots uses the one before.
        assert_eq!(balance_days(&b, d(2026, 1, 15), d(2026, 1, 15)), Some(dec!(1000)));
        assert_eq!(balance_days(&b, d(2026, 1, 20), d(2026, 1, 21)), Some(dec!(4000)));
        assert_eq!(
            balance_days(&b, d(2026, 2, 1), d(2026, 1, 1)),
            Some(Decimal::ZERO)
        );
        // An overdraft counts as zero.
        b.insert(d(2026, 2, 1), dec!(-500));
        assert_eq!(
            balance_days(&b, d(2026, 2, 1), d(2026, 2, 10)),
            Some(Decimal::ZERO)
        );
    }

    #[test]
    fn interest_of_a_year() {
        let mut b = BTreeMap::new();
        b.insert(d(2025, 12, 31), dec!(10000));
        // 365 days at 3 % on 10,000.
        assert_eq!(
            interest(&b, dec!(3), d(2026, 1, 1), d(2026, 12, 31)),
            Some(dec!(300))
        );
        // One month: 31 / 365 × 300.
        assert_eq!(
            interest(&b, dec!(3), d(2026, 1, 1), d(2026, 1, 31)),
            Some(dec!(25.48))
        );
    }

    #[test]
    fn huge_balances_do_not_panic() {
        let mut b = BTreeMap::new();
        b.insert(d(2026, 1, 1), Decimal::MAX);
        assert_eq!(balance_days(&b, d(2026, 1, 1), d(2026, 1, 31)), None);
        assert_eq!(interest(&b, dec!(3), d(2026, 1, 1), d(2026, 1, 31)), None);
        let mut tiny = BTreeMap::new();
        tiny.insert(d(2026, 1, 1), Decimal::new(1, 28));
        // The multiplication fits, the division by the tiny balance does not.
        assert_eq!(
            effective_rate(&tiny, Decimal::ONE, d(2026, 1, 1), d(2026, 3, 1)),
            None
        );
    }

    #[test]
    fn effective_rate_over_a_window() {
        let mut b = BTreeMap::new();
        b.insert(d(2026, 1, 1), dec!(10000));
        assert_eq!(
            effective_rate(&b, dec!(300), d(2026, 1, 1), d(2026, 12, 31)),
            Some(dec!(3))
        );
        // Half a year of 150 is also 3 % a year (182 days).
        assert_eq!(
            effective_rate(&b, dec!(149.59), d(2026, 1, 1), d(2026, 7, 1)),
            Some(dec!(3))
        );
        assert_eq!(effective_rate(&b, dec!(1), d(2026, 1, 1), d(2026, 1, 10)), None);
        assert_eq!(
            effective_rate(&BTreeMap::new(), dec!(1), d(2026, 1, 1), d(2026, 3, 1)),
            None
        );
    }
}
