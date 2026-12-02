// SPDX-License-Identifier: AGPL-3.0-only

//! The cash flow and the recurring movements, ported from
//! `ferrofolio/domain/cashflow.py`.
//!
//! Every amount is converted into the requested currency with the server's
//! exchange rates ([`RateConverter`]); an amount without a rate is left out, as
//! Python leaves it out. Text Rust cannot upper-case exactly as Python does
//! (anything beyond ASCII) is reported as [`CashflowError::Unsupported`], upon
//! which the route leaves the request to Python.
//!
//! Python's `dict`, `Counter` and stable sorts decide the order of equal entries;
//! the port keeps insertion order with `IndexMap` and sorts stably, and reproduces
//! the iteration order of the one `set` whose order shows (see [`python_set_order`]).

use crate::str_enum::str_enum;
use indexmap::IndexMap;
use uuid::Uuid;

use crate::budget::BudgetSummary;
use crate::dates::{Date, add_days, days_between};
use crate::dezimal::{ArithmeticError, Dezimal};
use crate::earnings_expenses::{FlowFrequency, FlowType, PeriodicFlow};
use crate::exchange_rate::ExchangeRates;
use crate::python_text::{first_chars, is_word, join_words, normalize_text};
use crate::text::is_space;
use crate::transactions::{AccountTx, TxType};

/// `CASHFLOW_TX_TYPES`.
pub const CASHFLOW_TX_TYPES: [TxType; 4] = [
    TxType::Inflow,
    TxType::Outflow,
    TxType::Interest,
    TxType::Fee,
];
/// `ACCOUNT_MOVEMENT_TYPES`, sorted as `sorted()` sorts the members by value.
pub use crate::transactions::ACCOUNT_MOVEMENT_TYPES;
/// `DEFAULT_TOP_COUNTERPARTIES`.
pub const DEFAULT_TOP_COUNTERPARTIES: usize = 10;
/// `DEFAULT_RECURRING_LOOKBACK_MONTHS`.
pub const DEFAULT_RECURRING_LOOKBACK_MONTHS: i64 = 24;
/// `MAX_RECURRING_LOOKBACK_MONTHS`.
pub const MAX_RECURRING_LOOKBACK_MONTHS: i64 = 36;

/// `FIXED_AMOUNT_DEVIATION`.
const FIXED_AMOUNT_DEVIATION: Dezimal = Dezimal::from_scaled(15, 2);
/// `VARIABLE_AMOUNT_DEVIATION`.
const VARIABLE_AMOUNT_DEVIATION: Dezimal = Dezimal::from_scaled(5, 1);
/// `TRACKED_AMOUNT_TOLERANCE`.
const TRACKED_AMOUNT_TOLERANCE: Dezimal = Dezimal::from_scaled(5, 2);
/// `TRACKED_NAMED_AMOUNT_TOLERANCE`.
const TRACKED_NAMED_AMOUNT_TOLERANCE: Dezimal = Dezimal::from_scaled(25, 2);
/// `AVERAGE_MONTH_DAYS`.
const AVERAGE_MONTH_DAYS: Dezimal = Dezimal::from_scaled(3044, 2);

/// `RECURRING_FREQUENCIES`: the frequency, the expected days between occurrences
/// and the tolerance in days.
const RECURRING_FREQUENCIES: [(FlowFrequency, i64, i64); 8] = [
    (FlowFrequency::Weekly, 7, 2),
    (FlowFrequency::Biweekly, 14, 3),
    (FlowFrequency::Monthly, 30, 5),
    (FlowFrequency::EveryTwoMonths, 61, 8),
    (FlowFrequency::Quarterly, 91, 12),
    (FlowFrequency::EveryFourMonths, 122, 14),
    (FlowFrequency::Semiannually, 183, 18),
    (FlowFrequency::Yearly, 365, 25),
];

str_enum! {
    /// `CashflowGranularity`: the periods of the series.
    pub enum CashflowGranularity {
        Day = "DAY",
        Month = "MONTH",
    }
}

/// Why Rust cannot compute what Python computes; the route leaves the request
/// to Python.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CashflowError {
    /// The computation needs something Rust does not have, such as an exchange
    /// rate.
    #[error("{0}")]
    Unsupported(&'static str),
    /// A decimal signal, which Python raises.
    #[error("{0}")]
    Arithmetic(#[from] ArithmeticError),
}

type Result<T> = std::result::Result<T, CashflowError>;

/// `str.upper()` for the texts Rust upper-cases as Python does: ASCII.
pub fn ascii_upper(text: &str) -> Result<String> {
    if text.is_ascii() {
        Ok(text.to_ascii_uppercase())
    } else {
        Err(CashflowError::Unsupported(
            "a text beyond ASCII to upper-case",
        ))
    }
}

/// `rate_converter(rates, target)`: converts into `target` with the rates of
/// `rates[target]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RateConverter {
    target: String,
    quotes: IndexMap<String, Dezimal>,
}

