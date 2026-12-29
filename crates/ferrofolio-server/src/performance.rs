//! Performance of the securities: TTWROR and XIRR per position, per
//! securities account and for the portfolio as a whole.
//!
//! Values come from the same daily series as the charts (quotes times the
//! quantity held each day); payments from the transactions: buys incl. fees
//! are money paid in, sales and dividends after fees and taxes money taken
//! out.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use axum::Json;
use axum::extract::{Path, Query, State};
use chrono::{Datelike, Months, NaiveDate};
use ferrofolio_core::performance::{Performance, percent, performance};
use ferrofolio_core::{Action, Currency, Money};
use ferrofolio_types::portfolio::{
    AccountPerformance, HoldingPerformance, PerformanceMetrics, PerformanceRange, PortfolioPerformance,
    Transaction, TransactionKind,
};
use rust_decimal::Decimal;
use serde::Deserialize;
use sqlx::SqlitePool;
use utoipa::IntoParams;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiResult, AppError};
use crate::history::{Rates, position_values};
use crate::portfolios::{authorize, base_currency};
use crate::util::parse_uuid;

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(routes!(portfolio_performance))
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct PerformanceQuery {
    /// `1m`, `3m`, `6m`, `ytd`, `1y`, `3y`, `5y` or `max` (default).
    #[param(value_type = Option<String>)]
    range: Option<PerformanceRange>,
    /// Only these accounts, as ids separated by commas; all of them when
    /// left out.
    accounts: Option<String>,
}

/// The ids in `accounts`, each of them an account of the portfolio.
async fn chosen_accounts(
    db: &SqlitePool,
    portfolio: Uuid,
    accounts: Option<&str>,
) -> ApiResult<Option<HashSet<Uuid>>> {
    let Some(list) = accounts else {
        return Ok(None);
    };
    let ids = list
        .split(',')
        .map(Uuid::parse_str)
        .collect::<Result<HashSet<_>, _>>()
        .map_err(|_| AppError::invalid("accounts must be account ids separated by commas"))?;
    let known: Vec<String> = sqlx::query_scalar("SELECT id FROM accounts WHERE portfolio_id = ?")
        .bind(portfolio.to_string())
        .fetch_all(db)
        .await?;
    let known: HashSet<Uuid> = known.iter().map(|id| parse_uuid(id)).collect::<Result<_, _>>()?;
    if !ids.is_subset(&known) {
        return Err(AppError::NotFound("account"));
    }
    Ok(Some(ids))
}

/// First day of the period, `None` for all of it.
pub fn range_start(range: PerformanceRange, today: NaiveDate) -> Option<NaiveDate> {
    let months = |n| today.checked_sub_months(Months::new(n));
    match range {
        PerformanceRange::OneMonth => months(1),
        PerformanceRange::ThreeMonths => months(3),
        PerformanceRange::SixMonths => months(6),
        PerformanceRange::YearToDate => NaiveDate::from_ymd_opt(today.year(), 1, 1)?.pred_opt(),
        PerformanceRange::OneYear => months(12),
        PerformanceRange::ThreeYears => months(36),
        PerformanceRange::FiveYears => months(60),
        PerformanceRange::Max => None,
    }
}

/// A transaction as a payment into (+) or out of (−) the position, `None` if
/// it is too large to represent.
fn flow(t: &Transaction) -> Option<(NaiveDate, Decimal)> {
    let fees = t.fees.map_or(Decimal::ZERO, |f| f.amount);
    let taxes = t.taxes.map_or(Decimal::ZERO, |x| x.amount);
    let amount = match t.kind {
        TransactionKind::Buy => t.amount.amount.checked_add(fees)?.checked_add(taxes)?,
        TransactionKind::Sell | TransactionKind::Dividend => {
            -t.amount.amount.checked_sub(fees)?.checked_sub(taxes)?
        }
    };
    Some((t.day, amount))
}

