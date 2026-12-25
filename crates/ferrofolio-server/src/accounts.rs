//! Accounts, balance snapshots and the portfolio summary.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::str::FromStr;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::NaiveDate;
use ferrofolio_core::{AccountKind, Action, Currency, Money};
use ferrofolio_types::portfolio::{
    Account, AllocationGroup, AllocationSlice, Balance, CreateAccount, GoalWeighting, Holding, InterestTerms,
    RecordBalance, SavingsGoal, SavingsPlan, Summary, UpdateAccount,
};
use ferrofolio_types::savings;
use rust_decimal::Decimal;
use sqlx::SqliteExecutor;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::app::AppState;
use crate::auth::{CurrentUser, begin_immediate};
use crate::error::{ApiResult, AppError, JsonBody};
use crate::portfolios::{authorize, base_currency};
use crate::savings_goals::{load_goals, load_weights};
use crate::util::{clean_name, clean_optional, from_db, parse_uuid, to_db};

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_accounts, create_account))
        .routes(routes!(get_account, update_account, delete_account))
        .routes(routes!(list_balances, record_balance))
        .routes(routes!(delete_balance))
        .routes(routes!(summary))
}

fn bad_db(what: &str, e: impl std::fmt::Display) -> AppError {
    AppError::Internal(anyhow::anyhow!("bad {what} in database: {e}"))
}

pub(crate) fn currency(s: &str) -> ApiResult<Currency> {
    s.parse().map_err(|e| bad_db("currency", e))
}

pub(crate) fn decimal(s: &str) -> ApiResult<Decimal> {
    Decimal::from_str(s).map_err(|e| bad_db("amount", e))
}

fn date(s: &str) -> ApiResult<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|e| bad_db("date", e))
}

type AccountRow = (
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    bool,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    bool,
    String,
);

/// Shared SELECT; a macro so `concat!` keeps the SQL a static literal.
macro_rules! account_select {
    () => {
        "SELECT a.id, a.name, a.kind, a.currency, a.institution, a.iban, a.archived,
            b.id, b.as_of, b.amount, b.source, a.interest_rate, a.interest_interval, a.interest_auto,
            a.goal_weighting
     FROM accounts a
     LEFT JOIN balances b ON b.id = (
         SELECT id FROM balances WHERE account_id = a.id ORDER BY as_of DESC LIMIT 1)"
    };
}

pub(crate) async fn load_accounts(
    db: &sqlx::SqlitePool,
    portfolio_id: Uuid,
    account_id: Option<Uuid>,
) -> ApiResult<Vec<Account>> {
    let mut tx = db.begin().await?;
    let holdings = crate::investments::load_holdings(&mut tx, portfolio_id, None).await?;
    load_accounts_with(&mut tx, portfolio_id, account_id, &holdings).await
}

