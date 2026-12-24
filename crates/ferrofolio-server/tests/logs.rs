//! The log must not tell who uses the server, what they own or how to sign
//! in as them, whatever `FERROFOLIO_LOG` says.

use std::collections::HashMap;
use std::io::Write;
use std::sync::{Arc, LazyLock, Mutex};

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use http_body_util::BodyExt;
use rsa::pkcs1v15::SigningKey;
use rsa::pkcs8::EncodePrivateKey;
use rsa::sha2::Sha256;
use rsa::signature::{SignatureEncoding, Signer};
use rsa::traits::PublicKeyParts;
use serde_json::{Value, json};
use tower::ServiceExt;
use tracing_subscriber::util::SubscriberInitExt;

use ferrofolio_server::{Config, app, db, enable_banking, logging};

const IBAN: &str = "DE89370400440532013000";
const HOLDER: &str = "Vera Geheim";
const ISIN: &str = "IE00BK5BQT80";

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Everything all tests of this file logged so far.
static LOG: LazyLock<Log> = LazyLock::new(|| {
    let log = Log::default();
    let writer = log.clone();
    let config = config(&[("LOG", "trace"), ("LOG_FORMAT", "json")]);
    logging::subscriber(&config, move || writer.clone()).init();
    log
});

fn logged() -> String {
    String::from_utf8(LOG.0.lock().unwrap().clone()).unwrap()
}

#[track_caller]
fn assert_logged(texts: &[&str]) {
    let log = logged();
    for text in texts {
        assert!(log.contains(text), "{text:?} is missing in the log");
    }
}

#[track_caller]
fn assert_not_logged(secrets: &[&str]) {
    let log = logged();
    let leaks: Vec<String> = secrets
        .iter()
        .filter_map(|s| {
            let line = log.lines().find(|l| l.contains(s))?;
            Some(format!("{s:?} in: {line}"))
        })
        .collect();
    assert!(leaks.is_empty(), "{}", leaks.join("\n"));
}

