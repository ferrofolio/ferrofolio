// SPDX-License-Identifier: AGPL-3.0-only

//! `GET /api/v1/cashflow` and `GET /api/v1/cashflow/recurring`, ported from
//! `ferrofolio/infrastructure/controller/routes/cashflow_summary.py` and
//! `recurring_movements.py`.
//!
//! Amounts are converted with the server's exchange rates (`infra_market::Market`,
//! the rates the exchange-rate route refreshes and stores), as Python converts
//! them with its stored rates; an amount without a rate is left out. Parameters
//! are read in the route's order with its messages; a currency, granularity or
//! type beyond ASCII, which Python upper-cases with its own Unicode tables, is
//! passed on.

use axum::extract::{Request, State};
use axum::http::request::Parts;
use axum::response::Response;
use core_app::ports::ReadError;
use core_app::use_cases::get_cashflow_summary::GetCashflowSummary;
use core_app::use_cases::get_recurring_movements::GetRecurringMovements;
use core_domain::budget::{BudgetComparison, BudgetSummary};
use core_domain::cashflow::{
    ACCOUNT_MOVEMENT_TYPES, CashflowGranularity, CashflowQuery, CashflowSummary, CashflowTotals,
    DEFAULT_RECURRING_LOOKBACK_MONTHS, RecurringMovement, RecurringMovements,
    RecurringMovementsQuery,
};
use core_domain::dates::days_between;
use core_domain::transactions::TxType;
use core_domain::{Dezimal, Uuid, pyuuid};
use infra_db::Database;
use infra_db::auto_contributions::AutoContributionsRepository;
use infra_db::entity::EntityRepository;
use infra_db::ignored_recurring_movements::IgnoredRecurringMovementRepository;
use infra_db::labeling::LabelRepository;
use infra_db::periodic_flows::PeriodicFlowRepository;
use infra_db::transactions::TransactionRepository;
use serde_json::{Value, json};

use crate::app::AppState;
use crate::error::ApiError;
use crate::pycompat::{self, PyInt, repr_str, repr_str_limited};
use crate::routes::database::{self, Reply};
use crate::routes::pyjson::{amount, respond};

pub const PATH: &str = "/api/v1/cashflow";
pub const RECURRING_PATH: &str = "/api/v1/cashflow/recurring";

/// `MAX_CASHFLOW_RANGE_DAYS` of the route.
const MAX_CASHFLOW_RANGE_DAYS: i64 = 3660;
/// The message of werkzeug's `BadRequestKeyError` for `request.args[name]`.
const MISSING_ARGUMENT: &str =
    "400 Bad Request: The browser (or proxy) sent a request that this server could not understand.";

/// A request Rust reads, or one it leaves to Python before reading the database.
#[derive(Debug)]
enum Parsed<T> {
    Query(T),
    PassOn(&'static str),
}

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::InvalidRequest(message.into())
}

fn first(query: &str, name: &str) -> Option<String> {
    pycompat::query_values(query, name).into_iter().next()
}

/// `(request.args.get("currency") or "").strip().upper()`; `None` for a currency
/// beyond ASCII.
fn currency(query: &str) -> Option<String> {
    let raw = first(query, "currency").unwrap_or_default();
    let stripped = pycompat::strip(&raw);
    stripped.is_ascii().then(|| stripped.to_ascii_uppercase())
}

/// `[UUID(e) for e in request.args.getlist("entity")] or None`.
fn entities(query: &str) -> Result<Option<Vec<Uuid>>, ApiError> {
    let mut ids = Vec::new();
    for value in pycompat::query_values(query, "entity") {
        let canonical = pyuuid::parse(&value).map_err(invalid)?;
        ids.push(Uuid::parse_str(&canonical).map_err(|error| invalid(error.to_string()))?);
    }
    Ok((!ids.is_empty()).then_some(ids))
}

