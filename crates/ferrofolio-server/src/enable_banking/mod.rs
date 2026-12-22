//! Bank sync through Enable Banking (PSD2 account information).
//!
//! Each user brings their own Enable Banking application: in restricted
//! (free) mode an application only reads the accounts its owner linked to
//! it in the Enable Banking control panel. The user saves its id and private
//! key, picks a bank, logs in there, and the bank sends the browser back to
//! `{FERROFOLIO_PUBLIC_URL}/api/v1/connections/enable-banking/callback`.
//! A connection keeps using the application of the user who made it.
//! Each account the user shared becomes an account in the portfolio (or is
//! linked to one with the same IBAN). Syncs record the balance and add the
//! booked transactions as bookings, deduplicated by the bank's id. Banks only
//! tell the current balance, so the first sync works out the days before it
//! from the bookings: charts start with a history.
//!
//! Banks often allow only four reads a day without the user present, so
//! background syncs run every six hours by default; a sync the user starts
//! sends their IP and user agent, which banks do not count. After a rate
//! limit a connection pauses for six hours.

pub mod client;

use std::collections::{HashMap, HashSet};
use std::str::FromStr;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Days, NaiveDate, Utc};
use ferrofolio_core::{AccountKind, Action, Currency, PortfolioRole};
use ferrofolio_types::banking::{
    Bank, BankConnection, ConnectedAccount, ConnectionStatus, EnableBankingApp, EnableBankingSetup,
    SaveEnableBankingApp, StartConnection, StartedConnection, SyncReport,
};
use ferrofolio_types::portfolio::BookingKind;
use rust_decimal::Decimal;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use url::Url;
use utoipa::IntoParams;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use self::client::{Banking, Client, EbError, EbTransaction, Psu};
use crate::app::AppState;
use crate::auth::{CurrentUser, new_token};
use crate::error::{ApiResult, AppError, JsonBody};
use crate::portfolios::{authorize, base_currency};
use crate::util::{from_db, now, parse_uuid, to_db};

/// How long the user has to finish the login at the bank.
const PENDING_SECS: i64 = 3600;
/// Pause after the bank's rate limit.
const RATE_LIMIT_PAUSE_SECS: i64 = 6 * 3600;
/// How far back the first sync reads bookings and works out balances.
const FIRST_SYNC_DAYS: u64 = 90;
/// Overlap of later syncs, for bookings that arrive late.
const OVERLAP_DAYS: u64 = 7;
/// Most pages of bookings one account read may take.
const MAX_PAGES: usize = 500;
/// Longest consent asked for; most banks grant 180 days.
const MAX_CONSENT_DAYS: i64 = 180;

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_banks))
        .routes(routes!(list_connections, start_connection))
        .routes(routes!(delete_connection))
        .routes(routes!(sync_now))
        .routes(routes!(callback))
        .routes(routes!(get_app, save_app, delete_app))
}

fn banking(state: &AppState) -> ApiResult<&Banking> {
    state
        .banking
        .as_deref()
        .ok_or_else(|| AppError::forbidden("bank sync needs FERROFOLIO_PUBLIC_URL on this server"))
}

/// A client for the Enable Banking application of a user.
async fn client_of(state: &AppState, user_id: &str) -> ApiResult<Client> {
    Ok(app_client(state, user_id).await?.0)
}

/// A user's application id and a client for it.
async fn app_client(state: &AppState, user_id: &str) -> ApiResult<(Client, String)> {
    let banking = banking(state)?;
    let row: Option<(String, String)> =
        sqlx::query_as("SELECT app_id, private_key FROM enable_banking_apps WHERE user_id = ?")
            .bind(user_id)
            .fetch_optional(&state.db)
            .await?;
    let (app_id, key) =
        row.ok_or_else(|| AppError::Conflict("set up your Enable Banking application first".into()))?;
    let client = banking
        .client(&app_id, &key)
        .map_err(|e| AppError::Internal(e.context("the saved Enable Banking key")))?;
    Ok((client, app_id))
}

