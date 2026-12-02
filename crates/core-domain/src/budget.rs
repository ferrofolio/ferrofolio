// SPDX-License-Identifier: AGPL-3.0-only

//! The budget of the cash flow, ported from `ferrofolio/domain/budget.py`: the
//! periodic flows and contributions as monthly targets, compared with what the
//! account and investment transactions of the period show.
//!
//! Amounts are converted with [`RateConverter`]; an amount without a rate counts
//! as a missing conversion, which makes the budget incomplete, as in Python.

use indexmap::IndexMap;
use uuid::Uuid;

use crate::auto_contributions::{ContributionFrequency, PeriodicContribution};
use crate::cashflow::{CashflowError, CashflowGranularity, RateConverter, period_start};
use crate::dates::Date;
use crate::dezimal::{ArithmeticError, Dezimal};
use crate::earnings_expenses::{FlowFrequency, FlowType, PeriodicFlow};
use crate::global_position::ProductType;
use crate::transactions::{AccountTx, InvestmentTx, TxType};

type Result<T> = std::result::Result<T, CashflowError>;

/// `MONTHLY_MULTIPLIERS`, computed as Python computes them when it imports the
/// module.
fn monthly_multiplier(frequency: FlowFrequency) -> std::result::Result<Dezimal, ArithmeticError> {
    let ratio = |numerator: i64, denominator: i64| {
        (Dezimal::from(numerator) / Dezimal::from(denominator)).value()
    };
    match frequency {
        FlowFrequency::Daily => Ok(Dezimal::from(30)),
        FlowFrequency::Weekly => Ok(Dezimal::from_scaled(433, 2)),
        FlowFrequency::Biweekly => ratio(26, 12),
        FlowFrequency::Semimonthly => Ok(Dezimal::TWO),
        FlowFrequency::Monthly => Ok(Dezimal::ONE),
        FlowFrequency::EveryTwoMonths => ratio(1, 2),
        FlowFrequency::Quarterly => ratio(1, 3),
        FlowFrequency::EveryFourMonths => ratio(1, 4),
        FlowFrequency::Semiannually => ratio(1, 6),
        FlowFrequency::Yearly => ratio(1, 12),
    }
}

/// `CONTRIBUTION_MONTHLY_MULTIPLIERS`.
fn contribution_multiplier(
    frequency: ContributionFrequency,
) -> std::result::Result<Dezimal, ArithmeticError> {
    let ratio = |numerator: i64, denominator: i64| {
        (Dezimal::from(numerator) / Dezimal::from(denominator)).value()
    };
    match frequency {
        ContributionFrequency::Weekly => ratio(52, 12),
        ContributionFrequency::Biweekly => ratio(26, 12),
        ContributionFrequency::Monthly => Ok(Dezimal::ONE),
        ContributionFrequency::Bimonthly => ratio(1, 2),
        ContributionFrequency::EveryFourMonths => ratio(1, 4),
        ContributionFrequency::Quarterly => ratio(1, 3),
        ContributionFrequency::Semiannual => ratio(1, 6),
        ContributionFrequency::Yearly => ratio(1, 12),
    }
}

/// `INVESTMENT_DIRECTIONS`.
fn investment_direction(tx_type: TxType) -> Option<i64> {
    match tx_type {
        TxType::Buy | TxType::Investment | TxType::Subscription => Some(1),
        TxType::Sell | TxType::Repayment => Some(-1),
        _ => None,
    }
}

/// `BudgetComparison`.
#[derive(Debug, Clone, PartialEq)]
pub struct BudgetComparison {
    pub expected: Dezimal,
    pub actual: Option<Dezimal>,
    pub ratio: Option<Dezimal>,
    pub difference: Option<Dezimal>,
}

/// `BudgetLabelComparison`. The label is `str(UUID)` of the flow's label.
#[derive(Debug, Clone, PartialEq)]
pub struct BudgetLabelComparison {
    pub label_id: Option<String>,
    pub flow_type: FlowType,
    pub comparison: BudgetComparison,
}

/// `BudgetInvestmentBreakdown`.
#[derive(Debug, Clone, PartialEq)]
pub struct BudgetInvestmentBreakdown {
    pub savings: Option<Dezimal>,
    pub transactions: Option<Dezimal>,
}

