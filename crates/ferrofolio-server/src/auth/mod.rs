//! Accounts and sessions: sign-up, password login, logout, invitations.
//!
//! A session is an opaque random token. The server stores only its SHA-256
//! hash. Browsers get it as an HttpOnly cookie, apps send it as a bearer
//! token. Cookie-authenticated requests that change data must carry the
//! `X-Ferrofolio-Csrf` header, which a cross-site form cannot set.

pub mod invitations;
pub mod oidc;
pub mod passkeys;
pub mod password;
pub mod pending;

use std::sync::Arc;

use axum::Json;
use axum::extract::{FromRequestParts, State};
use axum::http::StatusCode;
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Utc};
use ferrofolio_types::SignupMode;
use ferrofolio_types::auth::{ChangePasswordRequest, LoginRequest, Session, SignupRequest, User};
use sha2::{Digest, Sha256};
use sqlx::{Sqlite, SqliteConnection};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::app::AppState;
use crate::error::{ApiResult, AppError, CauseVisible, JsonBody};
use crate::util::{clean_optional, now, parse_uuid};

pub const COOKIE_NAME: &str = "ferrofolio_session";
pub const CSRF_HEADER: &str = "x-ferrofolio-csrf";

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(signup))
        .routes(routes!(login))
        .routes(routes!(logout))
        .routes(routes!(me))
        .routes(routes!(change_password))
        .merge(invitations::routes())
        .merge(passkeys::routes())
        .merge(oidc::routes())
}

/// In-memory state of the login methods.
pub struct AuthState {
    pub passkeys: passkeys::Passkeys,
    pub oidc: oidc::Oidc,
    limiter: Arc<pending::LoginLimiter>,
    /// Checks of the current password by signed-in users, by session: a
    /// stolen one must not keep its owner from changing the password.
    current_password_checks: Arc<pending::LoginLimiter>,
}

impl AuthState {
    pub fn new(config: &crate::Config) -> anyhow::Result<Self> {
        Ok(Self {
            passkeys: passkeys::Passkeys::new(config)?,
            oidc: oidc::Oidc::new()?,
            limiter: Arc::default(),
            current_password_checks: Arc::default(),
        })
    }
}

/// The signed-in user of a request.
#[derive(Debug, Clone)]
pub struct CurrentUser {
    pub id: Uuid,
    pub username: String,
    pub display_name: String,
    pub is_admin: bool,
    token_hash: String,
}

impl CurrentUser {
    pub fn to_api(&self) -> User {
        User {
            id: self.id,
            username: self.username.clone(),
            display_name: self.display_name.clone(),
            is_admin: self.is_admin,
        }
    }

    /// The hash that names this session in the database.
    pub fn session(&self) -> &str {
        &self.token_hash
    }

    pub fn require_admin(&self) -> ApiResult<()> {
        if self.is_admin {
            Ok(())
        } else {
            Err(AppError::forbidden("admins only"))
        }
    }
}

impl FromRequestParts<AppState> for CurrentUser {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let (token, via_cookie) = match bearer_token(&parts.headers) {
            Some(t) => (t, false),
            None => (cookie_token(&parts.headers).ok_or(AppError::Unauthorized)?, true),
        };
        if via_cookie && !parts.method.is_safe() && !parts.headers.contains_key(CSRF_HEADER) {
            return Err(AppError::forbidden("missing X-Ferrofolio-Csrf header"));
        }
        let token_hash = hash_token(&token);
        let now = now();
        let row: Option<(String, String, String, bool, i64)> = sqlx::query_as(
            "SELECT u.id, u.username, u.display_name, u.is_admin, s.last_seen_at
             FROM sessions s JOIN users u ON u.id = s.user_id
             WHERE s.token_hash = ? AND s.expires_at > ? AND u.status = 'active'",
        )
        .bind(&token_hash)
        .bind(now)
        .fetch_optional(&state.db)
        .await?;
        let (id, username, display_name, is_admin, last_seen) = row.ok_or(AppError::Unauthorized)?;

