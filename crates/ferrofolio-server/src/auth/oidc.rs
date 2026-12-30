//! Single sign-on with OpenID Connect (e.g. Pocket-ID), authorization code
//! flow with PKCE.
//!
//! `GET /api/v1/auth/oidc/start` redirects to the provider; the provider
//! returns to `/api/v1/auth/oidc/callback`, which signs the user in (creating
//! the account on first login if sign-up allows it) and redirects back to the
//! web UI. `POST /api/v1/auth/oidc/link` starts the same flow for a signed-in
//! user, to add the provider identity to their account.
//!
//! The provider's redirect URI is `{FERROFOLIO_PUBLIC_URL}/api/v1/auth/oidc/callback`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ferrofolio_types::auth::{OidcLink, OidcLinkRequest};
use openidconnect::core::{CoreAuthenticationFlow, CoreClient, CoreProviderMetadata};
use openidconnect::{
    AuthorizationCode, ClaimsVerificationError, ClientId, ClientSecret, CsrfToken, EndpointMaybeSet,
    EndpointNotSet, EndpointSet, IssuerUrl, Nonce, PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, Scope,
    TokenResponse,
};
use serde::Deserialize;
use tokio::sync::RwLock;
use url::Url;
use utoipa::IntoParams;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use super::passkeys::{Proof, confirm_identity, ensure_still_proven};
use super::pending::{Pending, Taken};
use super::{CurrentUser, admission, begin_immediate, insert_user, start_session_checked};
use crate::app::AppState;
use crate::config::OidcConfig;
use crate::error::{ApiResult, AppError, JsonBody};
use crate::util::parse_uuid;

pub const FLOW_COOKIE: &str = "ferrofolio_oidc";
const FLOW_TTL: Duration = Duration::from_secs(10 * 60);
/// Provider metadata and signing keys are fetched again after this long.
const METADATA_TTL: Duration = Duration::from_secs(60 * 60);

type Client = CoreClient<
    EndpointSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointMaybeSet,
    EndpointMaybeSet,
>;

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(start))
        .routes(routes!(start_link))
        .routes(routes!(callback))
}

pub struct Flow {
    csrf: String,
    nonce: Nonce,
    verifier: PkceCodeVerifier,
    return_to: Url,
    invitation: Option<String>,
    link: Option<Link>,
}

/// A signed-in user adding the identity to their account.
struct Link {
    user_id: Uuid,
    /// Token hash.
    session: String,
    proof: Proof,
}

pub struct Oidc {
    http: openidconnect::reqwest::Client,
    client: RwLock<Option<(Instant, Arc<Client>)>>,
    pub flows: Pending<Flow>,
}

