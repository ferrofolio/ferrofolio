//! Passkeys (WebAuthn): sign up without a password, add passkeys to an
//! account, and log in with or without a username.
//!
//! The relying party ID is the host of `FERROFOLIO_PUBLIC_URL`, so browsers
//! allow these passkeys only on that host and its subdomains. Origins in
//! `FERROFOLIO_CORS_ORIGINS` pass the server's origin check, but a web UI on
//! an unrelated domain still cannot use them. Without a public URL, passkeys
//! are switched off.

use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ferrofolio_types::auth::{
    Credential, CredentialKind, PasskeyChallenge, PasskeyLoginRequest, PasskeyRegisterRequest,
    PasskeyResponse, PasskeySignupRequest, Session,
};
use url::Url;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;
use webauthn_rs::prelude::{
    AuthenticationResult, DiscoverableAuthentication, Passkey, PasskeyAuthentication, PasskeyRegistration,
    PublicKeyCredential, RegisterPublicKeyCredential, Webauthn, WebauthnBuilder,
};

use super::pending::{Pending, Taken};
use super::{
    CurrentUser, admission, begin_immediate, check_current_password, ensure_username_free, insert_user,
    password_hash, start_session, start_session_checked, validate_username,
};
use crate::Config;
use crate::app::AppState;
use crate::error::{ApiResult, AppError, JsonBody};
use crate::util::{Timestamp, clean_optional, from_db, parse_uuid};

const CHALLENGE_TTL: Duration = Duration::from_secs(5 * 60);

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(signup_start))
        .routes(routes!(signup_finish))
        .routes(routes!(register_confirm))
        .routes(routes!(register_start))
        .routes(routes!(register_finish))
        .routes(routes!(login_start))
        .routes(routes!(login_finish))
        .routes(routes!(list_credentials))
        .routes(routes!(delete_credential))
}

/// What the user confirmed with before adding a way to log in.
pub enum Proof {
    PasswordHash(String),
    PasskeyId(String),
}

pub enum Registration {
    Existing {
        session: String,
        proof: Proof,
        state: PasskeyRegistration,
    },
    New {
        username: String,
        display_name: String,
        invitation: Option<String>,
        webauthn_id: Uuid,
        state: PasskeyRegistration,
    },
}

pub enum Login {
    Discoverable(DiscoverableAuthentication),
    User {
        user_id: Uuid,
        state: PasskeyAuthentication,
    },
}

/// A signed-in user proving that they have one of their passkeys. Kept apart
/// from logins, so that an answer to one never counts as the other.
struct Confirmation {
    session: String,
    state: PasskeyAuthentication,
}

pub struct Passkeys {
    webauthn: Option<Webauthn>,
    pub registrations: Pending<Registration>,
    confirmations: Pending<Confirmation>,
    pub logins: Pending<Login>,
}

impl Passkeys {
    pub fn new(config: &Config) -> anyhow::Result<Self> {
        let webauthn = match (&config.public_url, config.auth_passkeys) {
            (Some(public_url), true) => Some(build_webauthn(public_url, &config.cors_origins)?),
            _ => None,
        };
        Ok(Self {
            webauthn,
            registrations: Pending::new(CHALLENGE_TTL),
            confirmations: Pending::new(CHALLENGE_TTL),
            logins: Pending::new(CHALLENGE_TTL),
        })
    }

    pub fn enabled(&self) -> bool {
        self.webauthn.is_some()
    }

    fn webauthn(&self) -> ApiResult<&Webauthn> {
        self.webauthn
            .as_ref()
            .ok_or_else(|| AppError::forbidden("passkeys are disabled on this server"))
    }
}

fn build_webauthn(public_url: &str, extra_origins: &[String]) -> anyhow::Result<Webauthn> {
    let origin =
        Url::parse(public_url).map_err(|e| anyhow::anyhow!("FERROFOLIO_PUBLIC_URL is not a URL: {e}"))?;
    let rp_id = origin
        .host_str()
        .ok_or_else(|| anyhow::anyhow!("FERROFOLIO_PUBLIC_URL has no host"))?
        .to_owned();
    let mut builder = WebauthnBuilder::new(&rp_id, &origin)
        .map_err(|e| anyhow::anyhow!("invalid passkey settings: {e}"))?
        .rp_name("ferrofolio");
    for extra in extra_origins {
        if let Ok(url) = Url::parse(extra) {
            builder = builder.append_allowed_origin(&url);
        }
    }
    builder
        .build()
        .map_err(|e| anyhow::anyhow!("invalid passkey settings: {e}"))
}