        // Sliding expiry. Long sessions write at most once a minute; short
        // ones renew after a quarter of their lifetime so they never lapse
        // while in use.
        let ttl = session_ttl_secs(state);
        if now - last_seen >= (ttl / 4).clamp(1, 60) {
            sqlx::query("UPDATE sessions SET last_seen_at = ?, expires_at = ? WHERE token_hash = ?")
                .bind(now)
                .bind(now.saturating_add(ttl))
                .bind(&token_hash)
                .execute(&state.db)
                .await?;
            // The browser drops the cookie at its original Max-Age; send a new one.
            if via_cookie && let Some(slot) = parts.extensions.get::<CookieRenewal>() {
                *slot.0.lock().expect("cookie slot") = Some(session_cookie(state, &token, ttl));
            }
        }

        let is_admin = is_admin || state.config.is_admin_user(&username);
        if is_admin
            && !state.config.demo
            && let Some(slot) = parts.extensions.get::<CauseVisible>()
        {
            slot.allow();
        }
        Ok(CurrentUser {
            id: parse_uuid(&id)?,
            username,
            display_name,
            is_admin,
            token_hash,
        })
    }
}

/// Session lifetime in seconds; the config caps it, so this cannot overflow.
fn session_ttl_secs(state: &AppState) -> i64 {
    i64::try_from(state.config.session_ttl.as_secs()).unwrap_or(i64::MAX / 4)
}

/// Slot a middleware puts into each request so that the session extractor
/// can hand back a renewed cookie; see [`renew_cookie`].
#[derive(Clone, Default)]
pub struct CookieRenewal(std::sync::Arc<std::sync::Mutex<Option<HeaderValue>>>);

/// Adds the renewed session cookie, if any, to the response.
pub async fn renew_cookie(mut req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let slot = CookieRenewal::default();
    req.extensions_mut().insert(slot.clone());
    let mut res = next.run(req).await;
    let cookie = slot.0.lock().expect("cookie slot").take();
    if let Some(cookie) = cookie
        && !res.headers().contains_key(header::SET_COOKIE)
    {
        res.headers_mut().append(header::SET_COOKIE, cookie);
    }
    res
}

fn bearer_token(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| token.trim().to_owned())
        .filter(|t| !t.is_empty())
}

fn cookie_token(headers: &HeaderMap) -> Option<String> {
    cookie_value(headers, COOKIE_NAME)
}

pub fn cookie_value(headers: &HeaderMap, cookie: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == cookie)
        .map(|(_, value)| value.to_owned())
        .filter(|t| !t.is_empty())
}

pub fn new_token() -> anyhow::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("no randomness: {e}"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub fn hash_token(token: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(token.as_bytes()))
}

/// Starts a session for a user and builds the login response.
pub async fn start_session(
    state: &AppState,
    user_id: Uuid,
    headers: &HeaderMap,
    status: StatusCode,
) -> ApiResult<Response> {
    start_session_checked(state, user_id, headers, status, None).await
}

/// Like [`start_session`], but only if the credential that was just used to
/// sign in still exists (and, for a password, still has the verified hash).
/// The check and the insert are one statement, so removing the credential or
/// changing the password either revokes this session or makes the login fail.
pub async fn start_session_checked(
    state: &AppState,
    user_id: Uuid,
    headers: &HeaderMap,
    status: StatusCode,
    verified: Option<(&str, Option<&str>)>,
) -> ApiResult<Response> {
    let token = new_token()?;
    let now = now();
    let ttl = session_ttl_secs(state);
    let user_agent = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.chars().take(200).collect::<String>());
    let (cred_id, cred_hash) = verified.unzip();
    sqlx::query("DELETE FROM sessions WHERE expires_at <= ?")
        .bind(now)
        .execute(&state.db)
        .await?;
    let inserted = sqlx::query(
        "INSERT INTO sessions (token_hash, user_id, created_at, last_seen_at, expires_at, user_agent)
         SELECT ?, ?, ?, ?, ?, ?
         WHERE ? IS NULL OR EXISTS (
             SELECT 1 FROM credentials WHERE id = ? AND user_id = ? AND (? IS NULL OR password_hash = ?))",
    )
    .bind(hash_token(&token))
    .bind(user_id.to_string())
    .bind(now)
    .bind(now)
    .bind(now.saturating_add(ttl))
    .bind(user_agent)
    .bind(cred_id)
    .bind(cred_id)
    .bind(user_id.to_string())
    .bind(cred_hash.flatten())
    .bind(cred_hash.flatten())
    .execute(&state.db)
    .await?;
    if inserted.rows_affected() == 0 {
        return Err(AppError::BadCredentials);
    }

    let user = load_user(&state.db, state, user_id).await?;
    let cookie = session_cookie(state, &token, ttl);
    let body = Session {
        token,
        expires_at: DateTime::<Utc>::from_timestamp(now.saturating_add(ttl), 0).unwrap_or_default(),
        user,
    };
    Ok((status, [(header::SET_COOKIE, cookie)], Json(body)).into_response())
}

