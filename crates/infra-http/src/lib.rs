// SPDX-License-Identifier: AGPL-3.0-only

//! Outbound HTTP for the backend, the port of
//! `ferrofolio/infrastructure/client/http`: one shared client on hyper-util's
//! pooled client with rustls, for every crate that fetches from the network.
//!
//! - **TLS** with rustls and the `ring` provider; the trusted roots are Mozilla's,
//!   compiled in by `webpki-roots`, so the server image needs no CA store
//!   (docs/rust-backend.md, "Dependencies").
//! - **Limits.** Every request has a deadline that covers connecting, the headers
//!   and the body (`Request::timeout`, else the client's, 15 seconds as Python's
//!   `DEFAULT_TIMEOUT`), and a bound on the body it reads (`Request::max_body`).
//! - **Redirects** of a `GET` are followed up to a cap, never from `https` to
//!   `http`. Python's httpx client follows none and fails on a `3xx`; the cap of
//!   0 gives that behaviour back.
//! - **No compression** is asked for: no `Accept-Encoding`, so the servers answer
//!   with plain bodies and no decoder is needed. The rate providers' bodies are
//!   small; the largest, a coin list, is a few MiB.
//! - **No cookies** are kept, as Python's `NoCookieTransport` drops them.
//! - **Retries** with exponential backoff and jitter as Python's
//!   `http_get_with_backoff` does ([`backoff`]).
//! - **Tests** run without a network against a local server
//!   ([`fake`], feature `fake-upstream`), which the clients reach through their
//!   configurable base URLs.

pub mod backoff;
mod connector;
#[cfg(feature = "fake-upstream")]
pub mod fake;
pub mod url;
pub mod websocket;

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::header::{ACCEPT, CONTENT_LENGTH, CONTENT_TYPE, LOCATION, USER_AGENT};
use http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri};
use http_body_util::{BodyExt, Full, Limited};
use hyper_util::client::legacy::Client as LegacyClient;
use hyper_util::rt::TokioExecutor;
use serde::de::DeserializeOwned;

use crate::connector::Connector;

/// The default deadline of a request, Python's `DEFAULT_TIMEOUT`.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);
/// The default bound on a response body.
pub const DEFAULT_MAX_BODY: usize = 16 * 1024 * 1024;
/// The default number of redirects followed.
pub const DEFAULT_MAX_REDIRECTS: usize = 5;
/// The User-Agent the backend sends unless configured otherwise.
pub const DEFAULT_USER_AGENT: &str = concat!(
    "Ferrofolio/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/ferrofolio/ferrofolio)"
);

/// Why a request failed. The messages name the URL without its query, which may
/// carry parameters a provider treats as secret.
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("invalid URL")]
    InvalidUrl(String),
    #[error("request to {url} failed: {reason}")]
    Request { url: String, reason: String },
    #[error("request to {url} timed out")]
    Timeout { url: String },
    #[error("response of {url} exceeds {limit} bytes")]
    TooLarge { url: String, limit: usize },
    #[error("too many redirects from {url}")]
    TooManyRedirects { url: String },
    #[error("redirect from https to http refused for {url}")]
    InsecureRedirect { url: String },
    #[error("{status} from {url}")]
    Status { url: String, status: u16 },
    #[error("invalid JSON from {url}: {reason}")]
    Json { url: String, reason: String },
}

impl Error {
    /// Whether the request did not get an answer: what httpx raises as a
    /// `RequestError` or `TimeoutError`, on which `http_get_with_backoff` retries
    /// and the metal price clients fall back to the next provider.
    pub fn is_transport(&self) -> bool {
        matches!(
            self,
            Error::Request { .. }
                | Error::Timeout { .. }
                | Error::TooLarge { .. }
                | Error::TooManyRedirects { .. }
                | Error::InsecureRedirect { .. }
        )
    }
}

/// The URL without its query, for messages.
pub(crate) fn display_url(uri: &Uri) -> String {
    format!(
        "{}://{}{}",
        uri.scheme_str().unwrap_or_default(),
        uri.authority().map(|a| a.as_str()).unwrap_or_default(),
        uri.path()
    )
}

/// The settings of a client.
#[derive(Debug, Clone)]
pub struct ClientConfig {
    pub user_agent: String,
    pub timeout: Duration,
    pub max_body: usize,
    pub max_redirects: usize,
}

