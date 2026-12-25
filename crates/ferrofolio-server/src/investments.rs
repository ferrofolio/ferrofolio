//! Positions in securities accounts (Depot) and savings plans (Sparpläne).
//!
//! Amounts are in the account's currency. Prices are entered by hand for
//! now; plugins (e.g. the Scalable Capital sync) will update them later.

use std::str::FromStr;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::{Datelike, Duration, NaiveDate};
use ferrofolio_core::investment::{AssetClass, valid_isin};
use ferrofolio_core::{Action, Currency, Money, SavingsInterval};
use ferrofolio_types::portfolio::{
    CreateHolding, CreateSavingsPlan, Holding, PriceMode, SavingsPlan, UpdateHolding, UpdateSavingsPlan,
};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use sqlx::{SqliteExecutor, SqlitePool};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiResult, AppError, JsonBody};
use crate::portfolios::authorize;
use crate::util::{clean_name, clean_optional, from_db, parse_uuid, to_db};

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_holdings))
        .routes(routes!(create_holding))
        .routes(routes!(update_holding, delete_holding))
        .routes(routes!(list_plans, create_plan))
        .routes(routes!(update_plan, delete_plan))
}

fn dec(s: &str) -> ApiResult<Decimal> {
    Decimal::from_str(s).map_err(|e| AppError::Internal(anyhow::anyhow!("bad amount in database: {e}")))
}

fn dec_opt(s: Option<String>) -> ApiResult<Option<Decimal>> {
    s.as_deref().map(dec).transpose()
}

fn date(s: &str) -> ApiResult<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .map_err(|e| AppError::Internal(anyhow::anyhow!("bad date in database: {e}")))
}

fn currency(s: &str) -> ApiResult<Currency> {
    s.parse()
        .map_err(|e| AppError::Internal(anyhow::anyhow!("bad currency in database: {e}")))
}

fn today() -> NaiveDate {
    chrono::Utc::now().date_naive()
}

fn clean_isin(isin: Option<&str>) -> ApiResult<Option<String>> {
    let Some(isin) = isin
        .map(|i| i.trim().to_ascii_uppercase())
        .filter(|i| !i.is_empty())
    else {
        return Ok(None);
    };
    if !valid_isin(&isin) {
        return Err(AppError::invalid(format!("{isin} is not a valid ISIN")));
    }
    Ok(Some(isin))
}

/// Largest quantity, price or cost a position may have (10^14): beyond any
/// real holding, and small enough that quantity × price always fits.
const MAX_FIGURE: Decimal = Decimal::from_parts(276_447_232, 23_283, 0, false, 0);

fn non_negative(field: &str, v: Option<Decimal>) -> ApiResult<Option<Decimal>> {
    match v {
        Some(v) if v < Decimal::ZERO => Err(AppError::invalid(format!("{field} must not be negative"))),
        Some(v) if v > MAX_FIGURE => Err(AppError::invalid(format!("{field} is too large"))),
        other => Ok(other.map(|v| v.normalize())),
    }
}

type HoldingRow = (
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
    String,
    Option<String>,
    String,
);

/// Days after which a price counts as stale.
const STALE_DAYS: i64 = 5;

