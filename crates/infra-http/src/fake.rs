// SPDX-License-Identifier: AGPL-3.0-only

//! A local HTTP server with canned responses, standing in for the providers in
//! tests so that no test reaches the network. Requests are matched by path and
//! the canonical query (`url::canonical_target`), which the parity generator's
//! fake upstream in Python uses as well; an unknown request gets `404`, and a
//! response with status 0 closes the connection without an answer.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http::{Response, StatusCode};
use http_body_util::Full;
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
                    let service =
                        service_fn(move |request: http::Request<hyper::body::Incoming>| {
                            let routes = Arc::clone(&routes);
                            let seen = Arc::clone(&seen);
                            async move {
                                let key = crate::url::canonical_target(
                                    request.uri().path(),
                                    request.uri().query(),
                                );
                                seen.lock().unwrap().push(key.clone());
                                let canned = routes.get(&key).cloned().unwrap_or_else(|| {
                                    Canned::new(404, r#"{"error": "not found"}"#)
                                });
                                if let Some(delay) = canned.delay {
                                    tokio::time::sleep(delay).await;
                                }
                                if canned.status == 0 {
                                    return Err(std::io::Error::other("closed without an answer"));
                                }
                                let key = request
                                    .headers()
                                    .get(http::header::SEC_WEBSOCKET_KEY)
                                    .and_then(|value| value.to_str().ok())
                                    .map(str::to_owned);
                                if let (true, Some(key)) = (canned.websocket, key) {
                                    let body = canned.body.clone();
                                    tokio::spawn(async move {
                                        use tokio::io::AsyncWriteExt;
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
                                            crate::websocket::accept_key(&key),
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