/// Like [`load_accounts`], valuing accounts by the given holdings, so a
/// caller that needs them too works from one consistent read. That read has to
/// be a transaction: an account's weights belong to its mode.
async fn load_accounts_with(
    db: &mut sqlx::SqliteConnection,
    portfolio_id: Uuid,
    account_id: Option<Uuid>,
    holdings: &[Holding],
) -> ApiResult<Vec<Account>> {
    let rows: Vec<AccountRow> = match account_id {
        None => {
            sqlx::query_as(concat!(
                account_select!(),
                " WHERE a.portfolio_id = ? ORDER BY a.archived, a.name, a.id"
            ))
            .bind(portfolio_id.to_string())
            .fetch_all(&mut *db)
            .await?
        }
        Some(aid) => {
            sqlx::query_as(concat!(
                account_select!(),
                " WHERE a.portfolio_id = ? AND a.id = ?"
            ))
            .bind(portfolio_id.to_string())
            .bind(aid.to_string())
            .fetch_all(&mut *db)
            .await?
        }
    };
    let mut weights = load_weights(db, portfolio_id).await?;
    // Accounts with positions are worth what their positions are worth.
    let mut positions: HashMap<Uuid, Decimal> = HashMap::new();
    for h in holdings {
        add_checked(positions.entry(h.account_id).or_default(), position_value(h))?;
    }
    rows.into_iter()
        .map(|row| {
            let (
                id,
                name,
                kind,
                cur,
                institution,
                iban,
                archived,
                bid,
                as_of,
                amount,
                source,
                rate,
                interval,
                auto_book,
                weighting,
            ) = row;
            let interest = match (rate, interval) {
                (Some(rate), Some(interval)) => Some(InterestTerms {
                    rate: decimal(&rate)?,
                    interval: from_db(&interval)?,
                    auto_book,
                }),
                _ => None,
            };
            let currency = currency(&cur)?;
            let balance = match (bid, as_of, amount, source) {
                (Some(bid), Some(as_of), Some(amount), Some(source)) => Some(Balance {
                    id: parse_uuid(&bid)?,
                    as_of: date(&as_of)?,
                    amount: Money::new(decimal(&amount)?, currency),
                    source,
                }),
                _ => None,
            };
            let id = parse_uuid(&id)?;
            let value = match positions.get(&id) {
                Some(total) => Some(Money::new(total.normalize(), currency)),
                None => balance.as_ref().map(|b| b.amount),
            };
            Ok(Account {
                id,
                name,
                kind: from_db(&kind)?,
                currency,
                institution,
                iban,
                archived,
                balance,
                value,
                goal_weighting: GoalWeighting {
                    mode: from_db(&weighting)?,
                    weights: weights.remove(&id).unwrap_or_default(),
                },
                interest,
            })
        })
        .collect()
}

pub(crate) async fn load_account(
    db: &sqlx::SqlitePool,
    portfolio_id: Uuid,
    account_id: Uuid,
) -> ApiResult<Account> {
    load_accounts(db, portfolio_id, Some(account_id))
        .await?
        .pop()
        .ok_or(AppError::NotFound("account"))
}

pub(crate) async fn ensure_account(
    db: impl SqliteExecutor<'_>,
    portfolio_id: Uuid,
    account_id: Uuid,
) -> ApiResult<Currency> {
    let row: Option<(String,)> =
        sqlx::query_as("SELECT currency FROM accounts WHERE id = ? AND portfolio_id = ?")
            .bind(account_id.to_string())
            .bind(portfolio_id.to_string())
            .fetch_optional(db)
            .await?;
    currency(&row.ok_or(AppError::NotFound("account"))?.0)
}

/// A savings goal cannot use a credit card.
async fn ensure_kind(
    db: impl SqliteExecutor<'_>,
    account_id: Uuid,
    kind: Option<AccountKind>,
) -> ApiResult<()> {
    if kind.is_none_or(|k| k.can_save()) {
        return Ok(());
    }
    let used: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM savings_goal_accounts WHERE account_id = ?)")
            .bind(account_id.to_string())
            .fetch_one(db)
            .await?;
    if used {
        return Err(AppError::Conflict(
            "a savings goal uses this account; remove it from the goal first".into(),
        ));
    }
    Ok(())
}

fn clean_iban(iban: Option<&str>) -> ApiResult<Option<String>> {
    let Some(iban) = iban else { return Ok(None) };
    let compact: String = iban
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_uppercase();
    if compact.is_empty() {
        return Ok(None);
    }
    if !(15..=34).contains(&compact.len()) || !compact.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(AppError::invalid("IBAN must be 15 to 34 letters and digits"));
    }
    Ok(Some(compact))
}

fn check_interest(terms: InterestTerms) -> ApiResult<InterestTerms> {
    if terms.rate < Decimal::from(-10) || terms.rate > Decimal::ONE_HUNDRED {
        return Err(AppError::invalid(
            "interest rate must be between -10 and 100 percent",
        ));
    }
    Ok(InterestTerms {
        rate: terms.rate.normalize(),
        ..terms
    })
}

/// Up to which day automatic interest booking counts as done. Switching it
/// on starts with the running period: earlier periods are in the recorded
/// balances already. While it stays on, the cutoff stays too, also when the
/// interval changes: the next run books from the day after it.
fn booked_until(
    terms: Option<InterestTerms>,
    was_auto: bool,
    previous_until: Option<NaiveDate>,
) -> Option<String> {
    let terms = terms.filter(|t| t.auto_book)?;
    let until = match previous_until {
        Some(until) if was_auto => until,
        _ => {
            let today = chrono::Utc::now().date_naive();
            terms.interval.period_start(today).pred_opt()?
        }
    };
    Some(until.format("%Y-%m-%d").to_string())
}