/// Positions of a portfolio, or of one holding when `only` is set. Takes a
/// connection, so a caller can read the positions in the same database
/// transaction as related data.
///
/// In `auto` mode the newest market quote is used when it is at least as
/// recent as the manual price, converted into the account's currency with
/// ECB rates; otherwise the manual price. Each value is also given in the
/// portfolio's base currency.
pub async fn load_holdings(
    db: &mut sqlx::SqliteConnection,
    portfolio_id: Uuid,
    only: Option<Uuid>,
) -> ApiResult<Vec<Holding>> {
    let rows: Vec<HoldingRow> = sqlx::query_as(
        "SELECT h.id, h.account_id, h.name, h.isin, h.symbol, h.asset_class, h.quantity, h.cost_basis,
                h.price, h.price_as_of, h.source, a.currency, h.instrument_id, h.price_mode
         FROM holdings h JOIN accounts a ON a.id = h.account_id
         WHERE a.portfolio_id = ? AND (? IS NULL OR h.id = ?)
         ORDER BY a.name, h.name, h.id",
    )
    .bind(portfolio_id.to_string())
    .bind(only.map(|u| u.to_string()))
    .bind(only.map(|u| u.to_string()))
    .fetch_all(&mut *db)
    .await?;
    let instruments: Vec<String> = rows.iter().filter_map(|r| r.12.clone()).collect();
    let quotes = crate::market::latest_quotes(db, &instruments).await?;
    // Rates convert quotes and give every value in the base currency.
    let rates = if rows.is_empty() {
        Default::default()
    } else {
        crate::market::latest_rates(db).await?
    };
    let base = crate::portfolios::base_currency(db, portfolio_id).await?;
    let today = today();
    rows.into_iter()
        .map(|r| {
            let (
                id,
                account_id,
                name,
                isin,
                symbol,
                class,
                quantity,
                cost,
                price,
                as_of,
                source,
                cur,
                instrument,
                mode,
            ) = r;
            let cur = currency(&cur)?;
            let quantity = dec(&quantity)?;
            let cost_basis = dec_opt(cost)?;
            let manual_price = dec_opt(price)?;
            let manual_day = as_of.as_deref().map(date).transpose()?;
            let price_mode: PriceMode = from_db(&mode)?;
            let quote = instrument
                .as_ref()
                .filter(|_| price_mode == PriceMode::Auto)
                .and_then(|i| quotes.get(i))
                .filter(|q| manual_day.is_none_or(|d| q.day >= d))
                .and_then(|q| {
                    let converted =
                        ferrofolio_quotes::fx::convert(q.close, &q.currency, cur.as_str(), |c| {
                            rates.get(c).copied()
                        })?;
                    // Full precision: rounding here first could turn a tiny
                    // unit price into a visibly wrong position value.
                    Some((q, converted))
                });
            let (price, price_day, price_source, price_time, quoted_price) = match quote {
                Some((q, converted)) => (
                    Some(converted),
                    Some(q.day),
                    Some(q.source.clone()),
                    Some(q.time),
                    (q.currency != cur.as_str())
                        .then(|| {
                            q.currency
                                .parse::<Currency>()
                                .ok()
                                .map(|c| Money::new(q.close, c))
                        })
                        .flatten(),
                ),
                None => (
                    manual_price,
                    manual_day,
                    manual_price.map(|_| "manual".to_owned()),
                    None,
                    None,
                ),
            };
            // Checked: a market price can grow after the inputs were
            // validated; an unrepresentable value counts as unpriced.
            let value = price.and_then(|p| p.checked_mul(quantity)).map(|v| v.round_dp(2));
            let gain = match (value, cost_basis) {
                (Some(v), Some(c)) => v.checked_sub(c),
                _ => None,
            };
            let in_base = |amount: Decimal| {
                ferrofolio_quotes::fx::convert(amount, cur.as_str(), base.as_str(), |c| rates.get(c).copied())
                    .map(|b| Money::new(b.round_dp(2).normalize(), base))
            };
            // Shown price: enough digits for tiny prices, without float noise.
            let price = price.map(|p| p.round_sf(12).unwrap_or(p).normalize());
            let asset_class = from_db(&class)?;
            Ok(Holding {
                id: parse_uuid(&id)?,
                account_id: parse_uuid(&account_id)?,
                instrument: crate::market::instrument_key(isin.as_deref(), symbol.as_deref(), asset_class),
                name,
                isin,
                symbol,
                asset_class,
                quantity,
                cost_basis: cost_basis.map(|c| Money::new(c, cur)),
                price: price.map(|p| Money::new(p, cur)),
                price_as_of: price_day,
                price_mode,
                price_source,
                price_time,
                quoted_price,
                price_stale: price_day.is_some_and(|d| (today - d).num_days() > STALE_DAYS),
                value: value.map(|v| Money::new(v.normalize(), cur)),
                value_base: value.and_then(in_base),
                cost_base: cost_basis.and_then(in_base),
                gain: gain.map(|g| Money::new(g.normalize(), cur)),
                source,
            })
        })
        .collect()
}