impl Default for ClientConfig {
    fn default() -> Self {
        ClientConfig {
            user_agent: DEFAULT_USER_AGENT.to_owned(),
            timeout: DEFAULT_TIMEOUT,
            max_body: DEFAULT_MAX_BODY,
            max_redirects: DEFAULT_MAX_REDIRECTS,
        }
    }
}

/// An outbound request.
#[derive(Debug, Clone)]
pub struct Request {
    pub method: Method,
    pub url: String,
    pub query: Vec<(String, String)>,
    pub headers: Vec<(HeaderName, HeaderValue)>,
    pub body: Option<(Bytes, HeaderValue)>,
    /// The deadline of the whole request, redirects included; the client's when
    /// `None`.
    pub timeout: Option<Duration>,
    /// The bound on the body; the client's when `None`.
    pub max_body: Option<usize>,
    /// The redirects followed; the client's when `None`.
    pub max_redirects: Option<usize>,
}

impl Request {
    /// A `GET` of `url`.
    pub fn get(url: impl Into<String>) -> Self {
        Request {
            method: Method::GET,
            url: url.into(),
            query: Vec::new(),
            headers: Vec::new(),
            body: None,
            timeout: None,
            max_body: None,
            max_redirects: None,
        }
    }

    /// Adds a query parameter, as httpx's `params` adds it.
    #[must_use]
    pub fn query(mut self, name: &str, value: &str) -> Self {
        self.query.push((name.to_owned(), value.to_owned()));
        self
    }

    #[must_use]
    pub fn header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.headers.push((name, value));
        self
    }

    #[must_use]
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    #[must_use]
    pub fn max_body(mut self, limit: usize) -> Self {
        self.max_body = Some(limit);
        self
    }

    #[must_use]
    pub fn max_redirects(mut self, limit: usize) -> Self {
        self.max_redirects = Some(limit);
        self
    }

    /// The URL with the query appended.
    pub fn full_url(&self) -> String {
        url::with_query(&self.url, &self.query)
    }
}

/// A response with its whole body.
#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Bytes,
    /// The URL that answered, after redirects, without its query.
    pub url: String,
}

impl Response {
    /// `httpx.Response.is_success`: a `2xx` status.
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// The body as text, invalid UTF-8 replaced.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// The body as JSON, with numbers kept as their text.
    pub fn json_value(&self) -> Result<serde_json::Value, Error> {
        self.json()
    }

    /// The body as JSON of a type.
    pub fn json<T: DeserializeOwned>(&self) -> Result<T, Error> {
        serde_json::from_slice(&self.body).map_err(|error| Error::Json {
            url: self.url.clone(),
            reason: error.to_string(),
        })
    }

    /// `raise_for_status`: the response for a `2xx` status, else an error.
    pub fn error_for_status(self) -> Result<Response, Error> {
        if self.is_success() {
            Ok(self)
        } else {
            Err(Error::Status {
                url: self.url,
                status: self.status,
            })
        }
    }
}

/// The shared client: cheap to clone, one connection pool.
#[derive(Debug, Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    client: LegacyClient<Connector, Full<Bytes>>,
    user_agent: HeaderValue,
    config: ClientConfig,
}

impl Client {
    /// A client with these settings. Setting up TLS cannot fail with the compiled-in
    /// roots and the `ring` provider; should it, every `https` request fails with
    /// the reason, and `http` still works.
    pub fn new(config: ClientConfig) -> Self {
        let tls = connector::tls_config().map_err(|error| {
            tracing::error!(%error, "TLS cannot be set up; https requests will fail");
            error.to_string()
        });
        let user_agent = HeaderValue::from_str(&config.user_agent)
            .unwrap_or(HeaderValue::from_static(DEFAULT_USER_AGENT));
        let client = LegacyClient::builder(TokioExecutor::new())
            .pool_idle_timeout(Duration::from_secs(30))
            .build(Connector::new(tls.ok(), config.timeout));
        Client {
            inner: Arc::new(Inner {
                client,
                user_agent,
                config,
            }),
        }
    }

