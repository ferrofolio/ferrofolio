//! Bank sync against a mocked Enable Banking API.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use http_body_util::BodyExt;
use rsa::pkcs8::EncodePrivateKey;
use serde_json::{Value, json};
use tower::ServiceExt;

use ferrofolio_server::{Config, app, db};

const IBAN: &str = "DE89370400440532013000";

#[derive(Default)]
struct Mock {
    /// `state` of the last login started.
    state: Option<String>,
    /// PSU user agent of each balance read (`None`: background).
    psu: Vec<Option<String>>,
    deleted: Vec<String>,
    rate_limited: bool,
    /// Holds a login start back: notifies the first, then waits for the
    /// second, so a test can change things meanwhile.
    hold_auth: Option<Arc<(tokio::sync::Notify, tokio::sync::Notify)>>,
}

type Shared = Arc<Mutex<Mock>>;

fn authorized(headers: &HeaderMap) -> bool {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .is_some_and(|jwt| jwt.split('.').count() == 3)
}

/// The `kid` of the request's JWT: the application id.
fn kid(headers: &HeaderMap) -> Option<String> {
    use base64::Engine;
    let jwt = headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")?;
    let head = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(jwt.split('.').next()?)
        .ok()?;
    let head: Value = serde_json::from_slice(&head).ok()?;
    head["kid"].as_str().map(str::to_owned)
}

async fn application(headers: HeaderMap) -> impl IntoResponse {
    if !matches!(kid(&headers).as_deref(), Some("app-1" | "app-2")) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "UNAUTHORIZED", "message": "bad jwt"})),
        )
            .into_response();
    }
    Json(json!({
        "name": "My ferrofolio",
        "environment": "PRODUCTION",
        "active": true,
        "redirect_urls": ["https://finanzen.example/api/v1/connections/enable-banking/callback"]
    }))
    .into_response()
}

async fn aspsps(headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> impl IntoResponse {
    if !authorized(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    assert_eq!(q.get("country").map(String::as_str), Some("DE"));
    Json(json!({"aspsps": [
        {"name": "Testbank", "country": "DE", "maximum_consent_validity": 90 * 86_400},
        {"name": "Andere Bank", "country": "DE"}
    ]}))
    .into_response()
}

async fn auth(State(m): State<Shared>, Json(body): Json<Value>) -> impl IntoResponse {
    assert_eq!(body["aspsp"]["name"], "Testbank");
    assert!(
        body["redirect_url"]
            .as_str()
            .unwrap()
            .ends_with("/api/v1/connections/enable-banking/callback")
    );
    let hold = {
        let mut m = m.lock().unwrap();
        m.state = Some(body["state"].as_str().unwrap().to_owned());
        m.hold_auth.clone()
    };
    if let Some(hold) = hold {
        hold.0.notify_one();
        hold.1.notified().await;
    }
    Json(json!({"url": "https://bank.example/login", "authorization_id": "a1"}))
}

async fn sessions(Json(body): Json<Value>) -> impl IntoResponse {
    assert_eq!(body["code"], "the-code");
    Json(json!({
        "session_id": "s1",
        "access": {"valid_until": "2099-01-01T00:00:00Z"},
        "accounts": [
            {"uid": "acc-giro", "account_id": {"iban": IBAN}, "name": "Girokonto", "currency": "EUR", "cash_account_type": "CACC"},
            {"uid": "acc-tg", "account_id": {"iban": "DE02120300000000202051"}, "product": "Tagesgeld", "currency": "EUR", "cash_account_type": "SVGS"}
        ]
    }))
}

async fn balances(State(m): State<Shared>, headers: HeaderMap, Path(uid): Path<String>) -> impl IntoResponse {
    let mut m = m.lock().unwrap();
    if m.rate_limited {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({"error": "ASPSP_RATE_LIMIT_EXCEEDED", "message": "limit"})),
        )
            .into_response();
    }
    m.psu.push(
        headers
            .get("psu-user-agent")
            .map(|v| v.to_str().unwrap().to_owned()),
    );
    let amount = if uid == "acc-giro" { "2345.67" } else { "10000.00" };
    Json(json!({"balances": [
        {"balance_amount": {"currency": "EUR", "amount": "1.00"}, "balance_type": "ITAV"},
        {"balance_amount": {"currency": "EUR", "amount": amount}, "balance_type": "CLBD"}
    ]}))
    .into_response()
}