fn challenge(id: Option<Uuid>, options: impl serde::Serialize) -> ApiResult<Json<PasskeyChallenge>> {
    let challenge_id =
        id.ok_or_else(|| AppError::Conflict("too many logins in progress, try again".into()))?;
    let options = serde_json::to_value(options).map_err(anyhow::Error::from)?;
    Ok(Json(PasskeyChallenge {
        challenge_id,
        options,
    }))
}

fn verification_failed(e: impl std::fmt::Display) -> AppError {
    tracing::info!(error = %e, "passkey verification failed");
    AppError::forbidden("passkey verification failed")
}

fn expired() -> AppError {
    AppError::forbidden("the passkey request expired; start again")
}

fn credential_key(passkey: &Passkey) -> String {
    URL_SAFE_NO_PAD.encode::<&[u8]>(passkey.cred_id().as_ref())
}

/// serde quotes the offending value, which may be the credential.
fn stored_passkey(json: &str) -> anyhow::Result<Passkey> {
    serde_json::from_str(json).map_err(|e| {
        anyhow::anyhow!(
            "stored passkey is invalid (line {}, column {})",
            e.line(),
            e.column()
        )
    })
}

/// A user's passkeys as `(credential id, passkey, stored JSON)`.
async fn user_passkeys(db: &sqlx::SqlitePool, user_id: Uuid) -> ApiResult<Vec<(String, Passkey, String)>> {
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT id, passkey FROM credentials WHERE user_id = ? AND kind = 'passkey'")
            .bind(user_id.to_string())
            .fetch_all(db)
            .await?;
    rows.into_iter()
        .map(|(id, json)| Ok((id, stored_passkey(&json)?, json)))
        .collect()
}

async fn insert_passkey(
    conn: &mut sqlx::SqliteConnection,
    user_id: Uuid,
    passkey: &Passkey,
    label: Option<String>,
) -> ApiResult<Uuid> {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO credentials (id, user_id, kind, passkey, passkey_id, label) VALUES (?, ?, 'passkey', ?, ?, ?)",
    )
    .bind(id.to_string())
    .bind(user_id.to_string())
    .bind(serde_json::to_string(passkey).map_err(anyhow::Error::from)?)
    .bind(credential_key(passkey))
    .bind(label)
    .execute(conn)
    .await?;
    Ok(id)
}

fn parse<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> ApiResult<T> {
    serde_json::from_value(value).map_err(|e| AppError::invalid(format!("invalid credential: {e}")))
}

/// Start creating an account that signs in with a passkey only.
#[utoipa::path(
    post,
    path = "/api/v1/auth/passkeys/signup/start",
    tag = "auth",
    request_body = PasskeySignupRequest,
    responses(
        (status = 200, description = "Challenge for navigator.credentials.create()", body = PasskeyChallenge),
        (status = 403, description = "Sign-up or passkeys not allowed", body = ferrofolio_types::ApiError),
        (status = 409, description = "Username taken", body = ferrofolio_types::ApiError)
    )
)]
pub async fn signup_start(
    State(state): State<AppState>,
    JsonBody(req): JsonBody<PasskeySignupRequest>,
) -> ApiResult<Json<PasskeyChallenge>> {
    let webauthn = state.auth.passkeys.webauthn()?;
    let username = validate_username(&req.username)?;
    let display_name =
        clean_optional("display name", req.display_name.as_deref(), 64)?.unwrap_or_else(|| username.clone());
    // Fail early; the checks run again when the account is created.
    let mut conn = state.db.acquire().await?;
    admission(&mut conn, &state, &username, req.invitation.as_deref(), false).await?;
    ensure_username_free(&mut conn, &username).await?;
    let webauthn_id = Uuid::new_v4();
    let (options, reg) = webauthn
        .start_passkey_registration(webauthn_id, &username, &display_name, None)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("cannot start passkey registration: {e}")))?;
    let id = state.auth.passkeys.registrations.insert(Registration::New {
        username,
        display_name,
        invitation: req.invitation,
        webauthn_id,
        state: reg,
    });
    challenge(id, options)
}

