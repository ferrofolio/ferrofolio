// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/application/use_cases/get_money_events.py`.
//!
//! The money events of a range of days: every date a periodic contribution or a
//! periodic flow falls on, the active pending flows, and the maturities of real
//! estate crowdfunding, factoring and deposits with what they return. The next
//! dates of contributions and flows and the maturities count from the server's
//! clock, as `date.today()` does in Python. Date arithmetic that leaves Python's
//! range of `date`, which Python answers with `500`, is reported as unreadable, so
//! that Python answers.

use core_domain::Dezimal;
use core_domain::Uuid;
use core_domain::auto_contributions::{
    ContributionFrequency, ContributionQueryRequest, EntityContributions, PeriodicContribution,
};
use core_domain::dates::{Date, add_days, add_months, add_years};
use core_domain::earnings_expenses::{
    FlowFrequency, FlowStatus, FlowType, PendingFlow, PendingFlowQuery, PeriodicFlow,
};
use core_domain::global_position::{
    Deposit, FactoringDetail, PositionQueryRequest, ProductPosition, ProductType,
    RealEstateCFDetail,
};
use core_domain::money_event::{
    MoneyEvent, MoneyEventQuery, MoneyEventType, PeriodicContributionDetails,
    to_money_event_frequency,
};

use crate::ports::{
    AutoContributionsPort, Clock, EntityPort, PendingFlowPort, PeriodicFlowPort, PositionPort,
    ReadError,
};
use crate::use_cases::get_contributions::GetContributions;
use crate::use_cases::get_periodic_flows::GetPeriodicFlows;
use crate::use_cases::query_pending_flows::QueryPendingFlows;

/// `GetMoneyEvents`.
#[derive(Debug, Clone, Copy)]
pub struct GetMoneyEvents<'a> {
    contributions: &'a dyn AutoContributionsPort,
    periodic_flows: &'a dyn PeriodicFlowPort,
    pending_flows: &'a dyn PendingFlowPort,
    entities: &'a dyn EntityPort,
    positions: &'a dyn PositionPort,
    clock: &'a dyn Clock,
}

/// Python's date arithmetic or decimal arithmetic failed, which it answers with
/// `500`.
fn overflow(what: &str) -> ReadError {
    ReadError::Unreadable(format!("{what} leaves Python's range"))
}

impl<'a> GetMoneyEvents<'a> {
    pub fn new(
        contributions: &'a dyn AutoContributionsPort,
        periodic_flows: &'a dyn PeriodicFlowPort,
        pending_flows: &'a dyn PendingFlowPort,
        entities: &'a dyn EntityPort,
        positions: &'a dyn PositionPort,
        clock: &'a dyn Clock,
    ) -> Self {
        GetMoneyEvents {
            contributions,
            periodic_flows,
            pending_flows,
            entities,
            positions,
            clock,
        }
    }

