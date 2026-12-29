//! Portfolios and sharing. Every portfolio has exactly one owner; the owner
//! shares it with editors and viewers. Portfolios a user is no member of
//! answer 404, so their existence does not leak (admins included).

use std::collections::HashSet;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use ferrofolio_core::{Action, Currency, PortfolioRole};
use ferrofolio_types::auth::UserRef;
use ferrofolio_types::banking::Disconnected;
use ferrofolio_types::portfolio::{
    CreatePortfolio, Member, Portfolio, ShareRequest, TransferOwnership, UpdatePortfolio,
};
use sqlx::{SqliteConnection, SqliteExecutor};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::app::AppState;
use crate::auth::{CurrentUser, begin_immediate};
use crate::enable_banking::{end_consents, portfolio_consents};
use crate::error::{ApiResult, AppError, JsonBody};
use crate::util::{clean_name, from_db, parse_uuid, to_db};

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_portfolios, create_portfolio))
        .routes(routes!(get_portfolio, update_portfolio, delete_portfolio))
        .routes(routes!(list_members, share))
        .routes(routes!(remove_member))
        .routes(routes!(transfer_ownership))
}

/// The caller's role on a portfolio, checked against `action`.
pub async fn authorize(
    db: impl SqliteExecutor<'_>,
    portfolio_id: Uuid,
    user: &CurrentUser,
    action: Action,
) -> ApiResult<PortfolioRole> {
    let role: Option<(String,)> =
        sqlx::query_as("SELECT role FROM portfolio_members WHERE portfolio_id = ? AND user_id = ?")
            .bind(portfolio_id.to_string())
            .bind(user.id.to_string())
            .fetch_optional(db)
            .await?;
    let role: PortfolioRole = match role {
        Some((r,)) => from_db(&r)?,
        None => return Err(AppError::NotFound("portfolio")),
    };
    if role.allows(action) {
        Ok(role)
    } else {
        Err(AppError::forbidden(match role {
            PortfolioRole::Viewer => "viewers can only read this portfolio",
            _ => "only the owner can do this",
        }))
    }
}

type PortfolioRow = (String, String, String, String, String, String, String);

/// Shared SELECT; a macro so `concat!` keeps the SQL a static literal.
macro_rules! portfolio_select {
    () => {
        "SELECT p.id, p.name, p.base_currency, me.role, o.id, o.username, o.display_name
     FROM portfolios p
     JOIN portfolio_members me ON me.portfolio_id = p.id AND me.user_id = ?
     JOIN portfolio_members om ON om.portfolio_id = p.id AND om.role = 'owner'
     JOIN users o ON o.id = om.user_id"
    };
}

fn portfolio_from_row(row: PortfolioRow) -> ApiResult<Portfolio> {
    let (id, name, currency, role, owner_id, owner_username, owner_display) = row;
    Ok(Portfolio {
        id: parse_uuid(&id)?,
        name,
        base_currency: currency
            .parse()
            .map_err(|e| anyhow::anyhow!("bad currency in database: {e}"))?,
        role: from_db(&role)?,
        owner: UserRef {
            id: parse_uuid(&owner_id)?,
            username: owner_username,
            display_name: owner_display,
        },
    })
}

async fn load_portfolio(db: impl SqliteExecutor<'_>, id: Uuid, user: &CurrentUser) -> ApiResult<Portfolio> {
    let row: Option<PortfolioRow> = sqlx::query_as(concat!(portfolio_select!(), " WHERE p.id = ?"))
        .bind(user.id.to_string())
        .bind(id.to_string())
        .fetch_optional(db)
        .await?;
    portfolio_from_row(row.ok_or(AppError::NotFound("portfolio"))?)
}

pub async fn base_currency(db: impl SqliteExecutor<'_>, id: Uuid) -> ApiResult<Currency> {
    let (c,): (String,) = sqlx::query_as("SELECT base_currency FROM portfolios WHERE id = ?")
        .bind(id.to_string())
        .fetch_one(db)
        .await?;
    Ok(c.parse()
        .map_err(|e| anyhow::anyhow!("bad currency in database: {e}"))?)
}

