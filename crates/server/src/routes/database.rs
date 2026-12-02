// SPDX-License-Identifier: AGPL-3.0-only

//! Ported routes that read the user's database (docs/rust-backend.md, "Routes that
//! read the database").
//!
//! Until the cutover Python stays the authority on whether the data is unlocked: it
//! locks and unlocks it without a request Rust sees (a failed change of the password),
//! and Rust can have no database open while Python has (a logout
//! racing a login, a request that replaces the database). Such a route therefore
//! answers from Rust's connection only when Python reports the request as authorised
//! on unlocked data and Rust can read its database; in every other case it passes
//! the request on to Python, which answers as it always has. Rust so never answers
//! with data Python would not give, nor as locked where Python would answer.

use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::HeaderMap;
use axum::http::header::{AUTHORIZATION, ORIGIN};
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use infra_db::{Database, Write};

use crate::app::AppState;
use crate::auth::backend_authorizes;
use crate::error::ApiError;
use crate::gateway::forward;
use crate::proxy::BackendError;
use crate::routes::{apply_cors, budgeted_body, is_json};
use crate::user_data::UnlockError;

/// What the work on the database answers.
#[derive(Debug)]
pub(crate) enum Reply {
    /// Rust's answer.
    Answer(Response),
    /// The stored data has a form Rust does not read exactly as Python does; the
    /// request goes to Python, which answers from the same data. The reason is
    /// logged and never names stored values.
    PassOn(String),
}

impl From<Response> for Reply {
    fn from(response: Response) -> Self {
        Reply::Answer(response)
    }
}

/// Serves a request with Rust's connection to the database, or passes it on.
///
/// `prepare` reads the request, as the Python route does before it touches the
/// database, and returns the work on the database or the error the route answers
/// with, such as `400` for an invalid parameter. The work runs on the blocking pool once a permit
/// is free, through `Sessions::with_database`.
pub(crate) async fn serve<P, W>(state: &AppState, request: Request, prepare: P) -> Response
where
    P: FnOnce(&AppState, &Parts) -> Result<W, ApiError>,
    W: FnOnce(&Database) -> Reply + Send + 'static,
{
    let has_origin = request.headers().contains_key(ORIGIN);
    let answer = |mut response: Response| {
        apply_cors(response.headers_mut(), has_origin);
        response
    };
    match python_authorizes(state, request.headers()).await {
        Ok(true) => {}
        Ok(false) => return forward(State(state.clone()), request).await,
        Err(error) => return answer(error.into_response()),
    }
    // A request Rust cannot read for goes to Python without waiting for a permit.
    if !state.sessions.may_read(request.headers()) {
        return forward(State(state.clone()), request).await;
    }
    let (parts, body) = request.into_parts();
    let work = match prepare(state, &parts) {
        Ok(work) => work,
        Err(error) => return answer(error.into_response()),
    };
    let wait = Arc::clone(&state.calculations).acquire_owned();
    let permit = match tokio::time::timeout(state.calculation_wait, wait).await {
        Ok(Ok(permit)) => permit,
        // The semaphore is never closed, so acquiring only waits.
        Ok(Err(_)) => {
            return answer(ApiError::Unexpected("Request failed".to_owned()).into_response());
        }
        // Rust may have lost the database meanwhile; Python then answers.
        Err(_) if !state.sessions.may_read(&parts.headers) => {
            return forward(State(state.clone()), Request::from_parts(parts, body)).await;
        }
        Err(_) => return answer(ApiError::Busy.into_response()),
    };
    let sessions = state.sessions.clone();
    let headers = parts.headers.clone();
    let read = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        sessions.with_database_of(&headers, work)
    })
    .await;
    match read {
        Ok(Ok(Reply::Answer(response))) => answer(response),
        Ok(Ok(Reply::PassOn(reason))) => {
            tracing::info!(%reason, "passing a request on whose stored data Python reads");
            forward(State(state.clone()), Request::from_parts(parts, body)).await
        }
        Ok(Err(error)) => {
            match error {
                // Locked for Rust, or a request that replaces the database is with
                // Python: Python answers from its own state.
                UnlockError::Locked | UnlockError::Replacing => {
                    tracing::debug!(%error, "passing a request on that Rust cannot read");
                }
                _ => tracing::warn!(%error, "passing a request on that Rust cannot read"),
            }
            forward(State(state.clone()), Request::from_parts(parts, body)).await
        }
        Err(error) => {
            tracing::error!(%error, "reading the database did not complete");
            answer(ApiError::Unexpected("Request failed".to_owned()).into_response())
        }
    }
}