/// Positions of all securities accounts in the portfolio.
#[utoipa::path(
    get,
    path = "/api/v1/portfolios/{id}/holdings",
    tag = "investments",
    params(("id" = Uuid, Path, description = "Portfolio id")),
    responses((status = 200, description = "Positions", body = Vec<Holding>)),
    security(("session" = []))
)]
pub async fn list_holdings(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Vec<Holding>>> {
    authorize(&state.db, id, &user, Action::Read).await?;
    Ok(Json(
        load_holdings(&mut *state.db.acquire().await?, id, None).await?,
    ))
}

async fn ensure_account(db: &SqlitePool, portfolio_id: Uuid, account_id: Uuid) -> ApiResult<()> {
    sqlx::query("SELECT 1 FROM accounts WHERE id = ? AND portfolio_id = ?")
        .bind(account_id.to_string())
        .bind(portfolio_id.to_string())
        .fetch_optional(db)
        .await?
        .map(|_| ())
        .ok_or(AppError::NotFound("account"))
}

/// Add a position to an account.
#[utoipa::path(
    post,
    path = "/api/v1/portfolios/{id}/accounts/{account_id}/holdings",
    tag = "investments",
    params(
        ("id" = Uuid, Path, description = "Portfolio id"),
        ("account_id" = Uuid, Path, description = "Securities account")
    ),
    request_body = CreateHolding,
    responses(
        (status = 201, description = "Position added", body = Holding),
        (status = 409, description = "This ISIN is already in the account", body = ferrofolio_types::ApiError)
    ),
    security(("session" = []))
)]
pub async fn create_holding(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, account_id)): Path<(Uuid, Uuid)>,
    JsonBody(req): JsonBody<CreateHolding>,
) -> ApiResult<(StatusCode, Json<Holding>)> {
    authorize(&state.db, id, &user, Action::EditData).await?;
    ensure_account(&state.db, id, account_id).await?;
    let (holding_id, instrument) = insert_holding(&state, account_id, req).await?;
    if let Some(i) = instrument {
        crate::market::refresh_instrument(&state.db, &state.market, i).await;
    }
    let holding = load_holdings(&mut *state.db.acquire().await?, id, Some(holding_id))
        .await?
        .pop()
        .ok_or(AppError::NotFound("holding"))?;
    Ok((StatusCode::CREATED, Json(holding)))
}

/// Validates and adds a position to an account the caller may edit.
/// Returns the instrument whose quotes are to be fetched, if any.
pub(crate) async fn insert_holding(
    state: &AppState,
    account_id: Uuid,
    req: CreateHolding,
) -> ApiResult<(Uuid, Option<Uuid>)> {
    let name = clean_name("name", &req.name, 120)?;
    let quantity = non_negative("quantity", Some(req.quantity))?.unwrap_or_default();
    let cost = non_negative("cost_basis", req.cost_basis)?;
    let price = non_negative("price", req.price)?;
    let as_of = price.map(|_| req.price_as_of.unwrap_or_else(today));
    let isin = clean_isin(req.isin.as_deref())?;
    let symbol = clean_optional("symbol", req.symbol.as_deref(), 20)?;
    let mode = req.price_mode.unwrap_or_default();
    let instrument = crate::market::ensure_instrument(
        &state.db,
        isin.as_deref(),
        symbol.as_deref(),
        req.asset_class,
        &name,
    )
    .await?;
    let holding_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO holdings (id, account_id, name, isin, symbol, asset_class, quantity, cost_basis, price, price_as_of,
                               instrument_id, price_mode)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(holding_id.to_string())
    .bind(account_id.to_string())
    .bind(&name)
    .bind(&isin)
    .bind(&symbol)
    .bind(to_db(&req.asset_class))
    .bind(quantity.to_string())
    .bind(cost.map(|c| c.to_string()))
    .bind(price.map(|p| p.to_string()))
    .bind(as_of.map(|d| d.format("%Y-%m-%d").to_string()))
    .bind(instrument.map(|i| i.to_string()))
    .bind(to_db(&mode))
    .execute(&state.db)
    .await
    .map_err(|e| match AppError::from(e) {
        AppError::Conflict(_) => AppError::Conflict("this ISIN is already in the account".into()),
        other => other,
    })?;
    Ok((holding_id, instrument.filter(|_| mode == PriceMode::Auto)))
}