/// Portfolios the caller owns or that are shared with them.
#[utoipa::path(
    get,
    path = "/api/v1/portfolios",
    tag = "portfolios",
    responses((status = 200, description = "Portfolios", body = Vec<Portfolio>)),
    security(("session" = []))
)]
pub async fn list_portfolios(
    State(state): State<AppState>,
    user: CurrentUser,
) -> ApiResult<Json<Vec<Portfolio>>> {
    let rows: Vec<PortfolioRow> = sqlx::query_as(concat!(portfolio_select!(), " ORDER BY p.name, p.id"))
        .bind(user.id.to_string())
        .fetch_all(&state.db)
        .await?;
    Ok(Json(
        rows.into_iter()
            .map(portfolio_from_row)
            .collect::<ApiResult<_>>()?,
    ))
}

/// Create a portfolio; the caller becomes its owner.
#[utoipa::path(
    post,
    path = "/api/v1/portfolios",
    tag = "portfolios",
    request_body = CreatePortfolio,
    responses((status = 201, description = "Portfolio created", body = Portfolio)),
    security(("session" = []))
)]
pub async fn create_portfolio(
    State(state): State<AppState>,
    user: CurrentUser,
    JsonBody(req): JsonBody<CreatePortfolio>,
) -> ApiResult<(StatusCode, Json<Portfolio>)> {
    let name = clean_name("name", &req.name, 100)?;
    let currency = req.base_currency.unwrap_or(Currency::EUR);
    let id = Uuid::now_v7();
    // Portfolio and owner in one transaction: no portfolio without owner.
    let mut tx = state.db.begin().await?;
    sqlx::query("INSERT INTO portfolios (id, name, base_currency) VALUES (?, ?, ?)")
        .bind(id.to_string())
        .bind(&name)
        .bind(currency.as_str())
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO portfolio_members (portfolio_id, user_id, role) VALUES (?, ?, 'owner')")
        .bind(id.to_string())
        .bind(user.id.to_string())
        .execute(&mut *tx)
        .await?;
    let portfolio = load_portfolio(&mut *tx, id, &user).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(portfolio)))
}

/// One portfolio.
#[utoipa::path(
    get,
    path = "/api/v1/portfolios/{id}",
    tag = "portfolios",
    params(("id" = Uuid, Path, description = "Portfolio id")),
    responses(
        (status = 200, description = "The portfolio", body = Portfolio),
        (status = 404, description = "No such portfolio, or not shared with the caller", body = ferrofolio_types::ApiError)
    ),
    security(("session" = []))
)]
pub async fn get_portfolio(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Portfolio>> {
    Ok(Json(load_portfolio(&state.db, id, &user).await?))
}

/// Rename a portfolio or change its base currency (editors and owner).
#[utoipa::path(
    patch,
    path = "/api/v1/portfolios/{id}",
    tag = "portfolios",
    params(("id" = Uuid, Path, description = "Portfolio id")),
    request_body = UpdatePortfolio,
    responses((status = 200, description = "Updated portfolio", body = Portfolio)),
    security(("session" = []))
)]
pub async fn update_portfolio(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    JsonBody(req): JsonBody<UpdatePortfolio>,
) -> ApiResult<Json<Portfolio>> {
    authorize(&state.db, id, &user, Action::EditData).await?;
    if let Some(name) = &req.name {
        sqlx::query("UPDATE portfolios SET name = ? WHERE id = ?")
            .bind(clean_name("name", name, 100)?)
            .bind(id.to_string())
            .execute(&state.db)
            .await?;
    }
    if let Some(currency) = req.base_currency {
        sqlx::query("UPDATE portfolios SET base_currency = ? WHERE id = ?")
            .bind(currency.as_str())
            .bind(id.to_string())
            .execute(&state.db)
            .await?;
    }
    Ok(Json(load_portfolio(&state.db, id, &user).await?))
}