/// Takes the session cookie away from the browser.
pub fn no_session_cookie(state: &AppState) -> HeaderValue {
    session_cookie(state, "", 0)
}

fn session_cookie(state: &AppState, value: &str, max_age: i64) -> HeaderValue {
    let secure = if state.config.secure_cookies() {
        "; Secure"
    } else {
        ""
    };
    HeaderValue::from_str(&format!(
        "{COOKIE_NAME}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}{secure}"
    ))
    .expect("cookie is ASCII")
}

async fn load_user(db: &sqlx::SqlitePool, state: &AppState, id: Uuid) -> ApiResult<User> {
    let (username, display_name, is_admin): (String, String, bool) =
        sqlx::query_as("SELECT username, display_name, is_admin FROM users WHERE id = ?")
            .bind(id.to_string())
            .fetch_one(db)
            .await?;
    let is_admin = is_admin || state.config.is_admin_user(&username);
    Ok(User {
        id,
        username,
        display_name,
        is_admin,
    })
}

/// Whether `username` is the shared login of a demo server.
fn is_demo_login(state: &AppState, username: &str) -> bool {
    state.config.demo && username.eq_ignore_ascii_case(crate::demo::USERNAME)
}

/// On a demo server, visitors share one account: anything that changes how
/// it signs in (password, passkeys, single sign-on links) would lock the
/// others out until the next reset, so it is refused.
pub(crate) fn deny_in_demo(state: &AppState, message: &str) -> ApiResult<()> {
    if state.config.demo {
        return Err(AppError::forbidden(message));
    }
    Ok(())
}

/// Longest username [`validate_username`] accepts.
const MAX_USERNAME_CHARS: usize = 32;

pub fn validate_username(username: &str) -> ApiResult<String> {
    let username = username.trim();
    let len = username.chars().count();
    let valid_chars = username
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    let starts_alnum = username.chars().next().is_some_and(|c| c.is_ascii_alphanumeric());
    if !(3..=MAX_USERNAME_CHARS).contains(&len) || !valid_chars || !starts_alnum {
        return Err(AppError::invalid(
            "username must be 3 to 32 characters: letters, digits, '.', '_' or '-', starting with a letter or digit",
        ));
    }
    Ok(username.to_owned())
}

