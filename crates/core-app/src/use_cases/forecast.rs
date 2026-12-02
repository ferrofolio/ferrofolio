// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/application/use_cases/forecast.py`: the positions, the
//! change of cash and the equity of the properties at a future date.
//!
//! Python works through the data in a fixed order, and so does Rust: each amount
//! is computed with the same `Dezimal` operations in the same order, so that every
//! rounding to 28 significant digits happens where it happens in Python. Every
//! amount stays in its own currency; no exchange rate is needed.
//!
//! Where Python fails (date arithmetic leaving the calendar, a decimal signal, a
//! value of the wrong type), the use case returns [`ForecastError::PassOn`] and the
//! route leaves the request to Python, which answers with its own message.

use std::collections::HashSet;

use core_domain::Uuid;
use core_domain::auto_contributions::{
    ContributionFrequency, ContributionQueryRequest, ContributionTargetType, PeriodicContribution,
};
use core_domain::constants::CAPITAL_GAINS_BASE_TAX;
use core_domain::dates::{
    Date, add_days, add_months, add_years, days_between, months_and_days_between,
};
use core_domain::dezimal::{ArithmeticError, Checked, Dezimal};
use core_domain::earnings_expenses::{FlowFrequency, FlowStatus, FlowType};
use core_domain::forecast::{CashDelta, ForecastRequest, ForecastResult, RealEstateEquityForecast};
use core_domain::global_position::{
    AccountType, GlobalPosition, InterestType, Loan, PositionQueryRequest, ProductPosition,
    ProductType,
};
use core_domain::pyuuid;
use core_domain::real_estate::{RealEstate, RealEstateFlowPayload, RealEstateFlowSubtype};
use indexmap::IndexMap;

use crate::ports::{
    AutoContributionsPort, EntityPort, PendingFlowPort, PeriodicFlowPort, PortError, PositionPort,
    ReadError, RealEstatePort,
};

/// Why the forecast has no result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForecastError {
    /// A `ValueError` the route answers with `400 INVALID_REQUEST`.
    Invalid(String),
    /// Python fails here, or reads the stored data in a way Rust leaves to it.
    PassOn(String),
    /// Reading the database failed.
    Failed(PortError),
}

impl From<ReadError> for ForecastError {
    fn from(error: ReadError) -> Self {
        match error {
            ReadError::Unreadable(reason) => ForecastError::PassOn(reason),
            ReadError::Failed(error) => ForecastError::Failed(error),
        }
    }
}

impl From<ArithmeticError> for ForecastError {
    fn from(error: ArithmeticError) -> Self {
        ForecastError::PassOn(format!("a decimal signal Python raises: {error}"))
    }
}

type Outcome<T> = Result<T, ForecastError>;

/// A date Python's arithmetic reaches, or the pass-on where it leaves the calendar.
fn day(date: Option<Date>) -> Outcome<Date> {
    date.ok_or_else(|| ForecastError::PassOn("a date beyond the calendar".to_owned()))
}

/// The value of a formula, or the pass-on of its decimal signal.
fn value(formula: Checked) -> Outcome<Dezimal> {
    Ok(formula.value()?)
}

fn int(number: i64) -> Dezimal {
    Dezimal::from(number)
}

/// The months of `relativedelta(target, today)`, one more for remaining days.
/// The use case only asks for a target after today.
fn months_until(target: Date, today: Date) -> Outcome<i64> {
    let delta = months_and_days_between(target, today)
        .ok_or_else(|| ForecastError::PassOn("a date beyond the calendar".to_owned()))?;
    Ok(delta.months + i64::from(delta.days > 0))
}

/// The months of a flow frequency that steps by calendar months.
fn month_step(every: FlowFrequency) -> Option<i64> {
    match every {
        FlowFrequency::EveryTwoMonths => Some(2),
        FlowFrequency::Monthly => Some(1),
        FlowFrequency::Quarterly => Some(3),
        FlowFrequency::EveryFourMonths => Some(4),
        FlowFrequency::Semiannually => Some(6),
        FlowFrequency::Yearly => Some(12),
        FlowFrequency::Daily
        | FlowFrequency::Weekly
        | FlowFrequency::Biweekly
        | FlowFrequency::Semimonthly => None,
    }
}

/// `start + timedelta(days=days * periods)` after `periods_passed` whole periods,
/// moved one period further when it is not after today.
fn after_whole_periods(start: Date, today: Date, period_days: i64) -> Outcome<Date> {
    let passed = days_between(today, start).div_euclid(period_days);
    let candidate = day(add_days(start, period_days * (passed + 1)))?;
    if candidate > today {
        Ok(candidate)
    } else {
        day(add_days(start, period_days * (passed + 2)))
    }
}

/// `_advance_after_today(start, every, today)`.
fn advance_after_today(start: Date, every: FlowFrequency, today: Date) -> Outcome<Date> {
    match every {
        FlowFrequency::Daily => day(add_days(today, 1)),
        FlowFrequency::Weekly => after_whole_periods(start, today, 7),
        FlowFrequency::Biweekly => after_whole_periods(start, today, 14),
        FlowFrequency::Semimonthly => after_whole_periods(start, today, 15),
        _ => {
            let step = month_step(every).unwrap_or(1);
            let mut next = start;
            while next <= today {
                next = day(add_months(next, step))?;
            }
            Ok(next)
        }
    }
}

/// `_add_step(current, every)`.
fn add_step(current: Date, every: FlowFrequency) -> Outcome<Date> {
    match every {
        FlowFrequency::Daily => day(add_days(current, 1)),
        FlowFrequency::Weekly => day(add_days(current, 7)),
        FlowFrequency::Biweekly => day(add_days(current, 14)),
        FlowFrequency::Semimonthly => day(add_days(current, 15)),
        _ => day(add_months(current, month_step(every).unwrap_or(1))),
    }
}

/// The occurrences from `first` on while neither the target nor `until` has
/// passed, each step taken after an occurrence is counted, as Python takes it.
fn occurrences_from(
    first: Date,
    until: Option<Date>,
    target: Date,
    mut step: impl FnMut(Date) -> Outcome<Date>,
    mut each: impl FnMut(Date),
) -> Outcome<()> {
    let mut current = first;
    while current <= target && until.is_none_or(|until| current <= until) {
        each(current);
        current = step(current)?;
    }
    Ok(())
}