/// Delete a portfolio with all its data (owner only). Ends the consents of
/// its connected banks first, including those other members connected.
#[utoipa::path(
    delete,
    path = "/api/v1/portfolios/{id}",
    tag = "portfolios",
    params(("id" = Uuid, Path, description = "Portfolio id")),
    responses(
        (status = 200, description = "Deleted", body = Disconnected),
        (status = 502, description = "Enable Banking cannot be reached; the portfolio and its connections stay, those whose consent has ended as expired")
    ),
    security(("session" = []))
)]
pub async fn delete_portfolio(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Disconnected>> {
    let mut open_consents = Vec::new();
    let mut handled = HashSet::new();
    // While the banks are asked, a member may connect another one or the
    // owner may change, so both are checked again before anything is deleted.
    let mut tx = loop {
        let mut tx = begin_immediate(&state).await?;
        authorize(&mut *tx, id, &user, Action::Delete).await?;
        let left: Vec<_> = portfolio_consents(&mut *tx, id)
            .await?
            .into_iter()
            .filter(|c| handled.insert(c.connection_id.clone()))
            .collect();
        if left.is_empty() {
            break tx;
        }
        tx.rollback().await?;
        open_consents.extend(end_consents(&state, left).await?);
    };
    sqlx::query("DELETE FROM portfolios WHERE id = ?")
        .bind(id.to_string())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(Disconnected { open_consents }))
}

async fn members(db: impl SqliteExecutor<'_>, id: Uuid) -> ApiResult<Vec<Member>> {
    let rows: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT u.id, u.username, u.display_name, m.role
         FROM portfolio_members m JOIN users u ON u.id = m.user_id
         WHERE m.portfolio_id = ?
         ORDER BY CASE m.role WHEN 'owner' THEN 0 WHEN 'editor' THEN 1 ELSE 2 END, u.username",
    )
    .bind(id.to_string())
    .fetch_all(db)
    .await?;
    rows.into_iter()
        .map(|(uid, username, display_name, role)| {
            Ok(Member {
                user: UserRef {
                    id: parse_uuid(&uid)?,
                    username,
                    display_name,
                },
                role: from_db(&role)?,
            })
        })
        .collect()
}

/// Everyone who has access to the portfolio, owner first.
#[utoipa::path(
    get,
    path = "/api/v1/portfolios/{id}/members",
    tag = "portfolios",
    params(("id" = Uuid, Path, description = "Portfolio id")),
    responses((status = 200, description = "Members", body = Vec<Member>)),
    security(("session" = []))
)]
pub async fn list_members(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Vec<Member>>> {
    authorize(&state.db, id, &user, Action::Read).await?;
    Ok(Json(members(&state.db, id).await?))
}

/// Share the portfolio with a user, or change a member's role (owner only).
#[utoipa::path(
    put,
    path = "/api/v1/portfolios/{id}/members",
    tag = "portfolios",
    params(("id" = Uuid, Path, description = "Portfolio id")),
    request_body = ShareRequest,
    responses(
        (status = 200, description = "Members after the change", body = Vec<Member>),
        (status = 404, description = "No such user", body = ferrofolio_types::ApiError)
    ),
    security(("session" = []))
)]
pub async fn share(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    JsonBody(req): JsonBody<ShareRequest>,
) -> ApiResult<Json<Vec<Member>>> {
    let mut tx = begin_immediate(&state).await?;
    authorize(&mut *tx, id, &user, Action::ManageMembers).await?;
    let target: Option<(String,)> =
        sqlx::query_as("SELECT id FROM users WHERE username = ? AND status = 'active'")
            .bind(req.username.trim())
            .fetch_optional(&mut *tx)
            .await?;
    let Some((target,)) = target else {
        return Err(AppError::NotFound("user"));
    };
    if target == user.id.to_string() {
        return Err(AppError::invalid("you already own this portfolio"));
    }
    let role = to_db(&PortfolioRole::from(req.role));
    sqlx::query(
        "INSERT INTO portfolio_members (portfolio_id, user_id, role, invited_by) VALUES (?, ?, ?, ?)
         ON CONFLICT (portfolio_id, user_id) DO UPDATE SET role = excluded.role",
    )
    .bind(id.to_string())
    .bind(&target)
    .bind(role)
    .bind(user.id.to_string())
    .execute(&mut *tx)
    .await?;
    let list = members(&mut *tx, id).await?;
    tx.commit().await?;
    Ok(Json(list))
}