impl RateConverter {
    /// The converter into `target` (`target_currency.upper()`).
    pub fn new(rates: &ExchangeRates, target: &str) -> Result<Self> {
        let target = ascii_upper(target)?;
        let quotes = rates.get(&target).cloned().unwrap_or_default();
        Ok(RateConverter { target, quotes })
    }

    /// `convert(amount, currency)`: the amount when its currency, or the target
    /// for an empty one, is the target; else divided by its rate, `None` without a
    /// rate or with a rate of zero.
    pub fn convert(&self, amount: Dezimal, currency: &str) -> Result<Option<Dezimal>> {
        let source = if currency.is_empty() {
            self.target.clone()
        } else {
            ascii_upper(currency)?
        };
        if source == self.target {
            return Ok(Some(amount));
        }
        match self.quotes.get(&source) {
            Some(rate) if !rate.is_zero() => Ok(Some((amount / *rate).value()?)),
            _ => Ok(None),
        }
    }
}

/// `CashflowQuery`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CashflowQuery {
    pub currency: String,
    pub from_date: Date,
    pub to_date: Date,
    pub entities: Option<Vec<Uuid>>,
    pub granularity: CashflowGranularity,
}

/// `CashflowTotals`.
#[derive(Debug, Clone, PartialEq)]
pub struct CashflowTotals {
    pub income: Dezimal,
    pub expenses: Dezimal,
    pub net: Dezimal,
    pub count: u64,
    pub savings_rate: Option<Dezimal>,
}

/// `CashflowLabelAmount`.
#[derive(Debug, Clone, PartialEq)]
pub struct CashflowLabelAmount {
    pub label_id: Option<Uuid>,
    pub amount: Dezimal,
}

/// `CashflowPoint`.
#[derive(Debug, Clone, PartialEq)]
pub struct CashflowPoint {
    pub period: Date,
    pub income: Dezimal,
    pub expenses: Dezimal,
    pub count: u64,
    pub expenses_by_label: Vec<CashflowLabelAmount>,
}

/// `CashflowLabelBreakdown`.
#[derive(Debug, Clone, PartialEq)]
pub struct CashflowLabelBreakdown {
    pub label_id: Option<Uuid>,
    pub income: Dezimal,
    pub expenses: Dezimal,
    pub count: u64,
}

/// `CashflowCounterparty`.
#[derive(Debug, Clone, PartialEq)]
pub struct CashflowCounterparty {
    pub name: String,
    pub income: Dezimal,
    pub expenses: Dezimal,
    pub count: u64,
    pub label_ids: Vec<Uuid>,
}

/// `CashflowSummary`.
#[derive(Debug, Clone, PartialEq)]
pub struct CashflowSummary {
    pub currency: String,
    pub from_date: Date,
    pub to_date: Date,
    pub totals: CashflowTotals,
    pub previous: CashflowTotals,
    pub series: Vec<CashflowPoint>,
    pub by_label: Vec<CashflowLabelBreakdown>,
    pub top_counterparties: Vec<CashflowCounterparty>,
    pub excluded_count: u64,
    pub budget: Option<BudgetSummary>,
}

/// `RecurringMovementsQuery`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecurringMovementsQuery {
    pub currency: String,
    pub lookback_months: i64,
    pub entities: Option<Vec<Uuid>>,
    pub r#type: Option<TxType>,
}

/// `RecurringMovement`.
#[derive(Debug, Clone, PartialEq)]
pub struct RecurringMovement {
    pub key: String,
    pub name: String,
    pub search: String,
    pub r#type: TxType,
    pub currency: String,
    pub amount: Dezimal,
    pub average_amount: Dezimal,
    pub max_amount: Dezimal,
    pub variable: bool,
    pub frequency: FlowFrequency,
    pub occurrences: u64,
    pub first_date: Date,
    pub last_date: Date,
    pub next_date: Date,
    pub label_ids: Vec<Uuid>,
    pub entity_ids: Vec<Uuid>,
    pub monthly_amount: Option<Dezimal>,
    /// `str(UUID)` of the tracking flow's id.
    pub tracked_flow_id: Option<String>,
    pub ignored_id: Option<Uuid>,
}

/// `IgnoredRecurringMovement`.
#[derive(Debug, Clone, PartialEq)]
pub struct IgnoredRecurringMovement {
    pub key: String,
    pub r#type: TxType,
    pub currency: String,
    pub amount: Dezimal,
    pub id: Option<Uuid>,
}

/// `RecurringMovements`.
#[derive(Debug, Clone, PartialEq)]
pub struct RecurringMovements {
    pub currency: String,
    pub movements: Vec<RecurringMovement>,
}