/// `_count_periodic_occurrences(start, every, until, target)`.
fn count_periodic(
    start: Date,
    every: FlowFrequency,
    until: Option<Date>,
    target: Date,
    today: Date,
) -> Outcome<i64> {
    if start > target || until.is_some_and(|until| start > until) {
        return Ok(0);
    }
    let first = if start <= today {
        advance_after_today(start, every, today)?
    } else {
        start
    };
    if until.is_some_and(|until| first > until) {
        return Ok(0);
    }
    let mut count = 0;
    occurrences_from(first, until, target, |d| add_step(d, every), |_| count += 1)?;
    Ok(count)
}

/// The first biweekly date after today, as `_count_biweekly` and
/// `_iter_contrib_dates` find it.
fn first_biweekly(start: Date, today: Date) -> Outcome<Date> {
    if start > today {
        return Ok(start);
    }
    let passed = days_between(today, start).div_euclid(14);
    let first = day(add_days(start, 14 * (passed + 1)))?;
    if first <= today {
        return day(add_days(start, 14 * (passed + 2)));
    }
    Ok(first)
}

/// The flow frequency a contribution frequency steps by; `None` for biweekly,
/// which has its own counting.
fn contribution_step(frequency: ContributionFrequency) -> Option<FlowFrequency> {
    match frequency {
        ContributionFrequency::Weekly => Some(FlowFrequency::Weekly),
        ContributionFrequency::Monthly => Some(FlowFrequency::Monthly),
        ContributionFrequency::Bimonthly => Some(FlowFrequency::EveryTwoMonths),
        ContributionFrequency::EveryFourMonths => Some(FlowFrequency::EveryFourMonths),
        ContributionFrequency::Quarterly => Some(FlowFrequency::Quarterly),
        ContributionFrequency::Semiannual => Some(FlowFrequency::Semiannually),
        ContributionFrequency::Yearly => Some(FlowFrequency::Yearly),
        ContributionFrequency::Biweekly => None,
    }
}

/// `_count_contrib_occurrences(start, freq, until, target)`.
fn count_contribution(
    start: Date,
    frequency: ContributionFrequency,
    until: Option<Date>,
    target: Date,
    today: Date,
) -> Outcome<i64> {
    let Some(every) = contribution_step(frequency) else {
        // `_count_biweekly`: no check of `until` against the start.
        if start > target {
            return Ok(0);
        }
        let first = first_biweekly(start, today)?;
        if until.is_some_and(|until| first > until) {
            return Ok(0);
        }
        let mut count = 0;
        occurrences_from(
            first,
            until,
            target,
            |d| day(add_days(d, 14)),
            |_| count += 1,
        )?;
        return Ok(count);
    };
    count_periodic(start, every, until, target, today)
}

/// `_iter_contrib_dates(pc, target)`.
fn contribution_dates(
    contribution: &PeriodicContribution,
    target: Date,
    today: Date,
) -> Outcome<Vec<Date>> {
    let mut dates = Vec::new();
    if !contribution.active || contribution.since > target {
        return Ok(dates);
    }
    let until = contribution.until;
    let Some(every) = contribution_step(contribution.frequency) else {
        let first = first_biweekly(contribution.since, today)?;
        occurrences_from(
            first,
            until,
            target,
            |d| day(add_days(d, 14)),
            |d| {
                dates.push(d);
            },
        )?;
        return Ok(dates);
    };
    let first = if contribution.since <= today {
        advance_after_today(contribution.since, every, today)?
    } else {
        contribution.since
    };
    if until.is_some_and(|until| first > until) {
        return Ok(dates);
    }
    occurrences_from(
        first,
        until,
        target,
        |d| add_step(d, every),
        |d| dates.push(d),
    )?;
    Ok(dates)
}

/// `_monthly_equivalent(amount, freq)`.
fn monthly_equivalent(amount: Dezimal, frequency: FlowFrequency) -> Outcome<Dezimal> {
    value(match frequency {
        FlowFrequency::Daily => amount * int(30),
        FlowFrequency::Weekly => amount * Dezimal::from_scaled(433, 2),
        FlowFrequency::Biweekly => amount * Dezimal::from_scaled(21667, 4),
        FlowFrequency::Semimonthly => amount * int(2),
        FlowFrequency::EveryTwoMonths => amount / int(2),
        FlowFrequency::Quarterly => amount / int(3),
        FlowFrequency::EveryFourMonths => amount / int(4),
        FlowFrequency::Semiannually => amount / int(6),
        FlowFrequency::Yearly => amount / int(12),
        FlowFrequency::Monthly => Checked::from(amount),
    })
}

/// `cash_delta[currency] = cash_delta.get(currency, Dezimal(0)) + amount`.
fn add_cash(cash: &mut IndexMap<String, Dezimal>, currency: &str, amount: Checked) -> Outcome<()> {
    let amount = value(amount)?;
    let current = cash.get(currency).copied().unwrap_or(Dezimal::ZERO);
    cash.insert(currency.to_owned(), value(current + amount)?);
    Ok(())
}

/// `cash_delta[currency] = cash_delta.get(currency, Dezimal(0)) - amount`.
fn sub_cash(cash: &mut IndexMap<String, Dezimal>, currency: &str, amount: Dezimal) -> Outcome<()> {
    let current = cash.get(currency).copied().unwrap_or(Dezimal::ZERO);
    cash.insert(currency.to_owned(), value(current - amount)?);
    Ok(())
}

/// `x if x >= 0 else 0`, as the forecast clamps its values.
fn at_least_zero(amount: Dezimal) -> Dezimal {
    if amount < Dezimal::ZERO {
        Dezimal::ZERO
    } else {
        amount
    }
}

/// The terms of a loan that `_compute_annual_rate` reads.
#[derive(Debug, Clone, Copy)]
struct RateTerms {
    interest_type: Option<InterestType>,
    base: Option<Dezimal>,
    euribor: Option<Dezimal>,
    fixed_years: Option<i64>,
    start: Option<Date>,
    fixed_interest_rate: Option<Dezimal>,
}

