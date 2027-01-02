//! HTTP routes. Everything clients use lives under `/api/v1`.

use std::sync::Arc;

use axum::extract::State;
use axum::http::header::CACHE_CONTROL;
use axum::http::{HeaderValue, StatusCode};
use axum::routing::get;
use axum::{Json, Router};
use ferrofolio_types::version::BuildInfo;
use ferrofolio_types::{ApiError, AuthMethods, DemoInfo, Health, HealthStatus, OidcInfo, SystemInfo};
use utoipa::openapi::security::{
    ApiKey, ApiKeyValue, HttpAuthScheme, HttpBuilder, SecurityRequirement, SecurityScheme,
};
use utoipa::{Modify, OpenApi};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::app::AppState;
use crate::error::reveal_cause;
use crate::{
    accounts, auth, backup, bookings, enable_banking, export, history, import, investments, market,
    performance, portfolios, savings_goals, transactions,
};

#[derive(OpenApi)]
#[openapi(
    info(
        title = "ferrofolio API",
        description = "API of the ferrofolio portfolio tracker."
    ),
    components(schemas(ApiError, DemoInfo)),
    modifiers(&SessionAuth)
)]
pub struct ApiDoc;

/// Documents the two ways to send the session token.
struct SessionAuth;

impl Modify for SessionAuth {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        let components = openapi.components.get_or_insert_with(Default::default);
        components.add_security_scheme(
            "session",
            SecurityScheme::Http(
                HttpBuilder::new()
                    .scheme(HttpAuthScheme::Bearer)
                    .description(Some("Session token from sign-up or login."))
                    .build(),
            ),
        );
        components.add_security_scheme(
            "session_cookie",
            SecurityScheme::ApiKey(ApiKey::Cookie(ApiKeyValue::with_description(
                auth::COOKIE_NAME,
                "Set by sign-up and login. Requests that change data must also send the X-Ferrofolio-Csrf header.",
            ))),
        );
    }
}

/// All routes with their OpenAPI description.
pub fn api() -> (Router<AppState>, utoipa::openapi::OpenApi) {
    OpenApiRouter::with_openapi(ApiDoc::openapi())
        .routes(routes!(health))
        .routes(routes!(system))
        .merge(auth::routes())
        .merge(portfolios::routes())
        .merge(accounts::routes())
        .merge(backup::routes())
        .merge(bookings::routes())
        .merge(enable_banking::routes())
        .merge(investments::routes())
        .merge(market::routes())
        .merge(history::routes())
        .merge(import::routes())
        .merge(export::routes())
        .merge(performance::routes())
        .merge(savings_goals::routes())
        .merge(transactions::routes())
        .split_for_parts()
        .map_doc(add_cookie_auth)
}

trait MapDoc {
    fn map_doc(self, f: fn(&mut utoipa::openapi::OpenApi)) -> Self;
}

impl MapDoc for (Router<AppState>, utoipa::openapi::OpenApi) {
    fn map_doc(mut self, f: fn(&mut utoipa::openapi::OpenApi)) -> Self {
        f(&mut self.1);
        self
    }
}

/// Every operation that takes the bearer session also takes the cookie.
fn add_cookie_auth(doc: &mut utoipa::openapi::OpenApi) {
    for item in doc.paths.paths.values_mut() {
        for op in [
            &mut item.get,
            &mut item.post,
            &mut item.put,
            &mut item.patch,
            &mut item.delete,
        ]
        .into_iter()
        .flatten()
        {
            if let Some(security) = op.security.as_mut()
                && !security.is_empty()
            {
                security.push(SecurityRequirement::new::<_, _, &str>("session_cookie", []));
            }
        }
    }
}

/// Rejections from axum's own extractors (bad path or query) come as plain
/// text; clients get the same JSON error shape as everywhere else.
async fn json_errors(res: axum::response::Response) -> axum::response::Response {
    use axum::response::IntoResponse;
    let status = res.status();
    let is_text = res
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/plain"));
    if !status.is_client_error() || !is_text {
        return res;
    }
    let bytes = axum::body::to_bytes(res.into_body(), 4096)
        .await
        .unwrap_or_default();
    let message = String::from_utf8_lossy(&bytes).trim().to_owned();
    let code = match status {
        StatusCode::NOT_FOUND => "not_found",
        StatusCode::METHOD_NOT_ALLOWED => "method_not_allowed",
        StatusCode::PAYLOAD_TOO_LARGE => "too_large",
        _ => "invalid",
    };
    (status, Json(ApiError::new(code, message))).into_response()
}

/// Answers hold finances and logins, which do not belong in any cache.
async fn no_store(mut res: axum::response::Response) -> axum::response::Response {
    res.headers_mut()
        .entry(CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
    res
}

pub fn routes(state: AppState) -> Router {
    let (router, doc) = api();
    let doc = Arc::new(doc);
    router
        .route("/api/v1/openapi.json", get(move || openapi(doc.clone())))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::maintenance::admit,
        ))
        .layer(axum::middleware::from_fn(reveal_cause))
        .layer(axum::middleware::from_fn(auth::renew_cookie))
        .layer(axum::middleware::map_response(json_errors))
        .layer(axum::middleware::map_response(no_store))
        .with_state(state)
}