/// `previous_period(from_date, to_date)`: the period of the same length that ends
/// the day before `from_date`.
pub fn previous_period(from_date: Date, to_date: Date) -> Result<(Date, Date)> {
    let length = days_between(to_date, from_date) + 1;
    let previous_to = add_days(from_date, -1).ok_or(OUT_OF_RANGE)?;
    let previous_from = add_days(previous_to, -(length - 1)).ok_or(OUT_OF_RANGE)?;
    Ok((previous_from, previous_to))
}

/// A date beyond the calendar, where Python raises `OverflowError`.
const OUT_OF_RANGE: CashflowError = CashflowError::Unsupported("a date beyond the calendar");

/// `is_income(tx)`.
pub fn is_income(tx: &AccountTx) -> bool {
    matches!(tx.base.r#type, TxType::Inflow | TxType::Interest)
}

/// `cashflow_amount(tx)`: the amount, for interest net of retentions and fees.
pub fn cashflow_amount(tx: &AccountTx) -> Result<Dezimal> {
    if tx.base.r#type != TxType::Interest {
        return Ok(tx.base.amount.abs());
    }
    if let Some(net) = tx.net_amount {
        return Ok(net.abs());
    }
    Ok((tx.base.amount.abs() - tx.retentions.abs() - tx.fees.abs()).value()?)
}

/// The label ids of a transaction, in order, as `tx.labels or []` gives them.
fn label_ids_of(tx: &AccountTx) -> impl Iterator<Item = Uuid> + '_ {
    tx.labels.iter().flatten().map(|label| label.label_id)
}

/// `is_counted(tx, excluded_label_ids)`.
pub fn is_counted(tx: &AccountTx, excluded_label_ids: &[Uuid]) -> bool {
    if !CASHFLOW_TX_TYPES.contains(&tx.base.r#type) || is_truthy(tx.linked_tx.as_deref()) {
        return false;
    }
    !label_ids_of(tx).any(|label| excluded_label_ids.contains(&label))
}

fn is_truthy(text: Option<&str>) -> bool {
    text.is_some_and(|text| !text.is_empty())
}

/// `tx.counterparty or tx.name`.
fn counterparty_or_name(tx: &AccountTx) -> &str {
    match tx.counterparty.as_deref() {
        Some(counterparty) if !counterparty.is_empty() => counterparty,
        _ => &tx.base.name,
    }
}

/// `counterparty_key(tx)` for the counterparty and name of a transaction:
/// normalized, without digits and punctuation, at most 60 characters.
pub fn counterparty_key(counterparty: Option<&str>, name: Option<&str>) -> String {
    let source = match counterparty {
        Some(counterparty) if !counterparty.is_empty() => Some(counterparty),
        _ => name,
    };
    let text = normalize_text(source);
    // re.sub(r"[0-9]+", " ", text), then re.sub(r"[^\w\s]", " ", text).
    let mut cleaned = String::with_capacity(text.len());
    let mut in_digits = false;
    for character in text.chars() {
        if character.is_ascii_digit() {
            if !in_digits {
                cleaned.push(' ');
            }
            in_digits = true;
            continue;
        }
        in_digits = false;
        if is_word(character) || is_space(character) {
            cleaned.push(character);
        } else {
            cleaned.push(' ');
        }
    }
    first_chars(&join_words(&cleaned), 60)
        .trim_end_matches(is_space)
        .to_owned()
}

fn tx_key(tx: &AccountTx) -> String {
    counterparty_key(tx.counterparty.as_deref(), Some(&tx.base.name))
}

/// `_display_name(tx)`.
fn display_name(tx: &AccountTx) -> String {
    join_words(counterparty_or_name(tx))
}

/// `period_start(day, granularity)`.
pub fn period_start(day: Date, granularity: CashflowGranularity) -> Date {
    match granularity {
        CashflowGranularity::Day => day,
        CashflowGranularity::Month => day.first_of_month(),
    }
}

/// The date of a transaction, `tx.date.date()`.
fn tx_date(tx: &AccountTx) -> Result<Date> {
    tx.base.date.date().ok_or(OUT_OF_RANGE)
}

/// `_totals(income, expenses, count)`.
fn totals(income: Dezimal, expenses: Dezimal, count: u64) -> Result<CashflowTotals> {
    let net = (income - expenses).value()?;
    let savings_rate = if income > Dezimal::ZERO {
        Some((net / income).value()?.round(4)?)
    } else {
        None
    };
    Ok(CashflowTotals {
        income: income.round(2)?,
        expenses: expenses.round(2)?,
        net: net.round(2)?,
        count,
        savings_rate,
    })
}