impl RateTerms {
    fn of_loan(loan: &Loan) -> Self {
        RateTerms {
            interest_type: Some(loan.interest_type),
            base: Some(loan.interest_rate),
            euribor: loan.euribor_rate,
            fixed_years: loan.fixed_years,
            start: Some(loan.creation),
            fixed_interest_rate: loan.fixed_interest_rate,
        }
    }

    /// `_compute_annual_rate(...)` at `date`.
    fn annual_rate(&self, date: Date) -> Outcome<Dezimal> {
        let base = self.base.unwrap_or(Dezimal::ZERO);
        let euribor = self.euribor.unwrap_or(Dezimal::ZERO);
        match self.interest_type {
            Some(InterestType::Fixed) => return Ok(base),
            Some(InterestType::Variable) => return value(base + euribor),
            Some(InterestType::Mixed) | None => {}
        }
        if let (Some(years), Some(start)) = (self.fixed_years, self.start) {
            let fixed_end = day(add_years(start, years))?;
            if date < fixed_end {
                return Ok(self.fixed_interest_rate.unwrap_or(base));
            }
        }
        value(base + euribor)
    }
}

/// `_simulate_loan_outstanding(...)`: the outstanding after `months` payments of
/// `payment`, with the interest of each month at its rate, never below zero and
/// never growing.
fn simulate_outstanding(
    outstanding_now: Dezimal,
    payment: Option<Dezimal>,
    terms: RateTerms,
    months: i64,
    today: Date,
) -> Outcome<Dezimal> {
    let outstanding_now = at_least_zero(outstanding_now);
    let (Some(payment), Some(_)) = (payment, terms.start) else {
        return Ok(outstanding_now);
    };
    if months <= 0 {
        return Ok(outstanding_now);
    }
    let mut outstanding = outstanding_now;
    let mut date = today;
    for _ in 0..months {
        let annual = at_least_zero(terms.annual_rate(date)?);
        let monthly_rate = value(annual / int(12))?;
        let interest = value(outstanding * monthly_rate)?;
        let mut principal_paid = at_least_zero(value(payment - interest)?);
        if principal_paid > outstanding {
            principal_paid = outstanding;
        }
        outstanding = at_least_zero(value(outstanding - principal_paid)?);
        date = day(add_months(date, 1))?;
        if outstanding == Dezimal::ZERO {
            break;
        }
    }
    Ok(outstanding)
}

/// `_apply_appreciation(value, months, annual_appr)`.
fn appreciate(amount: Dezimal, months: i64, annual: Option<Dezimal>) -> Outcome<Dezimal> {
    let Some(annual) = annual else {
        return Ok(amount);
    };
    if months <= 0 {
        return Ok(amount);
    }
    let monthly = value(Dezimal::ONE + value(annual / int(12))?)?;
    let mut result = amount;
    for _ in 0..months {
        result = value(result * monthly)?;
    }
    Ok(result)
}

/// `_calculate_value_increase(from_date, to_date, annual_increase)`.
fn value_increase(today: Date, target: Date, annual: Dezimal) -> Outcome<Dezimal> {
    if annual <= Dezimal::ZERO {
        return Ok(Dezimal::ZERO);
    }
    let months = months_until(target, today)?;
    if months <= 0 {
        return Ok(Dezimal::ZERO);
    }
    let grown = appreciate(Dezimal::ONE, months, Some(annual))?;
    value(grown - Dezimal::ONE)
}

/// The linked loan hash of a loan flow, as `_collect_linked_loan_hashes` takes it.
fn linked_hash(subtype: RealEstateFlowSubtype, hash: Option<&String>) -> Option<&String> {
    (subtype == RealEstateFlowSubtype::Loan)
        .then_some(hash)
        .flatten()
}

/// `str(UUID(text))` of an id the repositories read, for comparing ids as Python
/// compares `UUID`s.
fn canonical_id(text: &str) -> Outcome<String> {
    pyuuid::parse(text).map_err(|_| ForecastError::PassOn("an id Python reads".to_owned()))
}

/// `Forecast`.
#[derive(Debug, Clone, Copy)]
pub struct Forecast<'a> {
    pub positions: &'a dyn PositionPort,
    pub contributions: &'a dyn AutoContributionsPort,
    pub periodic_flows: &'a dyn PeriodicFlowPort,
    pub pending_flows: &'a dyn PendingFlowPort,
    pub real_estate: &'a dyn RealEstatePort,
    pub entities: &'a dyn EntityPort,
    /// `date.today()`.
    pub today: Date,
}