#[test]
fn request_lines_name_the_route_when_only_they_are_verbose() {
    let log = Log::default();
    let writer = log.clone();
    let config = config(&[("LOG", "info,tower_http=debug"), ("LOG_FORMAT", "json")]);
    let subscriber = logging::subscriber(&config, move || writer.clone());
    tracing::subscriber::with_default(subscriber, || {
        let span = logging::request_span(&Request::get("/x").body(Body::empty()).unwrap());
        let _entered = span.entered();
        tracing::debug!(target: "tower_http::trace::on_response", "finished");
    });
    let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert!(
        log.contains(r#""method":"GET""#) && log.contains(r#""route":"unknown""#),
        "{log}"
    );
}

async fn wait_for(text: &str) {
    for _ in 0..200 {
        if logged().contains(text) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("{text:?} was never logged");
}

fn config(vars: &[(&str, &str)]) -> Config {
    let map: HashMap<String, &str> = vars
        .iter()
        .map(|(k, v)| (format!("FERROFOLIO_{k}"), *v))
        .collect();
    Config::from_lookup(|k| map.get(k).map(|v| (*v).to_owned())).unwrap()
}

struct Server {
    app: Router,
    state: app::AppState,
    dir: std::path::PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

struct Res {
    status: u16,
    headers: HeaderMap,
    body: Value,
}

impl Server {
    async fn new(vars: &[(&str, &str)]) -> Self {
        LazyLock::force(&LOG);
        let dir = std::env::temp_dir().join(format!("ferrofolio-logs-{}", uuid::Uuid::now_v7()));
        let mut all = vec![
            ("DATA_DIR", dir.to_str().unwrap()),
            ("PUBLIC_URL", "https://finanzen.example"),
            ("FX_RATES", "off"),
        ];
        if !vars.iter().any(|(k, _)| k.starts_with("QUOTES_")) {
            all.push(("QUOTES_PROVIDERS", "off"));
        }
        all.extend_from_slice(vars);
        let config = config(&all);
        let pool = db::connect(&config).await.unwrap();
        let state = app::state(config, pool).unwrap();
        Server {
            app: app::router_with(state.clone()),
            state,
            dir,
        }
    }

    async fn call(&self, method: Method, uri: &str, session: &str, body: Option<Value>) -> Res {
        let mut req = Request::builder().method(method).uri(uri);
        if session.starts_with("ferrofolio_oidc=") {
            req = req.header(header::COOKIE, session);
        } else if !session.is_empty() {
            req = req.header(header::AUTHORIZATION, format!("Bearer {session}"));
        }
        let req = match body {
            Some(v) => req
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(v.to_string())),
            None => req.body(Body::empty()),
        };
        let res = self.app.clone().oneshot(req.unwrap()).await.unwrap();
        let status = res.status().as_u16();
        let headers = res.headers().clone();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        Res {
            status,
            headers,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        }
    }

    async fn ok(&self, method: Method, uri: &str, session: &str, body: Option<Value>) -> Value {
        let res = self.call(method, uri, session, body).await;
        assert!(res.status < 300, "{uri}: {} {}", res.status, res.body);
        res.body
    }

    /// The session and the password of a new account.
    async fn sign_up(&self, username: &str) -> (String, String) {
        let password = uuid::Uuid::new_v4().to_string();
        let user = json!({"username": username, "password": password, "display_name": HOLDER});
        let res = self.ok(Method::POST, "/api/v1/auth/signup", "", Some(user)).await;
        (res["token"].as_str().unwrap().to_owned(), password)
    }

    async fn portfolio(&self, session: &str) -> String {
        let p = json!({"name": "Geheimdepot", "base_currency": "EUR"});
        let p = self
            .ok(Method::POST, "/api/v1/portfolios", session, Some(p))
            .await;
        format!("/api/v1/portfolios/{}", p["id"].as_str().unwrap())
    }
}

async fn serve(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    url
}

#[tokio::test]
async fn requests_are_logged_without_names_and_what_was_sent() {
    let s = Server::new(&[]).await;
    let (session, password) = s.sign_up("vera.anmeldung").await;
    let invitation = s
        .ok(
            Method::POST,
            "/api/v1/admin/invitations",
            &session,
            Some(json!({})),
        )
        .await["token"]
        .as_str()
        .unwrap()
        .to_owned();

    for (method, uri, body, status) in [
        (Method::GET, "/api/v1/instruments/search?q=Geheimsuche", None, 200),
        (Method::GET, "/api/v1/portfolios/geheime-kennung", None, 400),
        (Method::GET, "/api/v1/geheime-adresse", None, 404),
        (
            Method::GET,
            &format!("/api/v1/auth/oidc/start?invitation={invitation}"),
            None,
            403,
        ),
        // The refusal quotes the value.
        (
            Method::POST,
            "/api/v1/admin/invitations",
            Some(json!({"expires_in_days": "geheime-eingabe"})),
            422,
        ),
    ] {
        let res = s.call(method, uri, &session, body).await;
        assert_eq!(res.status, status, "{uri}: {}", res.body);
    }

    assert_logged(&["account created"]);
    let answered = [
        r#""method":"GET""#,
        r#""route":"/api/v1/instruments/search""#,
        r#""status":"#,
    ];
    let log = logged();
    assert!(
        log.lines()
            .any(|line| answered.iter().all(|part| line.contains(part))),
        "{answered:?} are not on one line"
    );
    assert_not_logged(&[
        "vera.anmeldung",
        HOLDER,
        &password,
        &session,
        &invitation,
        "Geheimsuche",
        "geheime-kennung",
        "geheime-adresse",
        "geheime-eingabe",
    ]);
}

#[tokio::test]
async fn a_rejected_passkey_is_logged_without_its_bytes() {
    let s = Server::new(&[("SIGNUP", "open")]).await;
    let start = json!({"username": "vera.passkey"});
    let start = s
        .ok(
            Method::POST,
            "/api/v1/auth/passkeys/signup/start",
            "",
            Some(start),
        )
        .await;
    let challenge = start["options"]["publicKey"]["challenge"].as_str().unwrap();
    let client = json!({"type": "webauthn.create", "challenge": challenge,
                        "origin": "https://finanzen.example"});

    let passkey = b"geheimer-passkey";
    let mut authenticator = vec![0; 32];
    // User present and verified, with a credential, never used.
    authenticator.extend([0x45, 0, 0, 0, 0]);
    authenticator.extend([0; 16]);
    // Announces more bytes than follow.
    authenticator.extend(200u16.to_be_bytes());
    authenticator.extend(passkey);
    let mut attestation = b"\xa3\x63fmt\x64none\x67attStmt\xa0\x68authData\x58".to_vec();
    attestation.push(authenticator.len() as u8);
    attestation.extend(authenticator);

    let id = URL_SAFE_NO_PAD.encode(passkey);
    let finish = json!({"challenge_id": start["challenge_id"], "credential": {
        "id": id, "rawId": id, "type": "public-key", "response": {
            "attestationObject": URL_SAFE_NO_PAD.encode(attestation),
            "clientDataJSON": URL_SAFE_NO_PAD.encode(client.to_string())
        }
    }});
    let res = s
        .call(
            Method::POST,
            "/api/v1/auth/passkeys/signup/finish",
            "",
            Some(finish),
        )
        .await;
    assert_eq!(res.status, 403, "{}", res.body);

    assert_logged(&["passkey verification failed"]);
    let bytes = passkey.map(|b| b.to_string()).join(", ");
    assert_not_logged(&["vera.passkey", "geheimer-passkey", &id, challenge, &bytes]);
}

/// Which bank request fails, and with whom in the message.
type Failing = Arc<Mutex<&'static str>>;

fn bank_message() -> String {
    format!("Konto {IBAN} von {HOLDER} ist gesperrt")
}

fn bank_refusal() -> axum::response::Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({"error": "ASPSP_ERROR", "message": bank_message()})),
    )
        .into_response()
}