/// Whether a new account may be created now, and if it becomes an admin.
/// Only binding inside the transaction that inserts the user; elsewhere it
/// merely fails early.
pub async fn admission(
    conn: &mut SqliteConnection,
    state: &AppState,
    username: &str,
    invitation: Option<&str>,
    via_oidc: bool,
) -> ApiResult<Admission> {
    let config = &state.config;
    // A demo's data is reset by deleting every account and seeding again.
    // In between the server looks new, which must not let a visitor claim
    // it; only the seeder (which opens sign-up for itself) creates accounts.
    if config.demo && config.signup == SignupMode::Closed {
        return Err(AppError::forbidden("sign-up is closed on this demo"));
    }
    let (users,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM users")
        .fetch_one(&mut *conn)
        .await?;
    if users == 0 {
        // The first account bootstraps the server whatever the sign-up mode,
        // as documented; FERROFOLIO_ADMIN_USERS restricts who that may be.
        if !config.admin_users.is_empty() && !config.is_admin_user(username) {
            return Err(AppError::forbidden(
                "on a new server the first account must be one of FERROFOLIO_ADMIN_USERS",
            ));
        }
        return Ok(Admission {
            admin: true,
            invitation: None,
        });
    }

    let invitation = match invitation {
        Some(token) => Some(invitations::find_usable(&mut *conn, token).await?),
        None => None,
    };
    let allowed = match config.signup {
        SignupMode::Open => true,
        SignupMode::Invite => invitation.is_some(),
        SignupMode::OidcOnly => via_oidc,
        SignupMode::Closed => false,
    };
    if !allowed {
        return Err(AppError::forbidden(match config.signup {
            SignupMode::Invite => "sign-up needs an invitation",
            SignupMode::OidcOnly => "sign-up is only possible with single sign-on",
            _ => "sign-up is closed",
        }));
    }
    Ok(Admission {
        admin: invitation.as_ref().is_some_and(|i| i.admin),
        invitation,
    })
}

pub struct Admission {
    pub admin: bool,
    pub invitation: Option<invitations::Usable>,
}

impl Admission {
    /// Records that the new user used the invitation.
    pub async fn consume(&self, conn: &mut SqliteConnection, user_id: Uuid) -> ApiResult<()> {
        if let Some(inv) = &self.invitation {
            let done = sqlx::query(
                "UPDATE invitations SET used_by = ?, used_at = ? WHERE id = ? AND used_by IS NULL",
            )
            .bind(user_id.to_string())
            .bind(now())
            .bind(&inv.id)
            .execute(conn)
            .await?;
            if done.rows_affected() != 1 {
                return Err(AppError::forbidden("the invitation was already used"));
            }
        }
        Ok(())
    }
}

/// Only fails early, like [`admission`]; [`insert_user`] has the last word.
pub async fn ensure_username_free(conn: &mut SqliteConnection, username: &str) -> ApiResult<()> {
    let taken = sqlx::query("SELECT 1 FROM users WHERE username = ?")
        .bind(username)
        .fetch_optional(conn)
        .await?;
    if taken.is_some() {
        return Err(username_taken());
    }
    Ok(())
}

fn username_taken() -> AppError {
    AppError::Conflict("this username is taken".into())
}

/// Inserts a user row; the caller adds credentials in the same transaction.
pub async fn insert_user(
    conn: &mut SqliteConnection,
    username: &str,
    display_name: &str,
    admin: bool,
) -> ApiResult<Uuid> {
    let id = Uuid::now_v7();
    sqlx::query("INSERT INTO users (id, username, display_name, is_admin) VALUES (?, ?, ?, ?)")
        .bind(id.to_string())
        .bind(username)
        .bind(display_name)
        .bind(admin)
        .execute(conn)
        .await
        .map_err(|e| match AppError::from(e) {
            AppError::Conflict(_) => username_taken(),
            other => other,
        })?;
    Ok(id)
}

pub async fn begin_immediate(state: &AppState) -> ApiResult<sqlx::Transaction<'static, Sqlite>> {
    // IMMEDIATE takes the write lock up front, so what the transaction reads
    // stays true until it writes: two sign-ups on an empty server cannot both
    // become the first admin. Without it, a write fails with "database is
    // locked" if someone else wrote since the transaction's first read.
    Ok(state.db.begin_with("BEGIN IMMEDIATE").await?)
}