/// `BudgetPoint`.
#[derive(Debug, Clone, PartialEq)]
pub struct BudgetPoint {
    pub period: Date,
    pub needs: Dezimal,
    pub wants: Dezimal,
    pub invested: Dezimal,
    pub remainder: Dezimal,
}

/// `BudgetSummary`.
#[derive(Debug, Clone, PartialEq)]
pub struct BudgetSummary {
    pub from_month: Date,
    pub to_month: Date,
    pub entry_count: u64,
    pub missing_conversion_count: u64,
    pub income: BudgetComparison,
    pub expenses: BudgetComparison,
    pub needs: BudgetComparison,
    pub wants: BudgetComparison,
    pub saved: BudgetComparison,
    pub invested: BudgetComparison,
    pub by_label: Vec<BudgetLabelComparison>,
    pub invested_breakdown: BudgetInvestmentBreakdown,
    pub series: Vec<BudgetPoint>,
}

/// `_month_index(day)`.
fn month_index(day: Date) -> i64 {
    i64::from(day.year()) * 12 + i64::from(day.month())
}

/// `target_months(flow, from_date, to_date)` of an enabled flow or an active
/// contribution: the calendar months the range touches.
fn target_months(enabled: bool, from_date: Date, to_date: Date) -> i64 {
    if !enabled {
        return 0;
    }
    (month_index(to_date) - month_index(from_date) + 1).max(0)
}

/// `_comparison(expected, actual, complete)`.
fn comparison(
    expected: Dezimal,
    actual: Option<Dezimal>,
    complete: bool,
) -> Result<BudgetComparison> {
    let expected = expected.round(2)?;
    let actual = actual.map(|actual| actual.round(2)).transpose()?;
    let ratio = match actual {
        Some(actual) if complete && expected > Dezimal::ZERO => {
            Some((actual / expected).value()?.round(4)?)
        }
        _ => None,
    };
    let difference = match actual {
        Some(actual) if complete => Some((actual - expected).value()?.round(2)?),
        _ => None,
    };
    Ok(BudgetComparison {
        expected,
        actual,
        ratio,
        difference,
    })
}

/// What `compare_budget` reads besides the flows: the cash flow's actual figures,
/// the transactions and the labels of each kind.
#[derive(Debug, Clone, Copy)]
pub struct BudgetInputs<'a> {
    pub from_date: Date,
    pub to_date: Date,
    pub actual_income: Dezimal,
    pub actual_expenses: Dezimal,
    /// The income and expenses of each label of the cash flow, rounded.
    pub actual_by_label: &'a IndexMap<Option<Uuid>, (Dezimal, Dezimal)>,
    pub excluded_label_ids: &'a [Uuid],
    pub actual_saved: Dezimal,
    pub contributions: &'a [&'a PeriodicContribution],
    pub investment_txs: &'a [&'a InvestmentTx],
    pub account_txs: &'a [AccountTx],
    pub savings_label_ids: &'a [Uuid],
    pub wants_label_ids: &'a [Uuid],
    /// The periods of the series: `period_of` is `period_start(day, granularity)`.
    pub granularity: CashflowGranularity,
    /// The income of each period of the cash flow, rounded.
    pub income_by_period: &'a IndexMap<Date, Dezimal>,
}

fn has_label(tx: &AccountTx, labels: &[Uuid]) -> bool {
    tx.labels
        .iter()
        .flatten()
        .any(|label| labels.contains(&label.label_id))
}

fn label_uuid(label_id: Option<&str>) -> Option<Uuid> {
    label_id.and_then(|id| Uuid::parse_str(id).ok())
}

fn in_range(day: Date, from_date: Date, to_date: Date) -> bool {
    from_date <= day && day <= to_date
}

