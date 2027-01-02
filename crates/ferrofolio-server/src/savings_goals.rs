//! Savings goals: what the money on the accounts is for, in which order the
//! goals are filled and how they share an account.

use std::collections::{HashMap, HashSet};

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use ferrofolio_core::savings_goal::{LOWEST_PRIORITY, MAX_AMOUNT};
use ferrofolio_core::{AccountKind, Action, Currency, Money};
use ferrofolio_types::portfolio::{
    Account, CreateSavingsGoal, GoalWeight, GoalWeighting, SavingsGoal, UpdateSavingsGoal,
};
use rust_decimal::Decimal;
use sqlx::SqliteConnection;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::accounts::{currency, decimal, ensure_account, load_account};
use crate::app::AppState;
use crate::auth::{CurrentUser, begin_immediate};
use crate::error::{ApiResult, AppError, JsonBody};
use crate::portfolios::authorize;
use crate::util::{clean_name, decimal_to_db, from_db, parse_uuid, to_db};

/// The split is worked out on every read, and many goals on many accounts take
/// long.
const MAX_GOALS: usize = 50;
const MAX_ACCOUNTS: usize = 20;

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_savings_goals, create_savings_goal))
        .routes(routes!(update_savings_goal, delete_savings_goal))
        .routes(routes!(set_goal_weighting))
}

/// Goals of a portfolio, oldest first.
pub(crate) async fn load_goals(db: &mut SqliteConnection, portfolio_id: Uuid) -> ApiResult<Vec<SavingsGoal>> {
    let links: Vec<(String, String)> = sqlx::query_as(
        "SELECT l.goal_id, l.account_id
         FROM savings_goal_accounts l JOIN savings_goals g ON g.id = l.goal_id
         WHERE g.portfolio_id = ? ORDER BY l.goal_id, l.position",
    )
    .bind(portfolio_id.to_string())
    .fetch_all(&mut *db)
    .await?;
    let mut accounts: HashMap<String, Vec<Uuid>> = HashMap::new();
    for (goal, account) in links {
        accounts.entry(goal).or_default().push(parse_uuid(&account)?);
    }
    let rows: Vec<(String, String, u8, String, String)> = sqlx::query_as(
        "SELECT id, name, priority, target_amount, target_currency FROM savings_goals
         WHERE portfolio_id = ? ORDER BY created_at, id",
    )
    .bind(portfolio_id.to_string())
    .fetch_all(&mut *db)
    .await?;
    rows.into_iter()
        .map(|(id, name, priority, amount, cur)| {
            Ok(SavingsGoal {
                account_ids: accounts.remove(&id).unwrap_or_default(),
                id: parse_uuid(&id)?,
                name,
                priority,
                target: Money::new(decimal(&amount)?.round_dp(2).normalize(), currency(&cur)?),
            })
        })
        .collect()
}

/// The weights set on each account of a portfolio.
pub(crate) async fn load_weights(
    db: &mut SqliteConnection,
    portfolio_id: Uuid,
) -> ApiResult<HashMap<Uuid, Vec<GoalWeight>>> {
    let rows: Vec<(String, String, u8)> = sqlx::query_as(
        "SELECT l.account_id, l.goal_id, l.weight
         FROM savings_goal_accounts l JOIN savings_goals g ON g.id = l.goal_id
         WHERE g.portfolio_id = ? AND l.weight IS NOT NULL ORDER BY g.created_at, g.id",
    )
    .bind(portfolio_id.to_string())
    .fetch_all(db)
    .await?;
    let mut out: HashMap<Uuid, Vec<GoalWeight>> = HashMap::new();
    for (account_id, goal_id, weight) in rows {
        out.entry(parse_uuid(&account_id)?).or_default().push(GoalWeight {
            goal_id: parse_uuid(&goal_id)?,
            weight,
        });
    }
    Ok(out)
}

fn check_priority(priority: u8) -> ApiResult<u8> {
    if !(1..=LOWEST_PRIORITY).contains(&priority) {
        return Err(AppError::invalid(format!(
            "the priority must be between 1 and {LOWEST_PRIORITY}"
        )));
    }
    Ok(priority)
}

