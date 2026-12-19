//! Daily series for the detail pages: the price history of a position and
//! the value history of an account.
//!
//! Prices come from the stored market quotes, converted into the account's
//! currency with the ECB rate of that day (or the nearest one known). A
//! position with transactions counts with the quantity it had on each day;
//! one without them with its current quantity.

use std::collections::{BTreeMap, HashMap};
use std::str::FromStr;

use axum::Json;
use axum::extract::{Path, State};
use chrono::NaiveDate;
use ferrofolio_core::{AccountKind, Action, Currency};
use ferrofolio_types::portfolio::{History, HistoryPoint, HistorySource};
use rust_decimal::Decimal;
use sqlx::SqlitePool;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiResult, AppError};
use crate::investments::load_holdings;
use crate::portfolios::authorize;
use crate::util::from_db;

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(holding_history))
        .routes(routes!(account_history))
        .routes(routes!(portfolio_history))
}

fn bad_data(what: &str, e: impl std::fmt::Display) -> AppError {
    AppError::Internal(anyhow::anyhow!("bad {what} in database: {e}"))
}

fn day(s: &str) -> ApiResult<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|e| bad_data("date", e))
}

fn dec(s: &str) -> ApiResult<Decimal> {
    Decimal::from_str(s).map_err(|e| bad_data("amount", e))
}

/// ECB rates by currency and day, for converting on past days.
struct Rates(HashMap<String, BTreeMap<NaiveDate, Decimal>>);

impl Rates {
    async fn load(db: &SqlitePool) -> ApiResult<Self> {
        let rows: Vec<(String, String, String)> = sqlx::query_as("SELECT currency, day, rate FROM fx_rates")
            .fetch_all(db)
            .await?;
        let mut map: HashMap<String, BTreeMap<NaiveDate, Decimal>> = HashMap::new();
        for (currency, d, rate) in rows {
            if let (Ok(d), Ok(rate)) = (day(&d), dec(&rate)) {
                map.entry(currency).or_default().insert(d, rate);
            }
        }
        Ok(Rates(map))
    }

    /// The rate on `on`, else the last one before it, else the first one after.
    fn on(&self, currency: &str, on: NaiveDate) -> Option<Decimal> {
        let series = self.0.get(currency)?;
        series
            .range(..=on)
            .next_back()
            .or_else(|| series.range(on..).next())
            .map(|(_, r)| *r)
    }

    fn convert(&self, amount: Decimal, from: &str, to: &str, on: NaiveDate) -> Option<Decimal> {
        ferrofolio_quotes::fx::convert(amount, from, to, |c| self.on(c, on))
    }
}

/// Daily closes of an instrument in `currency`, oldest first.
///
/// Several providers can have a quote for the same day; the one with the
/// longest history wins, so the line does not jump between venues.
async fn price_series(
    db: &SqlitePool,
    rates: &Rates,
    instrument: &str,
    currency: Currency,
) -> ApiResult<Vec<HistoryPoint>> {
    let rows: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT day, source, close, currency FROM quotes WHERE instrument_id = ? ORDER BY day, time",
    )
    .bind(instrument)
    .fetch_all(db)
    .await?;
    let mut per_source: HashMap<&str, usize> = HashMap::new();
    for r in &rows {
        *per_source.entry(r.1.as_str()).or_default() += 1;
    }
    let rank = |source: &str| per_source.get(source).copied().unwrap_or(0);
    let mut by_day: BTreeMap<NaiveDate, (usize, Decimal)> = BTreeMap::new();
    for (d, source, close, quote_currency) in &rows {
        let d = day(d)?;
        let Some(price) = rates.convert(dec(close)?, quote_currency, currency.as_str(), d) else {
            continue;
        };
        let r = rank(source);
        match by_day.get(&d) {
            Some((best, _)) if *best > r => {}
            _ => {
                by_day.insert(d, (r, price.round_dp(6).normalize()));
            }
        }
    }
    Ok(by_day
        .into_iter()
        .map(|(day, (_, value))| HistoryPoint {
            day,
            value,
            invested: None,
            cost: None,
        })
        .collect())
}