/// `summarize_totals(txs, excluded_label_ids, convert)`.
pub fn summarize_totals(
    txs: &[AccountTx],
    excluded_label_ids: &[Uuid],
    convert: &RateConverter,
) -> Result<CashflowTotals> {
    let (mut income, mut expenses, mut count) = (Dezimal::ZERO, Dezimal::ZERO, 0);
    for tx in txs {
        if !is_counted(tx, excluded_label_ids) {
            continue;
        }
        let Some(amount) = convert.convert(cashflow_amount(tx)?, &tx.base.currency)? else {
            continue;
        };
        count += 1;
        if is_income(tx) {
            income = (income + amount).value()?;
        } else {
            expenses = (expenses + amount).value()?;
        }
    }
    totals(income, expenses, count)
}

/// `Counter`: counts in the order the keys first appear.
#[derive(Debug, Clone, Default)]
struct Counter<K: std::hash::Hash + Eq>(IndexMap<K, u64>);

impl<K: std::hash::Hash + Eq + Clone> Counter<K> {
    fn add(&mut self, key: K) {
        *self.0.entry(key).or_insert(0) += 1;
    }

    /// `most_common()`: by count, most first, equal counts in the order they
    /// first appeared.
    fn most_common(&self) -> Vec<(K, u64)> {
        let mut items: Vec<(K, u64)> = self
            .0
            .iter()
            .map(|(key, count)| (key.clone(), *count))
            .collect();
        items.sort_by_key(|item| std::cmp::Reverse(item.1));
        items
    }

    /// `most_common(1)[0][0]`: the first key with the highest count.
    fn first_most_common(&self) -> Option<K> {
        let mut best: Option<(&K, u64)> = None;
        for (key, count) in &self.0 {
            if best.is_none_or(|(_, highest)| *count > highest) {
                best = Some((key, *count));
            }
        }
        best.map(|(key, _)| key.clone())
    }
}

/// The figures of a period of the series: income, expenses, count and the
/// expenses by label.
#[derive(Debug, Default)]
struct PeriodFigures {
    income: Dezimal,
    expenses: Dezimal,
    count: u64,
    by_label: IndexMap<Option<Uuid>, Dezimal>,
}

/// The figures of a label: income, expenses and count.
#[derive(Debug, Default)]
struct LabelFigures {
    income: Dezimal,
    expenses: Dezimal,
    count: u64,
}

/// The figures of a counterparty.
#[derive(Debug, Default)]
struct CounterpartyFigures {
    names: Counter<String>,
    income: Dezimal,
    expenses: Dezimal,
    count: u64,
    labels: Counter<Uuid>,
}