fn check_target(target: Money) -> ApiResult<Money> {
    let amount = target.amount.round_dp(2).normalize();
    if amount <= Decimal::ZERO || amount > Decimal::from(MAX_AMOUNT) {
        return Err(AppError::invalid("the target must be positive and not too large"));
    }
    Ok(Money::new(amount, target.currency))
}

/// `linked` are the accounts the goal has so far. Goals that were reserves can
/// have more than allowed; they only cannot get another one.
async fn check_accounts(
    db: &mut SqliteConnection,
    portfolio_id: Uuid,
    linked: &[Uuid],
    account_ids: &[Uuid],
    target_currency: Currency,
) -> ApiResult<()> {
    if account_ids.len() > MAX_ACCOUNTS && account_ids.iter().any(|id| !linked.contains(id)) {
        return Err(AppError::invalid(format!(
            "a savings goal can use at most {MAX_ACCOUNTS} accounts"
        )));
    }
    let mut seen = HashSet::new();
    for id in account_ids {
        if !seen.insert(id) {
            return Err(AppError::invalid("each account may appear only once"));
        }
        let row: Option<(String, String)> =
            sqlx::query_as("SELECT kind, currency FROM accounts WHERE id = ? AND portfolio_id = ?")
                .bind(id.to_string())
                .bind(portfolio_id.to_string())
                .fetch_optional(&mut *db)
                .await?;
        let (kind, cur) = row.ok_or(AppError::NotFound("account"))?;
        if !from_db::<AccountKind>(&kind)?.can_save() {
            return Err(AppError::invalid("a credit card cannot hold savings"));
        }
        if currency(&cur)? != target_currency {
            return Err(AppError::invalid("the accounts must be in the target's currency"));
        }
    }
    Ok(())
}

/// Replaces the accounts of a goal; those that stay keep their weight.
async fn link_accounts(db: &mut SqliteConnection, goal_id: Uuid, account_ids: &[Uuid]) -> ApiResult<()> {
    let old: Vec<(String, Option<u8>)> =
        sqlx::query_as("SELECT account_id, weight FROM savings_goal_accounts WHERE goal_id = ?")
            .bind(goal_id.to_string())
            .fetch_all(&mut *db)
            .await?;
    let weights: HashMap<String, Option<u8>> = old.into_iter().collect();
    sqlx::query("DELETE FROM savings_goal_accounts WHERE goal_id = ?")
        .bind(goal_id.to_string())
        .execute(&mut *db)
        .await?;
    for (position, id) in account_ids.iter().map(Uuid::to_string).enumerate() {
        sqlx::query(
            "INSERT INTO savings_goal_accounts (goal_id, account_id, position, weight) VALUES (?, ?, ?, ?)",
        )
        .bind(goal_id.to_string())
        .bind(&id)
        .bind(position as i64)
        .bind(weights.get(&id).copied().flatten())
        .execute(&mut *db)
        .await?;
    }
    Ok(())
}