impl Forecast<'_> {
    pub fn execute(&self, request: &ForecastRequest) -> Outcome<ForecastResult> {
        let target = request.target_date;
        let today = self.today;
        if target <= today {
            return Err(ForecastError::Invalid(
                "target_date must be in the future".to_owned(),
            ));
        }

        let mut positions: IndexMap<String, GlobalPosition> = IndexMap::new();
        for (entity, position) in self
            .positions
            .get_last_grouped_by_entity(&PositionQueryRequest::default())?
        {
            let key = entity
                .id
                .map_or_else(|| "None".to_owned(), |id| id.to_string());
            positions.insert(key, position);
        }

        let real_estates = self.real_estate.get_all()?;
        let linked_loans = self.linked_loans(&real_estates)?;

        let mut cash = self.cash_delta_from_flows(target, &real_estates)?;
        self.add_real_estate_cash_delta(
            target,
            &mut cash,
            request.include_real_estate_taxes,
            &real_estates,
            &linked_loans,
        )?;

        let disabled = self.entities.get_disabled_entities()?;
        match request.avg_annual_market_increase {
            Some(increase) if increase > Dezimal::ZERO => {
                self.revalue_monthly(&mut positions, target, increase, &mut cash, disabled)?;
            }
            _ => self.apply_contributions(target, &mut positions, disabled, &mut cash)?,
        }

        for position in positions.values_mut() {
            liquidate(position, target, &mut cash)?;
        }

        let linked_hashes: HashSet<&String> = real_estates
            .iter()
            .flat_map(|property| property.flows.iter())
            .filter_map(|flow| linked_hash(flow.flow_subtype, flow.linked_loan_hash.as_ref()))
            .collect();
        amortize_standalone_loans(&mut positions, &linked_hashes, target, today)?;

        let months = months_until(target, today)?;
        let mut equity = Vec::new();
        for property in &real_estates {
            equity.push(equity_for_property(property, today, months, &linked_loans)?);
        }

        for position in positions.values_mut() {
            sync_fund_portfolios(position)?;
        }

        Ok(ForecastResult {
            target_date: target,
            positions,
            cash_delta: cash
                .into_iter()
                .map(|(currency, amount)| CashDelta { currency, amount })
                .collect(),
            real_estate: equity,
            crypto_appreciation: value_increase(today, target, request.avg_annual_crypto_increase)?,
            commodity_appreciation: value_increase(
                today,
                target,
                request.avg_annual_commodity_increase,
            )?,
        })
    }

    /// `_resolve_linked_loans(real_estates)`: the loans the loan flows name.
    fn linked_loans(&self, real_estates: &[RealEstate]) -> Outcome<IndexMap<String, Loan>> {
        let mut hashes: Vec<String> = Vec::new();
        for flow in real_estates
            .iter()
            .flat_map(|property| property.flows.iter())
        {
            if let Some(hash) = linked_hash(flow.flow_subtype, flow.linked_loan_hash.as_ref())
                && !hashes.contains(hash)
            {
                hashes.push(hash.clone());
            }
        }
        if hashes.is_empty() {
            return Ok(IndexMap::new());
        }
        Ok(self.positions.get_loans_by_hash(&hashes)?)
    }

    /// `_build_cash_delta_from_flows(target)`: the active pending flows up to the
    /// target and the occurrences of the enabled periodic flows a property does
    /// not hold.
    fn cash_delta_from_flows(
        &self,
        target: Date,
        real_estates: &[RealEstate],
    ) -> Outcome<IndexMap<String, Dezimal>> {
        let today = self.today;
        let mut cash = IndexMap::new();
        for flow in self.pending_flows.get_all()? {
            if flow.status != FlowStatus::Active {
                continue;
            }
            if flow.date.unwrap_or(today) > target {
                continue;
            }
            let sign = if flow.flow_type == FlowType::Earning {
                Dezimal::ONE
            } else {
                int(-1)
            };
            add_cash(&mut cash, &flow.currency, sign * flow.amount)?;
        }
        let mut linked: HashSet<String> = HashSet::new();
        for flow in real_estates
            .iter()
            .flat_map(|property| property.flows.iter())
        {
            linked.insert(canonical_id(&flow.periodic_flow_id)?);
        }
        for flow in self.periodic_flows.get_all()? {
            if !flow.enabled || linked.contains(&canonical_id(&flow.id)?) {
                continue;
            }
            let count = count_periodic(flow.since, flow.frequency, flow.until, target, today)?;
            if count <= 0 {
                continue;
            }
            let sign = if flow.flow_type == FlowType::Earning {
                Dezimal::ONE
            } else {
                int(-1)
            };
            let signed = value(sign * flow.amount)?;
            add_cash(&mut cash, &flow.currency, signed * int(count))?;
        }
        Ok(cash)
    }

    /// `_add_real_estate_cash_delta(target, cash_delta, include_taxes)`: the net
    /// monthly cash of each property, rent less vacancy, costs, loan payments and
    /// taxes, over the months until the target.
    fn add_real_estate_cash_delta(
        &self,
        target: Date,
        cash: &mut IndexMap<String, Dezimal>,
        include_taxes: bool,
        real_estates: &[RealEstate],
        linked_loans: &IndexMap<String, Loan>,
    ) -> Outcome<()> {
        let today = self.today;
        let steps = months_until(target, today)?;
        if steps <= 0 {
            return Ok(());
        }
        for property in real_estates {
            // The totals are not used, but Python computes them, and fails where
            // counting them leaves the calendar.
            let mut total_income = Dezimal::ZERO;
            let mut total_costs = Dezimal::ZERO;
            let mut total_loan_pay = Dezimal::ZERO;
            let mut monthly_costs = Dezimal::ZERO;
            let mut monthly_income_gross = Dezimal::ZERO;
            let mut monthly_loan_payments = Dezimal::ZERO;
            let mut monthly_loan_interests = Dezimal::ZERO;
            let count = |flow: &core_domain::earnings_expenses::PeriodicFlow| {
                count_periodic(flow.since, flow.frequency, flow.until, target, today)
            };

            for flow in &property.flows {
                let periodic = flow.periodic_flow.as_ref();
                match flow.flow_subtype {
                    RealEstateFlowSubtype::Rent => {
                        if let Some(periodic) = periodic {
                            let occurrences = count(periodic)?;
                            if occurrences > 0 {
                                total_income = value(
                                    total_income + value(periodic.amount * int(occurrences))?,
                                )?;
                            }
                            monthly_income_gross = value(monthly_income_gross + periodic.amount)?;
                        }
                    }
                    RealEstateFlowSubtype::Cost | RealEstateFlowSubtype::Supply => {
                        if let Some(periodic) = periodic {
                            let occurrences = count(periodic)?;
                            if occurrences > 0 {
                                total_costs = value(
                                    total_costs + value(periodic.amount * int(occurrences))?,
                                )?;
                            }
                            monthly_costs = value(
                                monthly_costs
                                    + monthly_equivalent(periodic.amount, periodic.frequency)?,
                            )?;
                        }
                    }
                    RealEstateFlowSubtype::Loan => {
                        let loan = flow
                            .linked_loan_hash
                            .as_ref()
                            .filter(|hash| !hash.is_empty())
                            .and_then(|hash| linked_loans.get(hash));
                        if let Some(loan) = loan {
                            let payment = loan.current_installment;
                            if let Some(periodic) = periodic {
                                let occurrences = count(periodic)?;
                                if occurrences > 0 {
                                    total_loan_pay =
                                        value(total_loan_pay + value(payment * int(occurrences))?)?;
                                }
                            } else {
                                total_loan_pay =
                                    value(total_loan_pay + value(payment * int(steps))?)?;
                            }
                            monthly_loan_payments = value(monthly_loan_payments + payment)?;
                            let interests = match loan.installment_interests {
                                Some(interests) => interests,
                                None => {
                                    let annual = RateTerms::of_loan(loan).annual_rate(target)?;
                                    let monthly_rate = value(annual / int(12))?;
                                    value(loan.principal_outstanding * monthly_rate)?
                                }
                            };
                            monthly_loan_interests = value(monthly_loan_interests + interests)?;
                        } else {
                            if let Some(periodic) = periodic {
                                let occurrences = count(periodic)?;
                                if occurrences > 0 {
                                    total_loan_pay = value(
                                        total_loan_pay + value(periodic.amount * int(occurrences))?,
                                    )?;
                                }
                                monthly_loan_payments =
                                    value(monthly_loan_payments + periodic.amount)?;
                            }
                            if let RealEstateFlowPayload::Loan(payload) = &flow.payload
                                && let Some(interests) = payload.monthly_interests
                            {
                                monthly_loan_interests = value(monthly_loan_interests + interests)?;
                            }
                        }
                    }
                }
            }
            let _ = (total_income, total_costs, total_loan_pay);

            let rental = property.rental_data.as_ref();
            let vacancy = rental
                .and_then(|rental| rental.vacancy_rate)
                .unwrap_or(Dezimal::ZERO);
            let occupied = at_least_zero(value(Dezimal::ONE - vacancy)?);
            let monthly_income = value(monthly_income_gross * occupied)?;

            let mut deductible_costs = Dezimal::ZERO;
            for flow in &property.flows {
                let deductible = match flow.payload {
                    RealEstateFlowPayload::Cost { tax_deductible }
                    | RealEstateFlowPayload::Supply { tax_deductible } => tax_deductible,
                    _ => false,
                };
                if matches!(
                    flow.flow_subtype,
                    RealEstateFlowSubtype::Cost | RealEstateFlowSubtype::Supply
                ) && deductible
                    && let Some(periodic) = &flow.periodic_flow
                {
                    deductible_costs = value(
                        deductible_costs + monthly_equivalent(periodic.amount, periodic.frequency)?,
                    )?;
                }
            }
            let mut monthly_amortizations = Dezimal::ZERO;
            for amortization in rental
                .map(|rental| rental.amortizations.as_slice())
                .unwrap_or_default()
            {
                monthly_amortizations =
                    value(monthly_amortizations + value(amortization.amount / int(12))?)?;
            }

            let deductible_raw =
                value(value(deductible_costs + monthly_loan_interests)? + monthly_amortizations)?;
            let taxable_base = at_least_zero(monthly_income);
            let deductible = if deductible_raw <= taxable_base {
                deductible_raw
            } else {
                taxable_base
            };
            let taxable = at_least_zero(value(monthly_income - deductible)?);
            let marginal = at_least_zero(
                rental
                    .and_then(|rental| rental.marginal_tax_rate)
                    .unwrap_or(Dezimal::ZERO),
            );
            let taxes = if include_taxes {
                at_least_zero(value(taxable * marginal)?)
            } else {
                Dezimal::ZERO
            };
            let monthly = value(
                value(value(monthly_income - monthly_costs)? - monthly_loan_payments)? - taxes,
            )?;
            let net = value(monthly * int(steps))?;
            if net != Dezimal::ZERO {
                add_cash(cash, &property.currency, Checked::from(net))?;
            }
        }
        Ok(())
    }

    /// `_apply_auto_contributions(...)`: every occurrence until the target, at
    /// once, into its target and out of the cash.
    fn apply_contributions(
        &self,
        target: Date,
        positions: &mut IndexMap<String, GlobalPosition>,
        excluded: Vec<Uuid>,
        cash: &mut IndexMap<String, Dezimal>,
    ) -> Outcome<()> {
        let contributions =
            self.contributions
                .get_all_grouped_by_entity(&ContributionQueryRequest {
                    excluded_entities: Some(excluded),
                    ..ContributionQueryRequest::default()
                })?;
        for (entity_id, contributions) in contributions {
            let Some(position) = positions.get_mut(&entity_id) else {
                continue;
            };
            for contribution in &contributions.periodic {
                if !contribution.active {
                    continue;
                }
                let occurrences = count_contribution(
                    contribution.since,
                    contribution.frequency,
                    contribution.until,
                    target,
                    self.today,
                )?;
                if occurrences <= 0 {
                    continue;
                }
                let total = value(contribution.amount * int(occurrences))?;
                apply_contribution(position, contribution, total)?;
                sub_cash(cash, &contribution.currency, total)?;
            }
        }
        Ok(())
    }

    /// `_simulate_monthly_revaluation_and_contributions(...)`: month by month,
    /// the contributions due in the month, then the growth of stocks and funds.
    fn revalue_monthly(
        &self,
        positions: &mut IndexMap<String, GlobalPosition>,
        target: Date,
        increase: Dezimal,
        cash: &mut IndexMap<String, Dezimal>,
        excluded: Vec<Uuid>,
    ) -> Outcome<()> {
        let today = self.today;
        let monthly_rate = value(increase / int(12))?;
        let contributions =
            self.contributions
                .get_all_grouped_by_entity(&ContributionQueryRequest {
                    excluded_entities: Some(excluded),
                    ..ContributionQueryRequest::default()
                })?;
        // The dates of each contribution, ascending, with the next one not yet
        // applied: Python scans every date for every month; the months advance,
        // so a cursor gives the same dates in the same order.
        let mut due: IndexMap<String, Vec<(PeriodicContribution, Vec<Date>, usize)>> =
            IndexMap::new();
        for (entity_id, contributions) in contributions {
            let mut entries = Vec::new();
            for contribution in contributions.periodic {
                if !contribution.active {
                    continue;
                }
                let dates = contribution_dates(&contribution, target, today)?;
                if !dates.is_empty() {
                    entries.push((contribution, dates, 0));
                }
            }
            due.insert(entity_id, entries);
        }
        let steps = months_until(target, today)?;
        let factor = value(Dezimal::ONE + monthly_rate)?;
        let mut previous = today;
        let mut boundary = today;
        for _ in 0..steps.max(0) {
            boundary = day(add_months(boundary, 1))?;
            for (entity_id, position) in positions.iter_mut() {
                if let Some(entries) = due.get_mut(entity_id) {
                    for (contribution, dates, next) in entries.iter_mut() {
                        while let Some(date) = dates.get(*next).copied() {
                            if date > boundary {
                                break;
                            }
                            *next += 1;
                            if date <= previous {
                                continue;
                            }
                            apply_contribution(position, contribution, contribution.amount)?;
                            sub_cash(cash, &contribution.currency, contribution.amount)?;
                        }
                    }
                }
                revalue_equities(position, factor)?;
            }
            previous = boundary;
        }
        Ok(())
    }
}