fn metrics(p: &Performance, currency: Currency) -> PerformanceMetrics {
    let money = |a: Decimal| Money::new(a.round_dp(2).normalize(), currency);
    PerformanceMetrics {
        from: p.from,
        to: p.to,
        start_value: money(p.start_value),
        end_value: money(p.end_value),
        net_inflow: money(p.net_inflow),
        gain: money(p.gain),
        ttwror: p.ttwror.and_then(percent),
        ttwror_annualized: p.ttwror_annualized().and_then(percent),
        xirr: p.xirr.and_then(percent),
    }
}

/// One series with its payments, in its own currency.
struct Series {
    currency: Currency,
    values: Vec<(NaiveDate, Decimal)>,
    flows: Vec<(NaiveDate, Decimal)>,
}

impl Series {
    /// For adding up: a series whose first value was not paid in on its
    /// first day (a position entered without its purchases) gets that value
    /// as a payment, so it does not count as a gain of the whole.
    fn with_opening_flow(mut self) -> Self {
        if let Some((first, value)) = self.values.iter().find(|(_, v)| !v.is_zero()).copied()
            && !self.flows.iter().any(|(d, _)| *d <= first)
        {
            self.flows.push((first, value));
        }
        self
    }

    /// The last value still holds today, so a position whose quotes stopped
    /// ends on the same day as the others.
    fn until(mut self, today: NaiveDate) -> Self {
        if let Some((last, value)) = self.values.last().copied()
            && last < today
        {
            self.values.push((today, value));
        }
        self
    }
}

/// Adds series up in `base`: each counts with its last value on every day,
/// payments are converted on their day. Days without a rate are left out.
/// `None` if any sum is too large to represent: without that day, the next
/// one would count from an older value and with payments that are not in it.
fn combine(all: &[Option<Series>], base: Currency, rates: &Rates) -> Option<Series> {
    let all: Vec<&Series> = all.iter().map(Option::as_ref).collect::<Option<_>>()?;
    // The outer `None`: there is a rate, but the result is too large.
    let convert = |amount: Decimal, from: Currency, day: NaiveDate| {
        let rate = |v| rates.convert(v, from.as_str(), base.as_str(), day);
        let converted = rate(amount);
        (converted.is_some() || rate(Decimal::ONE).is_none()).then_some(converted)
    };
    let days: BTreeSet<NaiveDate> = all.iter().flat_map(|s| s.values.iter().map(|v| v.0)).collect();
    let mut values = Vec::with_capacity(days.len());
    for d in days {
        let mut total = Decimal::ZERO;
        let mut known = true;
        for s in &all {
            let Some((_, v)) = s.values.iter().rev().find(|(day, _)| *day <= d) else {
                continue;
            };
            match convert(*v, s.currency, d)? {
                Some(v) => total = total.checked_add(v)?,
                None => known = false,
            }
        }
        if known {
            values.push((d, total));
        }
    }
    let mut flows = Vec::new();
    for s in all {
        for (d, f) in &s.flows {
            if let Some(f) = convert(*f, s.currency, *d)? {
                flows.push((*d, f));
            }
        }
    }
    Some(Series {
        currency: base,
        values,
        flows,
    })
}

fn series(
    points: Vec<ferrofolio_types::portfolio::HistoryPoint>,
    ledger: &[Transaction],
    currency: Currency,
) -> Option<Series> {
    Some(Series {
        currency,
        values: points.into_iter().map(|p| (p.day, p.value)).collect(),
        flows: ledger.iter().map(flow).collect::<Option<_>>()?,
    })
}

