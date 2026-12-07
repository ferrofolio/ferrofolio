// SPDX-License-Identifier: AGPL-3.0-only

//! A local HTTP server with canned responses, standing in for the providers in
//! tests so that no test reaches the network. Requests are matched by path and
//! the canonical query (`url::canonical_target`), which the parity generator's
//! fake upstream in Python uses as well; an unknown request gets `404`, and a
//! response with status 0 closes the connection without an answer.
//!
//! Request key: GET/HEAD without a body is the canonical target (same bytes as
//! before). Any other request is `"<METHOD> <canonical target>\n<canonical body>"`,
//! matching `tests/parity/db_routes/upstream.py`: JSON body sorted/compact with
//! volatile ISO date/time strings normalised to `<date>`/`<time>`, form pairs
//! sorted and decoded, otherwise raw bytes as latin-1.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http::{Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

/// A canned response.
#[derive(Debug, Clone)]
pub struct Canned {
    pub status: u16,
    pub body: Bytes,
    pub headers: Vec<(String, String)>,
    /// Waited before answering.
    pub delay: Option<Duration>,
    /// Answers a WebSocket handshake and sends the body as one text message.
    pub websocket: bool,
}

impl Canned {
    pub fn new(status: u16, body: impl Into<Bytes>) -> Self {
        Canned {
            status,
            body: body.into(),
            headers: Vec::new(),
            delay: None,
            websocket: false,
        }
    }

    /// A `200` with this JSON text.
    pub fn json(text: &str) -> Self {
        Canned::new(200, text.to_owned()).with_header("Content-Type", "application/json")
    }

    #[must_use]
    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    #[must_use]
    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = Some(delay);
        self
    }
}

/// The responses by request key (`url::canonical_target`).
pub type Routes = HashMap<String, Canned>;

/// Reads the routes of a fixture: `{key: {"status": n, "text": body}}`.
pub fn routes_from_json(value: &serde_json::Value) -> Routes {
    value
        .as_object()
        .expect("upstream routes are an object")
        .iter()
        .map(|(key, entry)| {
            let status = entry["status"].as_u64().expect("a status");
            let text = entry["text"].as_str().expect("a text body");
            let content_type = entry
                .get("content_type")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("application/json");
            let mut canned = Canned::new(u16::try_from(status).expect("a status"), text.to_owned())
                .with_header("Content-Type", content_type);
            canned.websocket = entry.get("websocket") == Some(&serde_json::Value::Bool(true));
            if let Some(delay) = entry.get("delay_ms").and_then(serde_json::Value::as_u64) {
                canned = canned.with_delay(Duration::from_millis(delay));
            }
            if let Some(headers) = entry.get("headers").and_then(serde_json::Value::as_object) {
                for (name, value) in headers {
                    if let Some(value) = value.as_str() {
                        canned = canned.with_header(name, value);
                    }
                }
            }
            (key.clone(), canned)
        })
        .collect()
}

/// A running fake upstream; it stops when dropped.
#[derive(Debug)]
pub struct FakeUpstream {
    address: SocketAddr,
    requests: Arc<Mutex<Vec<String>>>,
    task: JoinHandle<()>,
}

fn is_iso_datetime(text: &str) -> bool {
    let bytes = text.as_bytes();
    let Some((&year, rest)) = bytes.split_first_chunk::<4>() else { return false; };
    if !year.iter().all(u8::is_ascii_digit) { return false; }
    let Some((b'-', rest)) = rest.split_first() else { return false; };
    let Some((&month, rest)) = rest.split_first_chunk::<2>() else { return false; };
    if !month.iter().all(u8::is_ascii_digit) { return false; }
    let Some((b'-', rest)) = rest.split_first() else { return false; };
    let Some((&day, rest)) = rest.split_first_chunk::<2>() else { return false; };
    if !day.iter().all(u8::is_ascii_digit) { return false; }
    let Some((b'T', rest)) = rest.split_first() else { return false; };
    let Some((&hour, rest)) = rest.split_first_chunk::<2>() else { return false; };
    if !hour.iter().all(u8::is_ascii_digit) { return false; }
    let Some((b':', rest)) = rest.split_first() else { return false; };
    let Some((&min, rest)) = rest.split_first_chunk::<2>() else { return false; };
    if !min.iter().all(u8::is_ascii_digit) { return false; }
    let Some((b':', rest)) = rest.split_first() else { return false; };
    let Some((&sec, mut rest)) = rest.split_first_chunk::<2>() else { return false; };
    if !sec.iter().all(u8::is_ascii_digit) { return false; }
    if let Some((b'.', tail)) = rest.split_first() {
        let digits = tail.iter().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 { return false; }
        rest = &tail[digits..];
    }
    match rest {
        [b'Z'] => true,
        [sign @ (b'+' | b'-'), h1, h2, b':', m1, m2] => {
            let _ = sign;
            [h1, h2, m1, m2].iter().all(|b| b.is_ascii_digit())
        }
        _ => false,
    }
}

fn is_iso_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    matches!(bytes, [y1,y2,y3,y4,b'-',m1,m2,b'-',d1,d2]
        if [y1,y2,y3,y4,m1,m2,d1,d2].iter().all(|b| b.is_ascii_digit()))
}

fn normalise_volatile(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::String(text) if is_iso_datetime(text) => serde_json::Value::String("<time>".to_owned()),
        serde_json::Value::String(text) if is_iso_date(text) => serde_json::Value::String("<date>".to_owned()),
        serde_json::Value::Array(items) => serde_json::Value::Array(items.iter().map(normalise_volatile).collect()),
        serde_json::Value::Object(map) => {
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_by(|(a, _), (b, _)| a.cmp(b));
            let mut out = serde_json::Map::new();
            for (key, value) in entries {
                out.insert(key.clone(), normalise_volatile(value));
            }
            serde_json::Value::Object(out)
        }
        other => other.clone(),
    }
}