/// Savings goals of a portfolio. How much each one has is in the summary.
#[utoipa::path(
    get,
    path = "/api/v1/portfolios/{id}/savings-goals",
    tag = "savings goals",
    params(("id" = Uuid, Path, description = "Portfolio id")),
    responses((status = 200, description = "Savings goals", body = Vec<SavingsGoal>)),
    security(("session" = []))
)]
pub async fn list_savings_goals(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Vec<SavingsGoal>>> {
    let mut tx = state.db.begin().await?;
    authorize(&mut *tx, id, &user, Action::Read).await?;
    Ok(Json(load_goals(&mut tx, id).await?))
}

/// Add a savings goal.
///
/// Its accounts must be in the target's currency; credit cards cannot be
/// used.
#[utoipa::path(
    post,
    path = "/api/v1/portfolios/{id}/savings-goals",
    tag = "savings goals",
    params(("id" = Uuid, Path, description = "Portfolio id")),
    request_body = CreateSavingsGoal,
    responses(
        (status = 200, description = "There is a goal with this id already", body = SavingsGoal),
        (status = 201, description = "Savings goal created", body = SavingsGoal),
        (status = 409, description = "The id is in use elsewhere, or its goal was deleted", body = ferrofolio_types::ApiError)
    ),
    security(("session" = []))
)]
pub async fn create_savings_goal(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    JsonBody(req): JsonBody<CreateSavingsGoal>,
) -> ApiResult<(StatusCode, Json<SavingsGoal>)> {
    let mut tx = begin_immediate(&state).await?;
    authorize(&mut *tx, id, &user, Action::EditData).await?;
    let goals = load_goals(&mut tx, id).await?;
    let count = goals.len();
    if let Some(goal) = goals.into_iter().find(|g| Some(g.id) == req.id) {
        return Ok((StatusCode::OK, Json(goal)));
    }
    if let Some(id) = req.id {
        let deleted: Option<String> = sqlx::query_scalar("SELECT id FROM deleted_savings_goals WHERE id = ?")
            .bind(id.to_string())
            .fetch_optional(&mut *tx)
            .await?;
        if deleted.is_some() {
            return Err(AppError::Conflict("the savings goal was deleted".into()));
        }
    }
    let name = clean_name("name", &req.name, 100)?;
    let priority = check_priority(req.priority)?;
    let target = check_target(req.target)?;
    check_accounts(&mut tx, id, &[], &req.account_ids, target.currency).await?;
    if count >= MAX_GOALS {
        return Err(AppError::invalid(format!(
            "a portfolio can have at most {MAX_GOALS} savings goals"
        )));
    }
    let goal = SavingsGoal {
        id: req.id.unwrap_or_else(Uuid::now_v7),
        name,
        priority,
        target,
        account_ids: req.account_ids,
    };
    sqlx::query(
        "INSERT INTO savings_goals
             (id, portfolio_id, name, priority, target_amount, target_currency)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(goal.id.to_string())
    .bind(id.to_string())
    .bind(&goal.name)
    .bind(goal.priority)
    .bind(decimal_to_db(goal.target.amount))
    .bind(goal.target.currency.as_str())
    .execute(&mut *tx)
    .await?;
    link_accounts(&mut tx, goal.id, &goal.account_ids).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(goal)))
}

/// Change a savings goal.
#[utoipa::path(
    patch,
    path = "/api/v1/portfolios/{id}/savings-goals/{goal_id}",
    tag = "savings goals",
    params(
        ("id" = Uuid, Path, description = "Portfolio id"),
        ("goal_id" = Uuid, Path, description = "Savings goal id")
    ),
    request_body = UpdateSavingsGoal,
    responses((status = 200, description = "Updated savings goal", body = SavingsGoal)),
    security(("session" = []))
)]
pub async fn update_savings_goal(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, goal_id)): Path<(Uuid, Uuid)>,
    JsonBody(req): JsonBody<UpdateSavingsGoal>,
) -> ApiResult<Json<SavingsGoal>> {
    let mut tx = begin_immediate(&state).await?;
    authorize(&mut *tx, id, &user, Action::EditData).await?;
    let mut goal = load_goals(&mut tx, id)
        .await?
        .into_iter()
        .find(|g| g.id == goal_id)
        .ok_or(AppError::NotFound("savings goal"))?;
    let old_currency = goal.target.currency;
    let linked = goal.account_ids.clone();
    if let Some(name) = &req.name {
        goal.name = clean_name("name", name, 100)?;
    }
    if let Some(priority) = req.priority {
        goal.priority = check_priority(priority)?;
    }
    if let Some(target) = req.target {
        // A goal that was a reserve without a target may still have none.
        let unset = target.amount.is_zero() && goal.target.amount.is_zero();
        goal.target = if unset { target } else { check_target(target)? };
    }
    let relink = req.account_ids.is_some();
    if let Some(ids) = req.account_ids {
        goal.account_ids = ids;
    }
    if relink || goal.target.currency != old_currency {
        check_accounts(&mut tx, id, &linked, &goal.account_ids, goal.target.currency).await?;
    }
    sqlx::query(
        "UPDATE savings_goals SET name = ?, priority = ?, target_amount = ?, target_currency = ? WHERE id = ?",
    )
    .bind(&goal.name)
    .bind(goal.priority)
    .bind(decimal_to_db(goal.target.amount))
    .bind(goal.target.currency.as_str())
    .bind(goal_id.to_string())
    .execute(&mut *tx)
    .await?;
    if relink {
        link_accounts(&mut tx, goal_id, &goal.account_ids).await?;
    }
    tx.commit().await?;
    Ok(Json(goal))
}