async fn transactions(
    Path(uid): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    assert!(q.contains_key("date_from"));
    let today = chrono::Utc::now().date_naive();
    let day = |n: u64| (today - chrono::Days::new(n)).to_string();
    if uid == "acc-tg" {
        return Json(json!({"transactions": [
            {"entry_reference": "tg-1", "transaction_amount": {"currency": "EUR", "amount": "21.50"},
             "credit_debit_indicator": "CRDT", "status": "BOOK", "booking_date": day(3),
             "remittance_information": ["Zinsgutschrift"]}
        ]}));
    }
    match q.get("continuation_key").map(String::as_str) {
        None => Json(json!({"continuation_key": "page2", "transactions": [
            // Before the account was connected: kept by hand already.
            {"entry_reference": "g-0", "transaction_amount": {"currency": "EUR", "amount": "70"},
             "credit_debit_indicator": "CRDT", "status": "BOOK", "booking_date": day(15),
             "remittance_information": ["Alt"]},
            {"entry_reference": "g-1", "transaction_amount": {"currency": "EUR", "amount": "3000"},
             "credit_debit_indicator": "CRDT", "status": "BOOK", "booking_date": day(10),
             "debtor": {"name": "Arbeitgeber GmbH"}, "remittance_information": ["Gehalt"]},
            {"entry_reference": "g-2", "transaction_amount": {"currency": "EUR", "amount": "-54.20"},
             "credit_debit_indicator": "DBIT", "status": "BOOK", "booking_date": day(5),
             "creditor": {"name": "Supermarkt"}}
        ]})),
        Some(_) => Json(json!({"transactions": [
            // No id: deduplicated by its content; two equal ones stay two.
            {"transaction_amount": {"currency": "EUR", "amount": "9.99"},
             "credit_debit_indicator": "DBIT", "status": "BOOK", "booking_date": day(2),
             "creditor": {"name": "Streaming"}},
            {"transaction_amount": {"currency": "EUR", "amount": "9.99"},
             "credit_debit_indicator": "DBIT", "status": "BOOK", "booking_date": day(2),
             "creditor": {"name": "Streaming"}},
            {"entry_reference": "g-4", "transaction_amount": {"currency": "EUR", "amount": "100"},
             "credit_debit_indicator": "DBIT", "status": "PDNG", "booking_date": day(0)}
        ]})),
    }
}

async fn delete_session(State(m): State<Shared>, Path(id): Path<String>) -> impl IntoResponse {
    m.lock().unwrap().deleted.push(id);
    Json(json!({}))
}

