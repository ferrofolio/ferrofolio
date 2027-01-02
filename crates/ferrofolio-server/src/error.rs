//! API errors. Every failure becomes a JSON [`ApiError`] with a stable
//! `code` that clients can match on.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::Json;
use axum::extract::Request;
use axum::extract::rejection::JsonRejection;
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use ferrofolio_types::ApiError;

pub type ApiResult<T> = Result<T, AppError>;

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    /// No valid session.
    #[error("sign in required")]
    Unauthorized,
    /// Wrong username or password, deliberately vague.
    #[error("wrong username or password")]
    BadCredentials,
    #[error("too many failed attempts; try again in 15 minutes")]
    TooManyAttempts,
    #[error("{0}")]
    Forbidden(String),
    /// Also used for things the caller may not see, so their existence
    /// does not leak.
    #[error("{0} not found")]
    NotFound(&'static str),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    Invalid(String),
    #[error("password is too easy to guess; use a generated one or several random words")]
    WeakPassword,
    /// A service the server depends on (e.g. a bank) refused the request.
    #[error("{0}")]
    Refused(Quoted),
    /// A service the server depends on failed.
    #[error("{0}")]
    Upstream(Quoted),
    #[error("a backup is being restored; try again in a moment")]
    Maintenance,
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

/// Quotes another service, whose words may name accounts and people: the
/// caller gets the message, the log only what `log` says.
#[derive(Debug)]
pub struct Quoted {
    pub message: String,
    pub log: String,
}

impl std::fmt::Display for Quoted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl AppError {
    pub fn for_log(&self) -> String {
        match self {
            Self::Refused(q) | Self::Upstream(q) => q.log.clone(),
            Self::Internal(e) => format!("{e:#}"),
            other => other.to_string(),
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::Forbidden(message.into())
    }

    fn status_and_code(&self) -> (StatusCode, &'static str) {
        match self {
            Self::Unauthorized => (StatusCode::UNAUTHORIZED, "unauthorized"),
            Self::BadCredentials => (StatusCode::UNAUTHORIZED, "bad_credentials"),
            Self::TooManyAttempts => (StatusCode::TOO_MANY_REQUESTS, "too_many_attempts"),
            Self::Forbidden(_) => (StatusCode::FORBIDDEN, "forbidden"),
            Self::NotFound(_) => (StatusCode::NOT_FOUND, "not_found"),
            Self::Conflict(_) => (StatusCode::CONFLICT, "conflict"),
            Self::Invalid(_) | Self::Refused(_) => (StatusCode::UNPROCESSABLE_ENTITY, "invalid"),
            Self::WeakPassword => (StatusCode::UNPROCESSABLE_ENTITY, "weak_password"),
            Self::Upstream(_) => (StatusCode::BAD_GATEWAY, "upstream"),
            Self::Maintenance => (StatusCode::SERVICE_UNAVAILABLE, "maintenance"),
            Self::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, "internal"),
        }
    }
}

impl From<sqlx::Error> for AppError {
    fn from(e: sqlx::Error) -> Self {
        if let sqlx::Error::Database(db) = &e
            && db.is_unique_violation()
        {
            return Self::Conflict("already exists".into());
        }
        Self::Internal(e.into())
    }
}

impl From<JsonRejection> for AppError {
    fn from(e: JsonRejection) -> Self {
        if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
            return Self::Invalid("the request is too large".into());
        }
        Self::Invalid(e.body_text())
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, code) = self.status_and_code();
        let Self::Internal(e) = &self else {
            return (status, Json(ApiError::new(code, self.to_string()))).into_response();
        };
        let id = error_id();
        // One line, so searching the log for the id finds the whole cause.
        let cause = format!("{e:#}").split_whitespace().collect::<Vec<_>>().join(" ");
        tracing::error!(error_id = %id, error = %cause, "request failed");
        let public = ApiError {
            error_id: Some(id),
            ..ApiError::new(code, "internal server error")
        };
        let for_admins = ApiError {
            cause: Some(cause),
            ..public.clone()
        };
        let mut res = (status, Json(public)).into_response();
        res.extensions_mut().insert(ForAdmins(for_admins));
        res
    }
}

/// Short enough to read out or search the log for.
fn error_id() -> String {
    // The end of a v7 UUID is random, the start is the time.
    uuid::Uuid::now_v7().simple().to_string().split_off(24)
}

/// The error body with its cause, attached to internal errors.
#[derive(Clone)]
struct ForAdmins(ApiError);

/// Slot in each request where the session extractor notes that the caller
/// may see causes; see [`reveal_cause`].
#[derive(Clone, Default)]
pub struct CauseVisible(Arc<AtomicBool>);

impl CauseVisible {
    pub fn allow(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Tells admins the cause of an internal error. The slot is only filled by a
/// request that was authenticated, so nobody else ever gets it.
pub async fn reveal_cause(mut req: Request, next: Next) -> Response {
    let visible = CauseVisible::default();
    req.extensions_mut().insert(visible.clone());
    let mut res = next.run(req).await;
    match res.extensions_mut().remove::<ForAdmins>() {
        Some(ForAdmins(error)) if visible.0.load(Ordering::Relaxed) => {
            (res.status(), Json(error)).into_response()
        }
        _ => res,
    }
}

/// `Json` extractor whose rejections are [`AppError`]s, so malformed bodies
/// get the same JSON error shape as everything else.
#[derive(Debug, Clone, Copy, Default, axum::extract::FromRequest)]
#[from_request(via(axum::Json), rejection(AppError))]
pub struct JsonBody<T>(pub T);