/// `aggregate_cashflow(txs, previous_txs, excluded_label_ids, convert, query)`.
pub fn aggregate_cashflow(
    txs: &[AccountTx],
    previous_txs: &[AccountTx],
    excluded_label_ids: &[Uuid],
    convert: &RateConverter,
    query: &CashflowQuery,
) -> Result<CashflowSummary> {
    let (mut income, mut expenses, mut count, mut excluded) =
        (Dezimal::ZERO, Dezimal::ZERO, 0_u64, 0_u64);
    let mut series: IndexMap<Date, PeriodFigures> = IndexMap::new();
    let mut by_label: IndexMap<Option<Uuid>, LabelFigures> = IndexMap::new();
    let mut counterparties: IndexMap<String, CounterpartyFigures> = IndexMap::new();

    for tx in txs {
        if !is_counted(tx, excluded_label_ids) {
            excluded += 1;
            continue;
        }
        let Some(amount) = convert.convert(cashflow_amount(tx)?, &tx.base.currency)? else {
            excluded += 1;
            continue;
        };
        let incoming = is_income(tx);
        count += 1;
        if incoming {
            income = (income + amount).value()?;
        } else {
            expenses = (expenses + amount).value()?;
        }

        let period = period_start(tx_date(tx)?, query.granularity);
        let point = series.entry(period).or_default();
        if incoming {
            point.income = (point.income + amount).value()?;
        } else {
            point.expenses = (point.expenses + amount).value()?;
        }
        point.count += 1;

        let mut label_ids: Vec<Uuid> = Vec::new();
        for label in label_ids_of(tx) {
            if !label_ids.contains(&label) {
                label_ids.push(label);
            }
        }
        let keys: Vec<Option<Uuid>> = if label_ids.is_empty() {
            vec![None]
        } else {
            label_ids.iter().copied().map(Some).collect()
        };
        if !incoming {
            let share = (amount / Dezimal::from(i64::try_from(keys.len()).unwrap_or(1))).value()?;
            for key in &keys {
                let value = point.by_label.entry(*key).or_insert(Dezimal::ZERO);
                *value = (*value + share).value()?;
            }
        }
        for key in &keys {
            let bucket = by_label.entry(*key).or_default();
            if incoming {
                bucket.income = (bucket.income + amount).value()?;
            } else {
                bucket.expenses = (bucket.expenses + amount).value()?;
            }
            bucket.count += 1;
        }

        let key = tx_key(tx);
        if !key.is_empty() {
            let entry = counterparties.entry(key).or_default();
            entry.names.add(display_name(tx));
            for label in &label_ids {
                entry.labels.add(*label);
            }
            if incoming {
                entry.income = (entry.income + amount).value()?;
            } else {
                entry.expenses = (entry.expenses + amount).value()?;
            }
            entry.count += 1;
        }
    }

    let mut periods: Vec<(&Date, &PeriodFigures)> = series.iter().collect();
    periods.sort_by_key(|(period, _)| **period);
    let mut points = Vec::with_capacity(periods.len());
    for (period, figures) in periods {
        let mut amounts: Vec<(&Option<Uuid>, &Dezimal)> = figures.by_label.iter().collect();
        amounts.sort_by(|left, right| right.1.cmp(left.1));
        points.push(CashflowPoint {
            period: *period,
            income: figures.income.round(2)?,
            expenses: figures.expenses.round(2)?,
            count: figures.count,
            expenses_by_label: amounts
                .into_iter()
                .map(|(label_id, amount)| {
                    Ok(CashflowLabelAmount {
                        label_id: *label_id,
                        amount: amount.round(2)?,
                    })
                })
                .collect::<Result<_>>()?,
        });
    }

    let mut labels = Vec::with_capacity(by_label.len());
    for (label_id, figures) in &by_label {
        labels.push(CashflowLabelBreakdown {
            label_id: *label_id,
            income: figures.income.round(2)?,
            expenses: figures.expenses.round(2)?,
            count: figures.count,
        });
    }
    let labels = sorted_by_total(labels, |label| (label.income + label.expenses).value())?;

    let mut top = Vec::with_capacity(counterparties.len());
    for entry in counterparties.values() {
        top.push(CashflowCounterparty {
            name: entry.names.first_most_common().unwrap_or_default(),
            income: entry.income.round(2)?,
            expenses: entry.expenses.round(2)?,
            count: entry.count,
            label_ids: entry
                .labels
                .most_common()
                .into_iter()
                .map(|(label, _)| label)
                .collect(),
        });
    }
    let mut top = sorted_by_total(top, |counterparty| {
        (counterparty.income + counterparty.expenses).value()
    })?;
    top.truncate(DEFAULT_TOP_COUNTERPARTIES);

    Ok(CashflowSummary {
        currency: query.currency.clone(),
        from_date: query.from_date,
        to_date: query.to_date,
        totals: totals(income, expenses, count)?,
        previous: summarize_totals(previous_txs, excluded_label_ids, convert)?,
        series: points,
        by_label: labels,
        top_counterparties: top,
        excluded_count: excluded,
        budget: None,
    })
}

/// `sorted(items, key=total, reverse=True)`: stable, the largest first.
fn sorted_by_total<T>(
    items: Vec<T>,
    total: impl Fn(&T) -> std::result::Result<Dezimal, ArithmeticError>,
) -> Result<Vec<T>> {
    let mut keyed = items
        .into_iter()
        .map(|item| Ok((total(&item)?, item)))
        .collect::<Result<Vec<_>>>()?;
    keyed.sort_by_key(|item| std::cmp::Reverse(item.0));
    Ok(keyed.into_iter().map(|(_, item)| item).collect())
}

/// `_match_frequency(interval)`.
fn match_frequency(interval: i64) -> Option<(FlowFrequency, i64, i64)> {
    RECURRING_FREQUENCIES
        .into_iter()
        .find(|(_, expected, tolerance)| (interval - expected).abs() <= *tolerance)
}

/// `_similar_names(first, second)`.
fn similar_names(first: &str, second: &str) -> bool {
    if first.is_empty() || second.is_empty() {
        return false;
    }
    second.contains(first) || first.contains(second)
}

/// `_tracked_flow_score(movement, flow)`.
fn tracked_flow_score(
    movement: &RecurringMovement,
    flow: &PeriodicFlow,
) -> Result<Option<(u8, Dezimal)>> {
    let flow_type = if movement.r#type == TxType::Inflow {
        FlowType::Earning
    } else {
        FlowType::Expense
    };
    if !flow.enabled || flow.flow_type != flow_type {
        return Ok(None);
    }
    if ascii_upper(&flow.currency)? != ascii_upper(&movement.currency)? {
        return Ok(None);
    }
    let flow_amount = flow.amount.abs();
    if flow_amount == Dezimal::ZERO {
        return Ok(None);
    }
    let distance = ((flow_amount - movement.amount).value()?.abs() / flow_amount).value()?;
    let names_match = similar_names(
        &join_words(&normalize_text(Some(&flow.name))),
        &movement.key,
    );
    let tolerance = if names_match {
        TRACKED_NAMED_AMOUNT_TOLERANCE
    } else if flow.frequency == movement.frequency {
        TRACKED_AMOUNT_TOLERANCE
    } else {
        return Ok(None);
    };
    if distance > tolerance {
        return Ok(None);
    }
    Ok(Some((u8::from(!names_match), distance)))
}