/// `_apply_monthly_revaluation_to_equities(gp, monthly_rate)`.
fn revalue_equities(position: &mut GlobalPosition, factor: Dezimal) -> Outcome<()> {
    if let Some(ProductPosition::StockInvestments(stocks)) =
        position.products.get_mut(&ProductType::StockEtf)
    {
        for stock in &mut stocks.entries {
            stock.market_value = value(stock.market_value * factor)?;
        }
    }
    if let Some(ProductPosition::FundInvestments(funds)) =
        position.products.get_mut(&ProductType::Fund)
    {
        for fund in &mut funds.entries {
            fund.market_value = value(fund.market_value * factor)?;
        }
    }
    Ok(())
}

/// `initial_investment + total` of a security, which Python fails on without one.
fn invested(initial: Option<Dezimal>, total: Dezimal) -> Outcome<Dezimal> {
    let initial = initial.ok_or_else(|| {
        ForecastError::PassOn("a security without an initial investment".to_owned())
    })?;
    value(initial + total)
}

/// `_apply_contribution_to_position(gp, target_type, target, total)`.
fn apply_contribution(
    position: &mut GlobalPosition,
    contribution: &PeriodicContribution,
    total: Dezimal,
) -> Outcome<()> {
    let target = contribution.target.as_str();
    match contribution.target_type {
        ContributionTargetType::StockEtf => {
            if let Some(ProductPosition::StockInvestments(stocks)) =
                position.products.get_mut(&ProductType::StockEtf)
                && let Some(stock) = stocks.entries.iter_mut().find(|stock| stock.isin == target)
            {
                stock.initial_investment = Some(invested(stock.initial_investment, total)?);
                stock.market_value = value(stock.market_value + total)?;
            }
        }
        ContributionTargetType::Fund => {
            if let Some(ProductPosition::FundInvestments(funds)) =
                position.products.get_mut(&ProductType::Fund)
                && let Some(fund) = funds.entries.iter_mut().find(|fund| fund.isin == target)
            {
                fund.initial_investment = Some(invested(fund.initial_investment, total)?);
                fund.market_value = value(fund.market_value + total)?;
            }
        }
        ContributionTargetType::FundPortfolio => {
            apply_portfolio_contribution(position, target, total)?
        }
        ContributionTargetType::Crypto => apply_crypto_contribution(position, target, total)?,
    }
    Ok(())
}