/// The client of the user who made a connection.
async fn connection_client(state: &AppState, connection_id: &str) -> ApiResult<Client> {
    let (owner,): (String,) = sqlx::query_as("SELECT created_by FROM bank_connections WHERE id = ?")
        .bind(connection_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or(AppError::NotFound("connection"))?;
    client_of(state, &owner).await.map_err(|e| match e {
        AppError::Conflict(_) => AppError::Conflict(
            "the Enable Banking application this connection was made with is gone; connect the bank again"
                .into(),
        ),
        other => other,
    })
}

fn upstream(e: EbError) -> AppError {
    match e {
        EbError::Api { status, .. } if (400..500).contains(&status) => AppError::invalid(e.to_string()),
        other => AppError::Upstream(other.to_string()),
    }
}

fn hash(s: &str) -> String {
    let digest = Sha256::digest(s.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn timestamp(secs: Option<i64>) -> Option<DateTime<Utc>> {
    secs.and_then(|s| DateTime::from_timestamp(s, 0))
}

/// The user at the keyboard, from the request headers.
pub fn psu(headers: &HeaderMap) -> Psu {
    let text = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    };
    let ip = text("x-forwarded-for")
        .and_then(|v| v.split(',').next().map(|s| s.trim().to_owned()))
        .or_else(|| text("x-real-ip"));
    let mut found = vec![("psu-ip-address", ip)];
    for (from, to) in [
        ("user-agent", "psu-user-agent"),
        ("accept", "psu-accept"),
        ("accept-charset", "psu-accept-charset"),
        ("accept-encoding", "psu-accept-encoding"),
        ("accept-language", "psu-accept-language"),
        ("referer", "psu-referer"),
    ] {
        found.push((to, text(from)));
    }
    Psu {
        headers: found
            .into_iter()
            .filter_map(|(name, value)| value.map(|v| (name, v)))
            .collect(),
    }
}

/// The `Psu-…` headers a connection's bank wants, as stored when it was
/// made.
fn required_psu(stored: Option<&str>) -> Option<Vec<String>> {
    stored.and_then(|s| serde_json::from_str(s).ok())
}

/// Whether a user may still change a portfolio's data: a connection acts
/// for the user who made it.
async fn can_edit(db: impl sqlx::SqliteExecutor<'_>, portfolio_id: &str, user_id: &str) -> ApiResult<bool> {
    let role: Option<(String,)> =
        sqlx::query_as("SELECT role FROM portfolio_members WHERE portfolio_id = ? AND user_id = ?")
            .bind(portfolio_id)
            .bind(user_id)
            .fetch_optional(db)
            .await?;
    Ok(match role {
        Some((r,)) => from_db::<PortfolioRole>(&r)?.allows(Action::EditData),
        None => false,
    })
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct BanksQuery {
    /// ISO 3166 country code; defaults to `DE`.
    country: Option<String>,
}

fn country_code(c: Option<&str>) -> ApiResult<String> {
    let c = c.unwrap_or("DE").trim().to_ascii_uppercase();
    if c.len() != 2 || !c.chars().all(|ch| ch.is_ascii_uppercase()) {
        return Err(AppError::invalid("country must be a two-letter code"));
    }
    Ok(c)
}

/// Banks that can be connected in a country.
#[utoipa::path(
    get,
    path = "/api/v1/banks",
    tag = "connections",
    params(BanksQuery),
    responses((status = 200, description = "Banks", body = Vec<Bank>)),
    security(("session" = []))
)]
pub async fn list_banks(
    State(state): State<AppState>,
    user: CurrentUser,
    Query(q): Query<BanksQuery>,
) -> ApiResult<Json<Vec<Bank>>> {
    let country = country_code(q.country.as_deref())?;
    let mut banks: Vec<Bank> = client_of(&state, &user.id.to_string())
        .await?
        .aspsps(&country)
        .await
        .map_err(upstream)?
        .into_iter()
        .map(|a| Bank {
            name: a.name,
            country: a.country,
            logo: a.logo,
            max_consent_days: a.maximum_consent_validity.map(|s| s / 86_400),
        })
        .collect();
    banks.sort_by_key(|b| b.name.to_lowercase());
    Ok(Json(banks))
}

type ConnectionRow = (
    String,
    String,
    String,
    String,
    String,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<String>,
);

async fn load_connections(db: &sqlx::SqlitePool, portfolio_id: Uuid) -> ApiResult<Vec<BankConnection>> {
    let rows: Vec<ConnectionRow> = sqlx::query_as(
        "SELECT id, provider, bank_name, bank_country, status, valid_until, last_sync_at, paused_until, last_error
         FROM bank_connections WHERE portfolio_id = ? AND status != 'pending'
         ORDER BY bank_name, created_at",
    )
    .bind(portfolio_id.to_string())
    .fetch_all(db)
    .await?;
    type LinkRow = (String, String, String, Option<String>, Option<String>);
    let accounts: Vec<LinkRow> = sqlx::query_as(
        "SELECT ba.connection_id, a.id, a.name, a.iban, ba.synced_until
         FROM bank_accounts ba JOIN accounts a ON a.id = ba.account_id
         WHERE a.portfolio_id = ? ORDER BY a.name",
    )
    .bind(portfolio_id.to_string())
    .fetch_all(db)
    .await?;
    let now = now();
    rows.into_iter()
        .map(
            |(id, provider, bank_name, bank_country, status, valid_until, last_sync, paused, last_error)| {
                let mut status: ConnectionStatus = from_db(&status)?;
                if status == ConnectionStatus::Active && valid_until.is_some_and(|v| v <= now) {
                    status = ConnectionStatus::Expired;
                }
                Ok(BankConnection {
                    accounts: accounts
                        .iter()
                        .filter(|a| a.0 == id)
                        .map(|(_, aid, name, iban, until)| {
                            Ok(ConnectedAccount {
                                account_id: parse_uuid(aid)?,
                                name: name.clone(),
                                iban: iban.clone(),
                                synced_until: until
                                    .as_deref()
                                    .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok()),
                            })
                        })
                        .collect::<ApiResult<_>>()?,
                    id: parse_uuid(&id)?,
                    provider,
                    bank_name,
                    bank_country,
                    status,
                    valid_until: timestamp(valid_until),
                    last_sync_at: timestamp(last_sync),
                    paused_until: timestamp(paused.filter(|p| *p > now)),
                    last_error,
                })
            },
        )
        .collect()
}

/// Bank connections of a portfolio with the accounts they feed.
#[utoipa::path(
    get,
    path = "/api/v1/portfolios/{id}/connections",
    tag = "connections",
    params(("id" = Uuid, Path, description = "Portfolio id")),
    responses((status = 200, description = "Connections", body = Vec<BankConnection>)),
    security(("session" = []))
)]
pub async fn list_connections(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Vec<BankConnection>>> {
    authorize(&state.db, id, &user, Action::Read).await?;
    Ok(Json(load_connections(&state.db, id).await?))
}

fn callback_url(state: &AppState) -> ApiResult<String> {
    let base = state
        .config
        .public_url
        .as_deref()
        .ok_or_else(|| AppError::forbidden("bank sync needs FERROFOLIO_PUBLIC_URL"))?;
    Ok(format!(
        "{}/api/v1/connections/enable-banking/callback",
        base.trim_end_matches('/')
    ))
}

type AppRow = (String, Option<String>, Option<String>, String, Option<bool>, i64);

fn app_view(redirect_url: &str, row: AppRow) -> EnableBankingApp {
    let (app_id, name, environment, redirect_urls, active, checked_at) = row;
    let urls: Vec<String> = serde_json::from_str(&redirect_urls).unwrap_or_default();
    EnableBankingApp {
        app_id,
        name,
        environment,
        active,
        redirect_registered: urls.iter().any(|u| u == redirect_url),
        checked_at: timestamp(Some(checked_at)).unwrap_or_else(Utc::now),
    }
}

async fn load_app(db: &sqlx::SqlitePool, user_id: &str) -> ApiResult<Option<AppRow>> {
    Ok(sqlx::query_as(
        "SELECT app_id, name, environment, redirect_urls, active, checked_at
         FROM enable_banking_apps WHERE user_id = ?",
    )
    .bind(user_id)
    .fetch_optional(db)
    .await?)
}

/// The current user's Enable Banking application and the return address to
/// declare on it.
#[utoipa::path(
    get,
    path = "/api/v1/enable-banking/app",
    tag = "connections",
    responses((status = 200, description = "Setup", body = EnableBankingSetup)),
    security(("session" = []))
)]
pub async fn get_app(
    State(state): State<AppState>,
    user: CurrentUser,
) -> ApiResult<Json<EnableBankingSetup>> {
    banking(&state)?;
    let redirect_url = callback_url(&state)?;
    let app = load_app(&state.db, &user.id.to_string())
        .await?
        .map(|row| app_view(&redirect_url, row));
    Ok(Json(EnableBankingSetup { redirect_url, app }))
}