/// TTWROR and XIRR of the securities: in all, per securities account and
/// per position. Archived accounts are left out.
#[utoipa::path(
    get,
    path = "/api/v1/portfolios/{id}/performance",
    tag = "investments",
    params(("id" = Uuid, Path, description = "Portfolio id"), PerformanceQuery),
    responses(
        (status = 200, description = "Performance", body = PortfolioPerformance),
        (status = 404, description = "No such portfolio or account", body = ferrofolio_types::ApiError),
        (status = 422, description = "Malformed account ids", body = ferrofolio_types::ApiError)
    ),
    security(("session" = []))
)]
pub async fn portfolio_performance(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Query(q): Query<PerformanceQuery>,
) -> ApiResult<Json<PortfolioPerformance>> {
    authorize(&state.db, id, &user, Action::Read).await?;
    let range = q.range.unwrap_or_default();
    let today = chrono::Utc::now().date_naive();
    let from = range_start(range, today);
    let chosen = chosen_accounts(&state.db, id, q.accounts.as_deref()).await?;
    let base = base_currency(&state.db, id).await?;
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT h.id, a.id, a.currency FROM holdings h JOIN accounts a ON a.id = h.account_id
         WHERE a.portfolio_id = ? AND a.archived = 0 ORDER BY a.id, h.id",
    )
    .bind(id.to_string())
    .fetch_all(&state.db)
    .await?;
    let mut by_account: BTreeMap<Uuid, (Currency, Vec<Uuid>)> = BTreeMap::new();
    for (holding, account, currency) in rows {
        let account = parse_uuid(&account)?;
        if chosen.as_ref().is_some_and(|c| !c.contains(&account)) {
            continue;
        }
        let currency: Currency = currency
            .parse()
            .map_err(|e| AppError::Internal(anyhow::anyhow!("bad currency in database: {e}")))?;
        by_account
            .entry(account)
            .or_insert_with(|| (currency, Vec::new()))
            .1
            .push(parse_uuid(&holding)?);
    }

    let rates = Rates::load(&state.db).await?;
    let whole = |parts: &[Option<Series>], currency| {
        let sum = combine(parts, currency, &rates)?;
        performance(&sum.values, &sum.flows, from)
    };
    let mut accounts = Vec::new();
    let mut holdings = Vec::new();
    let mut all = Vec::new();
    for (account_id, (currency, ids)) in by_account {
        // The account is the sum of its positions, each with its own
        // opening payment, so a position entered without its purchases
        // does not turn into gain when another one is bought.
        let mut parts = Vec::new();
        for holding_id in ids {
            let (points, ledger) = position_values(&state, account_id, currency, Some(holding_id)).await?;
            let s = series(points, &ledger, currency).map(|s| s.until(today));
            if let Some(p) = s.as_ref().and_then(|s| performance(&s.values, &s.flows, from)) {
                holdings.push(HoldingPerformance {
                    holding_id,
                    account_id,
                    metrics: metrics(&p, currency),
                });
            }
            parts.push(s.map(Series::with_opening_flow));
        }
        if let Some(p) = whole(&parts, currency) {
            accounts.push(AccountPerformance {
                account_id,
                metrics: metrics(&p, currency),
            });
        }
        all.extend(parts);
    }
    let total = whole(&all, base).map(|p| metrics(&p, base));
    Ok(Json(PortfolioPerformance {
        range,
        total,
        accounts,
        holdings,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_too_large_to_represent_are_not_left_out_silently() {
        let day = |d| NaiveDate::from_ymd_opt(2026, 12, d).unwrap();
        let currency: Currency = "EUR".parse().unwrap();
        let series = |values| {
            Some(Series {
                currency,
                values,
                flows: Vec::new(),
            })
        };
        let huge = series(vec![(day(1), Decimal::ONE), (day(2), Decimal::MAX)]);
        let one = series(vec![(day(1), Decimal::ONE)]);
        let sum = |all: &[Option<Series>]| combine(all, currency, &Rates::default());
        assert!(sum(&[huge, one]).is_none());
    }

    #[test]
    fn ranges_end_today() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 20).unwrap();
        assert_eq!(
            range_start(PerformanceRange::YearToDate, today),
            NaiveDate::from_ymd_opt(2025, 12, 31)
        );
        assert_eq!(
            range_start(PerformanceRange::OneYear, today),
            NaiveDate::from_ymd_opt(2025, 12, 20)
        );
        assert_eq!(range_start(PerformanceRange::Max, today), None);
    }
}