impl Oidc {
    pub fn new() -> anyhow::Result<Self> {
        let http = openidconnect::reqwest::ClientBuilder::new()
            // Following redirects would allow SSRF via the provider.
            .redirect(openidconnect::reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()?;
        Ok(Self {
            http,
            client: RwLock::new(None),
            flows: Pending::new(FLOW_TTL),
        })
    }

    async fn client(&self, config: &OidcConfig, redirect: &str) -> ApiResult<Arc<Client>> {
        if let Some((fetched, client)) = &*self.client.read().await
            && fetched.elapsed() < METADATA_TTL
        {
            return Ok(client.clone());
        }
        let mut slot = self.client.write().await;
        // Another request may have refreshed it while this one waited.
        if let Some((fetched, client)) = &*slot
            && fetched.elapsed() < METADATA_TTL
        {
            return Ok(client.clone());
        }
        let issuer = IssuerUrl::new(config.issuer.clone())
            .map_err(|e| anyhow::anyhow!("FERROFOLIO_OIDC_ISSUER is invalid: {e}"))?;
        let metadata = CoreProviderMetadata::discover_async(issuer, &self.http)
            .await
            .map_err(|e| anyhow::anyhow!("cannot reach the OIDC provider: {e}"))?;
        let client = CoreClient::from_provider_metadata(
            metadata,
            ClientId::new(config.client_id.clone()),
            config
                .client_secret
                .as_ref()
                .map(|s| ClientSecret::new(s.expose().to_owned())),
        )
        .set_redirect_uri(RedirectUrl::new(redirect.to_owned()).map_err(anyhow::Error::from)?);
        let client = Arc::new(client);
        *slot = Some((Instant::now(), client.clone()));
        Ok(client)
    }
}

fn redirect_uri(state: &AppState) -> ApiResult<String> {
    let base = state
        .config
        .public_url
        .as_deref()
        .ok_or_else(|| AppError::forbidden("single sign-on needs FERROFOLIO_PUBLIC_URL"))?;
    Ok(format!("{base}/api/v1/auth/oidc/callback"))
}

/// Where to send the browser afterwards: a path on the public URL, or a URL
/// on one of the allowed web UI origins. Anything else would be an open
/// redirect.
pub(crate) fn return_url(state: &AppState, requested: Option<&str>) -> ApiResult<Url> {
    let base = state
        .config
        .public_url
        .as_deref()
        .ok_or_else(|| AppError::forbidden("single sign-on needs FERROFOLIO_PUBLIC_URL"))?;
    let base = Url::parse(&format!("{base}/")).map_err(|e| anyhow::anyhow!("FERROFOLIO_PUBLIC_URL: {e}"))?;
    let Some(requested) = requested.filter(|r| !r.is_empty()) else {
        return Ok(base);
    };
    if requested.starts_with('/') && !requested.starts_with("//") && !requested.starts_with("/\\") {
        // The URL parser drops tabs and newlines, so "/\t/evil.example"
        // would resolve to another host: check the result, not the input.
        let url = base
            .join(requested)
            .map_err(|_| AppError::invalid("invalid return_to"))?;
        if url.origin() != base.origin() {
            return Err(AppError::invalid("invalid return_to"));
        }
        return Ok(url);
    }
    let url = Url::parse(requested).map_err(|_| AppError::invalid("invalid return_to"))?;
    let origin = url.origin().ascii_serialization();
    let allowed = origin == base.origin().ascii_serialization()
        || state
            .config
            .cors_origins
            .iter()
            .any(|o| o.trim_end_matches('/') == origin);
    if allowed {
        Ok(url)
    } else {
        Err(AppError::invalid(
            "return_to must be on the public URL or an allowed origin",
        ))
    }
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct StartParams {
    /// Where to go after login: a path, or a URL on an allowed web UI origin.
    return_to: Option<String>,
    /// Invitation token for sign-up when `FERROFOLIO_SIGNUP` is `invite`.
    invitation: Option<String>,
    /// No longer supported: use `POST /api/v1/auth/oidc/link`.
    #[serde(default)]
    link: bool,
}

/// Start single sign-on: redirects to the OIDC provider.
#[utoipa::path(
    get,
    path = "/api/v1/auth/oidc/start",
    tag = "auth",
    params(StartParams),
    responses(
        (status = 303, description = "Redirect to the provider"),
        (status = 403, description = "Single sign-on is not configured", body = ferrofolio_types::ApiError),
        (status = 422, description = "Invalid `return_to`, or `link` is set", body = ferrofolio_types::ApiError)
    )
)]
pub async fn start(State(state): State<AppState>, Query(params): Query<StartParams>) -> ApiResult<Response> {
    // Signing in instead could create a second account.
    if params.link {
        return Err(AppError::invalid("link with POST /api/v1/auth/oidc/link"));
    }
    let return_to = return_url(&state, params.return_to.as_deref())?;
    let (url, cookie) = authorize(&state, return_to, params.invitation, None).await?;
    Ok(redirect(&url, vec![cookie]))
}