/// Accounts of a portfolio with their latest balance.
#[utoipa::path(
    get,
    path = "/api/v1/portfolios/{id}/accounts",
    tag = "accounts",
    params(("id" = Uuid, Path, description = "Portfolio id")),
    responses((status = 200, description = "Accounts", body = Vec<Account>)),
    security(("session" = []))
)]
pub async fn list_accounts(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Vec<Account>>> {
    authorize(&state.db, id, &user, Action::Read).await?;
    Ok(Json(load_accounts(&state.db, id, None).await?))
}

/// Add a manually tracked account.
#[utoipa::path(
    post,
    path = "/api/v1/portfolios/{id}/accounts",
    tag = "accounts",
    params(("id" = Uuid, Path, description = "Portfolio id")),
    request_body = CreateAccount,
    responses((status = 201, description = "Account created", body = Account)),
    security(("session" = []))
)]
pub async fn create_account(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    JsonBody(req): JsonBody<CreateAccount>,
) -> ApiResult<(StatusCode, Json<Account>)> {
    authorize(&state.db, id, &user, Action::EditData).await?;
    let name = clean_name("name", &req.name, 100)?;
    let currency = match req.currency {
        Some(c) => c,
        None => base_currency(&state.db, id).await?,
    };
    let interest = req.interest.map(check_interest).transpose()?;
    let account_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO accounts (id, portfolio_id, name, kind, currency, institution, iban,
             interest_rate, interest_interval, interest_auto, interest_booked_until)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(account_id.to_string())
    .bind(id.to_string())
    .bind(name)
    .bind(to_db(&req.kind))
    .bind(currency.as_str())
    .bind(clean_optional("institution", req.institution.as_deref(), 100)?)
    .bind(clean_iban(req.iban.as_deref())?)
    .bind(interest.map(|t| t.rate.to_string()))
    .bind(interest.map(|t| to_db(&t.interval)))
    .bind(interest.is_some_and(|t| t.auto_book))
    .bind(booked_until(interest, false, None))
    .execute(&state.db)
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(load_account(&state.db, id, account_id).await?),
    ))
}