async fn bank(failing: Failing) -> String {
    async fn session(State(f): State<Failing>) -> impl IntoResponse {
        if *f.lock().unwrap() == "session" {
            return bank_refusal();
        }
        Json(json!({
            "session_id": "geheime-sitzung",
            "access": {"valid_until": "2099-01-01T00:00:00Z"},
            "accounts": [{"uid": "geheimes-konto", "account_id": {"iban": IBAN}, "name": HOLDER,
                          "currency": "EUR", "cash_account_type": "CACC"}]
        }))
        .into_response()
    }
    async fn balances(State(f): State<Failing>, Path(_): Path<String>) -> impl IntoResponse {
        match *f.lock().unwrap() {
            "balances" => return bank_refusal(),
            "format" => return Json(json!({"balances": HOLDER})).into_response(),
            _ => {}
        }
        Json(json!({"balances": [
            {"balance_amount": {"currency": "EUR", "amount": "98765.43"}, "balance_type": "CLBD"}
        ]}))
        .into_response()
    }
    let app = Router::new()
        .route(
            "/application",
            get(|| async { Json(json!({"name": "x", "active": true, "redirect_urls": []})) }),
        )
        .route(
            "/aspsps",
            get(|| async { Json(json!({"aspsps": [{"name": "Testbank", "country": "DE"}]})) }),
        )
        .route(
            "/auth",
            post(|Json(body): Json<Value>| async move {
                let state = body["state"].as_str().unwrap();
                Json(json!({"url": format!("https://bank.example/login?state={state}")}))
            }),
        )
        .route("/sessions", post(session))
        .route("/sessions/{id}", delete(|| async { bank_refusal() }))
        .route("/accounts/{uid}/balances", get(balances))
        .route("/accounts/{uid}/transactions", get(|| async { bank_refusal() }))
        .with_state(failing);
    serve(app).await
}