/// Finish passkey sign-up: creates the account and signs in.
#[utoipa::path(
    post,
    path = "/api/v1/auth/passkeys/signup/finish",
    tag = "auth",
    request_body = PasskeyResponse,
    responses(
        (status = 201, description = "Account created and signed in", body = Session),
        (status = 403, description = "Verification failed or challenge expired", body = ferrofolio_types::ApiError)
    )
)]
pub async fn signup_finish(
    State(state): State<AppState>,
    headers: HeaderMap,
    JsonBody(req): JsonBody<PasskeyResponse>,
) -> ApiResult<Response> {
    let webauthn = state.auth.passkeys.webauthn()?;
    let Some(Registration::New {
        username,
        display_name,
        invitation,
        webauthn_id,
        state: reg,
    }) = state.auth.passkeys.registrations.take(req.challenge_id)
    else {
        return Err(expired());
    };
    let credential: RegisterPublicKeyCredential = parse(req.credential)?;
    let passkey = webauthn
        .finish_passkey_registration(&credential, &reg)
        .map_err(verification_failed)?;
    let label = clean_optional("label", req.label.as_deref(), 64)?;

    let mut tx = begin_immediate(&state).await?;
    let admission = admission(&mut tx, &state, &username, invitation.as_deref(), false).await?;
    let user_id = insert_user(&mut tx, &username, &display_name, admission.admin).await?;
    sqlx::query("UPDATE users SET webauthn_id = ? WHERE id = ?")
        .bind(webauthn_id.to_string())
        .bind(user_id.to_string())
        .execute(&mut *tx)
        .await?;
    insert_passkey(&mut tx, user_id, &passkey, label).await?;
    admission.consume(&mut tx, user_id).await?;
    tx.commit().await?;

    tracing::info!(%user_id, admin = admission.admin, "account created with a passkey");
    start_session(&state, user_id, &headers, StatusCode::CREATED).await
}

async fn deny_with_sso(conn: &mut sqlx::SqliteConnection, user_id: Uuid) -> ApiResult<()> {
    let linked = sqlx::query("SELECT 1 FROM credentials WHERE user_id = ? AND kind = 'oidc'")
        .bind(user_id.to_string())
        .fetch_optional(conn)
        .await?;
    if linked.is_some() {
        return Err(AppError::forbidden(
            "accounts with single sign-on cannot add passkeys",
        ));
    }
    Ok(())
}

/// Start confirming with an existing passkey, which an account without a
/// password needs before it can add another one.
#[utoipa::path(
    post,
    path = "/api/v1/auth/passkeys/register/confirm",
    tag = "auth",
    responses(
        (status = 200, description = "Challenge for navigator.credentials.get()", body = PasskeyChallenge),
        (status = 403, description = "This account has a password, single sign-on or no passkey, or passkeys not allowed", body = ferrofolio_types::ApiError)
    ),
    security(("session" = []))
)]
pub async fn register_confirm(
    State(state): State<AppState>,
    user: CurrentUser,
) -> ApiResult<Json<PasskeyChallenge>> {
    super::deny_in_demo(&state, "the demo login methods cannot be changed")?;
    let webauthn = state.auth.passkeys.webauthn()?;
    deny_with_sso(&mut *state.db.acquire().await?, user.id).await?;
    if password_hash(&state, &user).await?.is_some() {
        return Err(AppError::forbidden("this account confirms with its password"));
    }
    let keys: Vec<Passkey> = user_passkeys(&state.db, user.id)
        .await?
        .into_iter()
        .map(|(_, pk, _)| pk)
        .collect();
    if keys.is_empty() {
        return Err(AppError::forbidden("this account has no passkey"));
    }
    let (options, auth) = webauthn
        .start_passkey_authentication(&keys)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("cannot start passkey confirmation: {e}")))?;
    let id = state.auth.passkeys.confirmations.insert(Confirmation {
        session: user.token_hash,
        state: auth,
    });
    challenge(id, options)
}