    /// Sends the request and reads the whole body, following redirects, within
    /// the request's deadline.
    pub async fn send(&self, request: &Request) -> Result<Response, Error> {
        let uri = url::parse(&request.full_url())?;
        let timeout = request.timeout.unwrap_or(self.inner.config.timeout);
        let shown = display_url(&uri);
        match tokio::time::timeout(timeout, self.follow(request, uri)).await {
            Ok(result) => result,
            Err(_) => Err(Error::Timeout { url: shown }),
        }
    }

    /// The pooled client and the default User-Agent, for the WebSocket handshake.
    pub(crate) fn raw(&self) -> (&LegacyClient<Connector, Full<Bytes>>, &HeaderValue) {
        (&self.inner.client, &self.inner.user_agent)
    }

    /// A `GET` of the URL with the client's limits.
    pub async fn get(&self, url: &str) -> Result<Response, Error> {
        self.send(&Request::get(url)).await
    }

    async fn follow(&self, request: &Request, mut uri: Uri) -> Result<Response, Error> {
        let max_redirects = request
            .max_redirects
            .unwrap_or(self.inner.config.max_redirects);
        let max_body = request.max_body.unwrap_or(self.inner.config.max_body);
        let followable = request.method == Method::GET || request.method == Method::HEAD;
        let mut redirects = 0;
        loop {
            let response = self.send_once(request, &uri, max_body).await?;
            let status = StatusCode::from_u16(response.status).ok();
            let location = response
                .headers
                .get(LOCATION)
                .and_then(|value| value.to_str().ok());
            let is_redirect =
                status.is_some_and(|status| matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308));
            let (true, true, Some(location)) = (followable, is_redirect, location) else {
                return Ok(response);
            };
            if max_redirects == 0 {
                return Ok(response);
            }
            if redirects >= max_redirects {
                return Err(Error::TooManyRedirects {
                    url: display_url(&uri),
                });
            }
            let next = url::resolve(&uri, location)?;
            if uri.scheme_str() == Some("https") && next.scheme_str() == Some("http") {
                return Err(Error::InsecureRedirect {
                    url: display_url(&uri),
                });
            }
            tracing::debug!(from = %display_url(&uri), to = %display_url(&next), "following a redirect");
            uri = next;
            redirects += 1;
        }
    }

    async fn send_once(
        &self,
        request: &Request,
        uri: &Uri,
        max_body: usize,
    ) -> Result<Response, Error> {
        let shown = display_url(uri);
        let failed = |reason: String| Error::Request {
            url: shown.clone(),
            reason,
        };
        let mut builder = http::Request::builder()
            .method(request.method.clone())
            .uri(uri.clone());
        // A client that names its own User-Agent or Accept, as some providers
        // require a browser's, replaces the default one.
        let names = |wanted: &HeaderName| request.headers.iter().any(|(name, _)| name == wanted);
        if !names(&USER_AGENT) {
            builder = builder.header(USER_AGENT, self.inner.user_agent.clone());
        }
        if !names(&ACCEPT) {
            builder = builder.header(ACCEPT, HeaderValue::from_static("*/*"));
        }
        for (name, value) in &request.headers {
            builder = builder.header(name, value);
        }
        let body = match &request.body {
            Some((bytes, content_type)) => {
                builder = builder.header(CONTENT_TYPE, content_type.clone());
                Full::new(bytes.clone())
            }
            None => Full::new(Bytes::new()),
        };
        let outgoing = builder
            .body(body)
            .map_err(|error| failed(error.to_string()))?;
        let response = self
            .inner
            .client
            .request(outgoing)
            .await
            .map_err(|error| failed(error_chain(&error)))?;
        let status = response.status().as_u16();
        let declared = response
            .headers()
            .get(CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok());
        if declared.is_some_and(|length| length > max_body as u64) {
            return Err(Error::TooLarge {
                url: shown,
                limit: max_body,
            });
        }
        let (parts, incoming) = response.into_parts();
        let collected = Limited::new(incoming, max_body)
            .collect()
            .await
            .map_err(|error| {
                if error.is::<http_body_util::LengthLimitError>() {
                    Error::TooLarge {
                        url: shown.clone(),
                        limit: max_body,
                    }
                } else {
                    failed(error.to_string())
                }
            })?;
        Ok(Response {
            status,
            headers: parts.headers,
            body: collected.to_bytes(),
            url: shown,
        })
    }
}

/// An error with its sources, as one line.
pub(crate) fn error_chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}