/// `compare_budget(flows, ...)` with the keyword arguments the cash flow passes.
pub fn compare_budget(
    flows: &[PeriodicFlow],
    convert: &RateConverter,
    inputs: &BudgetInputs<'_>,
) -> Result<BudgetSummary> {
    let (from_date, to_date) = (inputs.from_date, inputs.to_date);
    let mut periods: IndexMap<Date, [Dezimal; 3]> = IndexMap::new();
    let mut track = |day: Date, index: usize, amount: Dezimal| -> Result<()> {
        let bucket = periods
            .entry(period_start(day, inputs.granularity))
            .or_insert([Dezimal::ZERO; 3]);
        if let Some(value) = bucket.get_mut(index) {
            *value = (*value + amount).value()?;
        }
        Ok(())
    };

    let (mut expected_income, mut expected_expenses, mut expected_wants) =
        (Dezimal::ZERO, Dezimal::ZERO, Dezimal::ZERO);
    let mut expected_by_label: IndexMap<(Option<String>, FlowType), Dezimal> = IndexMap::new();
    let (mut entry_count, mut missing_conversion_count) = (0_u64, 0_u64);

    for flow in flows {
        let months = target_months(flow.enabled, from_date, to_date);
        let label = label_uuid(flow.label_id.as_deref());
        if months == 0 || label.is_some_and(|label| inputs.excluded_label_ids.contains(&label)) {
            continue;
        }
        entry_count += 1;
        let total =
            (flow.amount * monthly_multiplier(flow.frequency)? * Dezimal::from(months)).value()?;
        let Some(amount) = convert.convert(total, &flow.currency)? else {
            missing_conversion_count += 1;
            continue;
        };
        if flow.flow_type == FlowType::Earning {
            expected_income = (expected_income + amount).value()?;
        } else {
            expected_expenses = (expected_expenses + amount).value()?;
            if label.is_some_and(|label| inputs.wants_label_ids.contains(&label)) {
                expected_wants = (expected_wants + amount).value()?;
            }
            if amount > Dezimal::ZERO {
                let value = expected_by_label
                    .entry((flow.label_id.clone(), flow.flow_type))
                    .or_insert(Dezimal::ZERO);
                *value = (*value + amount).value()?;
            }
        }
    }

    let mut expected_invested = Dezimal::ZERO;
    for contribution in inputs.contributions {
        let months = target_months(contribution.active, from_date, to_date);
        if months == 0 {
            continue;
        }
        entry_count += 1;
        let total = (contribution.amount
            * contribution_multiplier(contribution.frequency)?
            * Dezimal::from(months))
        .value()?;
        match convert.convert(total, &contribution.currency)? {
            Some(amount) => expected_invested = (expected_invested + amount).value()?,
            None => missing_conversion_count += 1,
        }
    }

    let mut actual_invested = Dezimal::ZERO;
    let mut invested_actual_complete = true;
    for tx in inputs.investment_txs {
        let base = tx.base();
        let Some(direction) = investment_direction(base.r#type) else {
            continue;
        };
        if base.product_type == ProductType::Deposit {
            continue;
        }
        let day = base
            .date
            .date()
            .ok_or(CashflowError::Unsupported("a date beyond the calendar"))?;
        if !in_range(day, from_date, to_date) {
            continue;
        }
        let Some(amount) = convert.convert(base.amount.abs(), &base.currency)? else {
            missing_conversion_count += 1;
            invested_actual_complete = false;
            continue;
        };
        let directed = (amount * Dezimal::from(direction)).value()?;
        actual_invested = (actual_invested + directed).value()?;
        track(day, 2, directed)?;
    }

    let mut actual_savings = Dezimal::ZERO;
    let mut savings_actual_complete = true;
    for tx in inputs.account_txs {
        let day = tx
            .base
            .date
            .date()
            .ok_or(CashflowError::Unsupported("a date beyond the calendar"))?;
        if !matches!(tx.base.r#type, TxType::Inflow | TxType::Outflow)
            || tx
                .linked_tx
                .as_deref()
                .is_some_and(|linked| !linked.is_empty())
            || !in_range(day, from_date, to_date)
            || !has_label(tx, inputs.savings_label_ids)
        {
            continue;
        }
        let Some(amount) = convert.convert(tx.base.amount.abs(), &tx.base.currency)? else {
            missing_conversion_count += 1;
            savings_actual_complete = false;
            continue;
        };
        let saved = if tx.base.r#type == TxType::Outflow {
            amount
        } else {
            (-amount).value()?
        };
        actual_savings = (actual_savings + saved).value()?;
        track(day, 2, saved)?;
    }

    let (mut needs, mut wants) = (Dezimal::ZERO, Dezimal::ZERO);
    let (mut needs_complete, mut wants_complete) = (true, true);
    for tx in inputs.account_txs {
        let day = tx
            .base
            .date
            .date()
            .ok_or(CashflowError::Unsupported("a date beyond the calendar"))?;
        if !matches!(tx.base.r#type, TxType::Outflow | TxType::Fee)
            || tx
                .linked_tx
                .as_deref()
                .is_some_and(|linked| !linked.is_empty())
            || !in_range(day, from_date, to_date)
            || has_label(tx, inputs.excluded_label_ids)
        {
            continue;
        }
        let is_want = has_label(tx, inputs.wants_label_ids);
        let Some(amount) = convert.convert(tx.base.amount.abs(), &tx.base.currency)? else {
            missing_conversion_count += 1;
            if is_want {
                wants_complete = false;
            } else {
                needs_complete = false;
            }
            continue;
        };
        if is_want {
            wants = (wants + amount).value()?;
            track(day, 1, amount)?;
        } else {
            needs = (needs + amount).value()?;
            track(day, 0, amount)?;
        }
    }
    // Every spending converted: the needs are what is left of the rounded total.
    if needs_complete && wants_complete {
        needs = ((needs + wants).value()?.round(2)? - wants.round(2)?).value()?;
    }

    let invested_breakdown = BudgetInvestmentBreakdown {
        savings: savings_actual_complete
            .then(|| actual_savings.round(2))
            .transpose()?,
        transactions: invested_actual_complete
            .then(|| actual_invested.round(2))
            .transpose()?,
    };
    let combined_invested = match (invested_breakdown.savings, invested_breakdown.transactions) {
        (Some(savings), Some(transactions)) => Some((savings + transactions).value()?),
        _ => None,
    };

    let mut keys: Vec<Date> = periods.keys().copied().collect();
    for period in inputs.income_by_period.keys() {
        if !keys.contains(period) {
            keys.push(*period);
        }
    }
    keys.sort();
    let mut series = Vec::with_capacity(keys.len());
    for period in keys {
        let [needs_of, wants_of, invested_of] =
            periods.get(&period).copied().unwrap_or([Dezimal::ZERO; 3]);
        let income = inputs
            .income_by_period
            .get(&period)
            .copied()
            .unwrap_or(Dezimal::ZERO);
        series.push(BudgetPoint {
            period,
            needs: needs_of.round(2)?,
            wants: wants_of.round(2)?,
            invested: invested_of.round(2)?,
            remainder: (income - needs_of - wants_of - invested_of)
                .value()?
                .round(2)?,
        });
    }

    let expected_income = expected_income.round(2)?;
    let expected_expenses = expected_expenses.round(2)?;
    let expected_wants = expected_wants.round(2)?;
    let expected_needs = (expected_expenses - expected_wants).value()?;
    let complete = missing_conversion_count == 0;

    let mut label_keys: Vec<&(Option<String>, FlowType)> = expected_by_label.keys().collect();
    // `(flow_type.value, str(label_id))`, with "None" for no label.
    label_keys.sort_by(|left, right| {
        (left.1.value(), left.0.as_deref().unwrap_or("None"))
            .cmp(&(right.1.value(), right.0.as_deref().unwrap_or("None")))
    });
    let mut by_label = Vec::with_capacity(label_keys.len());
    for key in label_keys {
        let (label_id, flow_type) = key;
        let actual = match label_uuid(label_id.as_deref()) {
            None if label_id.is_none() => None,
            uuid => {
                let (income, expenses) = inputs
                    .actual_by_label
                    .get(&uuid)
                    .copied()
                    .unwrap_or((Dezimal::ZERO, Dezimal::ZERO));
                Some(if *flow_type == FlowType::Earning {
                    income
                } else {
                    expenses
                })
            }
        };
        by_label.push(BudgetLabelComparison {
            label_id: label_id.clone(),
            flow_type: *flow_type,
            comparison: comparison(
                expected_by_label.get(key).copied().unwrap_or(Dezimal::ZERO),
                actual,
                complete,
            )?,
        });
    }

    Ok(BudgetSummary {
        from_month: from_date.first_of_month(),
        to_month: to_date.first_of_month(),
        entry_count,
        missing_conversion_count,
        income: comparison(expected_income, Some(inputs.actual_income), complete)?,
        expenses: comparison(expected_expenses, Some(inputs.actual_expenses), complete)?,
        needs: comparison(expected_needs, needs_complete.then_some(needs), complete)?,
        wants: comparison(expected_wants, wants_complete.then_some(wants), complete)?,
        saved: comparison(
            (expected_income - expected_expenses).value()?,
            Some(inputs.actual_saved),
            complete,
        )?,
        invested: comparison(expected_invested, combined_invested, complete)?,
        by_label,
        invested_breakdown,
        series,
    })
}