fn canonical_body(body: &[u8], content_type: &str) -> String {
    if body.is_empty() {
        return String::new();
    }
    let kind = content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let text = String::from_utf8_lossy(body);
    if kind == "application/json" || (kind.is_empty() && text.trim_start().starts_with(['{', '['])) {
        if let Ok(value) = serde_json::from_slice::<serde_json::Value>(body) {
            return normalise_volatile(&value).to_string();
        }
    }
    let looks_form = kind == "application/x-www-form-urlencoded"
        || (kind.is_empty() && !text.trim_start().starts_with('{') && text.contains('='));
    if looks_form {
        // Split on '&' but preserve '?' within form field values
        let mut pairs: Vec<(String, String)> = Vec::new();
        for field in text.split('&') {
            if !field.is_empty() {
                let (name, value) = field.split_once('=').unwrap_or((field, ""));
                let name = crate::url::percent_decode(&name.replace('+', " "));
                let value = crate::url::percent_decode(&value.replace('+', " "));
                pairs.push((name, value));
            }
        }
        pairs.sort();
        return pairs.into_iter().map(|(n, v)| format!("{n}={v}")).collect::<Vec<_>>().join("&");
    }
    body.iter().map(|byte| char::from(*byte)).collect()
}

fn canonical_request_key(method: &str, path: &str, query: Option<&str>, body: &[u8], content_type: &str) -> String {
    let base = crate::url::canonical_target(path, query);
    let method = method.to_ascii_uppercase();
    if (method == "GET" || method == "HEAD") && body.is_empty() {
        return base;
    }
    format!("{method} {base}\n{}", canonical_body(body, content_type))
}

impl Drop for FakeUpstream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeUpstream {
    /// Starts the server on a free loopback port.
    pub async fn start(routes: Routes) -> FakeUpstream {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
        let address = listener.local_addr().expect("an address");
        let routes = Arc::new(routes);
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&requests);
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    continue;
                };
                let routes = Arc::clone(&routes);
                let seen = Arc::clone(&seen);
                tokio::spawn(async move {
                    let service = service_fn(move |request: http::Request<hyper::body::Incoming>| {
                        let routes = Arc::clone(&routes);
                        let seen = Arc::clone(&seen);
                        async move {
                            let method = request.method().as_str().to_owned();
                            let path = request.uri().path().to_owned();
                            let query = request.uri().query().map(str::to_owned);
                            let content_type = request
                                .headers()
                                .get(http::header::CONTENT_TYPE)
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or("")
                                .to_owned();
                            let ws_key = request
                                .headers()
                                .get(http::header::SEC_WEBSOCKET_KEY)
                                .and_then(|value| value.to_str().ok())
                                .map(str::to_owned);
                            let (parts, incoming) = request.into_parts();
                            let body_bytes = incoming
                                .collect()
                                .await
                                .map(|b| b.to_bytes())
                                .unwrap_or_default();
                            let target = crate::url::canonical_target(&path, query.as_deref());
                            let key = canonical_request_key(
                                &method,
                                &path,
                                query.as_deref(),
                                &body_bytes,
                                &content_type,
                            );
                            seen.lock().unwrap().push(key.clone());
                            let canned = routes
                                .get(&key)
                                .or_else(|| routes.get(&target))
                                .cloned()
                                .unwrap_or_else(|| Canned::new(404, r#"{"error": "not found"}"#));
                            if let Some(delay) = canned.delay {
                                tokio::time::sleep(delay).await;
                            }
                            if canned.status == 0 {
                                return Err(std::io::Error::other("closed without an answer"));
                            }
                            if let (true, Some(ws_key)) = (canned.websocket, ws_key) {
                                let body = canned.body.clone();
                                tokio::spawn(async move {
                                    use tokio::io::AsyncWriteExt;
                                    let request = http::Request::from_parts(parts, ());
                                    if let Ok(upgraded) = hyper::upgrade::on(request).await {
                                        let mut io = TokioIo::new(upgraded);
                                        let text = String::from_utf8_lossy(&body).into_owned();
                                        let _ = io
                                            .write_all(&crate::websocket::text_frame(&text))
                                            .await;
                                        let _ = io.write_all(&[0x88, 0x00]).await;
                                        let _ = io.flush().await;
                                    }
                                });
                                return Ok(Response::builder()
                                    .status(StatusCode::SWITCHING_PROTOCOLS)
                                    .header("Connection", "Upgrade")
                                    .header("Upgrade", "websocket")
                                    .header(
                                        "Sec-WebSocket-Accept",
                                        crate::websocket::accept_key(&ws_key),
                                    )
                                    .body(Full::new(Bytes::new()))
                                    .unwrap());
                            }
                            let mut response = Response::builder()
                                .status(StatusCode::from_u16(canned.status).unwrap());
                            for (name, value) in &canned.headers {
                                response = response.header(name, value);
                            }
                            Ok(response.body(Full::new(canned.body)).unwrap())
                        }
                    });
                    let _ = http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service)
                        .with_upgrades()
                        .await;
                });
            }
        });
        FakeUpstream {
            address,
            requests,
            task,
        }
    }

    /// `http://127.0.0.1:<port>`.
    pub fn url(&self) -> String {
        format!("http://{}", self.address)
    }

    /// The keys of the requests received so far, in order.
    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }

    /// Forgets the requests received so far.
    pub fn clear_requests(&self) {
        self.requests.lock().unwrap().clear();
    }
}
