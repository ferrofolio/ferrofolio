// SPDX-License-Identifier: AGPL-3.0-only

//! The client against a local server: limits, redirects, JSON and the backoff.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::time::{Duration, Instant};

use infra_http::backoff::{Backoff, send_with_backoff};
use infra_http::fake::{Canned, FakeUpstream, Routes};
use infra_http::{Client, ClientConfig, Error, Request};

fn client() -> Client {
    Client::new(ClientConfig::default())
}

async fn upstream(routes: &[(&str, Canned)]) -> FakeUpstream {
    let routes: Routes = routes
        .iter()
        .map(|(key, canned)| ((*key).to_owned(), canned.clone()))
        .collect();
    FakeUpstream::start(routes).await
}

#[tokio::test]
async fn reads_json_and_sends_the_user_agent_and_query() {
    let fake = upstream(&[(
        "/rates?ids=a,b&vs=eur",
        Canned::json(r#"{"a": 1.5, "b": 10}"#),
    )])
    .await;
    let request = Request::get(format!("{}/rates", fake.url()))
        .query("vs", "eur")
        .query("ids", "b,a");
    let response = client().send(&request).await.unwrap();
    assert!(response.is_success());
    let value = response.json_value().unwrap();
    assert_eq!(value["a"].to_string(), "1.5");
    assert_eq!(fake.requests(), vec!["/rates?ids=a,b&vs=eur"]);

    let missing = client()
        .get(&format!("{}/missing", fake.url()))
        .await
        .unwrap();
    assert_eq!(missing.status, 404);
    assert!(matches!(
        missing.error_for_status(),
        Err(Error::Status { status: 404, .. })
    ));
}

#[tokio::test]
async fn invalid_json_is_an_error() {
    let fake = upstream(&[("/bad", Canned::json("{not json"))]).await;
    let response = client().get(&format!("{}/bad", fake.url())).await.unwrap();
    assert!(matches!(response.json_value(), Err(Error::Json { .. })));
}

#[tokio::test]
async fn follows_redirects_up_to_the_cap() {
    let fake = upstream(&[
        ("/a", Canned::new(302, "").with_header("Location", "/b")),
        ("/b", Canned::new(301, "").with_header("Location", "c")),
        ("/c", Canned::json("[1]")),
        (
            "/loop",
            Canned::new(307, "").with_header("Location", "/loop"),
        ),
    ])
    .await;
    let response = client().get(&format!("{}/a", fake.url())).await.unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.text(), "[1]");
    assert!(response.url.ends_with("/c"));

    let looping = client().get(&format!("{}/loop", fake.url())).await;
    assert!(matches!(looping, Err(Error::TooManyRedirects { .. })));

    // A cap of 0 gives Python's httpx behaviour: the redirect is the answer.
    let unfollowed = client()
        .send(&Request::get(format!("{}/a", fake.url())).max_redirects(0))
        .await
        .unwrap();
    assert_eq!(unfollowed.status, 302);
}

#[tokio::test]
async fn bounds_the_body_and_the_time() {
    let fake = upstream(&[
        ("/big", Canned::new(200, vec![b'x'; 4096])),
        (
            "/slow",
            Canned::json("{}").with_delay(Duration::from_secs(5)),
        ),
    ])
    .await;
    let big = client()
        .send(&Request::get(format!("{}/big", fake.url())).max_body(1024))
        .await;
    assert!(matches!(big, Err(Error::TooLarge { limit: 1024, .. })));
    let fits = client()
        .send(&Request::get(format!("{}/big", fake.url())).max_body(4096))
        .await
        .unwrap();
    assert_eq!(fits.body.len(), 4096);

    let started = Instant::now();
    let slow = client()
        .send(&Request::get(format!("{}/slow", fake.url())).timeout(Duration::from_millis(200)))
        .await;
    assert!(matches!(slow, Err(Error::Timeout { .. })));
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn refused_connections_are_transport_errors() {
    let port = {
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        probe.local_addr().unwrap().port()
    };
    let error = client()
        .get(&format!("http://127.0.0.1:{port}/x"))
        .await
        .unwrap_err();
    assert!(error.is_transport(), "{error}");
    assert!(matches!(
        client().get("ftp://example.invalid/").await,
        Err(Error::InvalidUrl(_))
    ));
}

#[tokio::test]
async fn backoff_retries_listed_statuses_and_returns_the_last_answer() {
    let fake = upstream(&[("/limited", Canned::new(429, "slow down"))]).await;
    let backoff = Backoff {
        max_retries: 2,
        factor: 0.01,
        ..Backoff::default()
    };
    let request = Request::get(format!("{}/limited", fake.url()));
    let response = send_with_backoff(&client(), &request, &backoff, None)
        .await
        .unwrap();
    assert_eq!(response.status, 429);
    assert_eq!(fake.requests().len(), 3);

    fake.clear_requests();
    let ok = upstream(&[("/ok", Canned::json("{}"))]).await;
    let predicate = |_: &infra_http::Response, attempt: u32| attempt < 1;
    let request = Request::get(format!("{}/ok", ok.url()));
    let response = send_with_backoff(&client(), &request, &backoff, Some(&predicate))
        .await
        .unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(ok.requests().len(), 2);
}

#[tokio::test]
async fn backoff_gives_up_on_transport_errors() {
    let port = {
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        probe.local_addr().unwrap().port()
    };
    let backoff = Backoff {
        max_retries: 1,
        factor: 0.01,
        ..Backoff::default()
    };
    let request = Request::get(format!("http://127.0.0.1:{port}/x"));
    let result = send_with_backoff(&client(), &request, &backoff, None).await;
    assert!(result.unwrap_err().is_transport());
}

#[tokio::test]
async fn a_connection_closed_without_an_answer_is_a_transport_error() {
    let fake = upstream(&[("/closed", Canned::new(0, ""))]).await;
    let error = client()
        .get(&format!("{}/closed", fake.url()))
        .await
        .unwrap_err();
    assert!(error.is_transport(), "{error}");
}

#[tokio::test]
async fn reads_the_first_websocket_message() {
    let mut canned = Canned::new(200, r#"{"isin":"IE00B4L5Y983"}"#);
    canned.websocket = true;
    let upstream = FakeUpstream::start(Routes::from([("/quotes?isin=X".to_owned(), canned)])).await;
    let client = Client::new(ClientConfig::default());
    let url = format!(
        "{}/quotes?isin=X",
        upstream.url().replace("http://", "ws://")
    );
    let text = client.first_websocket_text(&url, &[]).await.unwrap();
    assert_eq!(text.as_deref(), Some(r#"{"isin":"IE00B4L5Y983"}"#));
    let missing = format!("{}/other", upstream.url().replace("http://", "ws://"));
    assert!(client.first_websocket_text(&missing, &[]).await.is_err());
}