/// Delete a savings goal. The money on its accounts stays where it is and is
/// shared among the other goals.
#[utoipa::path(
    delete,
    path = "/api/v1/portfolios/{id}/savings-goals/{goal_id}",
    tag = "savings goals",
    params(
        ("id" = Uuid, Path, description = "Portfolio id"),
        ("goal_id" = Uuid, Path, description = "Savings goal id")
    ),
    responses((status = 204, description = "Deleted")),
    security(("session" = []))
)]
pub async fn delete_savings_goal(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, goal_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    let mut tx = begin_immediate(&state).await?;
    authorize(&mut *tx, id, &user, Action::EditData).await?;
    let done = sqlx::query("DELETE FROM savings_goals WHERE id = ? AND portfolio_id = ?")
        .bind(goal_id.to_string())
        .bind(id.to_string())
        .execute(&mut *tx)
        .await?;
    if done.rows_affected() == 0 {
        return Err(AppError::NotFound("savings goal"));
    }
    sqlx::query("INSERT INTO deleted_savings_goals (id, portfolio_id) VALUES (?, ?)")
        .bind(goal_id.to_string())
        .bind(id.to_string())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Set how goals of the same priority share this account's money, replacing
/// all weights set before. Only goals that use the account can have one.
#[utoipa::path(
    put,
    path = "/api/v1/portfolios/{id}/accounts/{account_id}/goal-weighting",
    tag = "savings goals",
    params(
        ("id" = Uuid, Path, description = "Portfolio id"),
        ("account_id" = Uuid, Path, description = "Account id")
    ),
    request_body = GoalWeighting,
    responses((status = 200, description = "Updated account", body = Account)),
    security(("session" = []))
)]
pub async fn set_goal_weighting(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, account_id)): Path<(Uuid, Uuid)>,
    JsonBody(req): JsonBody<GoalWeighting>,
) -> ApiResult<Json<Account>> {
    let mut tx = begin_immediate(&state).await?;
    authorize(&mut *tx, id, &user, Action::EditData).await?;
    ensure_account(&mut *tx, id, account_id).await?;
    let goals = load_goals(&mut tx, id).await?;
    let mut seen = HashSet::new();
    for w in &req.weights {
        if w.weight > 100 {
            return Err(AppError::invalid("weights must be between 0 and 100"));
        }
        if !seen.insert(w.goal_id) {
            return Err(AppError::invalid("each savings goal may appear only once"));
        }
        if !goals
            .iter()
            .any(|g| g.id == w.goal_id && g.account_ids.contains(&account_id))
        {
            return Err(AppError::NotFound("savings goal"));
        }
    }
    sqlx::query("UPDATE accounts SET goal_weighting = ? WHERE id = ?")
        .bind(to_db(&req.mode))
        .bind(account_id.to_string())
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE savings_goal_accounts SET weight = NULL WHERE account_id = ?")
        .bind(account_id.to_string())
        .execute(&mut *tx)
        .await?;
    for w in &req.weights {
        sqlx::query("UPDATE savings_goal_accounts SET weight = ? WHERE account_id = ? AND goal_id = ?")
            .bind(w.weight)
            .bind(account_id.to_string())
            .bind(w.goal_id.to_string())
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Json(load_account(&state.db, id, account_id).await?))
}