/// Saves the current user's Enable Banking application. Enable Banking is
/// asked first which application the id and key open; a refused pair
/// changes nothing. Without a key, the saved one is checked again.
#[utoipa::path(
    put,
    path = "/api/v1/enable-banking/app",
    tag = "connections",
    request_body = SaveEnableBankingApp,
    responses(
        (status = 200, description = "Saved", body = EnableBankingApp),
        (status = 422, description = "Not a usable key, or Enable Banking refused the pair")
    ),
    security(("session" = []))
)]
pub async fn save_app(
    State(state): State<AppState>,
    user: CurrentUser,
    JsonBody(req): JsonBody<SaveEnableBankingApp>,
) -> ApiResult<Json<EnableBankingApp>> {
    let banking = banking(&state)?;
    let redirect_url = callback_url(&state)?;
    let user_id = user.id.to_string();
    let app_id = req.app_id.trim().to_owned();
    if app_id.is_empty() || app_id.len() > 100 {
        return Err(AppError::invalid("enter the application id"));
    }
    let key = match req
        .private_key
        .map(|k| k.trim().replace("\r\n", "\n"))
        .filter(|k| !k.is_empty())
    {
        Some(key) => key,
        None => {
            let saved: Option<(String,)> =
                sqlx::query_as("SELECT private_key FROM enable_banking_apps WHERE user_id = ?")
                    .bind(&user_id)
                    .fetch_optional(&state.db)
                    .await?;
            saved
                .map(|(k,)| k)
                .ok_or_else(|| AppError::invalid("add the private key (.pem)"))?
        }
    };
    let eb = banking
        .client(&app_id, &key)
        .map_err(|e| AppError::invalid(format!("private key: {e}")))?;
    let app = eb.application().await.map_err(|e| match e {
        EbError::Api { status, .. } if (400..500).contains(&status) => AppError::invalid(
            "Enable Banking refused this application id and key; use the id the .pem file is named after",
        ),
        other => upstream(other),
    })?;
    let checked_at = now();
    let saved = sqlx::query(
        "INSERT INTO enable_banking_apps
             (user_id, app_id, private_key, name, environment, redirect_urls, active, checked_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (user_id) DO UPDATE SET
             app_id = excluded.app_id, private_key = excluded.private_key, name = excluded.name,
             environment = excluded.environment, redirect_urls = excluded.redirect_urls,
             active = excluded.active, checked_at = excluded.checked_at
         -- Connections stay bound to the application that made them; checked
         -- in this statement, so one started meanwhile cannot slip through.
         WHERE enable_banking_apps.app_id = excluded.app_id
            OR NOT EXISTS (SELECT 1 FROM bank_connections WHERE created_by = excluded.user_id)",
    )
    .bind(&user_id)
    .bind(&app_id)
    .bind(&key)
    .bind(&app.name)
    .bind(&app.environment)
    .bind(serde_json::to_string(&app.redirect_urls).map_err(anyhow::Error::from)?)
    .bind(app.active)
    .bind(checked_at)
    .execute(&state.db)
    .await?;
    if saved.rows_affected() == 0 {
        return Err(AppError::Conflict(
            "banks are connected with the current application; disconnect them or remove the application first"
                .into(),
        ));
    }
    let row = (
        app_id,
        app.name,
        app.environment,
        serde_json::to_string(&app.redirect_urls).map_err(anyhow::Error::from)?,
        app.active,
        checked_at,
    );
    Ok(Json(app_view(&redirect_url, row)))
}

/// Removes the current user's Enable Banking application and disconnects
/// the banks connected with it. Their accounts stay.
#[utoipa::path(
    delete,
    path = "/api/v1/enable-banking/app",
    tag = "connections",
    responses((status = 204, description = "Removed")),
    security(("session" = []))
)]
pub async fn delete_app(State(state): State<AppState>, user: CurrentUser) -> ApiResult<StatusCode> {
    let user_id = user.id.to_string();
    let sessions: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT id, session_id FROM bank_connections WHERE created_by = ?")
            .bind(&user_id)
            .fetch_all(&state.db)
            .await?;
    if state.banking.is_some() {
        for (id, session) in &sessions {
            if let Some(session) = session {
                end_session(&state, id, session).await?;
            }
        }
    }
    let mut tx = state.db.begin().await?;
    sqlx::query("DELETE FROM bank_connections WHERE created_by = ?")
        .bind(&user_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM enable_banking_apps WHERE user_id = ?")
        .bind(&user_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Connect a bank: returns the bank's login page. Connecting a bank again
/// renews the consent; accounts are matched by IBAN.
#[utoipa::path(
    post,
    path = "/api/v1/portfolios/{id}/connections",
    tag = "connections",
    params(("id" = Uuid, Path, description = "Portfolio id")),
    request_body = StartConnection,
    responses((status = 201, description = "Send the browser to `url`", body = StartedConnection)),
    security(("session" = []))
)]
pub async fn start_connection(
    State(state): State<AppState>,
    user: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    JsonBody(req): JsonBody<StartConnection>,
) -> ApiResult<(StatusCode, Json<StartedConnection>)> {
    authorize(&state.db, id, &user, Action::EditData).await?;
    let (eb, app_id) = app_client(&state, &user.id.to_string()).await?;
    let country = country_code(Some(&req.country))?;
    let return_to = crate::auth::oidc::return_url(&state, req.return_to.as_deref())?;
    let redirect = callback_url(&state)?;
    let bank = eb
        .aspsps(&country)
        .await
        .map_err(upstream)?
        .into_iter()
        .find(|a| a.name == req.bank_name)
        .ok_or(AppError::NotFound("bank"))?;
    let days = bank
        .maximum_consent_validity
        .map_or(MAX_CONSENT_DAYS, |s| (s / 86_400).clamp(1, MAX_CONSENT_DAYS));
    let valid_until = Utc::now() + chrono::Duration::days(days);
    let token = new_token()?;
    let url = eb
        .start_auth(
            &bank.name,
            &country,
            valid_until,
            &token,
            &redirect,
            psu(&headers)
                .for_bank(bank.required_psu_headers.as_deref())
                .as_ref(),
        )
        .await
        .map_err(upstream)?;
    // Logins that were never finished.
    sqlx::query("DELETE FROM bank_connections WHERE status = 'pending' AND created_at < ?")
        .bind(now() - PENDING_SECS)
        .execute(&state.db)
        .await?;
    let connection_id = Uuid::now_v7();
    let created = sqlx::query(
        "INSERT INTO bank_connections
             (id, portfolio_id, bank_name, bank_country, status, state_hash, return_to, psu_headers,
              created_by, created_at)
         SELECT ?, ?, ?, ?, 'pending', ?, ?, ?, ?, ?
         -- Only while the application that started the login is saved.
         WHERE EXISTS (SELECT 1 FROM enable_banking_apps WHERE user_id = ? AND app_id = ?)",
    )
    .bind(connection_id.to_string())
    .bind(id.to_string())
    .bind(&bank.name)
    .bind(&country)
    .bind(hash(&token))
    .bind(return_to.as_str())
    .bind(
        bank.required_psu_headers
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(anyhow::Error::from)?,
    )
    .bind(user.id.to_string())
    .bind(now())
    .bind(user.id.to_string())
    .bind(&app_id)
    .execute(&state.db)
    .await?;
    if created.rows_affected() == 0 {
        return Err(AppError::Conflict(
            "the Enable Banking application changed meanwhile; connect the bank again".into(),
        ));
    }
    Ok((
        StatusCode::CREATED,
        Json(StartedConnection { connection_id, url }),
    ))
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct CallbackParams {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

fn redirect(url: &Url) -> Response {
    let mut res = StatusCode::SEE_OTHER.into_response();
    if let Ok(location) = HeaderValue::from_str(url.as_str()) {
        res.headers_mut().insert(header::LOCATION, location);
    }
    res
}

/// Adds a query parameter in front of the hash route the web UI uses, and
/// into the hash route too, where the UI reads it.
fn with_param(mut url: Url, key: &str, value: &str) -> Url {
    match url.fragment().map(str::to_owned) {
        Some(fragment) => {
            let sep = if fragment.contains('?') { '&' } else { '?' };
            url.set_fragment(Some(&format!("{fragment}{sep}{key}={value}")));
        }
        None => {
            url.query_pairs_mut().append_pair(key, value);
        }
    }
    url
}

/// Where the bank sends the browser back. Finishes the connection and
/// redirects to the web UI with `bank=connected` or `bank_error=…`.
#[utoipa::path(
    get,
    path = "/api/v1/connections/enable-banking/callback",
    tag = "connections",
    params(CallbackParams),
    responses((status = 303, description = "Redirect back to the web UI"))
)]
pub async fn callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<CallbackParams>,
) -> ApiResult<Response> {
    // The accounts page shows the outcome.
    let mut fallback = crate::auth::oidc::return_url(&state, None)?;
    fallback.set_fragment(Some("/konten"));
    let Some(token) = params.state.as_deref().filter(|s| !s.is_empty()) else {
        return Ok(redirect(&with_param(fallback, "bank_error", "expired")));
    };
    // Single use: the pending row loses its state hash when it is taken.
    let pending: Option<(String, String, Option<String>)> = sqlx::query_as(
        "UPDATE bank_connections SET state_hash = NULL
         WHERE state_hash = ? AND status = 'pending' AND created_at >= ?
         RETURNING id, portfolio_id, return_to",
    )
    .bind(hash(token))
    .bind(now() - PENDING_SECS)
    .fetch_optional(&state.db)
    .await?;
    let Some((connection_id, portfolio_id, return_to)) = pending else {
        return Ok(redirect(&with_param(fallback, "bank_error", "expired")));
    };
    let return_to = return_to.and_then(|r| Url::parse(&r).ok()).unwrap_or(fallback);
    let code = match (params.code.as_deref(), params.error.as_deref()) {
        (Some(code), None) if !code.is_empty() => code.to_owned(),
        _ => {
            sqlx::query("DELETE FROM bank_connections WHERE id = ?")
                .bind(&connection_id)
                .execute(&state.db)
                .await?;
            return Ok(redirect(&with_param(return_to, "bank_error", "denied")));
        }
    };
    match finish(&state, &connection_id, &portfolio_id, &code).await {
        Ok(()) => {
            let back = with_param(return_to, "bank", "connected");
            let back = with_param(back, "connection", &connection_id);
            // The user is present: banks don't count this first read.
            let state = state.clone();
            let psu = psu(&headers);
            tokio::spawn(async move {
                if let Err(e) = sync_connection(&state, &connection_id, Some(&psu)).await {
                    tracing::warn!(connection = %connection_id, error = %e, "first bank sync failed");
                }
            });
            Ok(redirect(&back))
        }
        Err(e) => {
            tracing::warn!(error = %e, "connecting a bank failed");
            sqlx::query("DELETE FROM bank_connections WHERE id = ?")
                .bind(&connection_id)
                .execute(&state.db)
                .await?;
            Ok(redirect(&with_param(return_to, "bank_error", "failed")))
        }
    }
}