/// `_apply_fund_portfolio_contribution(gp, target, total)`: spread over the funds
/// of the portfolio whose account has the IBAN, by market value, or else added to
/// the account's cash.
fn apply_portfolio_contribution(
    position: &mut GlobalPosition,
    target: &str,
    total: Dezimal,
) -> Outcome<()> {
    let Some(ProductPosition::Accounts(accounts)) = position.products.get(&ProductType::Account)
    else {
        return Ok(());
    };
    let Some(account_index) = accounts.entries.iter().position(|account| {
        account.r#type == AccountType::FundPortfolio && account.iban.as_deref() == Some(target)
    }) else {
        return Ok(());
    };
    let account_id = accounts
        .entries
        .get(account_index)
        .and_then(|account| account.id);

    let portfolio_index = match position.products.get(&ProductType::FundPortfolio) {
        Some(ProductPosition::FundPortfolios(portfolios)) => {
            portfolios.entries.iter().position(|portfolio| {
                (portfolio.account_id.is_some() && portfolio.account_id == account_id)
                    || portfolio
                        .account
                        .as_ref()
                        .is_some_and(|account| account.iban.as_deref() == Some(target))
            })
        }
        _ => None,
    };
    let portfolio_id = portfolio_index.and_then(|index| {
        match position.products.get(&ProductType::FundPortfolio) {
            Some(ProductPosition::FundPortfolios(portfolios)) => {
                portfolios.entries.get(index).map(|portfolio| portfolio.id)
            }
            _ => None,
        }
    });

    if let Some(portfolio_id) = portfolio_id {
        let mut total_market = Dezimal::ZERO;
        let mut members = Vec::new();
        if let Some(ProductPosition::FundInvestments(funds)) =
            position.products.get(&ProductType::Fund)
        {
            for (index, fund) in funds.entries.iter().enumerate() {
                // `getattr(f.portfolio, "id", None) == getattr(portfolio, "id", None)`.
                if let Some(fund_portfolio) = &fund.portfolio
                    && fund_portfolio.id == portfolio_id
                {
                    members.push(index);
                    total_market = value(total_market + fund.market_value)?;
                }
            }
        }
        if !members.is_empty() && total_market > Dezimal::ZERO {
            if let Some(ProductPosition::FundInvestments(funds)) =
                position.products.get_mut(&ProductType::Fund)
            {
                for index in members {
                    if let Some(fund) = funds.entries.get_mut(index) {
                        let weight = value(fund.market_value / total_market)?;
                        let increment = value(total * weight)?;
                        fund.initial_investment =
                            Some(invested(fund.initial_investment, increment)?);
                        fund.market_value = value(fund.market_value + increment)?;
                    }
                }
            }
            if let (Some(index), Some(ProductPosition::FundPortfolios(portfolios))) = (
                portfolio_index,
                position.products.get_mut(&ProductType::FundPortfolio),
            ) && let Some(portfolio) = portfolios.entries.get_mut(index)
            {
                portfolio.initial_investment = Some(value(
                    portfolio.initial_investment.unwrap_or(Dezimal::ZERO) + total,
                )?);
                portfolio.market_value = Some(value(
                    portfolio.market_value.unwrap_or(Dezimal::ZERO) + total,
                )?);
            }
            return Ok(());
        }
    }
    if let Some(ProductPosition::Accounts(accounts)) =
        position.products.get_mut(&ProductType::Account)
        && let Some(account) = accounts.entries.get_mut(account_index)
    {
        account.total = value(account.total + total)?;
    }
    Ok(())
}

