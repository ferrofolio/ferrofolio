use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::AccountKind;

/// The purpose of a reserve group (Rücklage).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ReserveKind {
    /// Instant-access reserve (Tagesgeldrücklage).
    InstantAccess,
    /// Fixed-term reserve (Festgeldrücklage).
    FixedTerm,
    /// Money for running costs on the current account.
    Cashflow,
    /// Emergency fund (Notgroschen).
    Emergency,
    /// Any other purpose the user names.
    Custom,
}

impl ReserveKind {
    /// The reserve an account of this kind falls into when the user has not
    /// assigned it explicitly.
    pub fn default_for(kind: AccountKind) -> Option<ReserveKind> {
        match kind {
            AccountKind::Checking | AccountKind::Cash => Some(Self::Cashflow),
            AccountKind::Savings => Some(Self::InstantAccess),
            AccountKind::FixedTerm => Some(Self::FixedTerm),
            AccountKind::Brokerage | AccountKind::CreditCard | AccountKind::Other => None,
        }
    }
}

/// How much of an account's balance is allocated to one reserve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum Allocation {
    /// A fixed amount in the account's currency.
    #[cfg_attr(feature = "openapi", schema(value_type = String))]
    Fixed(#[serde(with = "rust_decimal::serde::str")] Decimal),
    /// A share of the balance, 0 to 100.
    #[cfg_attr(feature = "openapi", schema(value_type = String))]
    Percent(#[serde(with = "rust_decimal::serde::str")] Decimal),
    /// Whatever is left after the fixed and percentage allocations.
    Remainder,
}

/// Splits `balance` across allocations. Fixed amounts first, then
/// percentages of the original balance, then the remainder (shared equally
/// if several allocations take it; the last one gets any rounding residual,
/// so the parts never sum to more than the balance). Results are never
/// negative; if the balance is too small, later allocations get less.
pub fn split_balance(balance: Decimal, allocations: &[Allocation]) -> Vec<Decimal> {
    let mut left = balance.max(Decimal::ZERO);
    let mut out = vec![Decimal::ZERO; allocations.len()];

    for (slot, alloc) in out.iter_mut().zip(allocations) {
        if let Allocation::Fixed(amount) = alloc {
            let take = (*amount).max(Decimal::ZERO).min(left);
            *slot = take;
            left -= take;
        }
    }
    for (slot, alloc) in out.iter_mut().zip(allocations) {
        if let Allocation::Percent(pct) = alloc {
            let base = balance.max(Decimal::ZERO);
            let pct = (*pct).clamp(Decimal::ZERO, Decimal::ONE_HUNDRED);
            // Multiply first for precision; divide first if that would overflow.
            let want = base
                .checked_mul(pct)
                .map(|v| v / Decimal::ONE_HUNDRED)
                .unwrap_or_else(|| base / Decimal::ONE_HUNDRED * pct);
            let take = want.min(left);
            *slot = take;
            left -= take;
        }
    }
    let remainder_slots = allocations
        .iter()
        .filter(|a| matches!(a, Allocation::Remainder))
        .count();
    if remainder_slots > 0 {
        let (share, last) = split_evenly(left, remainder_slots);
        let mut seen = 0;
        for (slot, alloc) in out.iter_mut().zip(allocations) {
            if matches!(alloc, Allocation::Remainder) {
                seen += 1;
                *slot = if seen == remainder_slots { last } else { share };
            }
        }
    }
    out
}

/// Splits a non-negative amount into `n` equal shares plus a last share that
/// takes the residual, using exact integer arithmetic on the mantissa: up to
/// four extra decimal places where they fit, never rounding up.
fn split_evenly(amount: Decimal, n: usize) -> (Decimal, Decimal) {
    const MAX_MANTISSA: i128 = (1 << 96) - 1;
    let n = n as i128;
    let (mut mantissa, mut scale) = (amount.mantissa(), amount.scale());
    for _ in 0..4 {
        match mantissa.checked_mul(10) {
            Some(m) if m <= MAX_MANTISSA && scale < 28 => {
                mantissa = m;
                scale += 1;
            }
            _ => break,
        }
    }
    let share = mantissa / n;
    let last = mantissa - share * (n - 1);
    (
        Decimal::from_i128_with_scale(share, scale),
        Decimal::from_i128_with_scale(last, scale),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::dec;

    #[test]
    fn splits_fixed_percent_and_remainder() {
        // 10,000 on Tagesgeld: 6,000 emergency fund, 10 % holiday, rest free.
        let parts = split_balance(
            dec!(10000),
            &[
                Allocation::Fixed(dec!(6000)),
                Allocation::Percent(dec!(10)),
                Allocation::Remainder,
            ],
        );
        assert_eq!(parts, vec![dec!(6000), dec!(1000), dec!(3000)]);
    }

    #[test]
    fn never_allocates_more_than_the_balance() {
        let parts = split_balance(
            dec!(500),
            &[Allocation::Fixed(dec!(400)), Allocation::Fixed(dec!(400))],
        );
        assert_eq!(parts, vec![dec!(400), dec!(100)]);
    }

    #[test]
    fn remainder_shares_sum_exactly_to_the_balance() {
        let parts = split_balance(
            dec!(2),
            &[
                Allocation::Remainder,
                Allocation::Remainder,
                Allocation::Remainder,
            ],
        );
        assert_eq!(parts.iter().copied().sum::<Decimal>(), dec!(2));
        assert!(parts.iter().all(|p| *p > dec!(0.66)));
    }

    #[test]
    fn remainder_is_never_negative_at_the_precision_limit() {
        let tiny = Decimal::new(3, 28);
        let parts = split_balance(tiny, &[Allocation::Remainder; 5]);
        assert!(parts.iter().all(|p| *p >= Decimal::ZERO), "{parts:?}");
        assert_eq!(parts.iter().copied().sum::<Decimal>(), tiny);
    }

    #[test]
    fn remainder_of_the_maximum_balance_is_split_exactly() {
        let parts = split_balance(Decimal::MAX, &[Allocation::Remainder; 2]);
        assert_eq!(parts.iter().copied().sum::<Decimal>(), Decimal::MAX);
        assert!(parts.iter().all(|p| *p >= Decimal::ZERO));
        let euros = split_balance(dec!(10), &[Allocation::Remainder; 3]);
        assert_eq!(euros, vec![dec!(3.3333), dec!(3.3333), dec!(3.3334)]);
    }

    #[test]
    fn full_percentage_of_a_huge_balance_does_not_overflow() {
        let parts = split_balance(Decimal::MAX, &[Allocation::Percent(dec!(100))]);
        assert_eq!(parts, vec![Decimal::MAX]);
    }

    #[test]
    fn default_reserves_follow_account_kind() {
        assert_eq!(
            ReserveKind::default_for(AccountKind::Savings),
            Some(ReserveKind::InstantAccess)
        );
        assert_eq!(ReserveKind::default_for(AccountKind::Brokerage), None);
    }
}