/// Whether Python would answer the request from unlocked data: `GET /api/v1/status`
/// with the `Authorization` the request reaches Python with, the backend token of
/// a valid session or, without API sessions, the client's own header. With API
/// sessions a request without a valid session goes to Python unasked.
pub(crate) async fn python_authorizes(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<bool, BackendError> {
    if !state.sessions.enabled() {
        return backend_authorizes(&state.backend, headers).await;
    }
    let Some(authorization) = state.sessions.backend_authorization(headers) else {
        return Ok(false);
    };
    let mut backend_headers = HeaderMap::new();
    backend_headers.insert(AUTHORIZATION, authorization);
    backend_authorizes(&state.backend, &backend_headers).await
}

/// What a request served by `serve_body` ends with.
#[derive(Debug)]
pub(crate) enum WriteReply {
    /// Rust's answer, after a transaction Python commits as well: its changes
    /// stay, with the time of the change (`Database::write`).
    Commit(Response),
    /// Rust's answer after a transaction Python commits without recording the
    /// time of the change (`tx(skip_last_update=True)`).
    CommitUnversioned(Response),
    /// Rust's answer without a change, where Python opens no transaction, such as
    /// an error it answers before it writes.
    Answer(Response),
    /// Python does the work: nothing Rust wrote stays, and the request goes to
    /// Python. The reason is logged and never names stored values.
    PassOn(String),
}

/// What reading the request gives a route that reads its body.
pub(crate) enum Prepared<W> {
    /// The work on the database.
    Work(W),
    /// The route's answer from the request alone, as Python's answers before it
    /// touches the database.
    Answer(Box<Response>),
    /// A request Python answers in a way Rust does not reproduce, such as an error
    /// message of a Python library.
    PassOn(String),
}

impl<W> Prepared<W> {
    pub(crate) fn answer(response: Response) -> Self {
        Prepared::Answer(Box::new(response))
    }
}

/// Whether the work only reads or writes too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    Read,
    Write,
}

/// The JSON body of a request as Quart's `get_json()` gives it: `None` without a
/// JSON content type or body; `Err` for a body Python reads differently from
/// serde_json, or not at all, which Rust leaves to Python (Quart answers malformed
/// JSON with an HTML page).
pub(crate) fn json_value(
    headers: &HeaderMap,
    body: &[u8],
) -> Result<Option<serde_json::Value>, String> {
    if !is_json(headers) {
        return Ok(None);
    }
    serde_json::from_slice(body)
        .map(Some)
        .map_err(|_| "a body serde_json does not read".to_owned())
}