/// Price per unit of a position, day by day.
#[utoipa::path(
    get,
    path = "/api/v1/portfolios/{id}/holdings/{holding_id}/history",
    tag = "investments",
    params(
        ("id" = Uuid, Path, description = "Portfolio id"),
        ("holding_id" = Uuid, Path, description = "Position id")
    ),
    responses((status = 200, description = "Price history in the account's currency", body = History)),
    security(("session" = []))
)]
pub async fn holding_history(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, holding_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<History>> {
    authorize(&state.db, id, &user, Action::Read).await?;
    let holding = load_holdings(&state.db, id, Some(holding_id))
        .await?
        .pop()
        .ok_or(AppError::NotFound("position"))?;
    let currency = holding
        .price
        .or(holding.cost_basis)
        .map(|m| m.currency)
        .unwrap_or(account_currency(&state.db, holding.account_id).await?);
    let instrument: Option<String> = sqlx::query_scalar("SELECT instrument_id FROM holdings WHERE id = ?")
        .bind(holding_id.to_string())
        .fetch_one(&state.db)
        .await?;
    let points = match instrument {
        Some(i) => {
            let rates = Rates::load(&state.db).await?;
            price_series(&state.db, &rates, &i, currency).await?
        }
        None => Vec::new(),
    };
    if !points.is_empty() {
        return Ok(Json(History {
            currency,
            source: HistorySource::Quotes,
            points,
        }));
    }
    let points = match (holding.price, holding.price_as_of) {
        (Some(p), Some(day)) => vec![HistoryPoint {
            day,
            value: p.amount,
            invested: None,
            cost: None,
        }],
        _ => Vec::new(),
    };
    Ok(Json(History {
        currency,
        source: HistorySource::Manual,
        points,
    }))
}

async fn account_currency(db: &SqlitePool, account: Uuid) -> ApiResult<Currency> {
    let c: String = sqlx::query_scalar("SELECT currency FROM accounts WHERE id = ?")
        .bind(account.to_string())
        .fetch_one(db)
        .await?;
    c.parse().map_err(|e| bad_data("currency", e))
}

/// Value of an account, day by day: its recorded balances, or for a
/// securities account with positions the sum of their values.
#[utoipa::path(
    get,
    path = "/api/v1/portfolios/{id}/accounts/{account_id}/history",
    tag = "accounts",
    params(
        ("id" = Uuid, Path, description = "Portfolio id"),
        ("account_id" = Uuid, Path, description = "Account id")
    ),
    responses((status = 200, description = "Value history in the account's currency", body = History)),
    security(("session" = []))
)]
pub async fn account_history(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, account_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<History>> {
    authorize(&state.db, id, &user, Action::Read).await?;
    let row: Option<(String, String)> =
        sqlx::query_as("SELECT kind, currency FROM accounts WHERE id = ? AND portfolio_id = ?")
            .bind(account_id.to_string())
            .bind(id.to_string())
            .fetch_optional(&state.db)
            .await?;
    let (kind, currency) = row.ok_or(AppError::NotFound("account"))?;
    let kind: AccountKind = from_db(&kind)?;
    let currency: Currency = currency.parse().map_err(|e| bad_data("currency", e))?;
    Ok(Json(account_series(&state.db, account_id, kind, currency).await?))
}

/// The value history of one account; see [`account_history`].
async fn account_series(
    db: &SqlitePool,
    account_id: Uuid,
    kind: AccountKind,
    currency: Currency,
) -> ApiResult<History> {
    if kind == AccountKind::Brokerage {
        let positions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM holdings WHERE account_id = ?")
            .bind(account_id.to_string())
            .fetch_one(db)
            .await?;
        if positions > 0 {
            let points = positions_value(db, account_id, currency).await?;
            if !points.is_empty() {
                return Ok(History {
                    currency,
                    source: HistorySource::Positions,
                    points,
                });
            }
        }
    }

    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT as_of, amount FROM balances WHERE account_id = ? ORDER BY as_of")
            .bind(account_id.to_string())
            .fetch_all(db)
            .await?;
    let points = rows
        .iter()
        .map(|(d, a)| {
            Ok(HistoryPoint {
                day: day(d)?,
                value: dec(a)?,
                invested: None,
                cost: None,
            })
        })
        .collect::<ApiResult<_>>()?;
    Ok(History {
        currency,
        source: HistorySource::Balances,
        points,
    })
}

/// Net worth of a portfolio, day by day: every account that is not
/// archived, in the portfolio's base currency. Each account counts with its
/// last known value; before its first one with nothing. `invested` is the
/// cash plus the purchase cost of the positions, so the net worth above it
/// is a gain.
#[utoipa::path(
    get,
    path = "/api/v1/portfolios/{id}/history",
    tag = "accounts",
    params(("id" = Uuid, Path, description = "Portfolio id")),
    responses((status = 200, description = "Net worth history in the base currency", body = History)),
    security(("session" = []))
)]
pub async fn portfolio_history(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<History>> {
    authorize(&state.db, id, &user, Action::Read).await?;
    let base = crate::portfolios::base_currency(&state.db, id).await?;
    let accounts: Vec<(String, String, String)> =
        sqlx::query_as("SELECT id, kind, currency FROM accounts WHERE portfolio_id = ? AND archived = 0")
            .bind(id.to_string())
            .fetch_all(&state.db)
            .await?;
    let rates = Rates::load(&state.db).await?;
    let mut all = Vec::new();
    for (account, kind, currency) in accounts {
        let account = Uuid::parse_str(&account).map_err(|e| bad_data("id", e))?;
        let currency: Currency = currency.parse().map_err(|e| bad_data("currency", e))?;
        let history = account_series(&state.db, account, from_db(&kind)?, currency).await?;
        all.push(history);
    }
    let days: std::collections::BTreeSet<NaiveDate> =
        all.iter().flat_map(|h| h.points.iter().map(|p| p.day)).collect();
    let mut cursors = vec![None::<usize>; all.len()];
    let mut points = Vec::with_capacity(days.len());
    for d in days {
        let (mut value, mut invested, mut cost) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
        for (i, h) in all.iter().enumerate() {
            while cursors[i].map_or(0, |c| c + 1) < h.points.len()
                && h.points[cursors[i].map_or(0, |c| c + 1)].day <= d
            {
                cursors[i] = Some(cursors[i].map_or(0, |c| c + 1));
            }
            let Some(p) = cursors[i].map(|c| &h.points[c]) else {
                continue;
            };
            let from = h.currency.as_str();
            let convert = |v: Decimal| rates.convert(v, from, base.as_str(), d).unwrap_or(v);
            value += convert(p.value);
            invested += convert(p.invested.unwrap_or(p.value));
            cost += p.invested.map(convert).unwrap_or_default();
        }
        points.push(HistoryPoint {
            day: d,
            value: value.round_dp(2).normalize(),
            invested: Some(invested.round_dp(2).normalize()),
            cost: Some(cost.round_dp(2).normalize()),
        });
    }
    Ok(Json(History {
        currency: base,
        source: HistorySource::NetWorth,
        points,
    }))
}

/// id, quantity, instrument, manual price, cost basis.
type PositionRow = (String, String, Option<String>, Option<String>, Option<String>);

/// Sum of quantity × price over the positions of a securities account,
/// and what was invested in them.
///
/// From the first day any position has a quote; a position without a
/// quote on a day counts with its last known price, and before its first
/// quote with its first one. A position with transactions counts with the
/// quantity and cost it had that day, one without with today's.
async fn positions_value(db: &SqlitePool, account: Uuid, currency: Currency) -> ApiResult<Vec<HistoryPoint>> {
    let positions: Vec<PositionRow> = sqlx::query_as(
        "SELECT id, quantity, instrument_id, price, cost_basis FROM holdings WHERE account_id = ?",
    )
    .bind(account.to_string())
    .fetch_all(db)
    .await?;
    let rates = Rates::load(db).await?;
    struct Series {
        quantity: Decimal,
        cost: Decimal,
        changes: Vec<(NaiveDate, Decimal)>,
        costs: Vec<(NaiveDate, Decimal)>,
        points: Vec<HistoryPoint>,
        fallback: Option<Decimal>,
    }
    let mut series = Vec::new();
    for (id, quantity, instrument, manual, cost) in positions {
        series.push(Series {
            quantity: dec(&quantity)?,
            cost: cost.as_deref().map(dec).transpose()?.unwrap_or_default(),
            changes: crate::transactions::quantity_changes(db, &id).await?,
            costs: cost_steps(db, &id, currency).await?,
            points: match &instrument {
                Some(i) => price_series(db, &rates, i, currency).await?,
                None => Vec::new(),
            },
            fallback: manual.as_deref().map(dec).transpose()?,
        });
    }
    let days: std::collections::BTreeSet<NaiveDate> = series
        .iter()
        .flat_map(|s| {
            // Trade days too, so positions without quotes still show up.
            s.points
                .iter()
                .map(|p| p.day)
                .chain(s.changes.iter().map(|c| c.0))
        })
        .collect();
    let mut cursors = vec![0usize; series.len()];
    let mut out = Vec::with_capacity(days.len());
    for d in days {
        let mut total = Decimal::ZERO;
        let mut invested = Decimal::ZERO;
        for (i, s) in series.iter().enumerate() {
            while cursors[i] + 1 < s.points.len() && s.points[cursors[i] + 1].day <= d {
                cursors[i] += 1;
            }
            let (quantity, cost) = if s.changes.is_empty() {
                (s.quantity, s.cost)
            } else {
                (
                    s.changes
                        .iter()
                        .filter(|(day, _)| *day <= d)
                        .map(|(_, q)| *q)
                        .sum(),
                    s.costs
                        .iter()
                        .rev()
                        .find(|(day, _)| *day <= d)
                        .map_or(Decimal::ZERO, |(_, c)| *c),
                )
            };
            invested += cost;
            let price = s.points.get(cursors[i]).map(|p| p.value).or(s.fallback);
            if let Some(price) = price {
                total += quantity * price;
            }
        }
        out.push(HistoryPoint {
            day: d,
            value: total.round_dp(2).normalize(),
            invested: Some(invested.round_dp(2).normalize()),
            cost: None,
        });
    }
    Ok(out)
}

/// Cost basis of a position after each of its transactions, by day.
async fn cost_steps(
    db: &SqlitePool,
    holding: &str,
    currency: Currency,
) -> ApiResult<Vec<(NaiveDate, Decimal)>> {
    let Ok(id) = Uuid::parse_str(holding) else {
        return Ok(Vec::new());
    };
    let list = crate::transactions::load(db, id, currency).await?;
    Ok((0..list.len())
        .filter_map(|i| {
            let t = crate::transactions::totals(&list[..=i]).ok()?;
            Some((list[i].day, t.cost))
        })
        .collect())
}
