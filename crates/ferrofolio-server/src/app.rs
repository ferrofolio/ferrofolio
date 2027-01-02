use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, bail};
use axum::Router;
use axum::http::{HeaderValue, Method, header};
use sqlx::SqlitePool;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower_http::cors::CorsLayer;
use tower_http::trace::TraceLayer;

use crate::auth::AuthState;
use crate::market::Market;
use crate::{Config, api};

/// Shared state handed to every handler.
#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub db: SqlitePool,
    pub auth: Arc<AuthState>,
    pub market: Arc<Market>,
    pub updates: Arc<crate::update::Updates>,
    pub backups: Arc<crate::backup::Status>,
    pub gate: Arc<crate::maintenance::Gate>,
    /// Enable Banking; needs the public URL, since banks redirect back to
    /// it. Off on a public demo, where visitors share one login.
    pub banking: Option<Arc<crate::enable_banking::client::Banking>>,
    pub banking_changes: Arc<crate::enable_banking::changes::Changes>,
}

pub fn state(config: Config, db: SqlitePool) -> anyhow::Result<AppState> {
    Ok(AppState {
        auth: Arc::new(AuthState::new(&config)?),
        market: Arc::new(Market::new(&config.quotes)?),
        updates: Arc::default(),
        backups: Arc::default(),
        gate: Arc::default(),
        banking: match (&config.public_url, config.demo) {
            (Some(_), false) => Some(Arc::new(crate::enable_banking::client::Banking::new(
                &config.enable_banking,
            )?)),
            _ => None,
        },
        banking_changes: Arc::default(),
        config: Arc::new(config),
        db,
    })
}

pub fn router(config: Config, db: SqlitePool) -> anyhow::Result<Router> {
    Ok(router_with(state(config, db)?))
}

pub fn router_with(state: AppState) -> Router {
    let cors = cors_layer(&state.config.cors_origins);
    api::routes(state)
        .layer(TraceLayer::new_for_http().make_span_with(crate::logging::request_span))
        .layer(cors)
}

fn cors_layer(origins: &[String]) -> CorsLayer {
    let origins: Vec<HeaderValue> = origins
        .iter()
        .filter_map(|o| HeaderValue::from_str(o).ok())
        .collect();
    CorsLayer::new()
        .allow_origin(origins)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
        ])
        .allow_headers([
            header::AUTHORIZATION,
            header::CONTENT_TYPE,
            header::HeaderName::from_static(crate::auth::CSRF_HEADER),
        ])
        .allow_credentials(true)
}

/// Minimal HTTP/1.1 probe so the container needs no curl.
pub async fn healthcheck(listen: SocketAddr) -> anyhow::Result<()> {
    let target = if listen.ip().is_unspecified() {
        SocketAddr::new(
            if listen.is_ipv4() {
                [127, 0, 0, 1].into()
            } else {
                std::net::Ipv6Addr::LOCALHOST.into()
            },
            listen.port(),
        )
    } else {
        listen
    };
    let probe = async {
        let mut stream = tokio::net::TcpStream::connect(target).await.context("connect")?;
        stream
            .write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await?;
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await?;
        anyhow::Ok(response)
    };
    let response = tokio::time::timeout(Duration::from_secs(3), probe)
        .await
        .context("timed out")??;
    if response.starts_with(b"HTTP/1.1 200") {
        Ok(())
    } else {
        bail!(
            "unhealthy: {}",
            String::from_utf8_lossy(&response)
                .lines()
                .next()
                .unwrap_or_default()
        )
    }
}