/// `_assign_tracked_flows(movements, flows)` for the movements at `indices`.
fn assign_tracked_flows(
    movements: &mut [RecurringMovement],
    indices: &[usize],
    flows: &[PeriodicFlow],
) -> Result<()> {
    let mut candidates: Vec<(u8, Dezimal, usize, &str)> = Vec::new();
    for index in indices {
        let Some(movement) = movements.get(*index) else {
            continue;
        };
        for flow in flows {
            if let Some((rank, distance)) = tracked_flow_score(movement, flow)? {
                candidates.push((rank, distance, *index, &flow.id));
            }
        }
    }
    candidates.sort_by_key(|candidate| (candidate.0, candidate.1));
    let mut matched_movements: Vec<usize> = Vec::new();
    let mut matched_flows: Vec<&str> = Vec::new();
    for (_, _, index, flow_id) in candidates {
        if matched_movements.contains(&index) || matched_flows.contains(&flow_id) {
            continue;
        }
        if let Some(movement) = movements.get_mut(index) {
            movement.tracked_flow_id = Some(flow_id.to_owned());
        }
        matched_movements.push(index);
        matched_flows.push(flow_id);
    }
    Ok(())
}

/// `detect_recurring(txs, excluded_label_ids, today, flows, convert, ignored)`.
pub fn detect_recurring(
    txs: &[AccountTx],
    excluded_label_ids: &[Uuid],
    today: Date,
    flows: &[PeriodicFlow],
    convert: &RateConverter,
    ignored: &[IgnoredRecurringMovement],
) -> Result<Vec<RecurringMovement>> {
    let mut groups: IndexMap<(String, TxType, String), Vec<&AccountTx>> = IndexMap::new();
    for tx in txs {
        if !ACCOUNT_MOVEMENT_TYPES.contains(&tx.base.r#type) || !is_counted(tx, excluded_label_ids)
        {
            continue;
        }
        let key = tx_key(tx);
        if key.is_empty() {
            continue;
        }
        let currency = ascii_upper(&tx.base.currency)?;
        groups
            .entry((key, tx.base.r#type, currency))
            .or_default()
            .push(tx);
    }

    let mut movements = Vec::new();
    for ((key, tx_type, currency), group) in &groups {
        if let Some(movement) = detect_group(key, *tx_type, currency, group, today)? {
            movements.push(movement);
            continue;
        }
        let clusters = amount_clusters(group)?;
        if clusters.len() < 2 {
            continue;
        }
        for cluster in &clusters {
            if let Some(movement) = detect_group(key, *tx_type, currency, cluster, today)? {
                movements.push(movement);
            }
        }
    }

    for movement in &mut movements {
        let mut matched = None;
        for entry in ignored {
            if matches_ignored(movement, entry)? {
                matched = Some(entry.id);
                break;
            }
        }
        if let Some(id) = matched {
            movement.ignored_id = id;
        }
    }

    let tracked: Vec<usize> = movements
        .iter()
        .enumerate()
        .filter(|(_, movement)| movement.ignored_id.is_none())
        .map(|(index, _)| index)
        .collect();
    assign_tracked_flows(&mut movements, &tracked, flows)?;
    for movement in &mut movements {
        movement.monthly_amount = match movement.monthly_amount {
            Some(monthly) => convert.convert(monthly, &movement.currency)?,
            None => None,
        };
    }

    let mut keyed: Vec<(Dezimal, RecurringMovement)> = movements
        .into_iter()
        .map(|movement| (movement.monthly_amount.unwrap_or(Dezimal::ZERO), movement))
        .collect();
    keyed.sort_by_key(|item| std::cmp::Reverse(item.0));
    Ok(keyed.into_iter().map(|(_, movement)| movement).collect())
}

/// `_matches_ignored(movement, entry)`.
fn matches_ignored(movement: &RecurringMovement, entry: &IgnoredRecurringMovement) -> Result<bool> {
    if movement.key != entry.key
        || movement.r#type != entry.r#type
        || movement.currency != ascii_upper(&entry.currency)?
    {
        return Ok(false);
    }
    let (low, high) = if entry.amount < movement.amount {
        (entry.amount, movement.amount)
    } else {
        (movement.amount, entry.amount)
    };
    Ok(high <= (low * (Dezimal::ONE + VARIABLE_AMOUNT_DEVIATION)).value()?)
}

/// `_amount_clusters(group)`.
fn amount_clusters<'a>(group: &[&'a AccountTx]) -> Result<Vec<Vec<&'a AccountTx>>> {
    let max_step = (Dezimal::ONE + VARIABLE_AMOUNT_DEVIATION).value()?;
    let mut ordered = group
        .iter()
        .map(|tx| Ok((cashflow_amount(tx)?, *tx)))
        .collect::<Result<Vec<_>>>()?;
    ordered.sort_by_key(|item| item.0);
    let mut clusters: Vec<Vec<&AccountTx>> = Vec::new();
    let mut previous: Option<Dezimal> = None;
    for (amount, tx) in ordered {
        let starts = match previous {
            None => true,
            Some(previous) => amount > (previous * max_step).value()?,
        };
        if starts || clusters.is_empty() {
            clusters.push(Vec::new());
        }
        if let Some(cluster) = clusters.last_mut() {
            cluster.push(tx);
        }
        previous = Some(amount);
    }
    Ok(clusters)
}