/// The cash flow route's reading of `request.args`.
fn parse_cashflow(query: &str) -> Result<Parsed<CashflowQuery>, ApiError> {
    let Some(currency) = currency(query) else {
        return Ok(Parsed::PassOn("a currency beyond ASCII"));
    };
    if currency.is_empty() {
        return Err(invalid("currency is required."));
    }
    let date = |name: &str| -> Result<_, ApiError> {
        let text = first(query, name).ok_or_else(|| invalid(MISSING_ARGUMENT))?;
        pycompat::iso_date(&text).map_err(invalid)
    };
    let from_date = date("from_date")?;
    let to_date = date("to_date")?;
    let entities = entities(query)?;
    let granularity = first(query, "granularity").unwrap_or_else(|| "MONTH".to_owned());
    if !granularity.is_ascii() {
        return Ok(Parsed::PassOn("a granularity beyond ASCII"));
    }
    let granularity = granularity.to_ascii_uppercase();
    let granularity = CashflowGranularity::from_value(&granularity).ok_or_else(|| {
        invalid(format!(
            "{} is not a valid CashflowGranularity",
            repr_str(&granularity)
        ))
    })?;
    if from_date > to_date {
        return Err(invalid("from_date must be before or equal to to_date"));
    }
    if days_between(to_date, from_date) > MAX_CASHFLOW_RANGE_DAYS {
        return Err(invalid("Date range is too large"));
    }
    Ok(Parsed::Query(CashflowQuery {
        currency,
        from_date,
        to_date,
        entities,
        granularity,
    }))
}

/// The recurring movements route's reading of `request.args`.
fn parse_recurring(query: &str) -> Result<Parsed<RecurringMovementsQuery>, ApiError> {
    let Some(currency) = currency(query) else {
        return Ok(Parsed::PassOn("a currency beyond ASCII"));
    };
    if currency.is_empty() {
        return Err(invalid("currency is required."));
    }
    let lookback_months = match first(query, "lookback_months") {
        None => DEFAULT_RECURRING_LOOKBACK_MONTHS,
        Some(text) => match pycompat::py_int(&text) {
            PyInt::Value(value) => value,
            PyInt::Invalid => {
                return Err(invalid(format!(
                    "invalid literal for int() with base 10: {}",
                    repr_str_limited(&text, 200)
                )));
            }
            PyInt::OutOfRange => return Ok(Parsed::PassOn("a lookback beyond 64 bits")),
        },
    };
    let entities = entities(query)?;
    let tx_type = match first(query, "type").filter(|raw| !raw.is_empty()) {
        None => None,
        Some(raw) if !raw.is_ascii() => return Ok(Parsed::PassOn("a type beyond ASCII")),
        Some(raw) => {
            let value = raw.to_ascii_uppercase();
            let tx_type = TxType::from_value(&value)
                .ok_or_else(|| invalid(format!("{} is not a valid TxType", repr_str(&value))))?;
            if !ACCOUNT_MOVEMENT_TYPES.contains(&tx_type) {
                return Err(invalid(format!("Unsupported type {}", tx_type.as_str())));
            }
            Some(tx_type)
        }
    };
    Ok(Parsed::Query(RecurringMovementsQuery {
        currency,
        lookback_months,
        entities,
        r#type: tx_type,
    }))
}

/// `GET /api/v1/cashflow`: the income and expenses of a range.
pub async fn get_cashflow(State(state): State<AppState>, request: Request) -> Response {
    database::serve(&state, request, prepare_cashflow).await
}

/// `GET /api/v1/cashflow/recurring`: the movements that repeat.
pub async fn get_recurring(State(state): State<AppState>, request: Request) -> Response {
    database::serve(&state, request, prepare_recurring).await
}

/// The reply to a use case's result: every error is left to Python, which reads
/// the same data and computes what Rust cannot.
fn reply<T>(result: Result<T, ReadError>, body: impl FnOnce(&T) -> Option<Value>) -> Reply {
    match result {
        Ok(value) => match body(&value) {
            Some(body) => Reply::Answer(respond(&body)),
            None => Reply::PassOn("an amount a float cannot hold".to_owned()),
        },
        Err(ReadError::Unreadable(reason)) => Reply::PassOn(reason),
        Err(ReadError::Failed(error)) => {
            tracing::warn!(%error, "reading the cash flow failed");
            Reply::PassOn("a read that failed".to_owned())
        }
    }
}

fn prepare_cashflow(
    state: &AppState,
    parts: &Parts,
) -> Result<impl FnOnce(&Database) -> Reply + Send + use<>, ApiError> {
    let parsed = parse_cashflow(parts.uri.query().unwrap_or_default())?;
    let rates = state.market.storage.get();
    Ok(move |database: &Database| {
        let query = match parsed {
            Parsed::Query(query) => query,
            Parsed::PassOn(reason) => return Reply::PassOn(reason.to_owned()),
        };
        let transactions = TransactionRepository::new(database);
        let labels = LabelRepository::new(database);
        let entities = EntityRepository::new(database);
        let flows = PeriodicFlowRepository::new(database);
        let contributions = AutoContributionsRepository::new(database);
        let use_case = GetCashflowSummary::new(
            &transactions,
            &labels,
            &entities,
            &flows,
            &contributions,
            &rates,
        );
        reply(use_case.execute(&query), summary_json)
    })
}