#[tokio::test]
async fn bank_errors_are_logged_without_the_banks_words() {
    let failing: Failing = Arc::new(Mutex::new("session"));
    let url = bank(failing.clone()).await;
    let s = Server::new(&[("ENABLE_BANKING_URL", &url)]).await;
    let (session, password) = s.sign_up("vera.bank").await;
    let portfolio = s.portfolio(&session).await;
    let key = rsa::RsaPrivateKey::new(&mut rsa::rand_core::OsRng, 2048).unwrap();
    let pem = key.to_pkcs8_pem(rsa::pkcs8::LineEnding::LF).unwrap().to_string();
    let app = json!({"app_id": "geheime-app", "private_key": pem});
    s.ok(Method::PUT, "/api/v1/enable-banking/app", &session, Some(app))
        .await;

    let mut secrets = vec![
        "vera.bank".to_owned(),
        password,
        session.clone(),
        pem.lines().nth(1).unwrap().to_owned(),
    ];
    let connections = format!("{portfolio}/connections");
    for (fails, message) in [
        ("session", "connecting a bank failed"),
        ("balances", "first bank sync failed"),
        (
            "format",
            "Enable Banking answered 200: unexpected answer (line 1, column",
        ),
        ("transactions", "reading a bank's whole history failed"),
        ("membership", "ending an unlinked bank session failed"),
    ] {
        *failing.lock().unwrap() = fails;
        if fails == "membership" {
            // The scheduled sync, and what the person who may see the
            // account still gets: the bank's words.
            *failing.lock().unwrap() = "balances";
            enable_banking::sync_all(&s.state).await.unwrap();
            assert_logged(&["\"bank sync failed\""]);
            let list = s.ok(Method::GET, &connections, &session, None).await;
            let shown = list[0]["last_error"].as_str().unwrap();
            assert!(shown.contains(&bank_message()), "{list}");
            let id = list[0]["id"].as_str().unwrap();
            s.ok(Method::DELETE, &format!("{connections}/{id}"), &session, None)
                .await;
        }
        let start = json!({"bank_name": "Testbank", "country": "DE"});
        let started = s.ok(Method::POST, &connections, &session, Some(start)).await;
        let state = started["url"]
            .as_str()
            .unwrap()
            .split("state=")
            .nth(1)
            .unwrap()
            .to_owned();
        if fails == "membership" {
            sqlx::query("DELETE FROM portfolio_members")
                .execute(&s.state.db)
                .await
                .unwrap();
        }
        let callback =
            format!("/api/v1/connections/enable-banking/callback?code=geheimer-code&state={state}");
        assert_eq!(s.call(Method::GET, &callback, "", None).await.status, 303);
        wait_for(message).await;
        secrets.push(state);
    }

    assert_logged(&[
        "Enable Banking refused to end the bank session",
        "Enable Banking answered 400 (ASPSP_ERROR)",
        "/api/v1/connections/enable-banking/callback",
    ]);
    secrets.extend(
        [
            IBAN,
            HOLDER,
            "98765.43",
            "geheime-app",
            "geheimer-code",
            "geheime-sitzung",
            "geheimes-konto",
        ]
        .map(str::to_owned),
    );
    assert_not_logged(&secrets.iter().map(String::as_str).collect::<Vec<_>>());
}

#[tokio::test]
async fn single_sign_on_is_logged_without_the_providers_words() {
    let issuer = Arc::new(Mutex::new(String::new()));
    let discovery = {
        let issuer = issuer.clone();
        move || async move {
            let issuer = issuer.lock().unwrap().clone();
            Json(json!({
                "issuer": issuer,
                "authorization_endpoint": format!("{issuer}/authorize"),
                "token_endpoint": format!("{issuer}/token"),
                "jwks_uri": format!("{issuer}/jwks"),
                "response_types_supported": ["code"],
                "subject_types_supported": ["public"],
                "id_token_signing_alg_values_supported": ["RS256"]
            }))
        }
    };
    let nonce = Arc::new(Mutex::new(String::new()));
    let key = rsa::RsaPrivateKey::new(&mut rsa::rand_core::OsRng, 2048).unwrap();
    let jwk = json!({"kty": "RSA", "use": "sig", "alg": "RS256", "kid": "k1",
                     "n": URL_SAFE_NO_PAD.encode(key.n().to_bytes_be()),
                     "e": URL_SAFE_NO_PAD.encode(key.e().to_bytes_be())});
    let key = SigningKey::<Sha256>::new(key);
    let token = {
        let (issuer, nonce) = (issuer.clone(), nonce.clone());
        move |body: String| async move {
            if !body.contains("code=guter-sso-code") {
                let description = format!("the code of {HOLDER} was used before");
                let error = json!({"error": "invalid_grant", "error_description": description});
                return (StatusCode::BAD_REQUEST, Json(error));
            }
            let now = chrono::Utc::now().timestamp();
            let claims = json!({
                "iss": *issuer.lock().unwrap(), "aud": "ferrofolio", "sub": "geheimes-subject",
                "iat": now, "exp": now + 300, "nonce": *nonce.lock().unwrap(),
                "preferred_username": "vera.sso", "name": HOLDER
            });
            let head = json!({"alg": "RS256", "typ": "JWT", "kid": "k1"});
            let input = [head, claims]
                .map(|part| URL_SAFE_NO_PAD.encode(part.to_string()))
                .join(".");
            let signature = URL_SAFE_NO_PAD.encode(key.sign(input.as_bytes()).to_bytes());
            let token = json!({"access_token": "geheimes-token", "token_type": "Bearer",
                               "id_token": format!("{input}.{signature}")});
            (StatusCode::OK, Json(token))
        }
    };
    let url = serve(
        Router::new()
            .route("/.well-known/openid-configuration", get(discovery))
            .route("/jwks", get(move || async move { Json(json!({"keys": [jwk]})) }))
            .route("/token", post(token)),
    )
    .await;
    *issuer.lock().unwrap() = url.clone();
    let s = Server::new(&[("OIDC_ISSUER", &url), ("OIDC_CLIENT_ID", "ferrofolio")]).await;

    let mut secrets = [
        HOLDER,
        "geheimer-sso-code",
        "guter-sso-code",
        "geheimes-token",
        "geheimes-subject",
        "vera.sso",
        "Konto-von-Vera",
    ]
    .map(str::to_owned)
    .to_vec();
    for (answer, logged) in [
        ("code=geheimer-sso-code", "code exchange failed: invalid_grant"),
        ("error=access_denied", "the provider refused: access_denied"),
        ("error=Konto-von-Vera", "the provider refused: unknown error code"),
        ("code=guter-sso-code", "account created with single sign-on"),
    ] {
        let start = s
            .call(Method::GET, "/api/v1/auth/oidc/start", "", None)
            .await
            .headers;
        let cookie = start[header::SET_COOKIE].to_str().unwrap();
        let cookie = cookie.split(';').next().unwrap();
        let location = url::Url::parse(start[header::LOCATION].to_str().unwrap()).unwrap();
        let param = |name| location.query_pairs().find(|(k, _)| k == name).unwrap().1;
        let state = param("state");
        *nonce.lock().unwrap() = param("nonce").into_owned();
        let callback = format!("/api/v1/auth/oidc/callback?{answer}&state={state}");
        let res = s.call(Method::GET, &callback, cookie, None).await;
        assert_eq!(res.status, 303);
        assert_logged(&[logged]);
        secrets.push(state.into_owned());
        secrets.push(cookie.split('=').nth(1).unwrap().to_owned());
    }
    assert_not_logged(&secrets.iter().map(String::as_str).collect::<Vec<_>>());
}

