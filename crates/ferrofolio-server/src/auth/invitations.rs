//! Sign-up invitations. Admins create them in the API or with
//! `ferrofolio invite` (handy on headless servers).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferrofolio_types::auth::{CreateInvitationRequest, Invitation, UserRef};
use sqlx::{SqliteConnection, SqlitePool};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use super::{CurrentUser, hash_token, new_token};
use crate::app::AppState;
use crate::error::{ApiResult, AppError, JsonBody};
use crate::util::{clean_optional, now, parse_uuid};

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(create_invitation, list_invitations))
        .routes(routes!(delete_invitation))
}

/// An invitation that may be used right now.
pub struct Usable {
    pub id: String,
    pub admin: bool,
}

pub async fn find_usable(conn: &mut SqliteConnection, token: &str) -> ApiResult<Usable> {
    let row: Option<(String, bool)> = sqlx::query_as(
        "SELECT id, admin FROM invitations WHERE token_hash = ? AND used_by IS NULL AND expires_at > ?",
    )
    .bind(hash_token(token.trim()))
    .bind(now())
    .fetch_optional(conn)
    .await?;
    row.map(|(id, admin)| Usable { id, admin })
        .ok_or_else(|| AppError::forbidden("the invitation is invalid, used or expired"))
}

/// Creates an invitation and returns it with its token (shown only once).
pub async fn create(
    db: &SqlitePool,
    created_by: Option<Uuid>,
    req: CreateInvitationRequest,
) -> ApiResult<Invitation> {
    let days = req.expires_in_days.unwrap_or(7);
    if !(1..=90).contains(&days) {
        return Err(AppError::invalid("expires_in_days must be between 1 and 90"));
    }
    let note = clean_optional("note", req.note.as_deref(), 200)?;
    let token = new_token()?;
    let id = Uuid::now_v7();
    let now = now();
    let expires_at = now + i64::from(days) * 86_400;
    sqlx::query(
        "INSERT INTO invitations (id, token_hash, created_by, admin, note, expires_at, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(id.to_string())
    .bind(hash_token(&token))
    .bind(created_by.map(|u| u.to_string()))
    .bind(req.admin)
    .bind(&note)
    .bind(expires_at)
    .bind(now)
    .execute(db)
    .await?;
    Ok(Invitation {
        id,
        token: Some(token),
        admin: req.admin,
        note,
        expires_at: timestamp(expires_at),
        used_by: None,
    })
}

fn timestamp(secs: i64) -> DateTime<Utc> {
    DateTime::<Utc>::from_timestamp(secs, 0).unwrap_or_default()
}

/// Create an invitation (admins only). The token is shown only in this
/// response.
#[utoipa::path(
    post,
    path = "/api/v1/admin/invitations",
    tag = "admin",
    request_body = CreateInvitationRequest,
    responses(
        (status = 201, description = "Invitation created", body = Invitation),
        (status = 403, description = "Not an admin", body = ferrofolio_types::ApiError)
    ),
    security(("session" = []))
)]
pub async fn create_invitation(
    State(state): State<AppState>,
    user: CurrentUser,
    JsonBody(req): JsonBody<CreateInvitationRequest>,
) -> ApiResult<(StatusCode, Json<Invitation>)> {
    user.require_admin()?;
    let inv = create(&state.db, Some(user.id), req).await?;
    Ok((StatusCode::CREATED, Json(inv)))
}

/// List invitations (admins only), newest first.
#[utoipa::path(
    get,
    path = "/api/v1/admin/invitations",
    tag = "admin",
    responses(
        (status = 200, description = "All invitations", body = Vec<Invitation>),
        (status = 403, description = "Not an admin", body = ferrofolio_types::ApiError)
    ),
    security(("session" = []))
)]
pub async fn list_invitations(
    State(state): State<AppState>,
    user: CurrentUser,
) -> ApiResult<Json<Vec<Invitation>>> {
    user.require_admin()?;
    type Row = (
        String,
        bool,
        Option<String>,
        i64,
        Option<String>,
        Option<String>,
        Option<String>,
    );
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT i.id, i.admin, i.note, i.expires_at, u.id, u.username, u.display_name
         FROM invitations i LEFT JOIN users u ON u.id = i.used_by
         ORDER BY i.created_at DESC, i.id DESC",
    )
    .fetch_all(&state.db)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for (id, admin, note, expires_at, uid, username, display_name) in rows {
        let used_by = match (uid, username, display_name) {
            (Some(uid), Some(username), Some(display_name)) => Some(UserRef {
                id: parse_uuid(&uid)?,
                username,
                display_name,
            }),
            _ => None,
        };
        out.push(Invitation {
            id: parse_uuid(&id)?,
            token: None,
            admin,
            note,
            expires_at: timestamp(expires_at),
            used_by,
        });
    }
    Ok(Json(out))
}

/// Revoke an invitation (admins only).
#[utoipa::path(
    delete,
    path = "/api/v1/admin/invitations/{id}",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Invitation id")),
    responses(
        (status = 204, description = "Invitation revoked"),
        (status = 404, description = "No such invitation", body = ferrofolio_types::ApiError)
    ),
    security(("session" = []))
)]
pub async fn delete_invitation(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    user.require_admin()?;
    let done = sqlx::query("DELETE FROM invitations WHERE id = ?")
        .bind(id.to_string())
        .execute(&state.db)
        .await?;
    if done.rows_affected() == 0 {
        return Err(AppError::NotFound("invitation"));
    }
    Ok(StatusCode::NO_CONTENT)
}