/// `statistics.median_low(values)`.
fn median_low<T: Ord + Copy>(values: &[T]) -> Option<T> {
    let mut sorted = values.to_vec();
    sorted.sort();
    let index = sorted.len().checked_sub(1)? / 2;
    sorted.get(index).copied()
}

/// `_detect_group(key, tx_type, currency, group, today)`.
fn detect_group(
    key: &str,
    tx_type: TxType,
    currency: &str,
    group: &[&AccountTx],
    today: Date,
) -> Result<Option<RecurringMovement>> {
    if group.len() < 2 {
        return Ok(None);
    }
    let mut dated = group
        .iter()
        .map(|tx| Ok((tx_date(tx)?, *tx)))
        .collect::<Result<Vec<_>>>()?;
    dated.sort_by_key(|(date, _)| *date);
    let dates: Vec<Date> = dated.iter().map(|(date, _)| *date).collect();
    let group: Vec<&AccountTx> = dated.iter().map(|(_, tx)| *tx).collect();
    let intervals: Vec<i64> = dates
        .windows(2)
        .map(|pair| match pair {
            [earlier, later] => days_between(*later, *earlier),
            _ => 0,
        })
        .collect();
    let Some(median_interval) = median_low(&intervals) else {
        return Ok(None);
    };
    let Some((frequency, expected, tolerance)) = match_frequency(median_interval) else {
        return Ok(None);
    };

    let min_occurrences = if expected <= 31 { 3 } else { 2 };
    if group.len() < min_occurrences {
        return Ok(None);
    }
    let regular = intervals
        .iter()
        .filter(|interval| (**interval - expected).abs() <= tolerance * 2)
        .count();
    if regular * 4 < intervals.len() * 3 {
        return Ok(None);
    }
    let (Some(first_date), Some(last_date)) = (dates.first().copied(), dates.last().copied())
    else {
        return Ok(None);
    };
    if days_between(today, last_date) * 2 > expected * 3 + tolerance * 2 {
        return Ok(None);
    }

    let amounts = group
        .iter()
        .map(|tx| cashflow_amount(tx))
        .collect::<Result<Vec<_>>>()?;
    let Some(median_amount) = median_low(&amounts) else {
        return Ok(None);
    };
    if median_amount <= Dezimal::ZERO {
        return Ok(None);
    }
    // `max(amounts, key=val)`: the first largest.
    let mut max_amount = Dezimal::ZERO;
    let mut largest_deviation: Option<Dezimal> = None;
    for (index, amount) in amounts.iter().enumerate() {
        if index == 0 || *amount > max_amount {
            max_amount = *amount;
        }
        let deviation = (*amount - median_amount).value()?.abs();
        if largest_deviation.is_none_or(|largest| deviation > largest) {
            largest_deviation = Some(deviation);
        }
    }
    let deviation = (largest_deviation.unwrap_or(Dezimal::ZERO) / median_amount).value()?;
    if deviation > VARIABLE_AMOUNT_DEVIATION {
        return Ok(None);
    }
    let variable = deviation > FIXED_AMOUNT_DEVIATION;
    let mut sum = Dezimal::ZERO;
    for amount in &amounts {
        sum = (sum + *amount).value()?;
    }
    let count = i64::try_from(amounts.len()).unwrap_or(i64::MAX);
    let average_amount = (sum / Dezimal::from(count)).value()?;
    let amount = if variable {
        average_amount
    } else {
        median_amount
    }
    .round(2)?;

    let mut labels: Counter<Uuid> = Counter::default();
    for tx in &group {
        let mut ids: Vec<Uuid> = Vec::new();
        for label in label_ids_of(tx) {
            if !ids.contains(&label) {
                ids.push(label);
            }
        }
        for label in python_set_order(&ids) {
            labels.add(label);
        }
    }
    let label_ids = labels
        .most_common()
        .into_iter()
        .filter(|(_, occurrences)| {
            occurrences.saturating_mul(2) >= u64::try_from(group.len()).unwrap_or(u64::MAX)
        })
        .map(|(label, _)| label)
        .collect();
    let mut names: Counter<String> = Counter::default();
    for tx in &group {
        names.add(display_name(tx));
    }
    let name = names.first_most_common().unwrap_or_default();
    let search = match group.last() {
        Some(last) => {
            let source = match last.counterparty.as_deref() {
                Some(counterparty) if !counterparty.is_empty() => counterparty,
                _ if !last.base.name.is_empty() => &last.base.name,
                _ => &name,
            };
            source.trim_matches(is_space).to_owned()
        }
        None => name.clone(),
    };
    let mut entity_ids: Vec<Uuid> = Vec::new();
    for tx in &group {
        let id = tx.base.entity.id.ok_or(CashflowError::Unsupported(
            "a transaction without an entity",
        ))?;
        if !entity_ids.contains(&id) {
            entity_ids.push(id);
        }
    }
    let monthly_amount = ((amount * AVERAGE_MONTH_DAYS) / Dezimal::from(expected))
        .value()?
        .round(2)?;

    Ok(Some(RecurringMovement {
        key: key.to_owned(),
        name,
        search,
        r#type: tx_type,
        currency: currency.to_owned(),
        amount,
        average_amount: average_amount.round(2)?,
        max_amount: max_amount.round(2)?,
        variable,
        frequency,
        occurrences: u64::try_from(group.len()).unwrap_or(u64::MAX),
        first_date,
        last_date,
        next_date: add_days(last_date, expected).ok_or(OUT_OF_RANGE)?,
        label_ids,
        entity_ids,
        monthly_amount: Some(monthly_amount),
        tracked_flow_id: None,
        ignored_id: None,
    }))
}