/// Start linking a provider identity to the signed-in account. Accounts with
/// a password send it, others confirm with an existing passkey
/// (`passkeys/register/confirm`).
#[utoipa::path(
    post,
    path = "/api/v1/auth/oidc/link",
    tag = "auth",
    request_body = OidcLinkRequest,
    responses(
        (status = 200, description = "Where to send the browser, which needs the cookie of this response", body = OidcLink),
        (status = 401, description = "Current password is wrong", body = ferrofolio_types::ApiError),
        (status = 403, description = "Confirmation failed, or single sign-on is not configured", body = ferrofolio_types::ApiError),
        (status = 422, description = "Invalid `return_to`, or the confirmation that applies to this account is missing", body = ferrofolio_types::ApiError),
        (status = 429, description = "Too many attempts with a wrong current password", body = ferrofolio_types::ApiError)
    ),
    security(("session" = []))
)]
pub async fn start_link(
    State(state): State<AppState>,
    user: CurrentUser,
    JsonBody(req): JsonBody<OidcLinkRequest>,
) -> ApiResult<Response> {
    super::deny_in_demo(&state, "the demo login methods cannot be changed")?;
    if state.config.oidc.is_none() {
        return Err(not_configured());
    }
    // Before the confirmation, which works only once.
    let return_to = return_url(&state, req.return_to.as_deref())?;
    let proof = confirm_identity(&state, &user, req.current_password, req.confirmation).await?;
    let link = Link {
        user_id: user.id,
        session: user.token_hash,
        proof,
    };
    let (url, cookie) = authorize(&state, return_to, None, Some(link)).await?;
    let body = OidcLink { url: url.into() };
    Ok(([(header::SET_COOKIE, cookie)], Json(body)).into_response())
}

fn not_configured() -> AppError {
    AppError::forbidden("single sign-on is not configured")
}

/// The provider's page for a new flow, and the cookie that binds the flow to
/// this browser.
async fn authorize(
    state: &AppState,
    return_to: Url,
    invitation: Option<String>,
    link: Option<Link>,
) -> ApiResult<(Url, HeaderValue)> {
    let config = state.config.oidc.as_ref().ok_or_else(not_configured)?;
    let client = state.auth.oidc.client(config, &redirect_uri(state)?).await?;
    let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
    let mut request = client
        .authorize_url(
            CoreAuthenticationFlow::AuthorizationCode,
            CsrfToken::new_random,
            Nonce::new_random,
        )
        .set_pkce_challenge(challenge);
    // `openid` is always sent by the library; everything else, `profile`
    // included, only when configured (the default list has it).
    for scope in config.scopes.iter().filter(|s| s.as_str() != "openid") {
        request = request.add_scope(Scope::new(scope.clone()));
    }
    let (url, csrf, nonce) = request.url();
    let flow_id = state
        .auth
        .oidc
        .flows
        .insert(Flow {
            csrf: csrf.secret().clone(),
            nonce,
            verifier,
            return_to,
            invitation,
            link,
        })
        .ok_or_else(|| AppError::Conflict("too many logins in progress, try again".into()))?;
    // Binds the flow to this browser, so nobody can complete it for someone
    // else (login CSRF).
    let cookie = flow_cookie(state, &flow_id.to_string(), FLOW_TTL.as_secs());
    Ok((url, cookie))
}

fn flow_cookie(state: &AppState, value: &str, max_age: u64) -> HeaderValue {
    let secure = if state.config.secure_cookies() {
        "; Secure"
    } else {
        ""
    };
    HeaderValue::from_str(&format!(
        "{FLOW_COOKIE}={value}; Path=/api/v1/auth/oidc; HttpOnly; SameSite=Lax; Max-Age={max_age}{secure}"
    ))
    .expect("cookie is ASCII")
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct CallbackParams {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

/// Where the provider sends the browser back. Signs in and redirects to the
/// web UI; on failure the redirect carries `login_error`.
#[utoipa::path(
    get,
    path = "/api/v1/auth/oidc/callback",
    tag = "auth",
    params(CallbackParams),
    responses((status = 303, description = "Redirect back to the web UI"))
)]
pub async fn callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<CallbackParams>,
) -> ApiResult<Response> {
    let flow_id = super::cookie_value(&headers, FLOW_COOKIE).and_then(|v| Uuid::parse_str(&v).ok());
    let clear = flow_cookie(&state, "", 0);
    // A callback for another flow (e.g. an older tab) must not use up the
    // one this browser is in the middle of, nor clear its cookie.
    let flow = match flow_id {
        Some(id) => match state
            .auth
            .oidc
            .flows
            .take_if(id, |f| params.state.as_deref() == Some(f.csrf.as_str()))
        {
            Taken::Value(flow) => Some(flow),
            Taken::Kept => {
                let mut url = return_url(&state, None)?;
                url.query_pairs_mut().append_pair("login_error", "expired");
                return Ok(redirect(&url, vec![]));
            }
            Taken::Missing => None,
        },
        None => None,
    };
    let Some(flow) = flow else {
        let mut url = return_url(&state, None)?;
        url.query_pairs_mut().append_pair("login_error", "expired");
        return Ok(redirect(&url, vec![clear]));
    };
    let mut return_to = flow.return_to.clone();
    match finish(&state, &headers, flow, params).await {
        Ok(session_cookie) => {
            let mut cookies = vec![clear];
            cookies.extend(session_cookie);
            Ok(redirect(&return_to, cookies))
        }
        Err(e) => {
            let code = match &e {
                AppError::Forbidden(_) => "forbidden",
                AppError::Conflict(_) => "conflict",
                AppError::Internal(_) => "internal",
                _ => "failed",
            };
            match &e {
                AppError::Internal(_) => tracing::error!(error = %e.for_log(), "single sign-on failed"),
                _ => tracing::info!(error = %e.for_log(), "single sign-on refused"),
            }
            return_to.query_pairs_mut().append_pair("login_error", code);
            Ok(redirect(&return_to, vec![clear]))
        }
    }
}