    /// The events of the range, by date, type and name; events that compare equal
    /// keep the order they were built in (contributions, periodic flows, pending
    /// flows, maturities), as Python's stable sort keeps them.
    pub fn execute(&self, query: &MoneyEventQuery) -> Result<Vec<MoneyEvent>, ReadError> {
        let disabled = self.entities.get_disabled_entities()?;
        let excluded = (!disabled.is_empty()).then(|| disabled.clone());
        let contributions = GetContributions::new(self.contributions, self.entities, self.clock)
            .execute(&ContributionQueryRequest {
                excluded_entities: excluded.clone(),
                ..ContributionQueryRequest::default()
            })?;
        let periodic_flows = GetPeriodicFlows::new(self.periodic_flows, self.clock).execute()?;
        let pending_flows = QueryPendingFlows::new(self.pending_flows)
            .execute(&PendingFlowQuery {
                statuses: Some(vec![FlowStatus::Active]),
                ..PendingFlowQuery::default()
            })?
            .entries;

        let mut events = contribution_events(&contributions, query)?;
        events.extend(periodic_flow_events(&periodic_flows, query)?);
        events.extend(pending_flow_events(&pending_flows, query)?);
        events.extend(self.maturity_events(query, excluded)?);
        events.sort_by(|left, right| {
            (left.date, left.r#type.as_str(), &left.name).cmp(&(
                right.date,
                right.r#type.as_str(),
                &right.name,
            ))
        });
        Ok(events)
    }

    /// `_build_maturity_events`: the maturities of the latest positions of real
    /// estate crowdfunding, factoring and deposits.
    ///
    /// Python reads them with `get_last_grouped_by_entity`, which adds the positions
    /// of each entity together; adding these products only joins their entries, the
    /// real positions' first. The positions of each entity broken down, in their
    /// order, hold the same entries in the same order.
    fn maturity_events(
        &self,
        query: &MoneyEventQuery,
        excluded: Option<Vec<Uuid>>,
    ) -> Result<Vec<MoneyEvent>, ReadError> {
        let positions = self
            .positions
            .get_last_by_entity_broken_down(&PositionQueryRequest {
                entities: None,
                excluded_entities: excluded,
                real: None,
                products: Some(vec![
                    ProductType::RealEstateCf,
                    ProductType::Factoring,
                    ProductType::Deposit,
                ]),
            })?;
        let today = self.clock.today();
        let mut events = Vec::new();
        for entity_positions in positions.values() {
            let mut real_estate: Option<Vec<&RealEstateCFDetail>> = None;
            let mut factoring: Option<Vec<&FactoringDetail>> = None;
            let mut deposits: Option<Vec<&Deposit>> = None;
            for position in entity_positions {
                for product in position.products.values() {
                    match product {
                        ProductPosition::RealEstateCFInvestments(investments) => real_estate
                            .get_or_insert_with(Vec::new)
                            .extend(&investments.entries),
                        ProductPosition::FactoringInvestments(investments) => factoring
                            .get_or_insert_with(Vec::new)
                            .extend(&investments.entries),
                        ProductPosition::Deposits(investments) => deposits
                            .get_or_insert_with(Vec::new)
                            .extend(&investments.entries),
                        _ => {}
                    }
                }
            }
            for detail in real_estate.unwrap_or_default() {
                if let Some(event) = real_estate_cf_event(detail, query, today)? {
                    events.push(event);
                }
            }
            for detail in factoring.unwrap_or_default() {
                if let Some(event) = factoring_event(detail, query, today)? {
                    events.push(event);
                }
            }
            for detail in deposits.unwrap_or_default() {
                if let Some(event) = deposit_event(detail, query, today) {
                    events.push(event);
                }
            }
        }
        Ok(events)
    }
}

/// `str(id)` of an optional `UUID`.
fn id_text(id: Option<Uuid>) -> String {
    id.map_or_else(|| "None".to_owned(), |id| id.to_string())
}

fn in_range(date: Date, query: &MoneyEventQuery) -> bool {
    query.from_date <= date && date <= query.to_date
}

/// `round(amount * profitability, 2)`.
fn returned(amount: Dezimal, profitability: Dezimal) -> Result<Dezimal, ReadError> {
    (amount * profitability)
        .value()
        .and_then(|product| product.round(2))
        .map_err(|_| overflow("the return of a maturity"))
}

/// `_build_real_estate_cf_events` for one entry.
fn real_estate_cf_event(
    detail: &RealEstateCFDetail,
    query: &MoneyEventQuery,
    today: Date,
) -> Result<Option<MoneyEvent>, ReadError> {
    // `_resolve_real_estate_cf_maturity`: the maturity until it has passed, then
    // the extended maturity while it lasts.
    let maturity = detail.maturity;
    let date = if maturity >= today {
        maturity
    } else {
        match detail.extended_maturity {
            Some(extended) if today <= extended => extended,
            _ => return Ok(None),
        }
    };
    if !in_range(date, query) {
        return Ok(None);
    }
    let Some(profitability) = detail.profitability else {
        return Ok(None);
    };
    Ok(Some(maturity_event(
        detail.id,
        &detail.name,
        returned(detail.amount, profitability)?,
        &detail.currency,
        date,
        ProductType::RealEstateCf,
    )))
}

/// `_build_factoring_events` for one entry.
fn factoring_event(
    detail: &FactoringDetail,
    query: &MoneyEventQuery,
    today: Date,
) -> Result<Option<MoneyEvent>, ReadError> {
    let maturity = detail.maturity;
    if maturity < today || !in_range(maturity, query) {
        return Ok(None);
    }
    let Some(profitability) = detail.profitability else {
        return Ok(None);
    };
    Ok(Some(maturity_event(
        detail.id,
        &detail.name,
        returned(detail.amount, profitability)?,
        &detail.currency,
        maturity,
        ProductType::Factoring,
    )))
}