/// A session alone must not be enough to add a lasting way to log in.
pub async fn confirm_identity(
    state: &AppState,
    user: &CurrentUser,
    current_password: Option<String>,
    confirmation: Option<PasskeyResponse>,
) -> ApiResult<Proof> {
    if let Some(stored) = password_hash(state, user).await? {
        let password = current_password.ok_or_else(|| AppError::invalid("current_password is required"))?;
        check_current_password(state, user, stored.clone(), password).await?;
        return Ok(Proof::PasswordHash(stored));
    }
    let confirmation =
        confirmation.ok_or_else(|| AppError::invalid("confirmation with an existing passkey is required"))?;
    let Taken::Value(pending) = state
        .auth
        .passkeys
        .confirmations
        .take_if(confirmation.challenge_id, |c| c.session == user.token_hash)
    else {
        return Err(expired());
    };
    let credential: PublicKeyCredential = parse(confirmation.credential)?;
    let (cred_id, passkey, stored, result) =
        check_passkey(state, user.id, &credential, &pending.state).await?;
    record_use(state, &cred_id, passkey, &stored, &result).await?;
    Ok(Proof::PasskeyId(cred_id))
}

/// Changing the password, removing the passkey or ending the session also
/// stops what they allowed before. A passkey confirms nothing once single
/// sign-on is linked.
pub async fn ensure_still_proven(
    conn: &mut sqlx::SqliteConnection,
    session: &str,
    proof: &Proof,
) -> ApiResult<()> {
    let (hash, id) = match proof {
        Proof::PasswordHash(hash) => (Some(hash), None),
        Proof::PasskeyId(id) => (None, Some(id)),
    };
    sqlx::query(
        "SELECT 1 FROM sessions s JOIN credentials c ON c.user_id = s.user_id
         WHERE s.token_hash = ? AND s.expires_at > ? AND (c.password_hash = ? OR (c.id = ? AND NOT EXISTS
             (SELECT 1 FROM credentials o WHERE o.user_id = s.user_id AND o.kind = 'oidc')))",
    )
    .bind(session)
    .bind(Timestamp::now())
    .bind(hash)
    .bind(id)
    .fetch_optional(conn)
    .await?
    .map(|_| ())
    .ok_or_else(|| AppError::forbidden("the confirmation is no longer valid; start again"))
}

/// Start adding a passkey to the signed-in account. Accounts with a password
/// send it, others confirm with an existing passkey (`register/confirm`).
#[utoipa::path(
    post,
    path = "/api/v1/auth/passkeys/register/start",
    tag = "auth",
    request_body = PasskeyRegisterRequest,
    responses(
        (status = 200, description = "Challenge for navigator.credentials.create()", body = PasskeyChallenge),
        (status = 401, description = "Current password is wrong", body = ferrofolio_types::ApiError),
        (status = 403, description = "Confirmation failed, or this account has single sign-on, or passkeys not allowed", body = ferrofolio_types::ApiError),
        (status = 422, description = "The confirmation that applies to this account is missing", body = ferrofolio_types::ApiError),
        (status = 429, description = "Too many attempts with a wrong current password", body = ferrofolio_types::ApiError)
    ),
    security(("session" = []))
)]
pub async fn register_start(
    State(state): State<AppState>,
    user: CurrentUser,
    JsonBody(req): JsonBody<PasskeyRegisterRequest>,
) -> ApiResult<Json<PasskeyChallenge>> {
    super::deny_in_demo(&state, "the demo login methods cannot be changed")?;
    let webauthn = state.auth.passkeys.webauthn()?;
    deny_with_sso(&mut *state.db.acquire().await?, user.id).await?;
    let proof = confirm_identity(&state, &user, req.current_password, req.confirmation).await?;
    let (existing,): (Option<String>,) = sqlx::query_as("SELECT webauthn_id FROM users WHERE id = ?")
        .bind(user.id.to_string())
        .fetch_one(&state.db)
        .await?;
    let webauthn_id = match existing {
        Some(id) => parse_uuid(&id)?,
        None => {
            // A concurrent first registration may win; use whichever handle
            // was stored, since logins without a username check it.
            let (stored,): (String,) = sqlx::query_as(
                "UPDATE users SET webauthn_id = COALESCE(webauthn_id, ?) WHERE id = ? RETURNING webauthn_id",
            )
            .bind(Uuid::new_v4().to_string())
            .bind(user.id.to_string())
            .fetch_one(&state.db)
            .await?;
            parse_uuid(&stored)?
        }
    };
    let exclude = user_passkeys(&state.db, user.id)
        .await?
        .into_iter()
        .map(|(_, pk, _)| pk.cred_id().clone())
        .collect::<Vec<_>>();
    let (options, reg) = webauthn
        .start_passkey_registration(webauthn_id, &user.username, &user.display_name, Some(exclude))
        .map_err(|e| AppError::Internal(anyhow::anyhow!("cannot start passkey registration: {e}")))?;
    let id = state.auth.passkeys.registrations.insert(Registration::Existing {
        session: user.token_hash,
        proof,
        state: reg,
    });
    challenge(id, options)
}