fn prepare_recurring(
    state: &AppState,
    parts: &Parts,
) -> Result<impl FnOnce(&Database) -> Reply + Send + use<>, ApiError> {
    let parsed = parse_recurring(parts.uri.query().unwrap_or_default())?;
    let clock = state.clock.clone();
    let rates = state.market.storage.get();
    Ok(move |database: &Database| {
        let query = match parsed {
            Parsed::Query(query) => query,
            Parsed::PassOn(reason) => return Reply::PassOn(reason.to_owned()),
        };
        let transactions = TransactionRepository::new(database);
        let labels = LabelRepository::new(database);
        let entities = EntityRepository::new(database);
        let flows = PeriodicFlowRepository::new(database);
        let ignored = IgnoredRecurringMovementRepository::new(database);
        let use_case = GetRecurringMovements::new(
            &transactions,
            &labels,
            &entities,
            &flows,
            &ignored,
            clock.as_ref(),
            &rates,
        );
        reply(use_case.execute(&query), movements_json)
    })
}

fn optional_amount(value: Option<Dezimal>) -> Option<Value> {
    value.map_or(Some(Value::Null), amount)
}

fn uuid_json(id: Option<Uuid>) -> Value {
    id.map_or(Value::Null, |id| Value::String(id.to_string()))
}

fn totals_json(totals: &CashflowTotals) -> Option<Value> {
    Some(json!({
        "income": amount(totals.income)?,
        "expenses": amount(totals.expenses)?,
        "net": amount(totals.net)?,
        "count": totals.count,
        "savings_rate": optional_amount(totals.savings_rate)?,
    }))
}

fn comparison_json(comparison: &BudgetComparison) -> Option<Value> {
    Some(json!({
        "expected": amount(comparison.expected)?,
        "actual": optional_amount(comparison.actual)?,
        "ratio": optional_amount(comparison.ratio)?,
        "difference": optional_amount(comparison.difference)?,
    }))
}

