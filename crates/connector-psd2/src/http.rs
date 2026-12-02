// SPDX-License-Identifier: AGPL-3.0-only

//! The requests both connectors make, and how their failures read in Python.

use std::time::Duration;

use bytes::Bytes;
use http::header::{AUTHORIZATION, CONTENT_TYPE};
use http::{HeaderValue, Method};
use infra_http::{Client, Request};
use infra_market::pyjson::PyJson;

/// How a request failed.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CallError {
    /// An answer outside `2xx` (Enable Banking) or of `400` and above
    /// (GoCardless), with what Python names in its exception.
    Status {
        status: u16,
        url: String,
        body: Option<PyJson>,
    },
    /// No answer: what httpx raises as a `RequestError` and requests as a
    /// `RequestException`.
    Transport(String),
    /// An answer that is not JSON, which Python fails on with a `ValueError`.
    Json,
}

impl CallError {
    /// `str(e)` of the exception Python raises, for an error it answers with
    /// `500`: httpx's message of a status, or the dict `nordigen` raises.
    pub(crate) fn message(&self, nordigen: bool) -> String {
        match self {
            CallError::Status { status, body, .. } if nordigen => format!(
                "{{'response': {}, 'status': {status}}}",
                body.as_ref().map_or_else(|| "None".to_owned(), PyJson::py_repr)
            ),
            CallError::Status { status, url, .. } => {
                let kind = match status / 100 {
                    1 => "Informational response",
                    3 => "Redirect response",
                    4 => "Client error",
                    _ => "Server error",
                };
                let reason = http::StatusCode::from_u16(*status)
                    .ok()
                    .and_then(|code| code.canonical_reason())
                    .unwrap_or("");
                format!(
                    "{kind} '{status} {reason}' for url '{url}'\nFor more information check: https://developer.mozilla.org/en-US/docs/Web/HTTP/Status/{status}"
                )
            }
            CallError::Transport(reason) => reason.clone(),
            CallError::Json => "Expecting value: line 1 column 1 (char 0)".to_owned(),
        }
    }
}

/// A request of a connector.
pub(crate) struct Call<'a> {
    pub method: Method,
    pub url: String,
    pub query: Vec<(String, String)>,
    pub bearer: Option<&'a str>,
    pub body: Option<String>,
    pub timeout: Duration,
    /// httpx follows no redirect; requests follows them.
    pub follow_redirects: bool,
}

/// The answer of a call: its status, its body as Python's `json` reads it
/// (`None` where it is not JSON) and the URL Python names in its messages.
pub(crate) async fn send(
    client: &Client,
    call: Call<'_>,
) -> Result<(u16, Option<PyJson>, String), CallError> {
    let mut request = Request::get(call.url.clone()).timeout(call.timeout);
    request.method = call.method;
    request.query = call.query;
    request = request.header(
        http::header::ACCEPT,
        HeaderValue::from_static("application/json"),
    );
    if let Some(token) = call.bearer {
        let value = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| CallError::Transport("an invalid token".to_owned()))?;
        request = request.header(AUTHORIZATION, value);
    }
    match call.body {
        Some(body) => {
            request.body = Some((
                Bytes::from(body),
                HeaderValue::from_static("application/json"),
            ));
        }
        // requests sends the session's Content-Type on every request.
        None if call.follow_redirects => {
            request = request.header(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        }
        None => {}
    }
    if !call.follow_redirects {
        request = request.max_redirects(0);
    }
    let shown = request.full_url();
    let response = client
        .send(&request)
        .await
        .map_err(|error| CallError::Transport(error.to_string()))?;
    let body = PyJson::parse(&response.body).ok();
    Ok((response.status, body, shown))
}

/// The answer's status as a failure, with the URL Python names.
pub(crate) fn status_error(status: u16, url: String, body: Option<PyJson>) -> CallError {
    CallError::Status { status, url, body }
}