/// Update a position, e.g. a new price or quantity.
#[utoipa::path(
    patch,
    path = "/api/v1/portfolios/{id}/holdings/{holding_id}",
    tag = "investments",
    params(
        ("id" = Uuid, Path, description = "Portfolio id"),
        ("holding_id" = Uuid, Path, description = "Position id")
    ),
    request_body = UpdateHolding,
    responses((status = 200, description = "Updated position", body = Holding)),
    security(("session" = []))
)]
pub async fn update_holding(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, holding_id)): Path<(Uuid, Uuid)>,
    JsonBody(req): JsonBody<UpdateHolding>,
) -> ApiResult<Json<Holding>> {
    authorize(&state.db, id, &user, Action::EditData).await?;
    let current = load_holdings(&mut *state.db.acquire().await?, id, Some(holding_id))
        .await?
        .pop()
        .ok_or(AppError::NotFound("holding"))?;
    let name = req
        .name
        .as_deref()
        .map(|n| clean_name("name", n, 120))
        .transpose()?;
    let quantity = non_negative("quantity", req.quantity)?;
    let cost = non_negative("cost_basis", req.cost_basis)?;
    let ledger_fields = quantity.is_some() || cost.is_some();
    let price = non_negative("price", req.price)?;
    let as_of = price.map(|_| req.price_as_of.unwrap_or_else(today));
    // Crypto and securities are looked up differently (BTC vs. BTC-EUR), so
    // crossing that line moves the position to the matching instrument. The
    // shared instrument itself stays as it is for everyone else.
    let rebound = match req.asset_class {
        Some(class) if (class == AssetClass::Crypto) != (current.asset_class == AssetClass::Crypto) => {
            crate::market::ensure_instrument(
                &state.db,
                current.isin.as_deref(),
                current.symbol.as_deref(),
                class,
                name.as_deref().unwrap_or(&current.name),
            )
            .await?
        }
        _ => None,
    };
    let updated = sqlx::query(
        "UPDATE holdings SET
            instrument_id = COALESCE(?, instrument_id),
            name = COALESCE(?, name),
            asset_class = COALESCE(?, asset_class),
            quantity = COALESCE(?, quantity),
            cost_basis = COALESCE(?, cost_basis),
            price = COALESCE(?, price),
            price_as_of = COALESCE(?, price_as_of),
            price_mode = COALESCE(?, price_mode)
         WHERE id = ?
           -- Checked in the same statement, so a transaction recorded
           -- meanwhile cannot be overwritten.
           AND (? = 0 OR NOT EXISTS (SELECT 1 FROM transactions t WHERE t.holding_id = holdings.id))",
    )
    .bind(rebound.map(|i| i.to_string()))
    .bind(name)
    .bind(req.asset_class.map(|c| to_db(&c)))
    .bind(quantity.map(|q| q.to_string()))
    .bind(cost.map(|c| c.to_string()))
    .bind(price.map(|p| p.to_string()))
    .bind(as_of.map(|d| d.format("%Y-%m-%d").to_string()))
    .bind(req.price_mode.map(|m| to_db(&m)))
    .bind(holding_id.to_string())
    .bind(ledger_fields)
    .execute(&state.db)
    .await?;
    if updated.rows_affected() == 0 {
        // Either the position is gone, or its ledger blocked the fields.
        let exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM holdings WHERE id = ?)")
            .bind(holding_id.to_string())
            .fetch_one(&state.db)
            .await?;
        return Err(if exists {
            AppError::invalid("quantity and cost basis follow from the transactions of this position")
        } else {
            AppError::NotFound("holding")
        });
    }
    if let Some(i) = rebound
        && req.price_mode.unwrap_or(current.price_mode) == PriceMode::Auto
    {
        crate::market::refresh_instrument(&state.db, &state.market, i).await;
    }
    load_holdings(&mut *state.db.acquire().await?, id, Some(holding_id))
        .await?
        .pop()
        .map(Json)
        .ok_or(AppError::NotFound("holding"))
}

