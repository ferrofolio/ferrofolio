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
        .map(|(day, (_, value))| HistoryPoint { day, value })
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
        (Some(p), Some(day)) => vec![HistoryPoint { day, value: p.amount }],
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

    if kind == AccountKind::Brokerage {
        let positions: Vec<(String, Option<String>)> =
            sqlx::query_as("SELECT quantity, instrument_id FROM holdings WHERE account_id = ?")
                .bind(account_id.to_string())
                .fetch_all(&state.db)
                .await?;
        if !positions.is_empty() {
            let points = positions_value(&state.db, account_id, currency).await?;
            if !points.is_empty() {
                return Ok(Json(History {
                    currency,
                    source: HistorySource::Positions,
                    points,
                }));
            }
        }
    }

    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT as_of, amount FROM balances WHERE account_id = ? ORDER BY as_of")
            .bind(account_id.to_string())
            .fetch_all(&state.db)
            .await?;
    let points = rows
        .iter()
        .map(|(d, a)| {
            Ok(HistoryPoint {
                day: day(d)?,
                value: dec(a)?,
            })
        })
        .collect::<ApiResult<_>>()?;
    Ok(Json(History {
        currency,
        source: HistorySource::Balances,
        points,
    }))
}

/// Sum of quantity × price over the positions of a securities account.
///
/// From the first day any position has a quote; a position without a
/// quote on a day counts with its last known price, and before its first
/// quote with its first one.
async fn positions_value(db: &SqlitePool, account: Uuid, currency: Currency) -> ApiResult<Vec<HistoryPoint>> {
    let positions: Vec<(String, Option<String>, Option<String>)> =
        sqlx::query_as("SELECT quantity, instrument_id, price FROM holdings WHERE account_id = ?")
            .bind(account.to_string())
            .fetch_all(db)
            .await?;
    let rates = Rates::load(db).await?;
    let mut series = Vec::new();
    for (quantity, instrument, manual) in positions {
        let quantity = dec(&quantity)?;
        let points = match &instrument {
            Some(i) => price_series(db, &rates, i, currency).await?,
            None => Vec::new(),
        };
        let fallback = manual.as_deref().map(dec).transpose()?;
        series.push((quantity, points, fallback));
    }
    let days: std::collections::BTreeSet<NaiveDate> = series
        .iter()
        .flat_map(|(_, p, _)| p.iter().map(|p| p.day))
        .collect();
    let mut cursors = vec![0usize; series.len()];
    let mut out = Vec::with_capacity(days.len());
    for d in days {
        let mut total = Decimal::ZERO;
        for (i, (quantity, points, fallback)) in series.iter().enumerate() {
            while cursors[i] + 1 < points.len() && points[cursors[i] + 1].day <= d {
                cursors[i] += 1;
            }
            let price = points.get(cursors[i]).map(|p| p.value).or(*fallback);
            if let Some(price) = price {
                total += quantity * price;
            }
        }
        out.push(HistoryPoint {
            day: d,
            value: total.round_dp(2).normalize(),
        });
    }
    Ok(out)
}