fn budget_json(budget: &BudgetSummary) -> Option<Value> {
    let by_label = budget
        .by_label
        .iter()
        .map(|row| {
            Some(json!({
                "label_id": row.label_id,
                "flow_type": row.flow_type.value(),
                "comparison": comparison_json(&row.comparison)?,
            }))
        })
        .collect::<Option<Vec<_>>>()?;
    let series = budget
        .series
        .iter()
        .map(|point| {
            Some(json!({
                "period": point.period.to_string(),
                "needs": amount(point.needs)?,
                "wants": amount(point.wants)?,
                "invested": amount(point.invested)?,
                "remainder": amount(point.remainder)?,
            }))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(json!({
        "from_month": budget.from_month.to_string(),
        "to_month": budget.to_month.to_string(),
        "entry_count": budget.entry_count,
        "missing_conversion_count": budget.missing_conversion_count,
        "income": comparison_json(&budget.income)?,
        "expenses": comparison_json(&budget.expenses)?,
        "needs": comparison_json(&budget.needs)?,
        "wants": comparison_json(&budget.wants)?,
        "saved": comparison_json(&budget.saved)?,
        "invested": comparison_json(&budget.invested)?,
        "by_label": by_label,
        "invested_breakdown": {
            "savings": optional_amount(budget.invested_breakdown.savings)?,
            "transactions": optional_amount(budget.invested_breakdown.transactions)?,
        },
        "series": series,
    }))
}

/// `jsonify(CashflowSummary)`.
fn summary_json(summary: &CashflowSummary) -> Option<Value> {
    let series = summary
        .series
        .iter()
        .map(|point| {
            let by_label = point
                .expenses_by_label
                .iter()
                .map(|row| {
                    Some(json!({
                        "label_id": uuid_json(row.label_id),
                        "amount": amount(row.amount)?,
                    }))
                })
                .collect::<Option<Vec<_>>>()?;
            Some(json!({
                "period": point.period.to_string(),
                "income": amount(point.income)?,
                "expenses": amount(point.expenses)?,
                "count": point.count,
                "expenses_by_label": by_label,
            }))
        })
        .collect::<Option<Vec<_>>>()?;
    let by_label = summary
        .by_label
        .iter()
        .map(|row| {
            Some(json!({
                "label_id": uuid_json(row.label_id),
                "income": amount(row.income)?,
                "expenses": amount(row.expenses)?,
                "count": row.count,
            }))
        })
        .collect::<Option<Vec<_>>>()?;
    let counterparties = summary
        .top_counterparties
        .iter()
        .map(|row| {
            Some(json!({
                "name": row.name,
                "income": amount(row.income)?,
                "expenses": amount(row.expenses)?,
                "count": row.count,
                "label_ids": row.label_ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
            }))
        })
        .collect::<Option<Vec<_>>>()?;
    let budget = match &summary.budget {
        Some(budget) => budget_json(budget)?,
        None => Value::Null,
    };
    Some(json!({
        "currency": summary.currency,
        "from_date": summary.from_date.to_string(),
        "to_date": summary.to_date.to_string(),
        "totals": totals_json(&summary.totals)?,
        "previous": totals_json(&summary.previous)?,
        "series": series,
        "by_label": by_label,
        "top_counterparties": counterparties,
        "excluded_count": summary.excluded_count,
        "budget": budget,
    }))
}

fn movement_json(movement: &RecurringMovement) -> Option<Value> {
    Some(json!({
        "key": movement.key,
        "name": movement.name,
        "search": movement.search,
        "type": movement.r#type.as_str(),
        "currency": movement.currency,
        "amount": amount(movement.amount)?,
        "average_amount": amount(movement.average_amount)?,
        "max_amount": amount(movement.max_amount)?,
        "variable": movement.variable,
        "frequency": movement.frequency.as_str(),
        "occurrences": movement.occurrences,
        "first_date": movement.first_date.to_string(),
        "last_date": movement.last_date.to_string(),
        "next_date": movement.next_date.to_string(),
        "label_ids": movement.label_ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
        "entity_ids": movement.entity_ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
        "monthly_amount": optional_amount(movement.monthly_amount)?,
        "tracked_flow_id": movement.tracked_flow_id,
        "ignored_id": uuid_json(movement.ignored_id),
    }))
}

/// `jsonify(RecurringMovements)`.
fn movements_json(movements: &RecurringMovements) -> Option<Value> {
    let list = movements
        .movements
        .iter()
        .map(movement_json)
        .collect::<Option<Vec<_>>>()?;
    Some(json!({ "currency": movements.currency, "movements": list }))
}

/// A 400 of the route, for the tests.
#[cfg(test)]
fn message(error: ApiError) -> String {
    match error {
        ApiError::InvalidRequest(message) => message,
        other => panic!("{other:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cashflow_error(query: &str) -> String {
        message(parse_cashflow(query).unwrap_err())
    }

    #[test]
    fn reads_the_cashflow_query_like_the_python_route() {
        let Ok(Parsed::Query(query)) = parse_cashflow(
            "currency=%20eur&from_date=2026-01-01&to_date=2026-01-31&granularity=day",
        ) else {
            panic!("not read");
        };
        assert_eq!(query.currency, "EUR");
        assert_eq!(query.granularity, CashflowGranularity::Day);
        assert_eq!(cashflow_error("from_date=x"), "currency is required.");
        assert_eq!(
            cashflow_error("currency=EUR&to_date=2026-01-01"),
            MISSING_ARGUMENT
        );
        assert_eq!(
            cashflow_error("currency=EUR&from_date=2026-01-01&to_date=2026-01-02&granularity=week"),
            "'WEEK' is not a valid CashflowGranularity"
        );
        assert!(matches!(
            parse_cashflow("currency=%C3%A9&from_date=x"),
            Ok(Parsed::PassOn(_))
        ));
    }

    #[test]
    fn reads_the_recurring_query_like_the_python_route() {
        let error = |query: &str| message(parse_recurring(query).unwrap_err());
        assert_eq!(
            error("currency=EUR&lookback_months=x"),
            "invalid literal for int() with base 10: 'x'"
        );
        assert_eq!(error("currency=EUR&type=fee"), "Unsupported type FEE");
        let Ok(Parsed::Query(query)) = parse_recurring("currency=EUR&type=") else {
            panic!("not read");
        };
        assert_eq!(query.r#type, None);
        assert_eq!(query.lookback_months, DEFAULT_RECURRING_LOOKBACK_MONTHS);
    }
}