/// Serves a request that carries a body with Rust's connection to the database,
/// or passes it on: like `serve`, but the body is read first, and the work may
/// write within one transaction (`Access::Write`).
///
/// `prepare` reads the request and its body; the work gets the database and the
/// time of the request, `datetime.now(tzlocal()).isoformat()`, which stamps the
/// rows it writes. Python stays the authority on the unlock state exactly as for
/// reads. A write that cannot get SQLite's write lock in time, because Python
/// holds it, changes nothing and goes to Python, which runs it after its own.
pub(crate) async fn serve_body<P, W>(
    state: &AppState,
    request: Request,
    access: Access,
    prepare: P,
) -> Response
where
    P: FnOnce(&AppState, &Parts, &[u8]) -> Prepared<W>,
    W: FnOnce(&Database, &str) -> WriteReply + Send + 'static,
{
    let has_origin = request.headers().contains_key(ORIGIN);
    let answer = |mut response: Response| {
        apply_cors(response.headers_mut(), has_origin);
        response
    };
    match python_authorizes(state, request.headers()).await {
        Ok(true) => {}
        Ok(false) => return forward(State(state.clone()), request).await,
        Err(error) => return answer(error.into_response()),
    }
    if !state.sessions.may_read(request.headers()) {
        return forward(State(state.clone()), request).await;
    }
    let (parts, body) = request.into_parts();
    // Quart reads the body only for JSON; Rust reads it to pass it on as well.
    let (bytes, budget) = match budgeted_body(state, &parts.headers, body).await {
        Ok(read) => read,
        Err(error) => return answer(error.into_response()),
    };
    let pass_on = |parts: Parts, bytes: Bytes| async move {
        forward(
            State(state.clone()),
            Request::from_parts(parts, Body::from(bytes)),
        )
        .await
    };
    let work = match prepare(state, &parts, &bytes) {
        Prepared::Work(work) => work,
        Prepared::Answer(response) => return answer(*response),
        Prepared::PassOn(reason) => {
            tracing::info!(%reason, "passing a request on that Python answers");
            drop(budget);
            return pass_on(parts, bytes).await;
        }
    };
    let wait = Arc::clone(&state.calculations).acquire_owned();
    let permit = match tokio::time::timeout(state.calculation_wait, wait).await {
        Ok(Ok(permit)) => permit,
        Ok(Err(_)) => {
            return answer(ApiError::Unexpected("Request failed".to_owned()).into_response());
        }
        Err(_) if !state.sessions.may_read(&parts.headers) => {
            drop(budget);
            return pass_on(parts, bytes).await;
        }
        Err(_) => return answer(ApiError::Busy.into_response()),
    };
    let sessions = state.sessions.clone();
    let clock = Arc::clone(&state.clock);
    let headers = parts.headers.clone();
    let done = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let Some(now) = clock.now().map(|now| now.isoformat()) else {
            return Ok(Ok(Err("a clock beyond the calendar".to_owned())));
        };
        sessions.with_database_of(&headers, |database| match access {
            Access::Read => Ok::<_, infra_db::WriteError>(match work(database, &now) {
                WriteReply::Commit(response)
                | WriteReply::CommitUnversioned(response)
                | WriteReply::Answer(response) => Ok(response),
                WriteReply::PassOn(reason) => Err(reason),
            }),
            Access::Write => database.write(&now, |database| match work(database, &now) {
                WriteReply::Commit(response) => Ok(Write::Commit(response)),
                WriteReply::CommitUnversioned(response) => Ok(Write::CommitUnversioned(response)),
                WriteReply::Answer(response) => Ok(Write::Discard(response)),
                WriteReply::PassOn(reason) => Err(reason),
            }),
        })
    })
    .await;
    drop(budget);
    match done {
        Ok(Ok(Ok(Ok(response)))) => answer(response),
        Ok(Ok(Ok(Err(reason)))) => {
            tracing::info!(%reason, "passing a request on that Python answers");
            pass_on(parts, bytes).await
        }
        Ok(Ok(Err(error))) => {
            // Python held the write lock, or the transaction failed: nothing
            // changed, and Python runs the request.
            tracing::info!(%error, "passing a write on that Rust could not run");
            pass_on(parts, bytes).await
        }
        Ok(Err(error)) => {
            match error {
                UnlockError::Locked | UnlockError::Replacing => {
                    tracing::debug!(%error, "passing a request on that Rust cannot read");
                }
                _ => tracing::warn!(%error, "passing a request on that Rust cannot read"),
            }
            pass_on(parts, bytes).await
        }
        Err(error) => {
            tracing::error!(%error, "a write did not complete");
            answer(ApiError::Unexpected("Request failed".to_owned()).into_response())
        }
    }
}