/// Liveness and database check.
#[utoipa::path(
    get,
    path = "/healthz",
    tag = "system",
    responses(
        (status = 200, description = "Server and database are fine", body = Health),
        (status = 503, description = "Database is not reachable", body = Health)
    )
)]
pub async fn health(State(state): State<AppState>) -> (StatusCode, Json<Health>) {
    match sqlx::query("SELECT 1").execute(&state.db).await {
        Ok(_) => (
            StatusCode::OK,
            Json(Health {
                status: HealthStatus::Ok,
            }),
        ),
        Err(e) => {
            tracing::warn!(error = %e, "health check: database unavailable");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(Health {
                    status: HealthStatus::Degraded,
                }),
            )
        }
    }
}

/// What this server offers: login methods, signup mode, admin dashboard,
/// encryption. Public, so clients can render the login screen.
#[utoipa::path(
    get,
    path = "/api/v1/system",
    tag = "system",
    responses((status = 200, description = "Server capabilities", body = SystemInfo))
)]
pub async fn system(State(state): State<AppState>) -> crate::error::ApiResult<Json<SystemInfo>> {
    let c = &state.config;
    let setup = sqlx::query_scalar::<_, bool>("SELECT NOT EXISTS (SELECT 1 FROM users)")
        .fetch_one(&state.db)
        .await?;
    Ok(Json(SystemInfo {
        name: "ferrofolio".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        auth: AuthMethods {
            password: c.auth_password,
            passkeys: state.auth.passkeys.enabled(),
            oidc: c.oidc.as_ref().map(|o| OidcInfo {
                display_name: o.display_name.clone(),
            }),
        },
        signup: c.signup,
        setup,
        admin_dashboard: c.admin_dashboard,
        encryption: c.encryption,
        bank_sync: state.banking.is_some(),
        demo: c.demo.then(|| DemoInfo {
            username: crate::demo::USERNAME.into(),
            password: crate::demo::PASSWORD.into(),
            reset_minutes: c.demo_reset.map(|d| d.as_secs() / 60),
            read_only: false,
        }),
        build: BuildInfo::current(),
        update_check: c.update_check,
        latest_release: state.updates.latest(),
    }))
}

async fn openapi(doc: Arc<utoipa::openapi::OpenApi>) -> Json<utoipa::openapi::OpenApi> {
    Json((*doc).clone())
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    use crate::{Config, app, db};

    async fn test_app(vars: &[(&str, &str)]) -> axum::Router {
        let mut map: std::collections::HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| (format!("FERROFOLIO_{k}"), (*v).to_owned()))
            .collect();
        map.insert("FERROFOLIO_DATABASE_URL".into(), "sqlite::memory:".into());
        let config = Config::from_lookup(|k| map.get(k).cloned()).unwrap();
        let pool = db::connect(&config).await.unwrap();
        app::router(config, pool).unwrap()
    }

    async fn get_json(app: axum::Router, uri: &str) -> (u16, serde_json::Value) {
        let res = app
            .oneshot(Request::get(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = res.status().as_u16();
        let body = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&body).unwrap())
    }

    #[tokio::test]
    async fn healthz_reports_ok() {
        let (status, body) = get_json(test_app(&[]).await, "/healthz").await;
        assert_eq!(status, 200);
        assert_eq!(body["status"], "ok");
    }

    #[tokio::test]
    async fn answers_never_stay_in_a_cache() {
        for uri in ["/api/v1/system", "/api/v1/auth/me", "/api/v1/nowhere", "/healthz"] {
            let res = test_app(&[])
                .await
                .oneshot(Request::get(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(res.headers()["cache-control"], "no-store", "{uri}");
        }
    }

    #[tokio::test]
    async fn system_reflects_compose_settings() {
        let app = test_app(&[
            ("PUBLIC_URL", "https://finanzen.example.org"),
            ("OIDC_ISSUER", "https://id.example.org"),
            ("OIDC_CLIENT_ID", "ferrofolio"),
            ("OIDC_DISPLAY_NAME", "Pocket-ID"),
            ("AUTH_PASSWORD", "false"),
            ("ADMIN_DASHBOARD", "true"),
        ])
        .await;
        let (status, body) = get_json(app, "/api/v1/system").await;
        assert_eq!(status, 200);
        assert_eq!(body["auth"]["password"], false);
        assert_eq!(body["auth"]["passkeys"], true);
        assert_eq!(body["auth"]["oidc"]["display_name"], "Pocket-ID");
        assert_eq!(body["admin_dashboard"], true);
        assert_eq!(body["encryption"], "off");
    }

    #[tokio::test]
    async fn serves_openapi_document() {
        let (status, body) = get_json(test_app(&[]).await, "/api/v1/openapi.json").await;
        assert_eq!(status, 200);
        assert!(body["paths"]["/api/v1/system"].is_object());
        assert!(body["components"]["schemas"]["SystemInfo"].is_object());
    }
}
