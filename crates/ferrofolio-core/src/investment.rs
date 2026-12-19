//! Securities and savings plans.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// What a position is. Drives the asset allocation on the dashboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum AssetClass {
    Etf,
    Stock,
    Fund,
    Bond,
    Crypto,
    Commodity,
    Other,
}

/// How often a savings plan runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum SavingsInterval {
    Weekly,
    Biweekly,
    Monthly,
    EveryTwoMonths,
    Quarterly,
    HalfYearly,
    Yearly,
}

impl SavingsInterval {
    /// Executions per year.
    pub fn per_year(self) -> Decimal {
        Decimal::from(match self {
            Self::Weekly => 52,
            Self::Biweekly => 26,
            Self::Monthly => 12,
            Self::EveryTwoMonths => 6,
            Self::Quarterly => 4,
            Self::HalfYearly => 2,
            Self::Yearly => 1,
        })
    }

    /// The amount per month that a plan with this interval saves on average;
    /// `None` if it does not fit a `Decimal`.
    pub fn monthly(self, amount: Decimal) -> Option<Decimal> {
        let twelve = Decimal::from(12);
        let monthly = match amount.checked_mul(self.per_year()) {
            Some(yearly) => yearly / twelve,
            // Divide first so the intermediate value stays in range.
            None => (amount / twelve).checked_mul(self.per_year())?,
        };
        Some(monthly.round_dp(2))
    }
}

/// Validates an ISIN: two letters, nine alphanumerics, Luhn check digit.
pub fn valid_isin(isin: &str) -> bool {
    let bytes = isin.as_bytes();
    if bytes.len() != 12
        || !bytes[..2].iter().all(u8::is_ascii_uppercase)
        || !bytes[2..11]
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        || !bytes[11].is_ascii_digit()
    {
        return false;
    }
    // Letters become two digits (A=10 … Z=35), then Luhn over all digits.
    let digits: Vec<u32> = isin
        .chars()
        .flat_map(|c| {
            let v = c.to_digit(36).unwrap_or(0);
            if v >= 10 { vec![v / 10, v % 10] } else { vec![v] }
        })
        .collect();
    let sum: u32 = digits
        .iter()
        .rev()
        .enumerate()
        .map(|(i, &d)| {
            if i % 2 == 1 {
                let x = d * 2;
                if x > 9 { x - 9 } else { x }
            } else {
                d
            }
        })
        .sum();
    sum.is_multiple_of(10)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::dec;

    #[test]
    fn checks_isins() {
        assert!(valid_isin("IE00B4L5Y983")); // iShares Core MSCI World
        assert!(valid_isin("US0378331005")); // Apple
        assert!(valid_isin("DE0007164600")); // SAP
        assert!(!valid_isin("IE00B4L5Y984"));
        assert!(!valid_isin("ie00b4l5y983"));
        assert!(!valid_isin("IE00B4L5Y98"));
    }

    #[test]
    fn monthly_rate_of_a_plan() {
        assert_eq!(SavingsInterval::Monthly.monthly(dec!(250)), Some(dec!(250)));
        assert_eq!(SavingsInterval::Quarterly.monthly(dec!(300)), Some(dec!(100)));
        assert_eq!(SavingsInterval::Weekly.monthly(dec!(25)), Some(dec!(108.33)));
        // Would overflow as amount * 12 first.
        let huge = Decimal::from_str_exact("10000000000000000000000000000").unwrap();
        assert_eq!(SavingsInterval::Monthly.monthly(huge), Some(huge));
        assert_eq!(SavingsInterval::Weekly.monthly(Decimal::MAX), None);
    }
}