/// Remove a position. Savings plans that bought it stay, unlinked.
#[utoipa::path(
    delete,
    path = "/api/v1/portfolios/{id}/holdings/{holding_id}",
    tag = "investments",
    params(
        ("id" = Uuid, Path, description = "Portfolio id"),
        ("holding_id" = Uuid, Path, description = "Position id")
    ),
    responses((status = 204, description = "Removed")),
    security(("session" = []))
)]
pub async fn delete_holding(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, holding_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    authorize(&state.db, id, &user, Action::EditData).await?;
    let done = sqlx::query(
        "DELETE FROM holdings WHERE id = ? AND account_id IN (SELECT id FROM accounts WHERE portfolio_id = ?)",
    )
    .bind(holding_id.to_string())
    .bind(id.to_string())
    .execute(&state.db)
    .await?;
    if done.rows_affected() == 0 {
        return Err(AppError::NotFound("holding"));
    }
    Ok(StatusCode::NO_CONTENT)
}

/// The next day on or after `from` that the plan runs.
pub fn next_execution(start: NaiveDate, interval: SavingsInterval, day: u8, from: NaiveDate) -> NaiveDate {
    match interval {
        SavingsInterval::Weekly | SavingsInterval::Biweekly => {
            let step = if interval == SavingsInterval::Weekly {
                7
            } else {
                14
            };
            if start >= from {
                return start;
            }
            let behind = (from - start).num_days();
            let steps = (behind + step - 1) / step;
            start + Duration::days(steps * step)
        }
        _ => {
            let step = (12 / interval.per_year().to_i32().unwrap_or(12)).max(1);
            let start_index = start.year() * 12 + start.month0() as i32;
            let mut index = start_index;
            loop {
                let (y, m) = (index.div_euclid(12), index.rem_euclid(12) as u32 + 1);
                let candidate = NaiveDate::from_ymd_opt(y, m, u32::from(day)).expect("day is 1 to 28");
                if candidate >= from && candidate >= start {
                    return candidate;
                }
                index += step;
            }
        }
    }
}

type PlanRow = (
    String,
    String,
    Option<String>,
    String,
    Option<String>,
    String,
    String,
    i64,
    String,
    bool,
    String,
);

pub async fn load_plans(
    db: impl SqliteExecutor<'_>,
    portfolio_id: Uuid,
    only: Option<Uuid>,
) -> ApiResult<Vec<SavingsPlan>> {
    let rows: Vec<PlanRow> = sqlx::query_as(
        "SELECT p.id, p.account_id, p.holding_id, p.name, p.isin, p.amount, p.interval, p.day_of_month,
                p.start_date, p.active, a.currency
         FROM savings_plans p JOIN accounts a ON a.id = p.account_id
         WHERE a.portfolio_id = ? AND (? IS NULL OR p.id = ?)
         ORDER BY p.active DESC, p.name, p.id",
    )
    .bind(portfolio_id.to_string())
    .bind(only.map(|u| u.to_string()))
    .bind(only.map(|u| u.to_string()))
    .fetch_all(db)
    .await?;
    let today = today();
    rows.into_iter()
        .map(|r| {
            let (id, account_id, holding_id, name, isin, amount, interval, day, start, active, cur) = r;
            let cur = currency(&cur)?;
            let amount = dec(&amount)?;
            let interval: SavingsInterval = from_db(&interval)?;
            let day = u8::try_from(day).unwrap_or(1).clamp(1, 28);
            Ok(SavingsPlan {
                id: parse_uuid(&id)?,
                account_id: parse_uuid(&account_id)?,
                holding_id: holding_id.as_deref().map(parse_uuid).transpose()?,
                name,
                isin,
                amount: Money::new(amount, cur),
                interval,
                day_of_month: day,
                active,
                monthly: Money::new(
                    interval
                        .monthly(amount)
                        .ok_or_else(|| anyhow::anyhow!("savings plan amount out of range"))?
                        .normalize(),
                    cur,
                ),
                next_execution: active
                    .then(|| next_execution(date(&start).unwrap_or(today), interval, day, today)),
            })
        })
        .collect()
}