fn redirect(url: &Url, cookies: Vec<HeaderValue>) -> Response {
    let mut res = StatusCode::SEE_OTHER.into_response();
    if let Ok(location) = HeaderValue::from_str(url.as_str()) {
        res.headers_mut().insert(header::LOCATION, location);
    }
    for cookie in cookies {
        res.headers_mut().append(header::SET_COOKIE, cookie);
    }
    res
}

/// Identity the provider vouched for.
struct Identity {
    issuer: String,
    subject: String,
    username: Option<String>,
    name: Option<String>,
    groups: Vec<String>,
}

async fn finish(
    state: &AppState,
    headers: &HeaderMap,
    flow: Flow,
    params: CallbackParams,
) -> ApiResult<Option<HeaderValue>> {
    if let Some(error) = params.error {
        return Err(AppError::forbidden(format!(
            "the provider refused: {}",
            error_code(&error)
        )));
    }
    if params.state.as_deref() != Some(flow.csrf.as_str()) {
        return Err(AppError::forbidden("state mismatch"));
    }
    let code = params.code.ok_or_else(|| AppError::invalid("missing code"))?;
    let config = state.config.oidc.as_ref().ok_or_else(not_configured)?;
    let client = state.auth.oidc.client(config, &redirect_uri(state)?).await?;
    let token = client
        .exchange_code(AuthorizationCode::new(code))
        .map_err(|e| anyhow::anyhow!("provider has no token endpoint: {e}"))?
        .set_pkce_verifier(flow.verifier)
        .request_async(&state.auth.oidc.http)
        .await
        .map_err(|e| AppError::forbidden(format!("code exchange failed: {}", exchange_failure(e))))?;
    let id_token = token
        .id_token()
        .ok_or_else(|| AppError::forbidden("the provider sent no ID token"))?;
    let claims = id_token
        .claims(&client.id_token_verifier(), &flow.nonce)
        .map_err(|e| AppError::forbidden(format!("invalid ID token: {}", claims_failure(&e))))?;
    let identity = Identity {
        issuer: claims.issuer().as_str().to_owned(),
        subject: claims.subject().as_str().to_owned(),
        username: claims.preferred_username().map(|u| u.as_str().to_owned()),
        name: claims
            .name()
            .and_then(|n| n.get(None))
            .map(|n| n.as_str().to_owned()),
        // The signature was verified above, so reading the payload is safe.
        groups: groups_claim(&id_token.to_string()),
    };

    let (user_id, cred_id) = match flow.link {
        Some(link) => {
            add_identity(state, &link, &identity).await?;
            return Ok(None);
        }
        None => sign_in_or_up(state, &identity, flow.invitation.as_deref()).await?,
    };
    if let Some(group) = &config.admin_group {
        // Rights that came from the group follow its membership; rights from
        // bootstrap, invitations or FERROFOLIO_ADMIN_USERS stay untouched.
        let sql = if identity.groups.iter().any(|g| g == group) {
            "UPDATE users SET is_admin = 1, admin_via_oidc = CASE WHEN is_admin = 1 THEN admin_via_oidc ELSE 1 END WHERE id = ?"
        } else {
            "UPDATE users SET is_admin = 0, admin_via_oidc = 0 WHERE id = ? AND admin_via_oidc = 1"
        };
        sqlx::query(sql)
            .bind(user_id.to_string())
            .execute(&state.db)
            .await?;
    }
    // Fails if the identity was unlinked since `sign_in_or_up` looked it up.
    let res = start_session_checked(state, user_id, headers, StatusCode::OK, Some((&cred_id, None))).await?;
    Ok(res.headers().get(header::SET_COOKIE).cloned())
}