/// One account.
#[utoipa::path(
    get,
    path = "/api/v1/portfolios/{id}/accounts/{account_id}",
    tag = "accounts",
    params(
        ("id" = Uuid, Path, description = "Portfolio id"),
        ("account_id" = Uuid, Path, description = "Account id")
    ),
    responses((status = 200, description = "The account", body = Account)),
    security(("session" = []))
)]
pub async fn get_account(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, account_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<Account>> {
    authorize(&state.db, id, &user, Action::Read).await?;
    Ok(Json(load_account(&state.db, id, account_id).await?))
}

/// Change an account. The currency is fixed once created.
#[utoipa::path(
    patch,
    path = "/api/v1/portfolios/{id}/accounts/{account_id}",
    tag = "accounts",
    params(
        ("id" = Uuid, Path, description = "Portfolio id"),
        ("account_id" = Uuid, Path, description = "Account id")
    ),
    request_body = UpdateAccount,
    responses((status = 200, description = "Updated account", body = Account)),
    security(("session" = []))
)]
pub async fn update_account(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, account_id)): Path<(Uuid, Uuid)>,
    JsonBody(req): JsonBody<UpdateAccount>,
) -> ApiResult<Json<Account>> {
    if req.interest.is_some() {
        // Periods that ended are booked with the terms that held then,
        // before new terms replace them.
        let mut db = state.db.acquire().await?;
        authorize(&mut *db, id, &user, Action::EditData).await?;
        ensure_account(&mut *db, id, account_id).await?;
        // Again below: a goal may start to use the account in between.
        ensure_kind(&mut *db, account_id, req.kind).await?;
        drop(db);
        let today = chrono::Utc::now().date_naive();
        // Fails rather than replacing the terms a period still needs.
        crate::bookings::book_account(&state.db, &account_id.to_string(), today).await?;
    }
    let mut tx = begin_immediate(&state).await?;
    authorize(&mut *tx, id, &user, Action::EditData).await?;
    ensure_account(&mut *tx, id, account_id).await?;
    let name = req
        .name
        .as_deref()
        .map(|n| clean_name("name", n, 100))
        .transpose()?;
    let institution = req
        .institution
        .as_deref()
        .map(|v| clean_optional("institution", Some(v), 100))
        .transpose()?;
    let iban = req.iban.as_deref().map(|v| clean_iban(Some(v))).transpose()?;
    let interest = req
        .interest
        .map(|i| i.map(check_interest).transpose())
        .transpose()?;
    ensure_kind(&mut *tx, account_id, req.kind).await?;
    // COALESCE keeps fields that were not sent; an empty string clears
    // institution and IBAN.
    sqlx::query(
        "UPDATE accounts SET
            name = COALESCE(?, name),
            kind = COALESCE(?, kind),
            institution = CASE WHEN ? THEN ? ELSE institution END,
            iban = CASE WHEN ? THEN ? ELSE iban END,
            archived = COALESCE(?, archived)
         WHERE id = ?",
    )
    .bind(name)
    .bind(req.kind.map(|k| to_db(&k)))
    .bind(institution.is_some())
    .bind(institution.flatten())
    .bind(iban.is_some())
    .bind(iban.flatten())
    .bind(req.archived)
    .bind(account_id.to_string())
    .execute(&mut *tx)
    .await?;
    if let Some(interest) = interest {
        let (old_auto, old_until): (bool, Option<String>) =
            sqlx::query_as("SELECT interest_auto, interest_booked_until FROM accounts WHERE id = ?")
                .bind(account_id.to_string())
                .fetch_one(&mut *tx)
                .await?;
        let until = old_until.as_deref().map(date).transpose()?;
        sqlx::query(
            "UPDATE accounts SET interest_rate = ?, interest_interval = ?, interest_auto = ?,
                 interest_booked_until = ?
             WHERE id = ?",
        )
        .bind(interest.map(|t| t.rate.to_string()))
        .bind(interest.map(|t| to_db(&t.interval)))
        .bind(interest.is_some_and(|t| t.auto_book))
        .bind(booked_until(interest, old_auto, until))
        .bind(account_id.to_string())
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Json(load_account(&state.db, id, account_id).await?))
}

/// Delete an account with its balance history.
#[utoipa::path(
    delete,
    path = "/api/v1/portfolios/{id}/accounts/{account_id}",
    tag = "accounts",
    params(
        ("id" = Uuid, Path, description = "Portfolio id"),
        ("account_id" = Uuid, Path, description = "Account id")
    ),
    responses((status = 204, description = "Deleted")),
    security(("session" = []))
)]
pub async fn delete_account(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, account_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    authorize(&state.db, id, &user, Action::EditData).await?;
    let done = sqlx::query("DELETE FROM accounts WHERE id = ? AND portfolio_id = ?")
        .bind(account_id.to_string())
        .bind(id.to_string())
        .execute(&state.db)
        .await?;
    if done.rows_affected() == 0 {
        return Err(AppError::NotFound("account"));
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Balance history of an account, newest first.
#[utoipa::path(
    get,
    path = "/api/v1/portfolios/{id}/accounts/{account_id}/balances",
    tag = "accounts",
    params(
        ("id" = Uuid, Path, description = "Portfolio id"),
        ("account_id" = Uuid, Path, description = "Account id")
    ),
    responses((status = 200, description = "Balance snapshots", body = Vec<Balance>)),
    security(("session" = []))
)]
pub async fn list_balances(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, account_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<Vec<Balance>>> {
    authorize(&state.db, id, &user, Action::Read).await?;
    let currency = ensure_account(&state.db, id, account_id).await?;
    let rows: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT id, as_of, amount, source FROM balances WHERE account_id = ? ORDER BY as_of DESC",
    )
    .bind(account_id.to_string())
    .fetch_all(&state.db)
    .await?;
    rows.into_iter()
        .map(|(bid, as_of, amount, source)| {
            Ok(Balance {
                id: parse_uuid(&bid)?,
                as_of: date(&as_of)?,
                amount: Money::new(decimal(&amount)?, currency),
                source,
            })
        })
        .collect::<ApiResult<_>>()
        .map(Json)
}