/// Savings plans of the portfolio.
#[utoipa::path(
    get,
    path = "/api/v1/portfolios/{id}/savings-plans",
    tag = "investments",
    params(("id" = Uuid, Path, description = "Portfolio id")),
    responses((status = 200, description = "Savings plans", body = Vec<SavingsPlan>)),
    security(("session" = []))
)]
pub async fn list_plans(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Vec<SavingsPlan>>> {
    authorize(&state.db, id, &user, Action::Read).await?;
    Ok(Json(load_plans(&state.db, id, None).await?))
}

fn check_day(day: Option<u8>) -> ApiResult<Option<u8>> {
    match day {
        Some(d) if !(1..=28).contains(&d) => Err(AppError::invalid("day_of_month must be between 1 and 28")),
        other => Ok(other),
    }
}

/// Largest savings plan amount: far beyond any real plan, and small enough
/// that monthly and yearly figures can never overflow.
const MAX_PLAN_AMOUNT: Decimal = Decimal::from_parts(1_874_919_424, 2_328_306, 0, false, 0); // 10^16

fn positive_amount(v: Decimal) -> ApiResult<Decimal> {
    if v <= Decimal::ZERO {
        return Err(AppError::invalid("the amount must be positive"));
    }
    if v > MAX_PLAN_AMOUNT {
        return Err(AppError::invalid("the amount is too large"));
    }
    Ok(v.normalize())
}

/// Add a savings plan to a securities account.
#[utoipa::path(
    post,
    path = "/api/v1/portfolios/{id}/savings-plans",
    tag = "investments",
    params(("id" = Uuid, Path, description = "Portfolio id")),
    request_body = CreateSavingsPlan,
    responses((status = 201, description = "Savings plan added", body = SavingsPlan)),
    security(("session" = []))
)]
pub async fn create_plan(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    JsonBody(req): JsonBody<CreateSavingsPlan>,
) -> ApiResult<(StatusCode, Json<SavingsPlan>)> {
    authorize(&state.db, id, &user, Action::EditData).await?;
    ensure_account(&state.db, id, req.account_id).await?;
    let amount = positive_amount(req.amount)?;
    let day = check_day(req.day_of_month)?.unwrap_or(1);
    let holding = match req.holding_id {
        Some(hid) => Some(
            load_holdings(&mut *state.db.acquire().await?, id, Some(hid))
                .await?
                .pop()
                .filter(|h| h.account_id == req.account_id)
                .ok_or(AppError::NotFound("holding"))?,
        ),
        None => None,
    };
    let name = match (
        req.name.as_deref().map(str::trim).filter(|n| !n.is_empty()),
        &holding,
    ) {
        (Some(n), _) => clean_name("name", n, 120)?,
        (None, Some(h)) => h.name.clone(),
        (None, None) => return Err(AppError::invalid("name or holding_id is required")),
    };
    let isin = match clean_isin(req.isin.as_deref())? {
        Some(i) => Some(i),
        None => holding.as_ref().and_then(|h| h.isin.clone()),
    };
    let plan_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO savings_plans (id, account_id, holding_id, name, isin, amount, interval, day_of_month, start_date)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(plan_id.to_string())
    .bind(req.account_id.to_string())
    .bind(holding.map(|h| h.id.to_string()))
    .bind(name)
    .bind(isin)
    .bind(amount.to_string())
    .bind(to_db(&req.interval))
    .bind(i64::from(day))
    .bind(today().format("%Y-%m-%d").to_string())
    .execute(&state.db)
    .await?;
    let plan = load_plans(&state.db, id, Some(plan_id))
        .await?
        .pop()
        .ok_or(AppError::NotFound("savings plan"))?;
    Ok((StatusCode::CREATED, Json(plan)))
}