/// An OAuth error code such as `access_denied`; a provider can put any text
/// in its place.
fn error_code(code: &str) -> &str {
    let is_code = (1..=64).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
    if is_code { code } else { "unknown error code" }
}

type ExchangeError = openidconnect::RequestTokenError<
    openidconnect::HttpClientError<openidconnect::reqwest::Error>,
    openidconnect::StandardErrorResponse<openidconnect::core::CoreErrorResponseType>,
>;

/// The reason without the provider's description, which may name the user,
/// and without its answer, which may hold tokens.
fn exchange_failure(e: ExchangeError) -> String {
    use openidconnect::{HttpClientError, RequestTokenError};
    match e {
        RequestTokenError::ServerResponse(r) => error_code(r.error().as_ref()).to_owned(),
        RequestTokenError::Request(HttpClientError::Reqwest(e)) => {
            format!("{:#}", anyhow::Error::new((*e).without_url()))
        }
        RequestTokenError::Request(_) => "the request failed".into(),
        RequestTokenError::Parse(..) | RequestTokenError::Other(_) => "unexpected answer".into(),
    }
}

/// The failed check without the claim itself.
fn claims_failure(e: &ClaimsVerificationError) -> &'static str {
    match e {
        ClaimsVerificationError::Expired(_) => "expired",
        ClaimsVerificationError::InvalidAudience(_) => "wrong audience",
        ClaimsVerificationError::InvalidIssuer(_) => "wrong issuer",
        ClaimsVerificationError::InvalidNonce(_) => "wrong nonce",
        ClaimsVerificationError::InvalidSubject(_) => "wrong subject",
        ClaimsVerificationError::SignatureVerification(_) => "bad signature",
        ClaimsVerificationError::Unsupported(_) => "unsupported token",
        _ => "refused",
    }
}

/// Reads the `groups` claim from a JWT's payload.
fn groups_claim(jwt: &str) -> Vec<String> {
    #[derive(Deserialize)]
    struct Groups {
        #[serde(default)]
        groups: Vec<String>,
    }
    jwt.split('.')
        .nth(1)
        .and_then(|payload| URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok())
        .and_then(|bytes| serde_json::from_slice::<Groups>(&bytes).ok())
        .map(|g| g.groups)
        .unwrap_or_default()
}

async fn add_identity(state: &AppState, link: &Link, id: &Identity) -> ApiResult<()> {
    let mut tx = begin_immediate(state).await?;
    ensure_still_proven(&mut tx, &link.session, &link.proof).await?;
    sqlx::query(
        "INSERT INTO credentials (id, user_id, kind, oidc_issuer, oidc_subject) VALUES (?, ?, 'oidc', ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(link.user_id.to_string())
    .bind(&id.issuer)
    .bind(&id.subject)
    .execute(&mut *tx)
    .await
    .map_err(|e| match AppError::from(e) {
        AppError::Conflict(_) => AppError::Conflict("this identity is already linked to an account".into()),
        other => other,
    })?;
    tx.commit().await?;
    Ok(())
}

/// Returns the account and the OIDC credential it signed in with.
async fn sign_in_or_up(
    state: &AppState,
    id: &Identity,
    invitation: Option<&str>,
) -> ApiResult<(Uuid, String)> {
    let mut tx = begin_immediate(state).await?;
    let existing: Option<(String, String, String)> = sqlx::query_as(
        "SELECT u.id, u.status, c.id FROM credentials c JOIN users u ON u.id = c.user_id
         WHERE c.kind = 'oidc' AND c.oidc_issuer = ? AND c.oidc_subject = ?",
    )
    .bind(&id.issuer)
    .bind(&id.subject)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some((user_id, status, cred_id)) = existing {
        if status != "active" {
            return Err(AppError::forbidden("this account is disabled"));
        }
        sqlx::query(
            "UPDATE credentials SET last_used_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?",
        )
        .bind(&cred_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        return Ok((parse_uuid(&user_id)?, cred_id));
    }

    let username = free_username(&mut tx, id.username.as_deref().unwrap_or("user")).await?;
    let admission = admission(&mut tx, state, &username, invitation, true).await?;
    let display_name: String = id
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or(&username)
        .chars()
        .take(64)
        .collect();
    let user_id = insert_user(&mut tx, &username, &display_name, admission.admin).await?;
    let cred_id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO credentials (id, user_id, kind, oidc_issuer, oidc_subject, last_used_at)
         VALUES (?, ?, 'oidc', ?, ?, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))",
    )
    .bind(&cred_id)
    .bind(user_id.to_string())
    .bind(&id.issuer)
    .bind(&id.subject)
    .execute(&mut *tx)
    .await?;
    admission.consume(&mut tx, user_id).await?;
    tx.commit().await?;
    tracing::info!(%user_id, admin = admission.admin, "account created with single sign-on");
    Ok((user_id, cred_id))
}