async fn mock(m: Shared) -> String {
    let app = Router::new()
        .route("/application", get(application))
        .route("/aspsps", get(aspsps))
        .route("/auth", post(auth))
        .route("/sessions", post(sessions))
        .route("/sessions/{id}", delete(delete_session))
        .route("/accounts/{uid}/balances", get(balances))
        .route("/accounts/{uid}/transactions", get(transactions))
        .with_state(m);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

struct Server {
    app: Router,
    dir: std::path::PathBuf,
    /// The private key of the user's Enable Banking application.
    pem: String,
    db: sqlx::SqlitePool,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Server {
    async fn new(eb_url: &str) -> Self {
        let key = rsa::RsaPrivateKey::new(&mut rsa::rand_core::OsRng, 2048).unwrap();
        let pem = key.to_pkcs8_pem(rsa::pkcs8::LineEnding::LF).unwrap().to_string();
        let dir = std::env::temp_dir().join(format!("ferrofolio-eb-{}", uuid::Uuid::now_v7()));
        let map: HashMap<String, String> = [
            ("DATA_DIR", dir.to_string_lossy().into_owned()),
            ("QUOTES_PROVIDERS", "off".into()),
            ("FX_RATES", "off".into()),
            ("PUBLIC_URL", "https://finanzen.example".into()),
            ("ENABLE_BANKING_URL", eb_url.into()),
        ]
        .into_iter()
        .map(|(k, v)| (format!("FERROFOLIO_{k}"), v))
        .collect();
        let config = Config::from_lookup(|k| map.get(k).cloned()).unwrap();
        let pool = db::connect(&config).await.unwrap();
        Server {
            app: app::router(config, pool.clone()).unwrap(),
            dir,
            pem,
            db: pool,
        }
    }

    async fn call(
        &self,
        method: Method,
        uri: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (u16, Value, HeaderMap) {
        let mut req = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::USER_AGENT, "TestBrowser/1.0")
            .header("x-forwarded-for", "203.0.113.7");
        if let Some(t) = token {
            req = req.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        let body = match body {
            Some(v) => {
                req = req.header(header::CONTENT_TYPE, "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let res = self.app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
        let status = res.status().as_u16();
        let headers = res.headers().clone();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, body, headers)
    }
}

#[tokio::test]
async fn connect_a_bank_and_sync() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let (_, body, _) = s
        .call(
            Method::POST,
            "/api/v1/auth/signup",
            None,
            Some(json!({"username": "alice", "password": "a long password"})),
        )
        .await;
    let token = body["token"].as_str().unwrap().to_owned();
    let t = Some(token.as_str());
    let (_, system, _) = s.call(Method::GET, "/api/v1/system", None, None).await;
    assert_eq!(system["bank_sync"], true);
    let (_, p, _) = s
        .call(
            Method::POST,
            "/api/v1/portfolios",
            t,
            Some(json!({"name": "Family"})),
        )
        .await;
    let pid = p["id"].as_str().unwrap().to_owned();
    let base = format!("/api/v1/portfolios/{pid}");
    // Tracked by hand so far; the bank's account with this IBAN joins it.
    let (_, giro, _) = s
        .call(
            Method::POST,
            &format!("{base}/accounts"),
            t,
            Some(json!({"name": "Giro", "kind": "checking", "iban": IBAN})),
        )
        .await;
    let giro = giro["id"].as_str().unwrap().to_owned();
    let twelve_days_ago = chrono::Utc::now().date_naive() - chrono::Days::new(12);
    let (status, body, _) = s
        .call(
            Method::POST,
            &format!("{base}/accounts/{giro}/bookings"),
            t,
            Some(json!({"kind": "deposit", "day": twelve_days_ago, "amount": "50", "note": "Bar"})),
        )
        .await;
    assert_eq!(status, 201, "{body}");

    // Each user brings their own Enable Banking application.
    let (status, _, _) = s.call(Method::GET, "/api/v1/banks?country=de", t, None).await;
    assert_eq!(status, 409, "no application yet");
    let (status, setup, _) = s.call(Method::GET, "/api/v1/enable-banking/app", t, None).await;
    assert_eq!(status, 200, "{setup}");
    assert_eq!(
        setup["redirect_url"],
        "https://finanzen.example/api/v1/connections/enable-banking/callback"
    );
    assert_eq!(setup["app"], Value::Null);
    let save = |app_id: &str, key: Option<&str>| json!({"app_id": app_id, "private_key": key});
    let (status, body, _) = s
        .call(
            Method::PUT,
            "/api/v1/enable-banking/app",
            t,
            Some(save("app-x", Some(&s.pem))),
        )
        .await;
    assert_eq!(status, 422, "Enable Banking refuses another id: {body}");
    let cert = "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n";
    let (status, body, _) = s
        .call(
            Method::PUT,
            "/api/v1/enable-banking/app",
            t,
            Some(save("app-1", Some(cert))),
        )
        .await;
    assert_eq!(status, 422);
    assert!(body.to_string().contains("certificate"), "{body}");
    let (status, _, _) = s
        .call(
            Method::PUT,
            "/api/v1/enable-banking/app",
            t,
            Some(save("app-1", None)),
        )
        .await;
    assert_eq!(status, 422, "no key saved yet");
    let (status, app, _) = s
        .call(
            Method::PUT,
            "/api/v1/enable-banking/app",
            t,
            Some(save(" app-1 ", Some(&s.pem))),
        )
        .await;
    assert_eq!(status, 200, "{app}");
    assert_eq!(app["app_id"], "app-1");
    assert_eq!(app["name"], "My ferrofolio");
    assert_eq!(app["redirect_registered"], true);
    assert!(app.get("private_key").is_none());
    // Checking again keeps the saved key.
    let (status, _, _) = s
        .call(
            Method::PUT,
            "/api/v1/enable-banking/app",
            t,
            Some(save("app-1", None)),
        )
        .await;
    assert_eq!(status, 200);

    // The application changes while a login starts: the login is refused,
    // since it was started with the old one.
    let hold = Arc::new((tokio::sync::Notify::new(), tokio::sync::Notify::new()));
    m.lock().unwrap().hold_auth = Some(hold.clone());
    let connections = format!("{base}/connections");
    let start = s.call(
        Method::POST,
        &connections,
        t,
        Some(json!({"bank_name": "Testbank", "country": "DE"})),
    );
    let swap = async {
        hold.0.notified().await;
        sqlx::query("UPDATE enable_banking_apps SET app_id = 'app-2'")
            .execute(&s.db)
            .await
            .unwrap();
        hold.1.notify_one();
    };
    let ((status, body, _), ()) = tokio::join!(start, swap);
    assert_eq!(status, 409, "{body}");
    m.lock().unwrap().hold_auth = None;
    sqlx::query("UPDATE enable_banking_apps SET app_id = 'app-1'")
        .execute(&s.db)
        .await
        .unwrap();

    let (status, banks, _) = s.call(Method::GET, "/api/v1/banks?country=de", t, None).await;
    assert_eq!(status, 200, "{banks}");
    assert_eq!(banks[0]["name"], "Andere Bank");
    assert_eq!(banks[1]["max_consent_days"], 90);

    let (status, started, _) = s
        .call(
            Method::POST,
            &format!("{base}/connections"),
            t,
            Some(json!({"bank_name": "Testbank", "country": "DE", "return_to": "/#/portfolio/x/konten"})),
        )
        .await;
    assert_eq!(status, 201, "{started}");
    assert_eq!(started["url"], "https://bank.example/login");
    let unknown = s
        .call(
            Method::POST,
            &format!("{base}/connections"),
            t,
            Some(json!({"bank_name": "Gibt es nicht", "country": "DE"})),
        )
        .await;
    assert_eq!(unknown.0, 404);
    // Pending connections are not listed.
    let (_, list, _) = s.call(Method::GET, &format!("{base}/connections"), t, None).await;
    assert_eq!(list.as_array().unwrap().len(), 0);
    // A login in progress already binds the application.
    let (status, body, _) = s
        .call(
            Method::PUT,
            "/api/v1/enable-banking/app",
            t,
            Some(json!({"app_id": "app-2", "private_key": s.pem})),
        )
        .await;
    assert_eq!(status, 409, "{body}");

    // A made-up state goes nowhere.
    let (status, _, headers) = s
        .call(
            Method::GET,
            "/api/v1/connections/enable-banking/callback?code=x&state=forged",
            None,
            None,
        )
        .await;
    assert_eq!(status, 303);
    assert!(
        headers[header::LOCATION]
            .to_str()
            .unwrap()
            .contains("bank_error=expired")
    );

    let state = m.lock().unwrap().state.clone().unwrap();
    let callback = format!("/api/v1/connections/enable-banking/callback?code=the-code&state={state}");
    let (status, _, headers) = s.call(Method::GET, &callback, None, None).await;
    assert_eq!(status, 303);
    let location = headers[header::LOCATION].to_str().unwrap().to_owned();
    assert!(
        location.starts_with("https://finanzen.example/#/portfolio/x/konten?bank=connected&connection="),
        "{location}"
    );
    // Used up.
    let (_, _, headers) = s.call(Method::GET, &callback, None, None).await;
    assert!(
        headers[header::LOCATION]
            .to_str()
            .unwrap()
            .contains("bank_error=expired")
    );

    let (_, list, _) = s.call(Method::GET, &format!("{base}/connections"), t, None).await;
    assert_eq!(list.as_array().unwrap().len(), 1, "{list}");
    let connection = &list[0];
    assert!(location.ends_with(connection["id"].as_str().unwrap()));
    assert_eq!(connection["status"], "active");
    assert_eq!(connection["bank_name"], "Testbank");
    let linked: Vec<&str> = connection["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["account_id"].as_str().unwrap())
        .collect();
    assert!(linked.contains(&giro.as_str()), "matched by IBAN");
    let (_, accounts, _) = s.call(Method::GET, &format!("{base}/accounts"), t, None).await;
    let accounts = accounts.as_array().unwrap();
    assert_eq!(accounts.len(), 2);
    let tagesgeld = accounts.iter().find(|a| a["name"] == "Tagesgeld").unwrap();
    assert_eq!(tagesgeld["kind"], "savings");
    assert_eq!(tagesgeld["institution"], "Testbank");

    // A sync by the user, with their user agent. The first sync after the
    // login may run at the same time; bookings are counted once either way.
    let cid = connection["id"].as_str().unwrap().to_owned();
    let (status, report, _) = s
        .call(Method::POST, &format!("{base}/connections/{cid}/sync"), t, None)
        .await;
    assert_eq!(status, 200, "{report}");
    assert_eq!(report["accounts"], 2);
    assert_eq!(report["balances"], 2);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let (_, again, _) = s
        .call(Method::POST, &format!("{base}/connections/{cid}/sync"), t, None)
        .await;
    assert_eq!(again["bookings"], 0, "nothing new on the second read");
    assert!(
        m.lock()
            .unwrap()
            .psu
            .iter()
            .any(|ua| ua.as_deref() == Some("TestBrowser/1.0"))
    );

    let (_, giro_account, _) = s
        .call(Method::GET, &format!("{base}/accounts/{giro}"), t, None)
        .await;
    assert_eq!(
        giro_account["balance"]["amount"]["amount"], "2345.67",
        "CLBD wins"
    );
    assert_eq!(giro_account["balance"]["source"], "enable_banking");
    let (_, bookings, _) = s
        .call(Method::GET, &format!("{base}/accounts/{giro}/bookings"), t, None)
        .await;
    let bookings = bookings.as_array().unwrap();
    // The one by hand, four booked by the bank; the pending one and the one
    // before the hand-kept booking are left out.
    assert_eq!(bookings.len(), 5, "{bookings:?}");
    assert!(!bookings.iter().any(|b| b["note"] == "Alt"));
    assert_eq!(
        bookings
            .iter()
            .filter(|b| b["counterparty"] == "Streaming")
            .count(),
        2
    );
    let salary = bookings.iter().find(|b| b["note"] == "Gehalt").unwrap();
    assert_eq!(salary["kind"], "deposit");
    assert_eq!(salary["counterparty"], "Arbeitgeber GmbH");
    let shop = bookings
        .iter()
        .find(|b| b["counterparty"] == "Supermarkt")
        .unwrap();
    assert_eq!(shop["kind"], "withdrawal");
    assert_eq!(shop["amount"]["amount"], "54.2");
    let tg = tagesgeld["id"].as_str().unwrap();
    let (_, interest, _) = s
        .call(Method::GET, &format!("{base}/accounts/{tg}/interest"), t, None)
        .await;
    assert_eq!(
        interest["received"]["amount"], "21.5",
        "interest recognised: {interest}"
    );

    // Rate limit: the connection pauses and says why.
    m.lock().unwrap().rate_limited = true;
    let (status, _, _) = s
        .call(Method::POST, &format!("{base}/connections/{cid}/sync"), t, None)
        .await;
    assert_eq!(status, 502);
    let (_, list, _) = s.call(Method::GET, &format!("{base}/connections"), t, None).await;
    assert!(list[0]["paused_until"].is_string());
    assert!(list[0]["last_error"].as_str().unwrap().contains("rate limit"));

    // Another application cannot take over connections made with this one.
    let (status, body, _) = s
        .call(
            Method::PUT,
            "/api/v1/enable-banking/app",
            t,
            Some(json!({"app_id": "app-2", "private_key": s.pem})),
        )
        .await;
    assert_eq!(status, 409, "{body}");

    // Disconnecting ends the session at the bank and keeps the accounts.
    let (status, _, _) = s
        .call(Method::DELETE, &format!("{base}/connections/{cid}"), t, None)
        .await;
    assert_eq!(status, 204);
    assert_eq!(m.lock().unwrap().deleted, vec!["s1".to_owned()]);
    let (_, accounts, _) = s.call(Method::GET, &format!("{base}/accounts"), t, None).await;
    assert_eq!(accounts.as_array().unwrap().len(), 2);

    // Removing the application removes its key.
    let (status, _, _) = s
        .call(Method::DELETE, "/api/v1/enable-banking/app", t, None)
        .await;
    assert_eq!(status, 204);
    let (_, setup, _) = s.call(Method::GET, "/api/v1/enable-banking/app", t, None).await;
    assert_eq!(setup["app"], Value::Null);
}

fn days_ago(n: u64) -> String {
    (chrono::Utc::now().date_naive() - chrono::Days::new(n)).to_string()
}

/// A user with a portfolio, about to connect the test bank.
struct Customer {
    token: String,
    base: String,
}

impl Server {
    async fn ok(&self, method: Method, uri: &str, token: Option<&str>, body: Option<Value>) -> Value {
        let (status, body, _) = self.call(method, uri, token, body).await;
        assert!((200..300).contains(&status), "{uri}: {status} {body}");
        body
    }

    async fn customer(&self) -> Customer {
        let login = json!({"username": "alice", "password": "a long password"});
        let body = self
            .ok(Method::POST, "/api/v1/auth/signup", None, Some(login))
            .await;
        let token = body["token"].as_str().unwrap().to_owned();
        let p = self
            .ok(
                Method::POST,
                "/api/v1/portfolios",
                Some(&token),
                Some(json!({"name": "Family"})),
            )
            .await;
        let base = format!("/api/v1/portfolios/{}", p["id"].as_str().unwrap());
        Customer { token, base }
    }

    /// Connects the bank and waits for the first sync; returns the
    /// connection's id.
    async fn connect_bank(&self, m: &Shared, c: &Customer) -> String {
        let t = Some(c.token.as_str());
        let app = json!({"app_id": "app-1", "private_key": self.pem});
        self.ok(Method::PUT, "/api/v1/enable-banking/app", t, Some(app))
            .await;
        let connections = format!("{}/connections", c.base);
        let bank = json!({"bank_name": "Testbank", "country": "DE"});
        self.ok(Method::POST, &connections, t, Some(bank)).await;
        let state = m.lock().unwrap().state.clone().unwrap();
        let callback = format!("/api/v1/connections/enable-banking/callback?code=the-code&state={state}");
        self.call(Method::GET, &callback, None, None).await;
        for _ in 0..100 {
            let list = self.ok(Method::GET, &connections, t, None).await;
            if list[0]["last_sync_at"].is_string() {
                return list[0]["id"].as_str().unwrap().to_owned();
            }
            assert_eq!(list[0]["last_error"], Value::Null);
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("the first sync did not finish");
    }

    async fn account(&self, c: &Customer, name: &str) -> String {
        let accounts = self
            .ok(Method::GET, &format!("{}/accounts", c.base), Some(&c.token), None)
            .await;
        let found = accounts.as_array().unwrap().iter().find(|a| a["name"] == name);
        found.unwrap()["id"].as_str().unwrap().to_owned()
    }

    /// Day and value of each point of a history.
    async fn history(&self, c: &Customer, path: &str) -> Vec<(String, String)> {
        let uri = format!("{}{path}/history", c.base);
        let history = self.ok(Method::GET, &uri, Some(&c.token), None).await;
        let text = |v: &Value| v.as_str().unwrap().to_owned();
        history["points"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| (text(&p["day"]), text(&p["value"])))
            .collect()
    }
}

fn value_on(history: &[(String, String)], day: String) -> Option<&str> {
    history.iter().find(|p| p.0 == day).map(|p| p.1.as_str())
}

#[tokio::test]
async fn the_first_sync_gives_the_charts_a_history() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    s.connect_bank(&m, &c).await;

    let giro = s.account(&c, "Girokonto").await;
    let giro = s.history(&c, &format!("/accounts/{giro}")).await;
    assert_eq!(giro.len(), 91, "one closing balance a day: {giro:?}");
    assert_eq!(giro[0].0, days_ago(90));
    assert_eq!(value_on(&giro, days_ago(0)), Some("2345.67"));
    assert_eq!(value_on(&giro, days_ago(2)), Some("2345.67"));
    assert_eq!(value_on(&giro, days_ago(3)), Some("2365.65"));
    assert_eq!(value_on(&giro, days_ago(10)), Some("2419.85"));
    assert_eq!(value_on(&giro, days_ago(11)), Some("-580.15"));
    assert_eq!(value_on(&giro, days_ago(90)), Some("-650.15"));

    let savings = s.account(&c, "Tagesgeld").await;
    let savings = s.history(&c, &format!("/accounts/{savings}")).await;
    assert_eq!(value_on(&savings, days_ago(90)), Some("9978.5"));

    let net_worth = s.history(&c, "").await;
    assert_eq!(net_worth.len(), 91);
    assert_eq!(value_on(&net_worth, days_ago(90)), Some("9328.35"));
    assert_eq!(value_on(&net_worth, days_ago(0)), Some("12345.67"));
}

/// Giro, kept by hand before the bank is connected.
async fn giro_by_hand(s: &Server, c: &Customer, balances: &[(u64, &str)]) -> String {
    let t = Some(c.token.as_str());
    let account = json!({"name": "Giro", "kind": "checking", "iban": IBAN});
    let giro = s
        .ok(Method::POST, &format!("{}/accounts", c.base), t, Some(account))
        .await;
    let giro = format!("/accounts/{}", giro["id"].as_str().unwrap());
    let uri = format!("{}{giro}/balances", c.base);
    for (day, amount) in balances {
        let balance = json!({"as_of": days_ago(*day), "amount": amount});
        s.ok(Method::POST, &uri, t, Some(balance)).await;
    }
    giro
}

#[tokio::test]
async fn the_first_sync_keeps_what_was_recorded_by_hand() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    let giro = giro_by_hand(&s, &c, &[(200, "1000"), (5, "2300")]).await;
    let booking = json!({"kind": "deposit", "day": days_ago(12), "amount": "50"});
    let bookings = format!("{}{giro}/bookings", c.base);
    s.ok(Method::POST, &bookings, Some(&c.token), Some(booking)).await;

    s.connect_bank(&m, &c).await;

    let expected = [
        (200, "1000"),
        // From the day the bank's bookings start.
        (11, "-580.15"),
        (10, "2419.85"),
        (9, "2419.85"),
        (8, "2419.85"),
        (7, "2419.85"),
        (6, "2419.85"),
        (5, "2300"),
        (4, "2365.65"),
        (3, "2365.65"),
        (2, "2345.67"),
        (1, "2345.67"),
        (0, "2345.67"),
    ]
    .map(|(n, value)| (days_ago(n), value.to_owned()));
    assert_eq!(s.history(&c, &giro).await, expected);
}

#[tokio::test]
async fn accounts_synced_by_an_older_version_get_their_history() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    let giro = giro_by_hand(&s, &c, &[(200, "1000")]).await;
    let connection = s.connect_bank(&m, &c).await;
    for sql in [
        "DELETE FROM balances WHERE source = 'calculated'",
        "UPDATE bank_accounts SET history_done = 0",
    ] {
        sqlx::query(sql).execute(&s.db).await.unwrap();
    }
    assert_eq!(s.history(&c, &giro).await.len(), 2);

    let sync = format!("{}/connections/{connection}/sync", c.base);
    s.ok(Method::POST, &sync, Some(&c.token), None).await;

    let history = s.history(&c, &giro).await;
    assert_eq!(history.len(), 92);
    assert_eq!(value_on(&history, days_ago(90)), Some("-650.15"));
}

#[tokio::test]
async fn a_calculated_balance_can_be_deleted_and_replaced_by_a_statement() {
    use base64::Engine;
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    let t = Some(c.token.as_str());
    let connection = s.connect_bank(&m, &c).await;
    let savings = format!("/accounts/{}", s.account(&c, "Tagesgeld").await);
    let balances = format!("{}{savings}/balances", c.base);
    let list = s.ok(Method::GET, &balances, t, None).await;
    let oldest = list.as_array().unwrap().last().unwrap();
    assert_eq!(oldest["as_of"], days_ago(90));
    assert_eq!(oldest["source"], "calculated");
    let oldest = format!("{balances}/{}", oldest["id"].as_str().unwrap());
    s.ok(Method::DELETE, &oldest, t, None).await;

    let csv = format!("Datum;Betrag;Saldo\n{};5,00;9.000,00\n", days_ago(40));
    let file = base64::engine::general_purpose::STANDARD.encode(csv);
    for dry_run in [true, false] {
        let body = json!({"target": "bookings", "content": file, "dry_run": dry_run});
        let import = format!("{}{savings}/import", c.base);
        let report = s.ok(Method::POST, &import, t, Some(body)).await;
        assert_eq!(report["balances"], 1, "dry run {dry_run}: {report}");
    }
    let sync = format!("{}/connections/{connection}/sync", c.base);
    s.ok(Method::POST, &sync, t, None).await;
    // The consent is renewed.
    s.connect_bank(&m, &c).await;

    let history = s.history(&c, &savings).await;
    assert_eq!(history.len(), 90);
    assert_eq!(value_on(&history, days_ago(90)), None);
    assert_eq!(value_on(&history, days_ago(40)), Some("9000"));
}

#[test]
fn enable_banking_settings_are_checked() {
    let config = |pairs: &[(&str, &str)]| {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (format!("FERROFOLIO_{k}"), (*v).to_owned()))
            .collect();
        Config::from_lookup(|k| map.get(k).cloned())
    };
    let default = config(&[]).unwrap();
    assert_eq!(
        default.enable_banking.sync_interval,
        Some(std::time::Duration::from_secs(6 * 3600))
    );
    assert!(
        config(&[("ENABLE_BANKING_SYNC", "off")])
            .unwrap()
            .enable_banking
            .sync_interval
            .is_none()
    );
    assert!(config(&[("ENABLE_BANKING_SYNC", "30m")]).is_err());
    assert!(config(&[("ENABLE_BANKING_URL", "http://eb.example")]).is_err());
    assert!(config(&[("ENABLE_BANKING_URL", "http://127.0.0.1:9000")]).is_ok());
}