/// `_build_deposit_events` for one entry: the expected interests, as they are.
fn deposit_event(detail: &Deposit, query: &MoneyEventQuery, today: Date) -> Option<MoneyEvent> {
    let maturity = detail.maturity;
    if maturity < today || !in_range(maturity, query) {
        return None;
    }
    let interests = detail.expected_interests?;
    Some(maturity_event(
        detail.id,
        &detail.name,
        interests,
        &detail.currency,
        maturity,
        ProductType::Deposit,
    ))
}

fn maturity_event(
    id: Option<Uuid>,
    name: &str,
    amount: Dezimal,
    currency: &str,
    date: Date,
    product_type: ProductType,
) -> MoneyEvent {
    MoneyEvent {
        id: id_text(id),
        name: name.to_owned(),
        amount,
        currency: currency.to_owned(),
        date,
        r#type: MoneyEventType::Maturity,
        frequency: None,
        icon: None,
        details: None,
        product_type: Some(product_type),
    }
}

/// `_normalize_flow_amount`: an expense as a negative amount.
fn flow_amount(amount: Dezimal, flow_type: FlowType) -> Result<Dezimal, ReadError> {
    match flow_type {
        FlowType::Expense => (amount * Dezimal::from(-1))
            .value()
            .map_err(|_| overflow("the amount of an expense")),
        FlowType::Earning => Ok(amount),
    }
}

/// The dates of a contribution or flow in the range: from its next date, each
/// step from the previous date, until the range or its end is passed. `step`
/// returns `None` where Python's date arithmetic overflows.
fn occurrences(
    next_date: Option<Date>,
    until: Option<Date>,
    query: &MoneyEventQuery,
    step: impl Fn(Date) -> Option<Date>,
) -> Result<Vec<Date>, ReadError> {
    let mut dates = Vec::new();
    let Some(mut next) = next_date else {
        return Ok(dates);
    };
    while next <= query.to_date {
        if next >= query.from_date {
            dates.push(next);
        }
        next = step(next).ok_or_else(|| overflow("the next date"))?;
        if until.is_some_and(|until| next > until) {
            break;
        }
    }
    Ok(dates)
}

/// `_advance_contribution_date`.
fn advance_contribution(frequency: ContributionFrequency, current: Date) -> Option<Date> {
    match frequency {
        ContributionFrequency::Weekly => add_days(current, 7),
        ContributionFrequency::Biweekly => add_days(current, 14),
        ContributionFrequency::Monthly => add_months(current, 1),
        ContributionFrequency::Bimonthly => add_months(current, 2),
        ContributionFrequency::EveryFourMonths => add_months(current, 4),
        ContributionFrequency::Quarterly => add_months(current, 3),
        ContributionFrequency::Semiannual => add_months(current, 6),
        ContributionFrequency::Yearly => add_years(current, 1),
    }
}

/// `_advance_periodic_flow_date`.
fn advance_flow(frequency: FlowFrequency, current: Date) -> Option<Date> {
    match frequency {
        FlowFrequency::Daily => add_days(current, 1),
        FlowFrequency::Weekly => add_days(current, 7),
        FlowFrequency::Biweekly => add_days(current, 14),
        FlowFrequency::Semimonthly => add_days(current, 15),
        FlowFrequency::Monthly => add_months(current, 1),
        FlowFrequency::EveryTwoMonths => add_months(current, 2),
        FlowFrequency::Quarterly => add_months(current, 3),
        FlowFrequency::EveryFourMonths => add_months(current, 4),
        FlowFrequency::Semiannually => add_months(current, 6),
        FlowFrequency::Yearly => add_years(current, 1),
    }
}

/// `_build_contribution_events`.
fn contribution_events(
    contributions: &EntityContributions,
    query: &MoneyEventQuery,
) -> Result<Vec<MoneyEvent>, ReadError> {
    let mut events = Vec::new();
    for periodic in contributions
        .values()
        .flat_map(|entry| entry.periodic.iter())
    {
        let dates = occurrences(periodic.next_date, periodic.until, query, |date| {
            advance_contribution(periodic.frequency, date)
        })?;
        for date in dates {
            events.push(contribution_event(periodic, date));
        }
    }
    Ok(events)
}