/// Finish adding a passkey to the signed-in account.
#[utoipa::path(
    post,
    path = "/api/v1/auth/passkeys/register/finish",
    tag = "auth",
    request_body = PasskeyResponse,
    responses(
        (status = 201, description = "Passkey added", body = Credential),
        (status = 403, description = "Verification failed, challenge expired or single sign-on linked meanwhile", body = ferrofolio_types::ApiError)
    ),
    security(("session" = []))
)]
pub async fn register_finish(
    State(state): State<AppState>,
    user: CurrentUser,
    JsonBody(req): JsonBody<PasskeyResponse>,
) -> ApiResult<(StatusCode, Json<Credential>)> {
    let webauthn = state.auth.passkeys.webauthn()?;
    let (proof, reg) = match state.auth.passkeys.registrations.take(req.challenge_id) {
        Some(Registration::Existing {
            session,
            proof,
            state,
        }) if session == user.token_hash => (proof, state),
        _ => return Err(expired()),
    };
    let credential: RegisterPublicKeyCredential = parse(req.credential)?;
    let passkey = webauthn
        .finish_passkey_registration(&credential, &reg)
        .map_err(verification_failed)?;
    let label = clean_optional("label", req.label.as_deref(), 64)?;
    let mut tx = begin_immediate(&state).await?;
    deny_with_sso(&mut tx, user.id).await?;
    ensure_still_proven(&mut tx, &user.token_hash, &proof).await?;
    let id = insert_passkey(&mut tx, user.id, &passkey, label.clone())
        .await
        .map_err(|e| match e {
            AppError::Conflict(_) => AppError::Conflict("this passkey is already registered".into()),
            other => other,
        })?;
    let (created_at,): (String,) = sqlx::query_as("SELECT created_at FROM credentials WHERE id = ?")
        .bind(id.to_string())
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(Credential {
            id,
            kind: CredentialKind::Passkey,
            label,
            created_at,
            last_used_at: None,
        }),
    ))
}

/// Start a passkey login.
#[utoipa::path(
    post,
    path = "/api/v1/auth/passkeys/login/start",
    tag = "auth",
    request_body = PasskeyLoginRequest,
    responses((status = 200, description = "Challenge for navigator.credentials.get()", body = PasskeyChallenge))
)]
pub async fn login_start(
    State(state): State<AppState>,
    JsonBody(req): JsonBody<PasskeyLoginRequest>,
) -> ApiResult<Json<PasskeyChallenge>> {
    let webauthn = state.auth.passkeys.webauthn()?;
    let username = req.username.as_deref().map(str::trim).filter(|u| !u.is_empty());
    let user: Option<(String,)> = match username {
        Some(name) => {
            sqlx::query_as("SELECT id FROM users WHERE username = ? AND status = 'active'")
                .bind(name)
                .fetch_optional(&state.db)
                .await?
        }
        None => None,
    };
    let passkeys = match &user {
        Some((id,)) => user_passkeys(&state.db, parse_uuid(id)?).await?,
        None => Vec::new(),
    };
    if passkeys.is_empty() {
        // Unknown users and users without passkeys get a discoverable
        // challenge too, so the answer does not reveal which accounts exist.
        let (options, auth) = webauthn
            .start_discoverable_authentication()
            .map_err(|e| AppError::Internal(anyhow::anyhow!("cannot start passkey login: {e}")))?;
        let id = state.auth.passkeys.logins.insert(Login::Discoverable(auth));
        return challenge(id, options);
    }
    let user_id = parse_uuid(&user.expect("passkeys imply a user").0)?;
    let keys: Vec<Passkey> = passkeys.into_iter().map(|(_, pk, _)| pk).collect();
    let (options, auth) = webauthn
        .start_passkey_authentication(&keys)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("cannot start passkey login: {e}")))?;
    let id = state
        .auth
        .passkeys
        .logins
        .insert(Login::User { user_id, state: auth });
    challenge(id, options)
}