fn account_kind(cash_account_type: Option<&str>) -> AccountKind {
    match cash_account_type {
        Some("CACC" | "CASH" | "TRAN" | "TRAS" | "SLRY") => AccountKind::Checking,
        Some("SVGS" | "MOMA" | "ONDP") => AccountKind::Savings,
        Some("CARD") => AccountKind::CreditCard,
        _ => AccountKind::Other,
    }
}

/// Creates the session and links each shared account. A session that
/// cannot be linked is ended again.
async fn finish(state: &AppState, connection_id: &str, portfolio_id: &str, code: &str) -> ApiResult<()> {
    let eb = connection_client(state, connection_id).await?;
    let session = eb.create_session(code).await.map_err(upstream)?;
    match link(state, connection_id, portfolio_id, &session).await {
        Ok(superseded) => {
            for (id, session_id) in superseded {
                if let Err(e) = eb.delete_session(&session_id).await {
                    tracing::warn!(connection = %id, error = %e, "ending a renewed bank session failed");
                }
            }
            Ok(())
        }
        Err(e) => {
            if let Err(end) = eb.delete_session(&session.session_id).await {
                tracing::warn!(error = %end, "ending an unlinked bank session failed");
            }
            Err(e)
        }
    }
}

/// Links the accounts of a new session. Returns the older connections it
/// replaced, whose sessions should end.
async fn link(
    state: &AppState,
    connection_id: &str,
    portfolio_id: &str,
    session: &client::Session,
) -> ApiResult<Vec<(String, String)>> {
    let pid = parse_uuid(portfolio_id)?;
    let base = base_currency(&state.db, pid).await?;
    let mut tx = state.db.begin().await?;
    let (bank_name, created_by): (String, String) =
        sqlx::query_as("SELECT bank_name, created_by FROM bank_connections WHERE id = ?")
            .bind(connection_id)
            .fetch_one(&mut *tx)
            .await?;
    // Membership may have changed while the user was at the bank.
    if !can_edit(&mut *tx, portfolio_id, &created_by).await? {
        return Err(AppError::forbidden("you can no longer edit this portfolio"));
    }
    let valid_until = session
        .access
        .as_ref()
        .and_then(|a| a.valid_until)
        .map(|v| v.timestamp());
    sqlx::query(
        "UPDATE bank_connections SET status = 'active', session_id = ?, valid_until = ?, return_to = NULL
         WHERE id = ?",
    )
    .bind(&session.session_id)
    .bind(valid_until)
    .bind(connection_id)
    .execute(&mut *tx)
    .await?;
    let mut linked = HashSet::new();
    for acc in &session.accounts {
        let Some(uid) = &acc.uid else {
            continue;
        };
        let bank_currency = acc.currency.as_deref().and_then(|c| Currency::from_str(c).ok());
        let iban = acc
            .account_id
            .as_ref()
            .and_then(|a| a.iban.as_deref())
            .map(|i| i.replace(' ', "").to_ascii_uppercase())
            .filter(|i| !i.is_empty());
        // An account with the same IBAN: a renewed consent, or one that was
        // tracked by hand so far.
        // Only one in the same currency: amounts are imported as they come.
        let existing: Option<(String,)> = match &iban {
            Some(iban) => {
                sqlx::query_as(
                    "SELECT id FROM accounts
                     WHERE portfolio_id = ? AND iban = ? AND archived = 0 AND (? IS NULL OR currency = ?)
                     LIMIT 1",
                )
                .bind(portfolio_id)
                .bind(iban)
                .bind(bank_currency.map(|c| c.as_str().to_owned()))
                .bind(bank_currency.map(|c| c.as_str().to_owned()))
                .fetch_optional(&mut *tx)
                .await?
            }
            None => None,
        };
        // Read progress of an older link, and the first day the bank may add
        // bookings to an account kept by hand so far.
        let mut synced_until: Option<String> = None;
        let mut not_before: Option<String> = None;
        let mut history_done = false;
        let account_id = match existing {
            Some((id,)) if linked.insert(id.clone()) => {
                // Moves over from an older connection of the same accounts.
                let old: Option<(Option<String>, Option<String>, bool)> = sqlx::query_as(
                    "DELETE FROM bank_accounts WHERE account_id = ?
                     RETURNING synced_until, not_before, history_done",
                )
                .bind(&id)
                .fetch_optional(&mut *tx)
                .await?;
                match old {
                    Some((until, from, done)) => {
                        synced_until = until;
                        not_before = from;
                        history_done = done;
                    }
                    None => {
                        let (last,): (Option<String>,) = sqlx::query_as(
                            "SELECT MAX(day) FROM bookings WHERE account_id = ? AND source != 'enable_banking'",
                        )
                        .bind(&id)
                        .fetch_one(&mut *tx)
                        .await?;
                        not_before = last
                            .and_then(|d| NaiveDate::parse_from_str(&d, "%Y-%m-%d").ok())
                            .map(|d| (d + Days::new(1)).format("%Y-%m-%d").to_string());
                    }
                }
                id
            }
            Some(_) => continue,
            None => {
                let id = Uuid::now_v7().to_string();
                let currency = bank_currency.unwrap_or(base);
                let name = acc
                    .name
                    .clone()
                    .or_else(|| acc.product.clone())
                    .or_else(|| acc.details.clone())
                    .unwrap_or_else(|| bank_name.clone());
                let name: String = name.trim().chars().take(100).collect();
                sqlx::query(
                    "INSERT INTO accounts (id, portfolio_id, name, kind, currency, institution, iban)
                     VALUES (?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(&id)
                .bind(portfolio_id)
                .bind(if name.is_empty() { bank_name.clone() } else { name })
                .bind(to_db(&account_kind(acc.cash_account_type.as_deref())))
                .bind(currency.as_str())
                .bind(bank_name.chars().take(100).collect::<String>())
                .bind(&iban)
                .execute(&mut *tx)
                .await?;
                linked.insert(id.clone());
                id
            }
        };
        sqlx::query(
            "INSERT INTO bank_accounts
                 (id, connection_id, uid, account_id, synced_until, not_before, history_done)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(Uuid::now_v7().to_string())
        .bind(connection_id)
        .bind(uid)
        .bind(&account_id)
        .bind(&synced_until)
        .bind(&not_before)
        .bind(history_done)
        .execute(&mut *tx)
        .await?;
    }
    // Older connections whose accounts all moved over are done. Only those
    // made with the same application: no other one can end their sessions.
    let superseded: Vec<(String, Option<String>)> = sqlx::query_as(
        "DELETE FROM bank_connections
         WHERE portfolio_id = ? AND id != ? AND status != 'pending' AND created_by = ?
           AND NOT EXISTS (SELECT 1 FROM bank_accounts WHERE connection_id = bank_connections.id)
         RETURNING id, session_id",
    )
    .bind(portfolio_id)
    .bind(connection_id)
    .bind(&created_by)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(superseded
        .into_iter()
        .filter_map(|(id, session)| session.map(|s| (id, s)))
        .collect())
}

async fn ensure_connection(db: &sqlx::SqlitePool, portfolio_id: Uuid, connection_id: Uuid) -> ApiResult<()> {
    let found = sqlx::query(
        "SELECT 1 FROM bank_connections WHERE id = ? AND portfolio_id = ? AND status != 'pending'",
    )
    .bind(connection_id.to_string())
    .bind(portfolio_id.to_string())
    .fetch_optional(db)
    .await?;
    found.map(|_| ()).ok_or(AppError::NotFound("connection"))
}

/// Read balances and bookings now. Sent with the user's IP and user agent,
/// so the bank does not count it against the background limit.
#[utoipa::path(
    post,
    path = "/api/v1/portfolios/{id}/connections/{connection_id}/sync",
    tag = "connections",
    params(
        ("id" = Uuid, Path, description = "Portfolio id"),
        ("connection_id" = Uuid, Path, description = "Connection id")
    ),
    responses(
        (status = 200, description = "Synced", body = SyncReport),
        (status = 409, description = "The consent expired; connect the bank again"),
        (status = 502, description = "The bank failed or its rate limit is reached")
    ),
    security(("session" = []))
)]
pub async fn sync_now(
    State(state): State<AppState>,
    user: CurrentUser,
    headers: HeaderMap,
    Path((id, connection_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<SyncReport>> {
    authorize(&state.db, id, &user, Action::EditData).await?;
    ensure_connection(&state.db, id, connection_id).await?;
    let report = sync_connection(&state, &connection_id.to_string(), Some(&psu(&headers))).await?;
    Ok(Json(report))
}

/// Disconnect a bank: ends the consent at the bank. The accounts stay, with
/// what was read so far, and can be kept up to date by hand.
#[utoipa::path(
    delete,
    path = "/api/v1/portfolios/{id}/connections/{connection_id}",
    tag = "connections",
    params(
        ("id" = Uuid, Path, description = "Portfolio id"),
        ("connection_id" = Uuid, Path, description = "Connection id")
    ),
    responses((status = 204, description = "Disconnected")),
    security(("session" = []))
)]
pub async fn delete_connection(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, connection_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    authorize(&state.db, id, &user, Action::EditData).await?;
    ensure_connection(&state.db, id, connection_id).await?;
    let session: Option<(Option<String>,)> =
        sqlx::query_as("SELECT session_id FROM bank_connections WHERE id = ?")
            .bind(connection_id.to_string())
            .fetch_optional(&state.db)
            .await?;
    if let Some((Some(session_id),)) = session {
        end_session(&state, &connection_id.to_string(), &session_id).await?;
    }
    sqlx::query("DELETE FROM bank_connections WHERE id = ?")
        .bind(connection_id.to_string())
        .execute(&state.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Ends a session at the bank. A session that already ended, or that
/// Enable Banking refuses for good, counts as ended; when Enable Banking
/// cannot be reached the connection stays, so ending it can be retried.
async fn end_session(state: &AppState, connection_id: &str, session_id: &str) -> ApiResult<()> {
    let eb = match connection_client(state, connection_id).await {
        Ok(eb) => eb,
        Err(AppError::Conflict(_)) => return Ok(()),
        Err(e) => return Err(e),
    };
    match eb.delete_session(session_id).await {
        Ok(()) | Err(EbError::Expired) => Ok(()),
        Err(EbError::Api { status, message }) if (400..500).contains(&status) && status != 429 => {
            tracing::info!(error = %message, "Enable Banking refused to end the bank session");
            Ok(())
        }
        Err(e) => Err(AppError::Upstream(format!(
            "the bank consent could not be ended, try again later: {e}"
        ))),
    }
}

/// Preference of balance types: booked end of day first.
fn balance_rank(kind: Option<&str>) -> u8 {
    match kind {
        Some("CLBD") => 0,
        Some("ITBD") => 1,
        Some("XPCD") => 2,
        Some("ITAV") => 3,
        Some("CLAV") => 4,
        Some("OPBD") => 5,
        _ => 6,
    }
}

fn looks_like_interest(t: &EbTransaction) -> bool {
    if t.credit_debit_indicator != "CRDT" {
        return false;
    }
    if let Some(code) = &t.bank_transaction_code {
        if code.sub_code.as_deref() == Some("INTR") || code.code.as_deref() == Some("INTR") {
            return true;
        }
        if code
            .description
            .as_deref()
            .is_some_and(|d| d.to_lowercase().contains("zins"))
        {
            return true;
        }
    }
    t.remittance_information.iter().flatten().any(|r| {
        let r = r.to_lowercase();
        r.contains("zinsen")
            || r.contains("zinsgutschrift")
            || r.contains("habenzins")
            || r.contains("interest")
    })
}

/// A stable id for a transaction: the bank's entry reference, else a hash
/// of what it says. `transaction_id` may change between reads.
fn external_id(t: &EbTransaction, day: NaiveDate) -> String {
    t.entry_reference
        .clone()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let parts = [
                day.to_string(),
                t.transaction_amount.amount.clone(),
                t.credit_debit_indicator.clone(),
                t.remittance_information.clone().unwrap_or_default().join("|"),
                t.creditor
                    .as_ref()
                    .and_then(|p| p.name.clone())
                    .unwrap_or_default(),
                t.debtor.as_ref().and_then(|p| p.name.clone()).unwrap_or_default(),
            ];
            format!("h:{}", &hash(&parts.join("\u{1f}"))[..32])
        })
}

/// Closing balances of the days from `earliest` until before `day`, worked
/// out backwards from the closing balance of `day` and the signed bookings.
/// Stops at an amount too large to represent.
fn earlier_balances(
    day: NaiveDate,
    closing: Decimal,
    changes: &[(NaiveDate, Decimal)],
    earliest: NaiveDate,
) -> Vec<(NaiveDate, Decimal)> {
    let mut balance = closing;
    std::iter::successors(Some(day), NaiveDate::pred_opt)
        .take_while(|d| *d > earliest)
        .map_while(|d| {
            balance = changes
                .iter()
                .filter(|(on, _)| *on == d)
                .try_fold(balance, |b, (_, change)| b.checked_sub(*change))?;
            Some((d.pred_opt()?, balance))
        })
        .collect()
}

/// Works out the balances from `earliest` until before `day` from the bank's
/// bookings and records them on the days that have none; once per account.
async fn record_history(
    db: &sqlx::SqlitePool,
    link_id: &str,
    account_id: &str,
    (day, closing): (NaiveDate, Decimal),
    earliest: NaiveDate,
) -> ApiResult<()> {
    let mut tx = db.begin().await?;
    // First, so of two syncs at the same time only one goes on.
    let taken = sqlx::query(
        "UPDATE bank_accounts SET history_done = 1 WHERE id = ? AND account_id = ? AND history_done = 0",
    )
    .bind(link_id)
    .bind(account_id)
    .execute(&mut *tx)
    .await?;
    if taken.rows_affected() == 0 {
        return Ok(());
    }
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT day, kind, amount FROM bookings
         WHERE account_id = ? AND source = 'enable_banking' AND day > ?",
    )
    .bind(account_id)
    .bind(earliest.format("%Y-%m-%d").to_string())
    .fetch_all(&mut *tx)
    .await?;
    let changes = rows
        .iter()
        .map(|(day, kind, amount)| {
            let day = NaiveDate::parse_from_str(day, "%Y-%m-%d").map_err(anyhow::Error::from)?;
            let amount = Decimal::from_str(amount).map_err(anyhow::Error::from)?;
            let credit = from_db::<BookingKind>(kind)?.is_credit();
            Ok((day, if credit { amount } else { -amount }))
        })
        .collect::<ApiResult<Vec<_>>>()?;
    for (day, amount) in earlier_balances(day, closing, &changes, earliest) {
        sqlx::query(
            "INSERT INTO balances (id, account_id, as_of, amount, source)
             VALUES (?, ?, ?, ?, 'calculated')
             ON CONFLICT (account_id, as_of) DO NOTHING",
        )
        .bind(Uuid::now_v7().to_string())
        .bind(account_id)
        .bind(day.format("%Y-%m-%d").to_string())
        .bind(amount.normalize().to_string())
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Reads one connection. Records the outcome on it, so the UI can show it.
pub async fn sync_connection(
    state: &AppState,
    connection_id: &str,
    psu: Option<&Psu>,
) -> ApiResult<SyncReport> {
    type Row = (
        String,
        Option<String>,
        Option<i64>,
        String,
        String,
        Option<String>,
    );
    let row: Option<Row> = sqlx::query_as(
        "SELECT status, session_id, valid_until, portfolio_id, created_by, psu_headers
         FROM bank_connections WHERE id = ?",
    )
    .bind(connection_id)
    .fetch_optional(&state.db)
    .await?;
    let Some((status, Some(_session), valid_until, portfolio_id, created_by, psu_headers)) = row else {
        return Err(AppError::NotFound("connection"));
    };
    if !can_edit(&state.db, &portfolio_id, &created_by).await? {
        let message = "the user who connected this bank can no longer edit this portfolio; connect it again";
        mark(state, connection_id, Some("error"), Some(message), None).await?;
        return Err(AppError::Conflict(message.into()));
    }
    let psu = psu.and_then(|p| p.for_bank(required_psu(psu_headers.as_deref()).as_deref()));
    let psu = psu.as_ref();
    if status == "expired" || valid_until.is_some_and(|v| v <= now()) {
        mark(
            state,
            connection_id,
            Some("expired"),
            Some("consent expired"),
            None,
        )
        .await?;
        return Err(AppError::Conflict(
            "the bank connection has expired; connect the bank again".into(),
        ));
    }
    let eb = match connection_client(state, connection_id).await {
        Ok(eb) => eb,
        Err(e) => {
            if let AppError::Conflict(message) = &e {
                mark(state, connection_id, Some("error"), Some(message), None).await?;
            }
            return Err(e);
        }
    };
    match read(state, &eb, connection_id, psu).await {
        Ok(report) => {
            sqlx::query(
                "UPDATE bank_connections SET status = 'active', last_sync_at = ?, last_error = NULL, paused_until = NULL
                 WHERE id = ?",
            )
            .bind(now())
            .bind(connection_id)
            .execute(&state.db)
            .await?;
            Ok(report)
        }
        Err(SyncError::Bank(e)) => {
            let message = e.to_string();
            match e {
                EbError::RateLimited => {
                    mark(
                        state,
                        connection_id,
                        None,
                        Some(&message),
                        Some(now() + RATE_LIMIT_PAUSE_SECS),
                    )
                    .await?
                }
                EbError::Expired => mark(state, connection_id, Some("expired"), Some(&message), None).await?,
                _ => mark(state, connection_id, None, Some(&message), None).await?,
            }
            Err(match e {
                EbError::Expired => AppError::Conflict(message),
                other => AppError::Upstream(other.to_string()),
            })
        }
        Err(SyncError::App(e)) => Err(e),
    }
}

async fn mark(
    state: &AppState,
    connection_id: &str,
    status: Option<&str>,
    error: Option<&str>,
    paused_until: Option<i64>,
) -> ApiResult<()> {
    sqlx::query(
        "UPDATE bank_connections SET status = COALESCE(?, status), last_error = ?,
             paused_until = COALESCE(?, paused_until)
         WHERE id = ?",
    )
    .bind(status)
    .bind(error)
    .bind(paused_until)
    .bind(connection_id)
    .execute(&state.db)
    .await?;
    Ok(())
}

enum SyncError {
    Bank(EbError),
    App(AppError),
}

impl From<EbError> for SyncError {
    fn from(e: EbError) -> Self {
        Self::Bank(e)
    }
}

impl<E: Into<AppError>> From<E> for SyncError {
    fn from(e: E) -> Self {
        Self::App(e.into())
    }
}

async fn read(
    state: &AppState,
    eb: &Client,
    connection_id: &str,
    psu: Option<&Psu>,
) -> Result<SyncReport, SyncError> {
    type LinkRow = (String, String, String, Option<String>, String, Option<String>);
    let accounts: Vec<LinkRow> = sqlx::query_as(
        "SELECT ba.id, ba.uid, ba.account_id, ba.synced_until, a.currency, ba.not_before
         FROM bank_accounts ba JOIN accounts a ON a.id = ba.account_id
         WHERE ba.connection_id = ?",
    )
    .bind(connection_id)
    .fetch_all(&state.db)
    .await?;
    let today = Utc::now().date_naive();
    let mut report = SyncReport::default();
    for (link_id, uid, account_id, synced_until, currency, not_before) in accounts {
        let not_before = not_before
            .as_deref()
            .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok());
        report.accounts += 1;
        // Balance: the most final kind the bank reports, in the account's
        // currency.
        let mut balances = eb.balances(&uid, psu).await?;
        balances.retain(|b| b.balance_amount.currency.eq_ignore_ascii_case(&currency));
        balances.sort_by_key(|b| balance_rank(b.balance_type.as_deref()));
        let mut closing: Option<(NaiveDate, Decimal)> = None;
        if let Some(b) = balances.first()
            && let Ok(amount) = Decimal::from_str(&b.balance_amount.amount)
        {
            let as_of = b.reference_date.unwrap_or(today).min(today);
            let day = as_of.format("%Y-%m-%d").to_string();
            // Writes only while this link still feeds the account: a
            // disconnect or renewal during the read wins.
            let mut tx = state.db.begin().await?;
            let written = sqlx::query(
                "INSERT INTO balances (id, account_id, as_of, amount, source)
                 SELECT ?, ?, ?, ?, 'enable_banking'
                 WHERE EXISTS (SELECT 1 FROM bank_accounts WHERE id = ? AND account_id = ?)
                 ON CONFLICT (account_id, as_of) DO UPDATE SET
                     id = excluded.id, amount = excluded.amount, source = excluded.source",
            )
            .bind(Uuid::now_v7().to_string())
            .bind(&account_id)
            .bind(&day)
            .bind(amount.normalize().to_string())
            .bind(&link_id)
            .bind(&account_id)
            .execute(&mut *tx)
            .await?;
            if written.rows_affected() == 0 {
                continue;
            }
            // The bank's balance already contains that day's bookings.
            sqlx::query("UPDATE bookings SET balance_applied = 0 WHERE account_id = ? AND day = ?")
                .bind(&account_id)
                .bind(&day)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            report.balances += 1;
            closing = Some((as_of, amount));
        }

        // Bookings kept by hand before the account was connected stay alone.
        let connected = |d: NaiveDate| not_before.map_or(d, |n| d.max(n.min(today)));
        let earliest = connected(today - Days::new(FIRST_SYNC_DAYS));
        // Bookings since the last read, with some overlap.
        let from = synced_until
            .as_deref()
            .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
            .map_or(earliest, |d| connected(d - Days::new(OVERLAP_DAYS)));
        let mut seen: HashMap<String, u32> = HashMap::new();
        let mut key: Option<String> = None;
        let mut latest: Option<NaiveDate> = None;
        let mut pages = 0;
        loop {
            pages += 1;
            if pages > MAX_PAGES {
                return Err(SyncError::App(AppError::Upstream(format!(
                    "the bank sent more than {MAX_PAGES} pages of bookings; nothing was marked as read"
                ))));
            }
            let page = eb.transactions(&uid, from, key.as_deref(), psu).await?;
            for t in &page.transactions {
                if t.status.as_deref().is_some_and(|s| s != "BOOK")
                    || !t.transaction_amount.currency.eq_ignore_ascii_case(&currency)
                {
                    continue;
                }
                let Ok(amount) = Decimal::from_str(&t.transaction_amount.amount) else {
                    continue;
                };
                let amount = amount.abs().normalize();
                if amount.is_zero() {
                    continue;
                }
                let day = t
                    .booking_date
                    .or(t.value_date)
                    .or(t.transaction_date)
                    .unwrap_or(today);
                latest = Some(latest.map_or(day, |l| l.max(day)));
                if not_before.is_some_and(|n| day < n) {
                    continue;
                }
                // Equal bookings on one day (two equal card payments) stay
                // apart; the read covers whole days, so the count is stable.
                let id = external_id(t, day);
                let id = if id.starts_with("h:") {
                    let n = seen.entry(id.clone()).or_insert(0);
                    *n += 1;
                    if *n == 1 { id } else { format!("{id}#{n}") }
                } else {
                    id
                };
                let credit = t.credit_debit_indicator == "CRDT";
                let kind = if looks_like_interest(t) {
                    "interest"
                } else if credit {
                    "deposit"
                } else {
                    "withdrawal"
                };
                let party = if credit { &t.debtor } else { &t.creditor };
                let counterparty = party
                    .as_ref()
                    .and_then(|p| p.name.as_deref())
                    .map(|n| n.trim().chars().take(140).collect::<String>())
                    .filter(|n| !n.is_empty());
                let note = t
                    .remittance_information
                    .as_ref()
                    .map(|r| r.join(" ").split_whitespace().collect::<Vec<_>>().join(" "))
                    .map(|n| n.chars().take(200).collect::<String>())
                    .filter(|n| !n.is_empty());
                let done = sqlx::query(
                    "INSERT OR IGNORE INTO bookings
                         (id, account_id, kind, day, amount, note, source, external_id, counterparty)
                     SELECT ?, ?, ?, ?, ?, ?, 'enable_banking', ?, ?
                     WHERE EXISTS (SELECT 1 FROM bank_accounts WHERE id = ? AND account_id = ?)",
                )
                .bind(Uuid::now_v7().to_string())
                .bind(&account_id)
                .bind(kind)
                .bind(day.format("%Y-%m-%d").to_string())
                .bind(amount.to_string())
                .bind(note)
                .bind(id)
                .bind(counterparty)
                .bind(&link_id)
                .bind(&account_id)
                .execute(&state.db)
                .await?;
                report.bookings += done.rows_affected() as u32;
            }
            // Pages may be empty and still continue.
            match page.continuation_key.filter(|k| !k.is_empty()) {
                Some(k) => key = Some(k),
                None => break,
            }
        }
        if let Some(closing) = closing {
            record_history(&state.db, &link_id, &account_id, closing, earliest).await?;
        }
        if let Some(latest) = latest {
            sqlx::query(
                "UPDATE bank_accounts SET synced_until = MAX(COALESCE(synced_until, ''), ?) WHERE id = ?",
            )
            .bind(latest.min(today).format("%Y-%m-%d").to_string())
            .bind(&link_id)
            .execute(&state.db)
            .await?;
        }
    }
    Ok(report)
}

/// Syncs every active connection that is not paused. Returns how many
/// succeeded.
pub async fn sync_all(state: &AppState) -> anyhow::Result<usize> {
    let ids: Vec<(String,)> = sqlx::query_as(
        "SELECT id FROM bank_connections
         WHERE status IN ('active', 'error') AND session_id IS NOT NULL
           AND (paused_until IS NULL OR paused_until <= ?)",
    )
    .bind(now())
    .fetch_all(&state.db)
    .await?;
    let mut ok = 0;
    for (id,) in ids {
        match sync_connection(state, &id, None).await {
            Ok(_) => ok += 1,
            Err(e) => tracing::warn!(connection = %id, error = %e, "bank sync failed"),
        }
    }
    Ok(ok)
}

/// Background syncs every `FERROFOLIO_ENABLE_BANKING_SYNC`.
pub fn spawn_scheduler(state: AppState) {
    let Some(every) = state.config.enable_banking.sync_interval else {
        return;
    };
    if state.banking.is_none() {
        return;
    }
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(60)).await;
        let mut tick = tokio::time::interval(every);
        loop {
            tick.tick().await;
            match sync_all(&state).await {
                Ok(n) => tracing::info!(connections = n, "scheduled bank sync"),
                Err(e) => tracing::error!(error = %e, "scheduled bank sync failed"),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tx(indicator: &str, remittance: &[&str], code: Option<&str>) -> EbTransaction {
        serde_json::from_value(serde_json::json!({
            "transaction_amount": {"currency": "EUR", "amount": "12.34"},
            "credit_debit_indicator": indicator,
            "remittance_information": remittance,
            "bank_transaction_code": code.map(|c| serde_json::json!({"sub_code": c})),
        }))
        .unwrap()
    }

    #[test]
    fn recognises_interest() {
        assert!(looks_like_interest(&tx(
            "CRDT",
            &["Zinsgutschrift 03/2026"],
            None
        )));
        assert!(looks_like_interest(&tx("CRDT", &["Abschluss"], Some("INTR"))));
        assert!(!looks_like_interest(&tx("DBIT", &["Sollzinsen"], None)));
        assert!(!looks_like_interest(&tx("CRDT", &["Gehalt März"], None)));
    }

    #[test]
    fn external_ids_are_stable() {
        let day = NaiveDate::from_ymd_opt(2026, 3, 1).unwrap();
        let a = tx("CRDT", &["Gehalt"], None);
        assert_eq!(external_id(&a, day), external_id(&a.clone(), day));
        assert_ne!(
            external_id(&a, day),
            external_id(&tx("DBIT", &["Gehalt"], None), day)
        );
        let mut b = a.clone();
        b.transaction_id = Some("changes-1".into());
        assert_eq!(external_id(&b, day), external_id(&a, day));
        b.entry_reference = Some("ref-1".into());
        assert_eq!(external_id(&b, day), "ref-1");
    }

    #[test]
    fn earlier_balances_undo_the_bookings_day_by_day() {
        let d = |day| NaiveDate::from_ymd_opt(2026, 3, day).unwrap();
        let changes = [
            // Not part of yesterday's closing balance yet.
            (d(11), Decimal::from(500)),
            (d(10), Decimal::from(-20)),
            (d(8), Decimal::from(300)),
            (d(8), Decimal::from(-5)),
            (d(6), Decimal::from(7)),
        ];
        let closing = Decimal::from(1000);
        assert_eq!(
            earlier_balances(d(10), closing, &changes, d(6)),
            [
                (d(9), Decimal::from(1020)),
                (d(8), Decimal::from(1020)),
                (d(7), Decimal::from(725)),
                (d(6), Decimal::from(725)),
            ]
        );
        assert_eq!(
            earlier_balances(d(10), closing, &[], d(8)),
            [(d(9), closing), (d(8), closing)]
        );
        assert!(earlier_balances(d(10), closing, &changes, d(10)).is_empty());
        let huge = [(d(10), Decimal::MIN)];
        assert!(earlier_balances(d(10), Decimal::MAX, &huge, d(6)).is_empty());
    }

    #[test]
    fn return_parameters_go_into_the_hash_route() {
        let url = Url::parse("https://f.example/#/portfolio/1/konten").unwrap();
        assert_eq!(
            with_param(url, "bank", "connected").as_str(),
            "https://f.example/#/portfolio/1/konten?bank=connected"
        );
        let url = Url::parse("https://f.example/").unwrap();
        assert_eq!(
            with_param(url, "bank_error", "denied").as_str(),
            "https://f.example/?bank_error=denied"
        );
    }

    #[test]
    fn account_kinds_from_iso_codes() {
        assert_eq!(account_kind(Some("CACC")), AccountKind::Checking);
        assert_eq!(account_kind(Some("SVGS")), AccountKind::Savings);
        assert_eq!(account_kind(Some("CARD")), AccountKind::CreditCard);
        assert_eq!(account_kind(None), AccountKind::Other);
    }
}