/// Record a manual balance. A snapshot for the same day is replaced.
#[utoipa::path(
    post,
    path = "/api/v1/portfolios/{id}/accounts/{account_id}/balances",
    tag = "accounts",
    params(
        ("id" = Uuid, Path, description = "Portfolio id"),
        ("account_id" = Uuid, Path, description = "Account id")
    ),
    request_body = RecordBalance,
    responses((status = 201, description = "Balance recorded", body = Balance)),
    security(("session" = []))
)]
pub async fn record_balance(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, account_id)): Path<(Uuid, Uuid)>,
    JsonBody(req): JsonBody<RecordBalance>,
) -> ApiResult<(StatusCode, Json<Balance>)> {
    let mut tx = state.db.begin().await?;
    authorize(&mut *tx, id, &user, Action::EditData).await?;
    let currency = ensure_account(&mut *tx, id, account_id).await?;
    let as_of = req.as_of.unwrap_or_else(|| chrono::Utc::now().date_naive());
    let amount = req.amount.normalize();
    let balance_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO balances (id, account_id, as_of, amount, source) VALUES (?, ?, ?, ?, 'manual')
         ON CONFLICT (account_id, as_of) DO UPDATE SET
             id = excluded.id, amount = excluded.amount, source = excluded.source",
    )
    .bind(balance_id.to_string())
    .bind(account_id.to_string())
    .bind(as_of.format("%Y-%m-%d").to_string())
    .bind(amount.to_string())
    .execute(&mut *tx)
    .await?;
    unapply_bookings(&mut tx, account_id, &as_of.format("%Y-%m-%d").to_string()).await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(Balance {
            id: balance_id,
            as_of,
            amount: Money::new(amount, currency),
            source: "manual".into(),
        }),
    ))
}