fn contribution_event(periodic: &PeriodicContribution, date: Date) -> MoneyEvent {
    // `periodic.alias or periodic.target_name or periodic.target`.
    let name = [periodic.alias.as_deref(), periodic.target_name.as_deref()]
        .into_iter()
        .flatten()
        .find(|name| !name.is_empty())
        .unwrap_or(&periodic.target);
    MoneyEvent {
        id: periodic.id.to_string(),
        name: name.to_owned(),
        amount: periodic.amount,
        currency: periodic.currency.clone(),
        date,
        r#type: MoneyEventType::Contribution,
        frequency: to_money_event_frequency(periodic.frequency.as_str()),
        icon: None,
        details: Some(PeriodicContributionDetails {
            target_type: periodic.target_type,
            target_subtype: periodic.target_subtype,
            target: periodic.target.clone(),
            target_name: periodic.target_name.clone(),
        }),
        product_type: None,
    }
}

/// `_build_periodic_flow_events`.
fn periodic_flow_events(
    flows: &[PeriodicFlow],
    query: &MoneyEventQuery,
) -> Result<Vec<MoneyEvent>, ReadError> {
    let mut events = Vec::new();
    for flow in flows {
        let dates = occurrences(flow.next_date, flow.until, query, |date| {
            advance_flow(flow.frequency, date)
        })?;
        if dates.is_empty() {
            continue;
        }
        let amount = flow_amount(flow.amount, flow.flow_type)?;
        for date in dates {
            events.push(MoneyEvent {
                id: flow.id.clone(),
                name: flow.name.clone(),
                amount,
                currency: flow.currency.clone(),
                date,
                r#type: MoneyEventType::PeriodicFlow,
                frequency: to_money_event_frequency(flow.frequency.as_str()),
                icon: flow.icon.clone(),
                details: None,
                product_type: None,
            });
        }
    }
    Ok(events)
}

/// `_build_pending_flow_events`: the active flows dated within the range.
fn pending_flow_events(
    flows: &[PendingFlow],
    query: &MoneyEventQuery,
) -> Result<Vec<MoneyEvent>, ReadError> {
    let mut events = Vec::new();
    for flow in flows {
        if flow.status != FlowStatus::Active {
            continue;
        }
        let Some(date) = flow.date.filter(|date| in_range(*date, query)) else {
            continue;
        };
        events.push(MoneyEvent {
            id: flow.id.clone(),
            name: flow.name.clone(),
            amount: flow_amount(flow.amount, flow.flow_type)?,
            currency: flow.currency.clone(),
            date,
            r#type: MoneyEventType::PendingFlow,
            frequency: None,
            icon: flow.icon.clone(),
            details: None,
            product_type: None,
        });
    }
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(text: &str) -> Date {
        text.parse().unwrap_or_default()
    }

    fn range(from: &str, to: &str) -> MoneyEventQuery {
        MoneyEventQuery {
            from_date: date(from),
            to_date: date(to),
        }
    }

    #[test]
    fn steps_from_the_previous_date_and_stops_after_the_end() {
        let monthly = |next: &str, until: Option<&str>, from: &str, to: &str| {
            occurrences(Some(date(next)), until.map(date), &range(from, to), |day| {
                add_months(day, 1)
            })
            .map(|dates| dates.iter().map(ToString::to_string).collect::<Vec<_>>())
        };
        assert_eq!(
            monthly("2026-01-31", None, "2026-01-01", "2026-04-30"),
            Ok(vec![
                "2026-01-31".to_owned(),
                "2026-02-28".to_owned(),
                "2026-03-28".to_owned(),
                "2026-04-28".to_owned(),
            ])
        );
        assert_eq!(
            monthly("2026-01-15", Some("2026-02-15"), "2026-02-01", "2026-12-31"),
            Ok(vec!["2026-02-15".to_owned()])
        );
        assert!(monthly("9999-12-01", None, "9999-01-01", "9999-12-31").is_err());
    }

    #[test]
    fn an_expense_is_negative() {
        let amount = Dezimal::from(5);
        assert_eq!(
            flow_amount(amount, FlowType::Expense),
            Ok(Dezimal::from(-5))
        );
        assert_eq!(flow_amount(amount, FlowType::Earning), Ok(amount));
    }
}