/// `str.upper()` of an ASCII text; Python's Unicode tables are left to it.
fn ascii_upper(text: &str) -> Outcome<String> {
    if text.is_ascii() {
        Ok(text.to_ascii_uppercase())
    } else {
        Err(ForecastError::PassOn("a symbol beyond ASCII".to_owned()))
    }
}

/// `_apply_crypto_contribution(gp, target, total)`: the first asset whose symbol
/// or contract address is the target, its amount grown at its unit price.
fn apply_crypto_contribution(
    position: &mut GlobalPosition,
    target: &str,
    total: Dezimal,
) -> Outcome<()> {
    if target.is_empty() {
        return Ok(());
    }
    let Some(ProductPosition::CryptoCurrencies(wallets)) =
        position.products.get_mut(&ProductType::Crypto)
    else {
        return Ok(());
    };
    let wanted = ascii_upper(target)?;
    for wallet in &mut wallets.entries {
        for asset in &mut wallet.assets {
            let by_symbol = ascii_upper(&asset.symbol)? == wanted;
            let by_contract = asset.contract_address.as_deref() == Some(target);
            if !(by_symbol || by_contract) {
                continue;
            }
            let initial = asset.initial_investment.unwrap_or(Dezimal::ZERO);
            let market = asset.market_value.unwrap_or(Dezimal::ZERO);
            let unit_price = match asset.market_value {
                Some(market_value) if asset.amount > Dezimal::ZERO => {
                    Some(value(market_value / asset.amount)?)
                }
                _ => None,
            };
            asset.initial_investment = Some(value(initial + total)?);
            asset.market_value = Some(value(market + total)?);
            if let Some(price) = unit_price.filter(|price| *price > Dezimal::ZERO) {
                let increment = value(total / price)?;
                asset.amount = value(asset.amount + increment)?;
            }
            return Ok(());
        }
    }
    Ok(())
}

/// `_net_profit(profit)`: a gain after the base tax on capital gains.
fn net_profit(profit: Option<Dezimal>) -> Outcome<Dezimal> {
    match profit {
        Some(profit) if profit > Dezimal::ZERO => {
            value(profit * value(Dezimal::ONE - CAPITAL_GAINS_BASE_TAX)?)
        }
        _ => Ok(Dezimal::ZERO),
    }
}

/// `_add_cash_to_account_or_delta(gp, currency, amount, cash_delta)`: into the
/// first account of the preferred types, of the currency if there is one, of any
/// currency otherwise, or else into the cash delta.
fn pay_out(
    position: &mut GlobalPosition,
    currency: &str,
    amount: Dezimal,
    cash: &mut IndexMap<String, Dezimal>,
) -> Outcome<()> {
    const PRIORITY: [AccountType; 4] = [
        AccountType::VirtualWallet,
        AccountType::Checking,
        AccountType::Brokerage,
        AccountType::Savings,
    ];
    if let Some(ProductPosition::Accounts(accounts)) =
        position.products.get_mut(&ProductType::Account)
    {
        let find = |same_currency: bool| {
            PRIORITY.iter().find_map(|account_type| {
                accounts.entries.iter().position(|account| {
                    account.r#type == *account_type
                        && (!same_currency || account.currency == currency)
                })
            })
        };
        if let Some(index) = find(true).or_else(|| find(false))
            && let Some(account) = accounts.entries.get_mut(index)
        {
            account.total = value(account.total + amount)?;
            return Ok(());
        }
    }
    add_cash(cash, currency, Checked::from(amount))
}

/// `_liquidate_deposits`, `_liquidate_factoring` and `_liquidate_recf`: the
/// investments that mature by the target are paid out with their net profit.
fn liquidate(
    position: &mut GlobalPosition,
    target: Date,
    cash: &mut IndexMap<String, Dezimal>,
) -> Outcome<()> {
    let mut payouts: Vec<(String, Dezimal)> = Vec::new();
    if let Some(ProductPosition::Deposits(deposits)) =
        position.products.get_mut(&ProductType::Deposit)
    {
        let mut remaining = Vec::new();
        for deposit in std::mem::take(&mut deposits.entries) {
            if deposit.maturity <= target {
                let profit = Some(deposit.expected_interests.unwrap_or(Dezimal::ZERO));
                payouts.push((
                    deposit.currency.clone(),
                    value(deposit.amount + net_profit(profit)?)?,
                ));
            } else {
                remaining.push(deposit);
            }
        }
        deposits.entries = remaining;
    }
    flush(position, &mut payouts, cash)?;
    if let Some(ProductPosition::FactoringInvestments(factoring)) =
        position.products.get_mut(&ProductType::Factoring)
    {
        let mut remaining = Vec::new();
        for entry in std::mem::take(&mut factoring.entries) {
            if entry.maturity <= target {
                let rate = entry.profitability.unwrap_or(entry.interest_rate);
                let profit = value(entry.amount * rate)?;
                payouts.push((
                    entry.currency.clone(),
                    value(entry.amount + net_profit(Some(profit))?)?,
                ));
            } else {
                remaining.push(entry);
            }
        }
        factoring.entries = remaining;
    }
    flush(position, &mut payouts, cash)?;
    if let Some(ProductPosition::RealEstateCFInvestments(investments)) =
        position.products.get_mut(&ProductType::RealEstateCf)
    {
        let mut remaining = Vec::new();
        for entry in std::mem::take(&mut investments.entries) {
            let maturity = match entry.extended_maturity {
                Some(extended) if extended > entry.maturity => extended,
                _ => entry.maturity,
            };
            if maturity <= target {
                let rate = entry.profitability.unwrap_or(entry.interest_rate);
                let profit = value(entry.amount * rate)?;
                payouts.push((
                    entry.currency.clone(),
                    value(entry.amount + net_profit(Some(profit))?)?,
                ));
            } else {
                remaining.push(entry);
            }
        }
        investments.entries = remaining;
    }
    flush(position, &mut payouts, cash)
}