/// Change a savings plan, or pause it with `active: false`.
#[utoipa::path(
    patch,
    path = "/api/v1/portfolios/{id}/savings-plans/{plan_id}",
    tag = "investments",
    params(
        ("id" = Uuid, Path, description = "Portfolio id"),
        ("plan_id" = Uuid, Path, description = "Savings plan id")
    ),
    request_body = UpdateSavingsPlan,
    responses((status = 200, description = "Updated savings plan", body = SavingsPlan)),
    security(("session" = []))
)]
pub async fn update_plan(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, plan_id)): Path<(Uuid, Uuid)>,
    JsonBody(req): JsonBody<UpdateSavingsPlan>,
) -> ApiResult<Json<SavingsPlan>> {
    authorize(&state.db, id, &user, Action::EditData).await?;
    if load_plans(&state.db, id, Some(plan_id)).await?.is_empty() {
        return Err(AppError::NotFound("savings plan"));
    }
    let name = req
        .name
        .as_deref()
        .map(|n| clean_name("name", n, 120))
        .transpose()?;
    let amount = req.amount.map(positive_amount).transpose()?;
    let day = check_day(req.day_of_month)?;
    sqlx::query(
        "UPDATE savings_plans SET
            name = COALESCE(?, name),
            amount = COALESCE(?, amount),
            interval = COALESCE(?, interval),
            day_of_month = COALESCE(?, day_of_month),
            active = COALESCE(?, active)
         WHERE id = ?",
    )
    .bind(name)
    .bind(amount.map(|a| a.to_string()))
    .bind(req.interval.map(|i| to_db(&i)))
    .bind(day.map(i64::from))
    .bind(req.active)
    .bind(plan_id.to_string())
    .execute(&state.db)
    .await?;
    load_plans(&state.db, id, Some(plan_id))
        .await?
        .pop()
        .map(Json)
        .ok_or(AppError::NotFound("savings plan"))
}

/// Delete a savings plan.
#[utoipa::path(
    delete,
    path = "/api/v1/portfolios/{id}/savings-plans/{plan_id}",
    tag = "investments",
    params(
        ("id" = Uuid, Path, description = "Portfolio id"),
        ("plan_id" = Uuid, Path, description = "Savings plan id")
    ),
    responses((status = 204, description = "Deleted")),
    security(("session" = []))
)]
pub async fn delete_plan(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, plan_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    authorize(&state.db, id, &user, Action::EditData).await?;
    let done = sqlx::query(
        "DELETE FROM savings_plans WHERE id = ? AND account_id IN (SELECT id FROM accounts WHERE portfolio_id = ?)",
    )
    .bind(plan_id.to_string())
    .bind(id.to_string())
    .execute(&state.db)
    .await?;
    if done.rows_affected() == 0 {
        return Err(AppError::NotFound("savings plan"));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn schedules_the_next_execution() {
        use SavingsInterval::*;
        let start = d("2026-01-10");
        assert_eq!(
            next_execution(start, Monthly, 15, d("2026-12-18")),
            d("2027-01-15")
        );
        assert_eq!(
            next_execution(start, Monthly, 20, d("2026-12-18")),
            d("2026-12-20")
        );
        // Quarterly from January: Jan, Apr, Jul, Oct.
        assert_eq!(
            next_execution(start, Quarterly, 1, d("2026-12-18")),
            d("2027-01-01")
        );
        assert_eq!(
            next_execution(start, Quarterly, 1, d("2026-05-02")),
            d("2026-07-01")
        );
        // Not before the plan started.
        assert_eq!(
            next_execution(start, Monthly, 1, d("2026-01-05")),
            d("2026-02-01")
        );
        assert_eq!(next_execution(start, Weekly, 1, d("2026-01-20")), d("2026-01-24"));
        assert_eq!(
            next_execution(start, Biweekly, 1, d("2026-01-10")),
            d("2026-01-10")
        );
    }
}