/// Checks an assertion against the user's passkeys; returns the one used, as
/// in [`user_passkeys`], and the result for [`record_use`].
async fn check_passkey(
    state: &AppState,
    user_id: Uuid,
    credential: &PublicKeyCredential,
    auth: &PasskeyAuthentication,
) -> ApiResult<(String, Passkey, String, AuthenticationResult)> {
    let result = state
        .auth
        .passkeys
        .webauthn()?
        .finish_passkey_authentication(credential, auth)
        .map_err(verification_failed)?;
    let (cred_id, passkey, json) = user_passkeys(&state.db, user_id)
        .await?
        .into_iter()
        .find(|(_, pk, _)| pk.cred_id() == result.cred_id())
        .ok_or_else(|| verification_failed("passkey was removed"))?;
    Ok((cred_id, passkey, json, result))
}

/// Stores the new signature counter and backup state, but only over the
/// exact value that was checked: if a concurrent request wrote first, its
/// counter must not be rolled back, and this assertion is not trusted.
async fn record_use(
    state: &AppState,
    cred_id: &str,
    mut passkey: Passkey,
    stored: &str,
    result: &AuthenticationResult,
) -> ApiResult<()> {
    let changed = passkey.update_credential(result).unwrap_or(false);
    let updated = sqlx::query(
        "UPDATE credentials SET last_used_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now'),
            passkey = CASE WHEN ? THEN ? ELSE passkey END
         WHERE id = ? AND passkey = ?",
    )
    .bind(changed)
    .bind(serde_json::to_string(&passkey).map_err(anyhow::Error::from)?)
    .bind(cred_id)
    .bind(stored)
    .execute(&state.db)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(verification_failed(
            "passkey was used or removed concurrently; try again",
        ));
    }
    Ok(())
}

/// Finish a passkey login.
#[utoipa::path(
    post,
    path = "/api/v1/auth/passkeys/login/finish",
    tag = "auth",
    request_body = PasskeyResponse,
    responses(
        (status = 200, description = "Signed in", body = Session),
        (status = 403, description = "Verification failed or challenge expired", body = ferrofolio_types::ApiError)
    )
)]
pub async fn login_finish(
    State(state): State<AppState>,
    headers: HeaderMap,
    JsonBody(req): JsonBody<PasskeyResponse>,
) -> ApiResult<Response> {
    let webauthn = state.auth.passkeys.webauthn()?;
    let login = state
        .auth
        .passkeys
        .logins
        .take(req.challenge_id)
        .ok_or_else(expired)?;
    let credential: PublicKeyCredential = parse(req.credential)?;
    let (user_id, cred_id, passkey, stored, result) = match login {
        Login::Discoverable(auth) => {
            let (handle, raw_id) = webauthn
                .identify_discoverable_authentication(&credential)
                .map_err(verification_failed)?;
            let row: Option<(String, String, String)> = sqlx::query_as(
                "SELECT c.id, c.passkey, u.id FROM credentials c JOIN users u ON u.id = c.user_id
                 WHERE c.kind = 'passkey' AND c.passkey_id = ? AND u.webauthn_id = ? AND u.status = 'active'",
            )
            .bind(URL_SAFE_NO_PAD.encode(raw_id))
            .bind(handle.to_string())
            .fetch_optional(&state.db)
            .await?;
            let (cred_id, json, user_id) = row.ok_or_else(|| verification_failed("unknown passkey"))?;
            let passkey = stored_passkey(&json)?;
            let result = webauthn
                .finish_discoverable_authentication_v2(&credential, auth, &passkey)
                .map_err(verification_failed)?;
            (parse_uuid(&user_id)?, cred_id, passkey, json, result)
        }
        Login::User { user_id, state: auth } => {
            let (cred_id, passkey, json, result) = check_passkey(&state, user_id, &credential, &auth).await?;
            (user_id, cred_id, passkey, json, result)
        }
    };
    record_use(&state, &cred_id, passkey, &stored, &result).await?;
    // The insert checks again that the passkey still exists.
    start_session_checked(&state, user_id, &headers, StatusCode::OK, Some((&cred_id, None))).await
}

