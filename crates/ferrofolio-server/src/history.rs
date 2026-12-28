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
use ferrofolio_core::{Action, Currency};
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
#[derive(Default)]
pub(crate) struct Rates(HashMap<String, BTreeMap<NaiveDate, Decimal>>);

impl Rates {
    pub(crate) async fn load(db: &SqlitePool) -> ApiResult<Self> {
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

    pub(crate) fn convert(&self, amount: Decimal, from: &str, to: &str, on: NaiveDate) -> Option<Decimal> {
        ferrofolio_quotes::fx::convert(amount, from, to, |c| self.on(c, on))
    }
}

/// The first day whose quotes count for a position: the configured days
/// before it was added, or its first trade. Quotes can go back further for
/// other positions of the same instrument.
async fn quotes_from(
    db: impl sqlx::SqliteExecutor<'_>,
    holding: Uuid,
    history_days: u32,
) -> ApiResult<String> {
    Ok(sqlx::query_scalar(
        "SELECT MIN(date(h.created_at, ?), COALESCE((SELECT MIN(day) FROM transactions WHERE holding_id = h.id), '9999'))
         FROM holdings h WHERE h.id = ?",
    )
    .bind(format!("-{history_days} days"))
    .bind(holding.to_string())
    .fetch_one(db)
    .await?)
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
    from: &str,
) -> ApiResult<Vec<HistoryPoint>> {
    let rows: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT day, source, close, currency FROM quotes WHERE instrument_id = ? AND day >= ?
         ORDER BY day, time",
    )
    .bind(instrument)
    .bind(from)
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
                // Full precision: tiny unit prices times large quantities still add up.
                by_day.insert(d, (r, price.normalize()));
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
    let holding = load_holdings(&mut *state.db.acquire().await?, id, Some(holding_id))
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
    let auto = holding.price_mode == ferrofolio_types::portfolio::PriceMode::Auto;
    let points = match instrument.filter(|_| auto) {
        Some(i) => {
            let rates = Rates::load(&state.db).await?;
            let from = quotes_from(&state.db, holding_id, state.config.quotes.history_days).await?;
            price_series(&state.db, &rates, &i, currency, &from).await?
        }
        None => Vec::new(),
    };
    if !points.is_empty() {
        let mut points = points;
        // A manual price newer than the cached quotes is the current price,
        // as in the holding itself.
        if holding.price_source.as_deref() == Some("manual")
            && let (Some(p), Some(day)) = (holding.price, holding.price_as_of)
            && points.last().is_some_and(|l| l.day < day)
        {
            points.push(HistoryPoint {
                day,
                value: p.amount,
                invested: None,
                cost: None,
            });
        }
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
    let row: Option<(String,)> =
        sqlx::query_as("SELECT currency FROM accounts WHERE id = ? AND portfolio_id = ?")
            .bind(account_id.to_string())
            .bind(id.to_string())
            .fetch_optional(&state.db)
            .await?;
    let (currency,) = row.ok_or(AppError::NotFound("account"))?;
    let currency: Currency = currency.parse().map_err(|e| bad_data("currency", e))?;
    Ok(Json(account_series(&state, account_id, currency).await?))
}

/// The value history of one account; see [`account_history`].
async fn account_series(state: &AppState, account_id: Uuid, currency: Currency) -> ApiResult<History> {
    let db = &state.db;
    // Like the current valuation: an account with positions, of any kind,
    // is worth what its positions are worth.
    {
        let positions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM holdings WHERE account_id = ?")
            .bind(account_id.to_string())
            .fetch_one(db)
            .await?;
        if positions > 0 {
            let (points, _) = position_values(state, account_id, currency, None).await?;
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
    let accounts: Vec<(String, String)> =
        sqlx::query_as("SELECT id, currency FROM accounts WHERE portfolio_id = ? AND archived = 0")
            .bind(id.to_string())
            .fetch_all(&state.db)
            .await?;
    let rates = Rates::load(&state.db).await?;
    let mut all = Vec::new();
    for (account, currency) in accounts {
        let account = Uuid::parse_str(&account).map_err(|e| bad_data("id", e))?;
        let currency: Currency = currency.parse().map_err(|e| bad_data("currency", e))?;
        let history = account_series(&state, account, currency).await?;
        all.push(history);
    }
    let days: std::collections::BTreeSet<NaiveDate> =
        all.iter().flat_map(|h| h.points.iter().map(|p| p.day)).collect();
    let mut cursors = vec![None::<usize>; all.len()];
    let mut points = Vec::with_capacity(days.len());
    for d in days {
        let (mut value, mut invested, mut cost) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
        let mut convertible = true;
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
            // Without an exchange rate for the day the total is unknown;
            // an unconverted amount must not be added as base currency.
            let convert = |v: Decimal| rates.convert(v, from, base.as_str(), d);
            match (
                convert(p.value),
                convert(p.invested.unwrap_or(p.value)),
                p.invested.map(convert),
            ) {
                (Some(v), Some(inv), c) if c.is_none_or(|c| c.is_some()) => {
                    add(&mut value, v)?;
                    add(&mut invested, inv)?;
                    add(&mut cost, c.flatten().unwrap_or_default())?;
                }
                _ => convertible = false,
            }
        }
        if !convertible {
            continue;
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

/// id, quantity, instrument, manual price, cost basis, price mode, manual
/// price date.
type PositionRow = (
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
    Option<String>,
    String,
);

/// Adds without overflowing; amounts too large to sum are a client error,
/// as in the current valuation.
fn add(slot: &mut Decimal, amount: Decimal) -> ApiResult<()> {
    *slot = slot
        .checked_add(amount)
        .ok_or_else(|| AppError::invalid("amounts are too large to add up"))?;
    Ok(())
}

/// Sum of quantity × price over the positions of a securities account,
/// and what was invested in them.
///
/// From the first day any position has a quote; a position without a
/// quote on a day counts with its last known price, and before its first
/// quote with its first one. A position with transactions counts with the
/// quantity and cost it had that day, one without with today's.
///
/// For all positions of the account or only `only`; also returns their
/// transactions, read from the same snapshot.
pub(crate) async fn position_values(
    state: &AppState,
    account: Uuid,
    currency: Currency,
    only: Option<Uuid>,
) -> ApiResult<(Vec<HistoryPoint>, Vec<ferrofolio_types::portfolio::Transaction>)> {
    let db = &state.db;
    let history_days = state.config.quotes.history_days;
    // Positions and their ledgers from one snapshot, so a trade committed
    // in between cannot pair old holding fields with a new ledger.
    let mut snapshot = db.begin().await?;
    let positions: Vec<PositionRow> = sqlx::query_as(
        "SELECT id, quantity, instrument_id, price, cost_basis, price_mode, price_as_of, created_at
         FROM holdings WHERE account_id = ? AND (?2 IS NULL OR id = ?2)",
    )
    .bind(account.to_string())
    .bind(only.map(|o| o.to_string()))
    .fetch_all(&mut *snapshot)
    .await?;
    let rates = Rates::load(db).await?;
    struct Series {
        quantity: Decimal,
        cost: Decimal,
        changes: Vec<(NaiveDate, Decimal)>,
        costs: Vec<(NaiveDate, Decimal)>,
        points: Vec<HistoryPoint>,
        fallback: Option<Decimal>,
        fallback_day: Option<NaiveDate>,
        created: Option<NaiveDate>,
    }
    let mut series = Vec::new();
    let mut transactions = Vec::new();
    for (id, quantity, instrument, manual, cost, mode, as_of, created) in positions {
        let id = Uuid::parse_str(&id).map_err(|e| bad_data("id", e))?;
        // Quantity and cost per day from one read of the ledger, so both
        // describe the same set of transactions.
        let ledger = crate::transactions::load(&mut *snapshot, id, currency).await?;
        let auto = from_db::<ferrofolio_types::portfolio::PriceMode>(&mode)?
            == ferrofolio_types::portfolio::PriceMode::Auto;
        let fallback = manual.as_deref().map(dec).transpose()?;
        let fallback_day = as_of
            .as_deref()
            .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok());
        let mut points = match instrument.as_deref().filter(|_| auto) {
            Some(i) => {
                let from = quotes_from(&mut *snapshot, id, history_days).await?;
                price_series(db, &rates, i, currency, &from).await?
            }
            None => Vec::new(),
        };
        // A manual price newer than the last quote takes over from its day,
        // as in the current valuation.
        if let (Some(p), Some(day)) = (fallback, fallback_day)
            && points.last().is_some_and(|l| l.day < day)
        {
            points.push(HistoryPoint {
                day,
                value: p,
                invested: None,
                cost: None,
            });
        }
        transactions.extend(ledger.iter().cloned());
        series.push(Series {
            quantity: dec(&quantity)?,
            cost: cost.as_deref().map(dec).transpose()?.unwrap_or_default(),
            changes: quantity_changes(&ledger),
            costs: cost_steps(&ledger),
            // A manually priced position ignores cached quotes, like the
            // current valuation does.
            points,
            fallback,
            fallback_day,
            created: created
                .get(..10)
                .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok()),
        });
    }
    snapshot.commit().await?;
    let days: std::collections::BTreeSet<NaiveDate> = series
        .iter()
        .flat_map(|s| {
            // Trade days and the manual price's day too, so positions
            // without quotes still show up.
            let manual = s.fallback.and(s.fallback_day).filter(|_| s.points.is_empty());
            // A position valued only at cost starts on the day it was added.
            let baseline = s
                .created
                .filter(|_| s.points.is_empty() && s.changes.is_empty() && manual.is_none());
            s.points
                .iter()
                .map(|p| p.day)
                .chain(s.changes.iter().map(|c| c.0))
                .chain(manual)
                .chain(baseline)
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
            add(&mut invested, cost)?;
            let price = s.points.get(cursors[i]).map(|p| p.value).or(s.fallback);
            // Without a price, or with a product too large to represent, the
            // position counts at cost, as in the current valuation.
            add(
                &mut total,
                price.and_then(|p| quantity.checked_mul(p)).unwrap_or(cost),
            )?;
        }
        out.push(HistoryPoint {
            day: d,
            value: total.round_dp(2).normalize(),
            invested: Some(invested.round_dp(2).normalize()),
            cost: None,
        });
    }
    Ok((out, transactions))
}

/// Quantity changes of a position by day, oldest first.
fn quantity_changes(ledger: &[ferrofolio_types::portfolio::Transaction]) -> Vec<(NaiveDate, Decimal)> {
    use ferrofolio_types::portfolio::TransactionKind;
    ledger
        .iter()
        .filter_map(|t| {
            let q = t.quantity.unwrap_or_default();
            match t.kind {
                TransactionKind::Buy => Some((t.day, q)),
                TransactionKind::Sell => Some((t.day, -q)),
                TransactionKind::Dividend => None,
            }
        })
        .collect()
}

/// Cost basis of a position after each of its transactions, by day.
fn cost_steps(ledger: &[ferrofolio_types::portfolio::Transaction]) -> Vec<(NaiveDate, Decimal)> {
    (0..ledger.len())
        .filter_map(|i| {
            let t = crate::transactions::totals(&ledger[..=i]).ok()?;
            Some((ledger[i].day, t.cost))
        })
        .collect()
}