#[tokio::test]
async fn price_errors_are_logged_without_what_the_depot_holds() {
    // Knows the price, but its history quotes the instrument.
    let url = serve(
        Router::new()
            .route(
                "/data/price_information/single",
                get(|| async {
                    Json(json!({"isin": ISIN, "lastPrice": 125.4, "tradedInPercent": false,
                                "timestampLastPrice": chrono::Utc::now().to_rfc3339(),
                                "currency": {"originalValue": "EUR"}}))
                }),
            )
            .route(
                "/tradingview/symbols",
                get(|| async { Json(json!({"name": ISIN, "currency_code": "EUR"})) }),
            )
            .route(
                "/tradingview/history",
                get(|| async { Json(json!({"s": "ok", "t": ISIN})) }),
            ),
    )
    .await;
    let s = Server::new(&[
        ("QUOTES_PROVIDERS", "yahoo,boerse_frankfurt"),
        ("QUOTES_BOERSE_FRANKFURT_URL", &url),
        ("QUOTES_YAHOO_URL", "http://127.0.0.1:1"),
        ("QUOTES_HISTORY_DAYS", "30"),
    ])
    .await;
    let (session, password) = s.sign_up("vera.depot").await;
    let portfolio = s.portfolio(&session).await;
    let account = json!({"name": "Geheimdepot", "kind": "brokerage", "currency": "EUR"});
    let account = s
        .ok(
            Method::POST,
            &format!("{portfolio}/accounts"),
            &session,
            Some(account),
        )
        .await;
    let holding = json!({"name": "Geheimfonds", "asset_class": "etf", "isin": ISIN, "quantity": "7", "price_mode": "auto"});
    let holdings = format!(
        "{portfolio}/accounts/{}/holdings",
        account["id"].as_str().unwrap()
    );
    s.ok(Method::POST, &holdings, &session, Some(holding)).await;

    let (instrument,): (String,) = sqlx::query_as("SELECT id FROM instruments")
        .fetch_one(&s.state.db)
        .await
        .unwrap();
    assert_logged(&["no price history", &instrument, "provider failed, trying next"]);
    assert_not_logged(&[
        "vera.depot",
        &password,
        &session,
        "Geheimdepot",
        "Geheimfonds",
        ISIN,
    ]);
}