pub async fn load_credentials(db: &sqlx::SqlitePool, user_id: Uuid) -> ApiResult<Vec<Credential>> {
    type Row = (
        String,
        String,
        Option<String>,
        Option<String>,
        String,
        Option<String>,
    );
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id, kind, label, oidc_issuer, created_at, last_used_at FROM credentials
         WHERE user_id = ? ORDER BY created_at, id",
    )
    .bind(user_id.to_string())
    .fetch_all(db)
    .await?;
    rows.into_iter()
        .map(|(id, kind, label, issuer, created_at, last_used_at)| {
            let kind: CredentialKind = from_db(&kind)?;
            Ok(Credential {
                id: parse_uuid(&id)?,
                kind,
                label: label.or(issuer),
                created_at,
                last_used_at,
            })
        })
        .collect()
}

/// The signed-in user's password, passkeys and single sign-on links.
#[utoipa::path(
    get,
    path = "/api/v1/auth/credentials",
    tag = "auth",
    responses((status = 200, description = "Login methods", body = Vec<Credential>)),
    security(("session" = []))
)]
pub async fn list_credentials(
    State(state): State<AppState>,
    user: CurrentUser,
) -> ApiResult<Json<Vec<Credential>>> {
    Ok(Json(load_credentials(&state.db, user.id).await?))
}

/// Remove a login method. The last one cannot be removed.
#[utoipa::path(
    delete,
    path = "/api/v1/auth/credentials/{id}",
    tag = "auth",
    params(("id" = Uuid, Path, description = "Credential id")),
    responses(
        (status = 204, description = "Removed"),
        (status = 422, description = "It is the last login method", body = ferrofolio_types::ApiError)
    ),
    security(("session" = []))
)]
pub async fn delete_credential(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    super::deny_in_demo(&state, "the demo login methods cannot be changed")?;
    let mut tx = begin_immediate(&state).await?;
    // Only methods this server accepts count: a password row is useless when
    // password sign-in is off, and so on.
    let (count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM credentials WHERE user_id = ? AND id != ?
         AND ((kind = 'password' AND ?) OR (kind = 'passkey' AND ?)
              OR (kind = 'oidc' AND oidc_issuer = ?))",
    )
    .bind(user.id.to_string())
    .bind(id.to_string())
    .bind(state.config.auth_password)
    .bind(state.auth.passkeys.enabled())
    // An OIDC link only helps while it belongs to the configured provider.
    // Sign-in matches the stored issuer exactly (the ID token's `iss` must
    // equal the configured issuer), so compare exactly here too.
    .bind(state.config.oidc.as_ref().map(|o| o.issuer.clone()))
    .fetch_one(&mut *tx)
    .await?;
    let exists = sqlx::query("SELECT 1 FROM credentials WHERE id = ? AND user_id = ?")
        .bind(id.to_string())
        .bind(user.id.to_string())
        .fetch_optional(&mut *tx)
        .await?;
    if exists.is_none() {
        return Err(AppError::NotFound("credential"));
    }
    if count == 0 {
        return Err(AppError::invalid(
            "this is your last way to log in; add another one first",
        ));
    }
    sqlx::query("DELETE FROM credentials WHERE id = ?")
        .bind(id.to_string())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