/// The order in which CPython iterates a `set` of `UUID`s built by adding them in
/// the given order (distinct, as a set keeps them).
///
/// `hash(UUID)` is `hash(uuid.int)`, the integer modulo 2^61 - 1, which no seed
/// changes. The set starts with eight slots and probes as `set_add_entry` does:
/// ten slots in a row when they fit before the end of the table, then
/// `i = (i * 5 + 1 + perturb) & mask` with `perturb` shifted right by five; when
/// five of eight slots are filled (`fill * 5 >= mask * 3`) the table grows to the
/// power of two above four times the entries, re-inserting them in slot order.
pub fn python_set_order(ids: &[Uuid]) -> Vec<Uuid> {
    const LINEAR_PROBES: usize = 9;
    const PERTURB_SHIFT: u32 = 5;
    const MODULUS: u128 = (1 << 61) - 1;

    fn hash(id: &Uuid) -> u64 {
        u64::try_from(id.as_u128() % MODULUS).unwrap_or(0)
    }

    fn insert(table: &mut [Option<(u64, Uuid)>], hash: u64, id: Uuid) {
        let mask = table.len().saturating_sub(1);
        let mut perturb = hash;
        let mut index = usize::try_from(hash).unwrap_or(0) & mask;
        loop {
            let probes = if index + LINEAR_PROBES <= mask {
                LINEAR_PROBES
            } else {
                0
            };
            for offset in 0..=probes {
                if let Some(slot) = table.get_mut(index + offset)
                    && slot.is_none()
                {
                    *slot = Some((hash, id));
                    return;
                }
            }
            perturb >>= PERTURB_SHIFT;
            index = (index
                .wrapping_mul(5)
                .wrapping_add(1)
                .wrapping_add(usize::try_from(perturb).unwrap_or(0)))
                & mask;
        }
    }

    let mut table: Vec<Option<(u64, Uuid)>> = vec![None; 8];
    let mut used = 0_usize;
    for id in ids {
        if table.iter().flatten().any(|(_, existing)| existing == id) {
            continue;
        }
        insert(&mut table, hash(id), *id);
        used += 1;
        let mask = table.len() - 1;
        if used * 5 >= mask * 3 {
            let minimum = if used > 50_000 { used * 2 } else { used * 4 };
            let mut size = 8;
            while size <= minimum {
                size <<= 1;
            }
            let old = std::mem::replace(&mut table, vec![None; size]);
            for (hash, id) in old.into_iter().flatten() {
                insert(&mut table, hash, id);
            }
        }
    }
    table.into_iter().flatten().map(|(_, id)| id).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_drop_digits_and_punctuation() {
        assert_eq!(counterparty_key(Some("ACME GmbH 4711"), None), "acme gmbh");
        assert_eq!(counterparty_key(Some(""), Some("Name 1")), "name");
        assert_eq!(counterparty_key(None, None), "");
        assert_eq!(counterparty_key(Some("1234 / 5678 !!!"), None), "");
        assert_eq!(
            counterparty_key(Some("Café-Crème № 7"), None),
            "cafe creme no"
        );
        assert_eq!(counterparty_key(Some("a_b"), None), "a_b");
    }

    #[test]
    fn medians_are_low() {
        assert_eq!(median_low(&[3, 1, 2, 4]), Some(2));
        assert_eq!(median_low(&[5]), Some(5));
        assert_eq!(median_low::<i64>(&[]), None);
    }
}