/// Create an account with username and password.
///
/// On an empty server the first account becomes admin. Afterwards
/// `FERROFOLIO_SIGNUP` decides: `open`, `invite` (needs `invitation`),
/// `oidc_only` or `closed`.
#[utoipa::path(
    post,
    path = "/api/v1/auth/signup",
    tag = "auth",
    request_body = SignupRequest,
    responses(
        (status = 201, description = "Account created and signed in", body = Session),
        (status = 403, description = "Sign-up not allowed", body = ferrofolio_types::ApiError),
        (status = 409, description = "Username taken", body = ferrofolio_types::ApiError),
        (status = 422, description = "Invalid input, or `weak_password`", body = ferrofolio_types::ApiError)
    )
)]
pub async fn signup(
    State(state): State<AppState>,
    headers: HeaderMap,
    JsonBody(req): JsonBody<SignupRequest>,
) -> ApiResult<Response> {
    if !state.config.auth_password {
        return Err(AppError::forbidden("password sign-in is disabled"));
    }
    let username = validate_username(&req.username)?;
    let display_name =
        clean_optional("display name", req.display_name.as_deref(), 64)?.unwrap_or_else(|| username.clone());
    // Fail early; the checks run again when the account is created.
    let mut conn = state.db.acquire().await?;
    admission(&mut conn, &state, &username, req.invitation.as_deref(), false).await?;
    ensure_username_free(&mut conn, &username).await?;
    drop(conn);
    password::validate(&req.password)?;
    // The demo's password is public and only its seeder can sign up there.
    if !state.config.demo {
        password::check_strength(&req.password, &[&username, &display_name]).await?;
    }
    let hash = password::hash(req.password).await?;

    let mut tx = begin_immediate(&state).await?;
    let admission = admission(&mut tx, &state, &username, req.invitation.as_deref(), false).await?;
    let user_id = insert_user(&mut tx, &username, &display_name, admission.admin).await?;
    sqlx::query("INSERT INTO credentials (id, user_id, kind, password_hash) VALUES (?, ?, 'password', ?)")
        .bind(Uuid::now_v7().to_string())
        .bind(user_id.to_string())
        .bind(hash)
        .execute(&mut *tx)
        .await?;
    admission.consume(&mut tx, user_id).await?;
    tx.commit().await?;

    tracing::info!(%user_id, admin = admission.admin, "account created");
    start_session(&state, user_id, &headers, StatusCode::CREATED).await
}

/// Sign in with username and password.
#[utoipa::path(
    post,
    path = "/api/v1/auth/login",
    tag = "auth",
    request_body = LoginRequest,
    responses(
        (status = 200, description = "Signed in", body = Session),
        (status = 401, description = "Wrong username or password", body = ferrofolio_types::ApiError),
        (status = 429, description = "Too many failed attempts", body = ferrofolio_types::ApiError)
    )
)]
pub async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    JsonBody(req): JsonBody<LoginRequest>,
) -> ApiResult<Response> {
    if !state.config.auth_password {
        return Err(AppError::forbidden("password sign-in is disabled"));
    }
    let username = req.username.trim();
    if username.chars().count() > MAX_USERNAME_CHARS {
        // No account can have such a name; don't hash or track it.
        return Err(AppError::BadCredentials);
    }
    // The demo login is public: throttling it would only let one visitor
    // lock everyone else out.
    let throttled = !is_demo_login(&state, username);
    if req.password.len() > password::MAX_LENGTH {
        return Err(AppError::BadCredentials);
    }
    let row: Option<(String, String, String)> = sqlx::query_as(
        "SELECT u.id, c.id, c.password_hash FROM users u
         JOIN credentials c ON c.user_id = u.id AND c.kind = 'password'
         WHERE u.username = ? AND u.status = 'active'",
    )
    .bind(username)
    .fetch_optional(&state.db)
    .await?;
    let (stored, ids) = match row {
        Some((user_id, cred_id, hash)) => (Some(hash.clone()), Some((user_id, cred_id, hash))),
        None => (None, None),
    };
    let attempts = throttled.then(|| password::Attempts {
        limiter: state.auth.limiter.clone(),
        key: username.to_owned(),
    });
    password::verify(stored, req.password, attempts).await?;
    let (user_id, cred_id, hash) = ids.ok_or(AppError::BadCredentials)?;
    sqlx::query("UPDATE credentials SET last_used_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?")
        .bind(&cred_id)
        .execute(&state.db)
        .await?;
    start_session_checked(
        &state,
        parse_uuid(&user_id)?,
        &headers,
        StatusCode::OK,
        Some((&cred_id, Some(&hash))),
    )
    .await
}