/// Remove a member (owner), or leave a portfolio shared with you. The owner
/// cannot be removed; transfer ownership or delete the portfolio instead.
#[utoipa::path(
    delete,
    path = "/api/v1/portfolios/{id}/members/{user_id}",
    tag = "portfolios",
    params(
        ("id" = Uuid, Path, description = "Portfolio id"),
        ("user_id" = Uuid, Path, description = "Member to remove")
    ),
    responses((status = 204, description = "Removed")),
    security(("session" = []))
)]
pub async fn remove_member(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, member)): Path<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    let mut tx = begin_immediate(&state).await?;
    let action = if member == user.id {
        Action::Read
    } else {
        Action::ManageMembers
    };
    authorize(&mut *tx, id, &user, action).await?;
    let done = sqlx::query(
        "DELETE FROM portfolio_members WHERE portfolio_id = ? AND user_id = ? AND role <> 'owner'",
    )
    .bind(id.to_string())
    .bind(member.to_string())
    .execute(&mut *tx)
    .await?;
    if done.rows_affected() == 0 {
        // Roll back now: a dropped transaction only queues its rollback, and
        // the DELETE above holds the write lock until it runs, so the next
        // writer could time out with "database is locked".
        tx.rollback().await?;
        return Err(if member == user.id {
            AppError::invalid("the owner cannot leave; transfer ownership or delete the portfolio")
        } else {
            AppError::NotFound("member")
        });
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Make another member the owner (owner only). The previous owner stays as
/// an editor.
#[utoipa::path(
    post,
    path = "/api/v1/portfolios/{id}/transfer",
    tag = "portfolios",
    params(("id" = Uuid, Path, description = "Portfolio id")),
    request_body = TransferOwnership,
    responses((status = 200, description = "Members after the transfer", body = Vec<Member>)),
    security(("session" = []))
)]
pub async fn transfer_ownership(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    JsonBody(req): JsonBody<TransferOwnership>,
) -> ApiResult<Json<Vec<Member>>> {
    let mut tx = begin_immediate(&state).await?;
    // Authorize first: non-members get 404, not a hint that the portfolio exists.
    authorize(&mut *tx, id, &user, Action::TransferOwnership).await?;
    if req.user_id == user.id {
        return Err(AppError::invalid("you already own this portfolio"));
    }
    transfer(&mut tx, id, user.id, req.user_id).await?;
    let list = members(&mut *tx, id).await?;
    tx.commit().await?;
    Ok(Json(list))
}

/// Swaps the owner inside a transaction. The single-owner index forbids two
/// owners, so the old owner is demoted first.
async fn transfer(conn: &mut SqliteConnection, id: Uuid, from: Uuid, to: Uuid) -> ApiResult<()> {
    let target = sqlx::query("SELECT 1 FROM portfolio_members WHERE portfolio_id = ? AND user_id = ?")
        .bind(id.to_string())
        .bind(to.to_string())
        .fetch_optional(&mut *conn)
        .await?;
    if target.is_none() {
        return Err(AppError::invalid("share the portfolio with this user first"));
    }
    sqlx::query("UPDATE portfolio_members SET role = 'editor' WHERE portfolio_id = ? AND user_id = ?")
        .bind(id.to_string())
        .bind(from.to_string())
        .execute(&mut *conn)
        .await?;
    sqlx::query("UPDATE portfolio_members SET role = 'owner' WHERE portfolio_id = ? AND user_id = ?")
        .bind(id.to_string())
        .bind(to.to_string())
        .execute(&mut *conn)
        .await?;
    Ok(())
}