/// Delete a balance snapshot.
#[utoipa::path(
    delete,
    path = "/api/v1/portfolios/{id}/accounts/{account_id}/balances/{balance_id}",
    tag = "accounts",
    params(
        ("id" = Uuid, Path, description = "Portfolio id"),
        ("account_id" = Uuid, Path, description = "Account id"),
        ("balance_id" = Uuid, Path, description = "Balance id")
    ),
    responses((status = 204, description = "Deleted")),
    security(("session" = []))
)]
pub async fn delete_balance(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, account_id, balance_id)): Path<(Uuid, Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    let mut tx = state.db.begin().await?;
    authorize(&mut *tx, id, &user, Action::EditData).await?;
    ensure_account(&mut *tx, id, account_id).await?;
    let as_of: Option<String> =
        sqlx::query_scalar("DELETE FROM balances WHERE id = ? AND account_id = ? RETURNING as_of")
            .bind(balance_id.to_string())
            .bind(account_id.to_string())
            .fetch_optional(&mut *tx)
            .await?;
    let as_of = as_of.ok_or(AppError::NotFound("balance"))?;
    unapply_bookings(&mut tx, account_id, &as_of).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// A balance recorded or deleted by hand on `day` replaces what bookings of
/// that day added to it: deleting them later must not change it.
async fn unapply_bookings(db: &mut sqlx::SqliteConnection, account_id: Uuid, day: &str) -> ApiResult<()> {
    sqlx::query("UPDATE bookings SET balance_applied = 0 WHERE account_id = ? AND day = ?")
        .bind(account_id.to_string())
        .bind(day)
        .execute(&mut *db)
        .await?;
    Ok(())
}

/// Net worth, cash and savings goals of a portfolio, per currency.
#[utoipa::path(
    get,
    path = "/api/v1/portfolios/{id}/summary",
    tag = "portfolios",
    params(("id" = Uuid, Path, description = "Portfolio id")),
    responses((status = 200, description = "Summary", body = Summary)),
    security(("session" = []))
)]
pub async fn summary(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Summary>> {
    let mut tx = state.db.begin().await?;
    authorize(&mut *tx, id, &user, Action::Read).await?;
    let holdings = crate::investments::load_holdings(&mut tx, id, None).await?;
    let accounts = load_accounts_with(&mut tx, id, None, &holdings).await?;
    let goals = load_goals(&mut tx, id).await?;
    let plans = crate::investments::load_plans(&mut *tx, id, None).await?;
    Ok(Json(summarize(&accounts, &goals, &holdings, &plans)?))
}

/// Value of a position: quantity × price, else its purchase cost, else 0.
pub fn position_value(h: &Holding) -> Decimal {
    h.value.or(h.cost_basis).map_or(Decimal::ZERO, |m| m.amount)
}

/// `*slot += amount`, as a validation error instead of a panic on overflow.
fn add_checked(slot: &mut Decimal, amount: Decimal) -> ApiResult<()> {
    *slot = slot
        .checked_add(amount)
        .ok_or_else(|| AppError::invalid("amounts are too large to add up"))?;
    Ok(())
}

/// Sums per currency.
#[derive(Default)]
struct Totals(BTreeMap<Currency, Decimal>);

impl Totals {
    fn add(&mut self, money: Money) -> ApiResult<()> {
        add_checked(self.0.entry(money.currency).or_default(), money.amount)
    }

    fn into_vec(self) -> Vec<Money> {
        self.0
            .into_iter()
            .map(|(c, a)| Money::new(a.normalize(), c))
            .collect()
    }
}

/// Builds the summary. Accounts are valued by their positions if they have
/// any, else by their latest balance.
pub fn summarize(
    accounts: &[Account],
    goals: &[SavingsGoal],
    holdings: &[Holding],
    plans: &[SavingsPlan],
) -> ApiResult<Summary> {
    let mut net_worth = Totals::default();
    let mut investments = Totals::default();
    let mut invested = Totals::default();
    let mut gain = Totals::default();
    let mut cash = Totals::default();
    let mut unallocated = Totals::default();
    let mut savings = Totals::default();
    let mut groups: BTreeMap<(AllocationGroup, Currency), Decimal> = BTreeMap::new();
    let savings_goals = savings::progress(accounts, goals);
    let active: HashSet<Uuid> = accounts.iter().filter(|a| !a.archived).map(|a| a.id).collect();

    for h in holdings.iter().filter(|h| active.contains(&h.account_id)) {
        let currency = h.value.or(h.cost_basis).map(|m| m.currency);
        if let Some(cur) = currency {
            add_checked(
                groups.entry((h.asset_class.into(), cur)).or_default(),
                position_value(h),
            )?;
        }
        // Every known cost counts; unpriced positions are valued at cost, so
        // value minus invested still equals the gain of the priced ones.
        if let Some(cost) = h.cost_basis {
            invested.add(cost)?;
        }
        if let Some(g) = h.gain {
            gain.add(g)?;
        }
    }
    let with_positions: HashSet<Uuid> = holdings.iter().map(|h| h.account_id).collect();

    for account in accounts.iter().filter(|a| !a.archived) {
        let Some(amount) = account.value else { continue };
        net_worth.add(amount)?;
        let is_cash = account.kind.is_cash();
        let is_depot = account.kind == AccountKind::Brokerage || with_positions.contains(&account.id);
        if is_depot {
            investments.add(amount)?;
        }
        if !with_positions.contains(&account.id) {
            let group = if is_cash {
                AllocationGroup::Cash
            } else if is_depot {
                AllocationGroup::Depot
            } else {
                AllocationGroup::Other
            };
            add_checked(groups.entry((group, amount.currency)).or_default(), amount.amount)?;
        }
        if is_cash {
            cash.add(amount)?;
            let free = savings::free(account, &savings_goals);
            unallocated.add(Money::new(free, amount.currency))?;
        }
    }

    for plan in plans
        .iter()
        .filter(|p| p.active && active.contains(&p.account_id))
    {
        savings.add(plan.monthly)?;
    }

    let mut allocation: Vec<AllocationSlice> = groups
        .into_iter()
        .filter(|(_, v)| !v.is_zero())
        .map(|((group, currency), v)| AllocationSlice {
            group,
            value: Money::new(v.normalize(), currency),
        })
        .collect();
    allocation.sort_by_key(|s| std::cmp::Reverse(s.value.amount));

    Ok(Summary {
        accounts: accounts.to_vec(),
        net_worth: net_worth.into_vec(),
        investments: investments.into_vec(),
        invested: invested.into_vec(),
        gain: gain.into_vec(),
        allocation,
        savings_per_month: savings.into_vec(),
        cash: cash.into_vec(),
        savings_goals,
        unallocated_cash: unallocated.into_vec(),
    })
}

#[cfg(test)]
mod tests {
    use rust_decimal::dec;

    use super::*;

    fn account(kind: AccountKind, amount: Decimal) -> Account {
        Account {
            id: Uuid::now_v7(),
            name: "test".into(),
            kind,
            currency: Currency::EUR,
            institution: None,
            iban: None,
            archived: false,
            balance: Some(Balance {
                id: Uuid::now_v7(),
                as_of: NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
                amount: Money::new(amount, Currency::EUR),
                source: "manual".into(),
            }),
            value: Some(Money::new(amount, Currency::EUR)),
            goal_weighting: GoalWeighting::default(),
            interest: None,
        }
    }

    fn goal(target: Decimal, accounts: &[&Account]) -> SavingsGoal {
        SavingsGoal {
            id: Uuid::now_v7(),
            name: "test".into(),
            priority: 1,
            target: Money::new(target, Currency::EUR),
            account_ids: accounts.iter().map(|a| a.id).collect(),
        }
    }

    fn eur(amount: Decimal) -> Vec<Money> {
        vec![Money::new(amount, Currency::EUR)]
    }

    #[test]
    fn cash_that_no_goal_uses_is_unallocated() {
        let accounts = vec![
            account(AccountKind::Checking, dec!(1500)),
            account(AccountKind::Savings, dec!(10000)),
            account(AccountKind::FixedTerm, dec!(5000)),
            account(AccountKind::Brokerage, dec!(20000)),
            account(AccountKind::CreditCard, dec!(-300)),
        ];
        let goals = [
            goal(dec!(6000), &[&accounts[1]]),
            goal(dec!(2000), &[&accounts[0]]),
            goal(dec!(30000), &[&accounts[3]]),
        ];
        let s = summarize(&accounts, &goals, &[], &[]).unwrap();
        assert_eq!(s.net_worth, eur(dec!(36200)));
        assert_eq!(s.cash, eur(dec!(16500)));
        let saved: Vec<_> = s.savings_goals.iter().map(|g| g.saved.amount).collect();
        assert_eq!(saved, [dec!(6000), dec!(1500), dec!(20000)]);
        assert_eq!(s.unallocated_cash, eur(dec!(9000)));
    }

    #[test]
    fn overdrafts_count_as_zero_and_archived_accounts_are_ignored() {
        let mut old = account(AccountKind::Savings, dec!(999));
        old.archived = true;
        let accounts = vec![
            account(AccountKind::Checking, dec!(-200)),
            old,
            account(AccountKind::Savings, dec!(50)),
        ];
        let goals = [goal(dec!(1000), &[&accounts[0], &accounts[1]])];
        let s = summarize(&accounts, &goals, &[], &[]).unwrap();
        assert_eq!(s.net_worth, eur(dec!(-150)));
        assert_eq!(s.savings_goals[0].saved, Money::zero(Currency::EUR));
        assert_eq!(s.unallocated_cash, eur(dec!(50)));
    }

    #[test]
    fn keeps_currencies_apart() {
        let mut usd = account(AccountKind::Savings, dec!(100));
        usd.balance.as_mut().unwrap().amount = Money::new(dec!(100), Currency::USD);
        usd.value = Some(Money::new(dec!(100), Currency::USD));
        usd.currency = Currency::USD;
        let accounts = vec![account(AccountKind::Savings, dec!(50)), usd];
        let s = summarize(&accounts, &[], &[], &[]).unwrap();
        assert_eq!(
            s.net_worth,
            vec![
                Money::new(dec!(50), Currency::EUR),
                Money::new(dec!(100), Currency::USD)
            ]
        );
    }
}