/// End the current session.
#[utoipa::path(
    post,
    path = "/api/v1/auth/logout",
    tag = "auth",
    responses((status = 204, description = "Signed out")),
    security(("session" = []))
)]
pub async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: CurrentUser,
) -> ApiResult<Response> {
    sqlx::query("DELETE FROM sessions WHERE token_hash = ?")
        .bind(&user.token_hash)
        .execute(&state.db)
        .await?;
    // Clear the cookie only if it belongs to the session that just ended.
    let own_cookie = cookie_token(&headers).is_some_and(|t| hash_token(&t) == user.token_hash);
    if own_cookie {
        let cookie = session_cookie(&state, "", 0);
        Ok((StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response())
    } else {
        Ok(StatusCode::NO_CONTENT.into_response())
    }
}

/// The signed-in user.
#[utoipa::path(
    get,
    path = "/api/v1/auth/me",
    tag = "auth",
    responses(
        (status = 200, description = "The signed-in user", body = User),
        (status = 401, description = "Not signed in", body = ferrofolio_types::ApiError)
    ),
    security(("session" = []))
)]
pub async fn me(user: CurrentUser) -> Json<User> {
    Json(user.to_api())
}

async fn password_hash(state: &AppState, user: &CurrentUser) -> ApiResult<Option<String>> {
    Ok(
        sqlx::query_scalar("SELECT password_hash FROM credentials WHERE user_id = ? AND kind = 'password'")
            .bind(user.id.to_string())
            .fetch_optional(&state.db)
            .await?,
    )
}

async fn check_current_password(
    state: &AppState,
    user: &CurrentUser,
    stored: String,
    password: String,
) -> ApiResult<()> {
    if password.len() > password::MAX_LENGTH {
        return Err(AppError::BadCredentials);
    }
    let attempts = password::Attempts {
        limiter: state.auth.current_password_checks.clone(),
        key: user.token_hash.clone(),
    };
    password::verify(Some(stored), password, Some(attempts)).await
}

/// Change the password. Signs out all other sessions.
#[utoipa::path(
    post,
    path = "/api/v1/auth/password",
    tag = "auth",
    request_body = ChangePasswordRequest,
    responses(
        (status = 204, description = "Password changed"),
        (status = 401, description = "Current password is wrong", body = ferrofolio_types::ApiError),
        (status = 403, description = "This account has no password", body = ferrofolio_types::ApiError),
        (status = 422, description = "Invalid new password, or `weak_password`", body = ferrofolio_types::ApiError),
        (status = 429, description = "Too many attempts with a wrong current password", body = ferrofolio_types::ApiError)
    ),
    security(("session" = []))
)]
pub async fn change_password(
    State(state): State<AppState>,
    user: CurrentUser,
    JsonBody(req): JsonBody<ChangePasswordRequest>,
) -> ApiResult<StatusCode> {
    deny_in_demo(&state, "the demo password cannot be changed")?;
    let verified_hash = password_hash(&state, &user)
        .await?
        .ok_or_else(|| AppError::forbidden("this account has no password"))?;
    password::validate(&req.new_password)?;
    check_current_password(&state, &user, verified_hash.clone(), req.current_password).await?;
    password::check_strength(&req.new_password, &[&user.username, &user.display_name]).await?;
    let hash = password::hash(req.new_password).await?;
    let mut tx = state.db.begin().await?;
    // Only replace the password that was verified; a concurrent change wins.
    let updated = sqlx::query(
        "UPDATE credentials SET password_hash = ? WHERE user_id = ? AND kind = 'password' AND password_hash = ?",
    )
    .bind(hash)
    .bind(user.id.to_string())
    .bind(&verified_hash)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(AppError::BadCredentials);
    }
    sqlx::query("DELETE FROM sessions WHERE user_id = ? AND token_hash <> ?")
        .bind(user.id.to_string())
        .bind(&user.token_hash)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
