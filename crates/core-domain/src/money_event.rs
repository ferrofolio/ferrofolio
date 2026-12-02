// SPDX-License-Identifier: AGPL-3.0-only

//! Money events, ported from `ferrofolio/domain/money_event.py`: the payments a
//! user can expect over a range of days.

use crate::Dezimal;
use crate::auto_contributions::{ContributionTargetSubtype, ContributionTargetType};
use crate::dates::Date;
use crate::global_position::ProductType;
use crate::str_enum::str_enum;

str_enum! {
    /// `MoneyEventType`.
    pub enum MoneyEventType {
        Contribution = "CONTRIBUTION",
        PeriodicFlow = "PERIODIC_FLOW",
        PendingFlow = "PENDING_FLOW",
        Maturity = "MATURITY",
    }
}

str_enum! {
    /// `MoneyEventFrequency`.
    pub enum MoneyEventFrequency {
        Daily = "DAILY",
        Weekly = "WEEKLY",
        Biweekly = "BIWEEKLY",
        Monthly = "MONTHLY",
        EveryTwoMonths = "EVERY_TWO_MONTHS",
        EveryFourMonths = "EVERY_FOUR_MONTHS",
        Quarterly = "QUARTERLY",
        Semiannual = "SEMIANNUAL",
        Yearly = "YEARLY",
    }
}

/// `PeriodicContributionDetails`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeriodicContributionDetails {
    pub target_type: ContributionTargetType,
    pub target_subtype: Option<ContributionTargetSubtype>,
    pub target: String,
    pub target_name: Option<String>,
}

/// `MoneyEvent`. The id is the text `str(event.id)` writes, as the route answers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoneyEvent {
    pub id: String,
    pub name: String,
    pub amount: Dezimal,
    pub currency: String,
    pub date: Date,
    pub r#type: MoneyEventType,
    pub frequency: Option<MoneyEventFrequency>,
    pub icon: Option<String>,
    pub details: Option<PeriodicContributionDetails>,
    pub product_type: Option<ProductType>,
}

/// `MoneyEventQuery`: the days, both included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MoneyEventQuery {
    pub from_date: Date,
    pub to_date: Date,
}

/// `_to_money_event_frequency`: the frequency of a contribution or a flow, by
/// value, with `BIMONTHLY` read as every two months; `None` for a value the
/// events have no member for, such as `SEMIMONTHLY` or `SEMIANNUALLY`.
pub fn to_money_event_frequency(value: &str) -> Option<MoneyEventFrequency> {
    let normalized = if value == "BIMONTHLY" {
        "EVERY_TWO_MONTHS"
    } else {
        value
    };
    MoneyEventFrequency::from_value(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_frequencies_by_value() {
        assert_eq!(
            to_money_event_frequency("BIMONTHLY"),
            Some(MoneyEventFrequency::EveryTwoMonths)
        );
        assert_eq!(
            to_money_event_frequency("SEMIANNUAL"),
            Some(MoneyEventFrequency::Semiannual)
        );
        assert_eq!(to_money_event_frequency("SEMIANNUALLY"), None);
        assert_eq!(to_money_event_frequency("SEMIMONTHLY"), None);
    }
}