/// Turns a provider username into a valid, unused local username.
async fn free_username(conn: &mut sqlx::SqliteConnection, wanted: &str) -> ApiResult<String> {
    let base = sanitize_username(wanted);
    for n in 1..=100 {
        let candidate = if n == 1 {
            base.clone()
        } else {
            let suffix = format!("-{n}");
            let keep = 32 - suffix.len();
            format!("{}{suffix}", &base[..base.len().min(keep)])
        };
        let taken = sqlx::query("SELECT 1 FROM users WHERE username = ?")
            .bind(&candidate)
            .fetch_optional(&mut *conn)
            .await?;
        if taken.is_none() {
            return Ok(candidate);
        }
    }
    Err(AppError::Conflict("no free username found".into()))
}

fn sanitize_username(wanted: &str) -> String {
    let wanted = wanted.split('@').next().unwrap_or(wanted);
    let mut name: String = wanted
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        .take(32)
        .collect();
    while name.starts_with(|c: char| !c.is_ascii_alphanumeric()) {
        name.remove(0);
    }
    while name.len() < 3 {
        name.push_str(if name.is_empty() { "user" } else { "0" });
    }
    name.truncate(32);
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exchange_failures_name_the_reason_but_not_the_providers_words() {
        use openidconnect::core::CoreErrorResponseType;
        use openidconnect::{RequestTokenError, StandardErrorResponse};
        let refused = |code| {
            RequestTokenError::ServerResponse(StandardErrorResponse::new(
                code,
                Some("Vera Geheim is locked".into()),
                None,
            ))
        };
        for (error, reason) in [
            (refused(CoreErrorResponseType::InvalidClient), "invalid_client"),
            (
                refused(CoreErrorResponseType::Extension("Vera Geheim".into())),
                "unknown error code",
            ),
            (
                RequestTokenError::Other("id_token=ey.secret".into()),
                "unexpected answer",
            ),
        ] {
            assert_eq!(exchange_failure(error), reason);
        }
    }

    #[test]
    fn usernames_from_the_provider_are_made_valid() {
        assert_eq!(sanitize_username("Max.F"), "Max.F");
        assert_eq!(sanitize_username("max@example.org"), "max");
        assert_eq!(sanitize_username("__jürgen"), "jrgen");
        assert_eq!(sanitize_username("ä"), "user");
        assert_eq!(sanitize_username("ab"), "ab0");
        assert_eq!(sanitize_username(&"x".repeat(50)).len(), 32);
        for name in ["Max.F", "max", "jrgen", "user", "ab0"] {
            assert!(crate::auth::validate_username(name).is_ok(), "{name}");
        }
    }

    #[test]
    fn reads_the_groups_claim() {
        let payload = URL_SAFE_NO_PAD.encode(r#"{"sub":"1","groups":["ferrofolio-admins","family"]}"#);
        assert_eq!(
            groups_claim(&format!("h.{payload}.s")),
            vec!["ferrofolio-admins", "family"]
        );
        assert!(groups_claim("not a jwt").is_empty());
    }
}