/// Pays the collected payouts out in order. Python pays each as it finds it; the
/// accounts it pays into are not among the entries it scans, so the order is
/// the same.
fn flush(
    position: &mut GlobalPosition,
    payouts: &mut Vec<(String, Dezimal)>,
    cash: &mut IndexMap<String, Dezimal>,
) -> Outcome<()> {
    for (currency, amount) in payouts.drain(..) {
        pay_out(position, &currency, amount, cash)?;
    }
    Ok(())
}

/// `_amortize_standalone_loans(...)`: the outstanding of each loan no property
/// links, after the payments until the target.
fn amortize_standalone_loans(
    positions: &mut IndexMap<String, GlobalPosition>,
    linked_hashes: &HashSet<&String>,
    target: Date,
    today: Date,
) -> Outcome<()> {
    let months = months_until(target, today)?;
    if months <= 0 {
        return Ok(());
    }
    for (entity_id, position) in positions.iter_mut() {
        let Some(ProductPosition::Loans(loans)) = position.products.get_mut(&ProductType::Loan)
        else {
            continue;
        };
        for loan in &mut loans.entries {
            let hash = loan
                .compute_hash(entity_id)
                .map_err(|_| ForecastError::PassOn("a loan amount Python hashes".to_owned()))?
                .to_owned();
            if linked_hashes.contains(&hash) {
                continue;
            }
            let projected = simulate_outstanding(
                loan.principal_outstanding,
                Some(loan.current_installment),
                RateTerms::of_loan(loan),
                months,
                today,
            )?;
            loan.principal_outstanding = projected;
            loan.principal_paid = Some(value(loan.loan_amount - projected)?);
        }
    }
    Ok(())
}

/// `_equity_for_property(re, today, months, linked_loans)`.
fn equity_for_property(
    property: &RealEstate,
    today: Date,
    months: i64,
    linked_loans: &IndexMap<String, Loan>,
) -> Outcome<RealEstateEquityForecast> {
    let market_now = at_least_zero(property.valuation_info.estimated_market_value);
    let market_target = appreciate(
        market_now,
        months,
        property.valuation_info.annual_appreciation,
    )?;
    let mut outstanding_now_total = Dezimal::ZERO;
    let mut outstanding_target_total = Dezimal::ZERO;
    for flow in &property.flows {
        if flow.flow_subtype != RealEstateFlowSubtype::Loan {
            continue;
        }
        let hash = flow
            .linked_loan_hash
            .as_ref()
            .filter(|hash| !hash.is_empty());
        let payload = match &flow.payload {
            RealEstateFlowPayload::Loan(payload) => Some(payload),
            _ => None,
        };
        if hash.is_none() && payload.is_none() {
            continue;
        }
        let outstanding_target = match hash.and_then(|hash| linked_loans.get(hash)) {
            Some(loan) => {
                let now = at_least_zero(loan.principal_outstanding);
                outstanding_now_total = value(outstanding_now_total + now)?;
                simulate_outstanding(
                    now,
                    Some(loan.current_installment),
                    RateTerms::of_loan(loan),
                    months,
                    today,
                )?
            }
            None => {
                let payload = payload.ok_or_else(|| {
                    ForecastError::PassOn("a loan flow without a loan's terms".to_owned())
                })?;
                let now = at_least_zero(payload.principal_outstanding);
                outstanding_now_total = value(outstanding_now_total + now)?;
                let periodic = flow.periodic_flow.as_ref();
                simulate_outstanding(
                    now,
                    periodic.map(|periodic| periodic.amount),
                    RateTerms {
                        interest_type: Some(payload.interest_type),
                        base: Some(payload.interest_rate),
                        euribor: payload.euribor_rate,
                        fixed_years: payload.fixed_years,
                        start: periodic.map(|periodic| periodic.since),
                        fixed_interest_rate: payload.fixed_interest_rate,
                    },
                    months,
                    today,
                )?
            }
        };
        outstanding_target_total =
            value(outstanding_target_total + at_least_zero(outstanding_target))?;
    }
    Ok(RealEstateEquityForecast {
        id: canonical_id(&property.id)?,
        equity_now: value(market_now - outstanding_now_total)?,
        equity_at_target: value(market_target - outstanding_target_total)?,
        principal_outstanding_now: outstanding_now_total,
        principal_outstanding_at_target: outstanding_target_total,
        currency: property.currency.clone(),
    })
}

/// `_sync_fund_portfolios(gp)`: each portfolio's totals are those of its funds.
fn sync_fund_portfolios(position: &mut GlobalPosition) -> Outcome<()> {
    if !position.products.contains_key(&ProductType::FundPortfolio) {
        return Ok(());
    }
    let Some(ProductPosition::FundInvestments(funds)) = position.products.get(&ProductType::Fund)
    else {
        return Ok(());
    };
    let mut sums: IndexMap<Uuid, (Dezimal, Dezimal)> = IndexMap::new();
    for fund in &funds.entries {
        let Some(id) = fund.portfolio.as_ref().and_then(|portfolio| portfolio.id) else {
            continue;
        };
        let initial = fund.initial_investment.unwrap_or(Dezimal::ZERO);
        let sum = match sums.get(&id) {
            Some((sum_initial, sum_market)) => (
                value(*sum_initial + initial)?,
                value(*sum_market + fund.market_value)?,
            ),
            None => (initial, fund.market_value),
        };
        sums.insert(id, sum);
    }
    if let Some(ProductPosition::FundPortfolios(portfolios)) =
        position.products.get_mut(&ProductType::FundPortfolio)
    {
        for portfolio in &mut portfolios.entries {
            if let Some((initial, market)) = portfolio.id.and_then(|id| sums.get(&id)) {
                portfolio.initial_investment = Some(*initial);
                portfolio.market_value = Some(*market);
            }
        }
    }
    Ok(())
}
