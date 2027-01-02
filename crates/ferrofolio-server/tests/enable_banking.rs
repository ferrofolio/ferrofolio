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

use ferrofolio_server::{Config, app, db, enable_banking};

mod stored;

const IBAN: &str = "DE89370400440532013000";

#[derive(Default)]
struct Mock {
    /// `state` of the last login started.
    state: Option<String>,
    /// PSU user agent of each balance read (`None`: background).
    psu: Vec<Option<String>>,
    deleted: Vec<String>,
    /// Application and session of each ended session.
    ended_with: Vec<(String, String)>,
    /// Answers the end of a session with this error instead.
    end_error: Option<(StatusCode, &'static str)>,
    /// Holds back the next end of a session, like `hold_auth`.
    hold_end: Option<Arc<(tokio::sync::Notify, tokio::sync::Notify)>>,
    /// The consent was revoked at the bank.
    revoked: bool,
    /// Account and `date_from` of each bookings read; `None`: everything.
    reads: Vec<(String, Option<String>)>,
    /// Refuses to read everything.
    no_longest: bool,
    rate_limited: bool,
    /// The rate limit is reached between the balance and the bookings.
    bookings_limited: bool,
    /// Holds a login start back: notifies the first, then waits for the
    /// second, so a test can change things meanwhile.
    hold_auth: Option<Arc<(tokio::sync::Notify, tokio::sync::Notify)>>,
    /// Holds the end of a login back in the same way.
    hold_session: Option<Arc<(tokio::sync::Notify, tokio::sync::Notify)>>,
    /// Holds back the next bookings read in the same way.
    hold_read: Option<Arc<(tokio::sync::Notify, tokio::sync::Notify)>>,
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

async fn sessions(State(m): State<Shared>, Json(body): Json<Value>) -> impl IntoResponse {
    assert_eq!(body["code"], "the-code");
    let hold = m.lock().unwrap().hold_session.clone();
    if let Some(hold) = hold {
        hold.0.notify_one();
        hold.1.notified().await;
    }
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
    if m.revoked {
        let revoked = Json(json!({"error": "REVOKED_SESSION", "message": "revoked"}));
        return (StatusCode::UNAUTHORIZED, revoked).into_response();
    }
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
    State(m): State<Shared>,
    Path(uid): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    let longest = q.get("strategy").map(String::as_str) == Some("longest");
    assert_ne!(longest, q.contains_key("date_from"), "{q:?}");
    let first_page = !q.contains_key("continuation_key");
    let hold = m.lock().unwrap().hold_read.take();
    if let Some(hold) = hold {
        hold.0.notify_one();
        hold.1.notified().await;
    }
    {
        let mut m = m.lock().unwrap();
        if first_page {
            m.reads.push((uid.clone(), q.get("date_from").cloned()));
        }
        if m.bookings_limited {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({"error": "ASPSP_RATE_LIMIT_EXCEEDED", "message": "limit"})),
            )
                .into_response();
        }
        if longest && m.no_longest {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": "ASPSP_ERROR", "message": "not today"})),
            )
                .into_response();
        }
        if q.get("date_from").is_some_and(|from| *from < days_ago(90)) {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({"error": "WRONG_TRANSACTIONS_PERIOD", "message": "too long ago"})),
            )
                .into_response();
        }
    }
    if uid == "acc-tg" {
        return Json(json!({"transactions": [
            {"entry_reference": "tg-1", "transaction_amount": {"currency": "EUR", "amount": "21.50"},
             "credit_debit_indicator": "CRDT", "status": "BOOK", "booking_date": days_ago(3),
             "remittance_information": ["Zinsgutschrift"]}
        ]}))
        .into_response();
    }
    if first_page {
        let mut page = json!({"continuation_key": "page2", "transactions": [
            // Before the account was connected: kept by hand already.
            {"entry_reference": "g-0", "transaction_amount": {"currency": "EUR", "amount": "70"},
             "credit_debit_indicator": "CRDT", "status": "BOOK", "booking_date": days_ago(15),
             "remittance_information": ["Alt"]},
            {"entry_reference": "g-1", "transaction_amount": {"currency": "EUR", "amount": "3000"},
             "credit_debit_indicator": "CRDT", "status": "BOOK", "booking_date": days_ago(10),
             "debtor": {"name": "Arbeitgeber GmbH"}, "remittance_information": ["Gehalt"]},
            {"entry_reference": "g-2", "transaction_amount": {"currency": "EUR", "amount": "-54.20"},
             "credit_debit_indicator": "DBIT", "status": "BOOK", "booking_date": days_ago(5),
             "creditor": {"name": "Supermarkt"}}
        ]});
        if longest {
            // The first booking of the account, which was empty before.
            page["transactions"].as_array_mut().unwrap().push(json!(
                {"entry_reference": "g-first", "transaction_amount": {"currency": "EUR", "amount": "650.15"},
                 "credit_debit_indicator": "DBIT", "status": "BOOK", "booking_date": days_ago(400),
                 "remittance_information": ["Erste Buchung"]}
            ));
        }
        return Json(page).into_response();
    }
    Json(json!({"transactions": [
        // No id: deduplicated by its content; two equal ones stay two.
        {"transaction_amount": {"currency": "EUR", "amount": "9.99"},
         "credit_debit_indicator": "DBIT", "status": "BOOK", "booking_date": days_ago(2),
         "creditor": {"name": "Streaming"}},
        {"transaction_amount": {"currency": "EUR", "amount": "9.99"},
         "credit_debit_indicator": "DBIT", "status": "BOOK", "booking_date": days_ago(2),
         "creditor": {"name": "Streaming"}},
        {"entry_reference": "g-4", "transaction_amount": {"currency": "EUR", "amount": "100"},
         "credit_debit_indicator": "DBIT", "status": "PDNG", "booking_date": days_ago(0)}
    ]}))
    .into_response()
}

async fn delete_session(
    State(m): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> impl IntoResponse {
    let hold = m.lock().unwrap().hold_end.take();
    if let Some(hold) = hold {
        hold.0.notify_one();
        hold.1.notified().await;
    }
    let mut m = m.lock().unwrap();
    if let Some((status, code)) = m.end_error {
        return (status, Json(json!({"error": code, "message": "no"}))).into_response();
    }
    m.ended_with.push((kid(&headers).unwrap(), id.clone()));
    m.deleted.push(id);
    Json(json!({})).into_response()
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
        let key = rsa::PrivateKey::new(&mut rand::rng(), 2048).unwrap();
        let pem = key.to_pkcs8_pem(rsa::pkcs8::LineEnding::LF).unwrap().to_string();
        let dir = std::env::temp_dir().join(format!("ferrofolio-eb-{}", uuid::Uuid::now_v7()));
        let config = Self::config(
            &dir,
            &[
                ("PUBLIC_URL", "https://finanzen.example"),
                ("ENABLE_BANKING_URL", eb_url),
            ],
        );
        let pool = db::connect(&config).await.unwrap();
        Server {
            app: app::router(config, pool.clone()).unwrap(),
            dir,
            pem,
            db: pool,
        }
    }

    fn config(dir: &std::path::Path, vars: &[(&str, &str)]) -> Config {
        let map: HashMap<String, String> = [
            ("DATA_DIR", dir.to_str().unwrap()),
            ("QUOTES_PROVIDERS", "off"),
            ("FX_RATES", "off"),
        ]
        .iter()
        .chain(vars)
        .map(|(k, v)| (format!("FERROFOLIO_{k}"), (*v).to_owned()))
        .collect();
        Config::from_lookup(|k| map.get(k).cloned()).unwrap()
    }

    /// Restarts the server without `FERROFOLIO_PUBLIC_URL`.
    fn turn_bank_sync_off(&mut self) {
        let config = Self::config(&self.dir, &[]);
        self.app = app::router(config, self.db.clone()).unwrap();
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
            Some(json!({"username": "alice", "password": "correct horse battery"})),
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
    let huge = format!("{}{}", s.pem, "A".repeat(8 * 1024));
    let (status, body, _) = s
        .call(
            Method::PUT,
            "/api/v1/enable-banking/app",
            t,
            Some(save("app-1", Some(&huge))),
        )
        .await;
    assert_eq!(status, 422);
    assert!(body.to_string().contains("too large"), "{body}");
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
            Some(json!({"bank_name": "Testbank", "country": "DE", "return_to": "/#/portfolio/x/accounts"})),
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
        location.starts_with("https://finanzen.example/#/portfolio/x/accounts?bank=connected&connection="),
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
    let (status, body, _) = s
        .call(Method::DELETE, &format!("{base}/connections/{cid}"), t, None)
        .await;
    assert_eq!((status, body), (200, json!({"open_consents": []})));
    assert_eq!(m.lock().unwrap().deleted, vec!["s1".to_owned()]);
    let (_, accounts, _) = s.call(Method::GET, &format!("{base}/accounts"), t, None).await;
    assert_eq!(accounts.as_array().unwrap().len(), 2);

    // Removing the application removes its key.
    let (status, body, _) = s
        .call(Method::DELETE, "/api/v1/enable-banking/app", t, None)
        .await;
    assert_eq!((status, body), (200, json!({"open_consents": []})));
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
        let login = json!({"username": "alice", "password": "correct horse battery"});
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

    /// Starts connecting the bank; returns where the bank sends the browser
    /// after the login.
    async fn log_in_at_bank(&self, m: &Shared, c: &Customer) -> String {
        let t = Some(c.token.as_str());
        let app = json!({"app_id": "app-1", "private_key": self.pem});
        self.ok(Method::PUT, "/api/v1/enable-banking/app", t, Some(app))
            .await;
        let bank = json!({"bank_name": "Testbank", "country": "DE"});
        self.ok(Method::POST, &format!("{}/connections", c.base), t, Some(bank))
            .await;
        let state = m.lock().unwrap().state.clone().unwrap();
        format!("/api/v1/connections/enable-banking/callback?code=the-code&state={state}")
    }

    /// Connects the bank and waits for the first sync; returns the
    /// connection's id.
    async fn connect_bank(&self, m: &Shared, c: &Customer) -> String {
        let t = Some(c.token.as_str());
        let connections = format!("{}/connections", c.base);
        let callback = self.log_in_at_bank(m, c).await;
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

    /// 90 days of bookings, but only today's balance.
    async fn as_an_older_version_left_it(&self) {
        for sql in [
            "DELETE FROM balances WHERE source = 'calculated'",
            "DELETE FROM bookings WHERE note = 'Erste Buchung'",
            "UPDATE bank_accounts SET history_done = 0, history_complete = 0",
            "UPDATE bank_connections SET created_at = strftime('%Y-%m-%dT%H:%M:%fZ', created_at, '-2 hours')",
        ] {
            sqlx::query(sql).execute(&self.db).await.unwrap();
        }
    }

    /// Dates the bank's balances back, but not the bookings.
    async fn balances_were_read_earlier(&self, secs: u64) {
        let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM balances WHERE source = 'enable_banking'")
            .fetch_all(&self.db)
            .await
            .unwrap();
        for id in ids {
            let read = uuid::Uuid::parse_str(&id).unwrap().get_timestamp().unwrap();
            let earlier = uuid::Timestamp::from_unix(uuid::NoContext, read.to_unix().0 - secs, 0);
            sqlx::query("UPDATE balances SET id = ? WHERE id = ?")
                .bind(uuid::Uuid::new_v7(earlier).to_string())
                .bind(id)
                .execute(&self.db)
                .await
                .unwrap();
        }
    }

    /// The path of the account with this name, below the portfolio.
    async fn path_to(&self, c: &Customer, name: &str) -> String {
        let accounts = self
            .ok(Method::GET, &format!("{}/accounts", c.base), Some(&c.token), None)
            .await;
        let found = accounts.as_array().unwrap().iter().find(|a| a["name"] == name);
        format!("/accounts/{}", found.unwrap()["id"].as_str().unwrap())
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

/// The `date_from` of each read of the current account's bookings.
fn giro_reads(m: &Shared) -> Vec<Option<String>> {
    let m = m.lock().unwrap();
    let giro = m.reads.iter().filter(|(uid, _)| uid == "acc-giro");
    giro.map(|(_, from)| from.clone()).collect()
}

#[tokio::test]
async fn a_bank_can_be_connected_while_another_one_is_stored() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    let callback = s.log_in_at_bank(&m, &c).await;
    let hold = Arc::new((tokio::sync::Notify::new(), tokio::sync::Notify::new()));
    m.lock().unwrap().hold_session = Some(hold.clone());

    let connect = s.call(Method::GET, &callback, None, None);
    let other_sync = async {
        hold.0.notified().await;
        let mut tx = s.db.begin().await.unwrap();
        sqlx::query("UPDATE portfolios SET name = name")
            .execute(&mut *tx)
            .await
            .unwrap();
        hold.1.notify_one();
        // Long enough for the callback to reach the database.
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        tx.commit().await.unwrap();
    };
    let ((status, _, headers), ()) = tokio::join!(connect, other_sync);

    assert_eq!(status, 303);
    let location = headers[header::LOCATION].to_str().unwrap();
    assert!(location.contains("bank=connected"), "{location}");
    assert!(m.lock().unwrap().deleted.is_empty());
}

#[tokio::test]
async fn the_first_sync_loads_the_whole_history() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    let connection = s.connect_bank(&m, &c).await;

    let path = s.path_to(&c, "Girokonto").await;
    let giro = s.history(&c, &path).await;
    assert_eq!(giro.len(), 401, "one closing balance a day: {giro:?}");
    assert_eq!(giro[0], (days_ago(400), "-650.15".to_owned()));
    assert_eq!(value_on(&giro, days_ago(16)), Some("-650.15"));
    assert_eq!(value_on(&giro, days_ago(11)), Some("-580.15"));
    assert_eq!(value_on(&giro, days_ago(10)), Some("2419.85"));
    assert_eq!(value_on(&giro, days_ago(3)), Some("2365.65"));
    assert_eq!(value_on(&giro, days_ago(2)), Some("2345.67"));
    assert_eq!(value_on(&giro, days_ago(0)), Some("2345.67"));
    let uri = format!("{}{path}/bookings", c.base);
    let bookings = s.ok(Method::GET, &uri, Some(&c.token), None).await;
    assert_eq!(bookings.as_array().unwrap().len(), 6);

    // Its bank sends less, so it starts later, at the balance it had.
    let savings = s.path_to(&c, "Tagesgeld").await;
    let savings = s.history(&c, &savings).await;
    assert_eq!(savings.len(), 91);
    assert_eq!(savings[0], (days_ago(90), "9978.5".to_owned()));

    let net_worth = s.history(&c, "").await;
    assert_eq!(net_worth.len(), 401);
    assert_eq!(value_on(&net_worth, days_ago(91)), Some("-650.15"));
    assert_eq!(value_on(&net_worth, days_ago(90)), Some("9328.35"));
    assert_eq!(value_on(&net_worth, days_ago(0)), Some("12345.67"));

    let sync = format!("{}/connections/{connection}/sync", c.base);
    s.ok(Method::POST, &sync, Some(&c.token), None).await;
    assert_eq!(
        giro_reads(&m),
        [None, Some(days_ago(9))],
        "later syncs only read what is new"
    );
    stored::assert_uniform(
        &s.db,
        &[
            "enable_banking_apps",
            "bank_connections",
            "bank_accounts",
            "bookings",
            "balances",
        ],
    )
    .await;
}

#[tokio::test]
async fn a_bank_that_refuses_the_whole_history_still_syncs() {
    let m: Shared = Arc::default();
    m.lock().unwrap().no_longest = true;
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    s.connect_bank(&m, &c).await;

    let giro = s.path_to(&c, "Girokonto").await;
    let giro = s.history(&c, &giro).await;
    assert_eq!(giro.len(), 91);
    assert_eq!(giro[0], (days_ago(90), "-650.15".to_owned()));
    assert_eq!(giro_reads(&m), [None, Some(days_ago(90))]);
}

#[tokio::test]
async fn an_account_without_recent_bookings_keeps_syncing() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    let connection = s.connect_bank(&m, &c).await;
    m.lock().unwrap().reads.clear();
    let synced_until = days_ago(300);
    let sync = format!("{}/connections/{connection}/sync", c.base);
    for (sql, value) in [
        ("UPDATE bank_accounts SET synced_until = ?", &synced_until),
        (
            "UPDATE bank_connections SET created_at = strftime('%Y-%m-%dT%H:%M:%fZ', created_at, ?)",
            &"-2 hours".to_owned(),
        ),
    ] {
        sqlx::query(sql).bind(value).execute(&s.db).await.unwrap();
    }

    s.ok(Method::POST, &sync, Some(&c.token), None).await;
    assert_eq!(giro_reads(&m), [Some(days_ago(90))], "no more than banks allow");

    // After a new login the bank has the days in between too.
    sqlx::query("UPDATE bank_accounts SET synced_until = ?")
        .bind(&synced_until)
        .execute(&s.db)
        .await
        .unwrap();
    s.connect_bank(&m, &c).await;
    assert_eq!(giro_reads(&m), [Some(days_ago(90)), None]);
}

#[tokio::test]
async fn days_without_a_sync_are_filled_in() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    let connection = s.connect_bank(&m, &c).await;
    let net_worth = s.history(&c, "").await;
    let last_sync = days_ago(40);
    for sql in [
        "DELETE FROM balances WHERE as_of > ?",
        "DELETE FROM bookings WHERE day > ?",
        "UPDATE bank_accounts SET synced_until = ?",
    ] {
        sqlx::query(sql).bind(&last_sync).execute(&s.db).await.unwrap();
    }
    let sync = format!("{}/connections/{connection}/sync", c.base);
    s.ok(Method::POST, &sync, Some(&c.token), None).await;
    assert!(s.history(&c, "").await == net_worth, "the same line as before");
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

    let history = s.history(&c, &giro).await;
    assert_eq!(history.len(), 401);
    for (day, value) in [
        (201, "-650.15"),
        (200, "1000"),
        (199, "-650.15"),
        (6, "2419.85"),
        (5, "2300"),
        (4, "2365.65"),
    ] {
        assert_eq!(value_on(&history, days_ago(day)), Some(value), "{day} days ago");
    }
    let list = s.ok(Method::GET, &bookings, Some(&c.token), None).await;
    let oldest = list.as_array().unwrap().last().unwrap();
    assert_eq!(oldest["source"], "manual", "the bank's start after it: {list}");
}

#[tokio::test]
async fn an_older_connection_gets_the_whole_history_when_it_is_renewed() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    let t = Some(c.token.as_str());
    let connection = s.connect_bank(&m, &c).await;
    let giro = s.path_to(&c, "Girokonto").await;
    let bookings = format!("{}{giro}/bookings", c.base);
    s.as_an_older_version_left_it().await;
    let list = s.ok(Method::GET, &bookings, t, None).await;
    let unwanted = list.as_array().unwrap().iter().find(|b| b["note"] == "Gehalt");
    let unwanted = format!("{bookings}/{}", unwanted.unwrap()["id"].as_str().unwrap());
    s.ok(Method::DELETE, &unwanted, t, None).await;
    let complete = async || {
        let list = s
            .ok(Method::GET, &format!("{}/connections", c.base), t, None)
            .await;
        list[0]["accounts"][0]["history_complete"].as_bool().unwrap()
    };
    m.lock().unwrap().reads.clear();

    // Only the stored bookings are left, without the deleted one.
    let sync = format!("{}/connections/{connection}/sync", c.base);
    s.ok(Method::POST, &sync, t, None).await;
    let history = s.history(&c, &giro).await;
    assert_eq!(history.len(), 91);
    assert_eq!(history[0], (days_ago(90), "2349.85".to_owned()));
    assert!(!complete().await);
    assert_eq!(giro_reads(&m), [Some(days_ago(9))]);

    s.connect_bank(&m, &c).await;
    let history = s.history(&c, &giro).await;
    assert_eq!(history.len(), 401);
    assert_eq!(history[0], (days_ago(400), "-650.15".to_owned()));
    assert_eq!(value_on(&history, days_ago(90)), Some("-650.15"));
    assert!(complete().await);
    let list = s.ok(Method::GET, &bookings, t, None).await.to_string();
    assert!(list.contains("Erste Buchung"));
    assert!(!list.contains("Gehalt"), "deleted by the user: {list}");
}

#[tokio::test]
async fn an_update_shows_the_history_while_the_bank_refuses_to_answer() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    let t = Some(c.token.as_str());
    let connection = s.connect_bank(&m, &c).await;
    s.as_an_older_version_left_it().await;
    m.lock().unwrap().rate_limited = true;
    let sync = format!("{}/connections/{connection}/sync", c.base);
    assert_eq!(s.call(Method::POST, &sync, t, None).await.0, 502);
    let giro = s.path_to(&c, "Girokonto").await;
    assert_eq!(s.history(&c, &giro).await.len(), 1);

    enable_banking::backfill_history(&s.db).await.unwrap();

    let history = s.history(&c, &giro).await;
    assert_eq!(history.len(), 91);
    assert_eq!(history[0], (days_ago(90), "-650.15".to_owned()));
    assert_eq!(value_on(&history, days_ago(10)), Some("2419.85"));
    assert_eq!(value_on(&history, days_ago(0)), Some("2345.67"));
    assert_eq!(s.history(&c, "").await.len(), 91);

    let balances = format!("{}{giro}/balances", c.base);
    let list = s.ok(Method::GET, &balances, t, None).await;
    let oldest = list.as_array().unwrap().last().unwrap()["id"].as_str().unwrap();
    s.ok(Method::DELETE, &format!("{balances}/{oldest}"), t, None)
        .await;
    enable_banking::backfill_history(&s.db).await.unwrap();
    m.lock().unwrap().rate_limited = false;
    s.ok(Method::POST, &sync, t, None).await;
    assert_eq!(s.history(&c, &giro).await.len(), 90, "deleted by the user");

    sqlx::query("DELETE FROM balances WHERE source = 'calculated'")
        .execute(&s.db)
        .await
        .unwrap();
    enable_banking::backfill_history(&s.db).await.unwrap();
    assert_eq!(s.history(&c, &giro).await.len(), 1, "all deleted by the user");
}

#[tokio::test]
async fn no_history_is_made_up_before_the_bookings_were_read() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    s.connect_bank(&m, &c).await;
    s.as_an_older_version_left_it().await;
    for sql in [
        "DELETE FROM bookings",
        "UPDATE bank_accounts SET synced_until = NULL",
        "UPDATE bank_connections SET last_sync_at = NULL",
    ] {
        sqlx::query(sql).execute(&s.db).await.unwrap();
    }

    enable_banking::backfill_history(&s.db).await.unwrap();

    assert_eq!(s.history(&c, "").await.len(), 1);
}

#[tokio::test]
async fn an_update_shows_accounts_without_bookings_too() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    s.connect_bank(&m, &c).await;
    s.as_an_older_version_left_it().await;
    let savings = s.path_to(&c, "Tagesgeld").await;
    for sql in [
        "DELETE FROM bookings WHERE account_id = ?",
        "UPDATE bank_accounts SET synced_until = NULL WHERE account_id = ?",
    ] {
        sqlx::query(sql)
            .bind(savings.trim_start_matches("/accounts/"))
            .execute(&s.db)
            .await
            .unwrap();
    }

    enable_banking::backfill_history(&s.db).await.unwrap();

    let history = s.history(&c, &savings).await;
    assert_eq!(history.len(), 91);
    assert!(history.iter().all(|p| p.1 == "10000"), "{history:?}");
    let net_worth = s.history(&c, "").await;
    assert_eq!(net_worth[0], (days_ago(90), "9349.85".to_owned()));
}

#[tokio::test]
async fn an_update_counts_bookings_that_came_after_the_first_balance() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    let connection = s.connect_bank(&m, &c).await;
    s.as_an_older_version_left_it().await;
    let giro = s.path_to(&c, "Girokonto").await;
    // The first sync ran before the salary of that day arrived.
    sqlx::query(
        "INSERT INTO balances (id, account_id, as_of, amount, source) VALUES (?, ?, ?, '-580.15', 'enable_banking')",
    )
    .bind(uuid::Uuid::now_v7().to_string())
    .bind(giro.trim_start_matches("/accounts/"))
    .bind(days_ago(10))
    .execute(&s.db)
    .await
    .unwrap();

    enable_banking::backfill_history(&s.db).await.unwrap();

    let history = s.history(&c, &giro).await;
    assert_eq!(history.len(), 91);
    for (day, value) in [(90, "-650.15"), (11, "-580.15"), (10, "-580.15"), (9, "2419.85")] {
        assert_eq!(value_on(&history, days_ago(day)), Some(value), "{day} days ago");
    }
    let sync = format!("{}/connections/{connection}/sync", c.base);
    s.ok(Method::POST, &sync, Some(&c.token), None).await;
    assert_eq!(s.history(&c, &giro).await, history);
}

#[tokio::test]
async fn an_update_adds_no_day_the_next_sync_would_not() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    s.connect_bank(&m, &c).await;
    s.as_an_older_version_left_it().await;
    sqlx::query("UPDATE balances SET as_of = ?")
        .bind(days_ago(4))
        .execute(&s.db)
        .await
        .unwrap();

    enable_banking::backfill_history(&s.db).await.unwrap();

    let giro = s.path_to(&c, "Girokonto").await;
    assert_eq!(s.history(&c, &giro).await[0].0, days_ago(90));
}

#[tokio::test]
async fn an_update_ignores_a_balance_without_its_bookings() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    let connection = s.connect_bank(&m, &c).await;
    s.as_an_older_version_left_it().await;
    // Sync times are stored in seconds.
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    m.lock().unwrap().bookings_limited = true;
    let sync = format!("{}/connections/{connection}/sync", c.base);
    assert_eq!(s.call(Method::POST, &sync, Some(&c.token), None).await.0, 502);

    enable_banking::backfill_history(&s.db).await.unwrap();

    let giro = s.path_to(&c, "Girokonto").await;
    assert_eq!(s.history(&c, &giro).await.len(), 1);
}

#[tokio::test]
async fn an_update_ignores_a_balance_that_misses_later_bookings() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    s.connect_bank(&m, &c).await;
    s.as_an_older_version_left_it().await;
    // The read that stored the bookings got no balance from the bank.
    s.balances_were_read_earlier(600).await;

    enable_banking::backfill_history(&s.db).await.unwrap();

    assert_eq!(s.history(&c, "").await.len(), 1);
}

#[tokio::test]
async fn an_update_uses_an_earlier_balance_that_misses_nothing() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    s.connect_bank(&m, &c).await;
    s.as_an_older_version_left_it().await;
    s.balances_were_read_earlier(7200).await;
    // Only what was booked after the day of the balance came later.
    for sql in [
        "UPDATE balances SET as_of = ?",
        "DELETE FROM bookings WHERE day <= ?",
    ] {
        sqlx::query(sql).bind(days_ago(4)).execute(&s.db).await.unwrap();
    }

    enable_banking::backfill_history(&s.db).await.unwrap();

    let giro = s.path_to(&c, "Girokonto").await;
    let history = s.history(&c, &giro).await;
    assert_eq!(history.len(), 87);
    assert!(history.iter().all(|p| p.1 == "2345.67"), "{history:?}");
}

#[tokio::test]
async fn an_update_counts_accounts_read_before_the_bank_refused_another() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    s.connect_bank(&m, &c).await;
    s.as_an_older_version_left_it().await;
    sqlx::query("UPDATE bank_connections SET last_sync_at = NULL")
        .execute(&s.db)
        .await
        .unwrap();

    enable_banking::backfill_history(&s.db).await.unwrap();

    let giro = s.path_to(&c, "Girokonto").await;
    assert_eq!(s.history(&c, &giro).await.len(), 91);
}

#[tokio::test]
async fn an_update_leaves_no_gap_after_an_old_balance() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    let connection = s.connect_bank(&m, &c).await;
    s.as_an_older_version_left_it().await;
    sqlx::query("UPDATE balances SET as_of = ?")
        .bind(days_ago(30))
        .execute(&s.db)
        .await
        .unwrap();

    enable_banking::backfill_history(&s.db).await.unwrap();
    let giro = s.path_to(&c, "Girokonto").await;
    assert_eq!(s.history(&c, &giro).await.len(), 61);

    let sync = format!("{}/connections/{connection}/sync", c.base);
    s.ok(Method::POST, &sync, Some(&c.token), None).await;
    assert_eq!(s.history(&c, &giro).await.len(), 91);
}

#[tokio::test]
async fn an_update_starts_from_the_last_complete_read() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    let connection = s.connect_bank(&m, &c).await;
    s.as_an_older_version_left_it().await;
    sqlx::query("UPDATE balances SET as_of = ?")
        .bind(days_ago(2))
        .execute(&s.db)
        .await
        .unwrap();
    // Sync times are stored in seconds.
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    m.lock().unwrap().bookings_limited = true;
    let sync = format!("{}/connections/{connection}/sync", c.base);
    assert_eq!(s.call(Method::POST, &sync, Some(&c.token), None).await.0, 502);
    let giro = s.path_to(&c, "Girokonto").await;
    assert_eq!(s.history(&c, &giro).await.len(), 2);

    enable_banking::backfill_history(&s.db).await.unwrap();

    let history = s.history(&c, &giro).await;
    assert_eq!(history[0], (days_ago(90), "-650.15".to_owned()));
    assert_eq!(value_on(&history, days_ago(3)), Some("2365.65"));
    assert_eq!(value_on(&history, days_ago(2)), Some("2345.67"));
    assert_eq!(value_on(&history, days_ago(1)), None);

    sqlx::query("DELETE FROM balances WHERE as_of = ?")
        .bind(days_ago(90))
        .execute(&s.db)
        .await
        .unwrap();
    enable_banking::backfill_history(&s.db).await.unwrap();
    let history = s.history(&c, &giro).await;
    assert_eq!(value_on(&history, days_ago(90)), None, "deleted by the user");

    m.lock().unwrap().bookings_limited = false;
    s.ok(Method::POST, &sync, Some(&c.token), None).await;
    let history = s.history(&c, &giro).await;
    assert_eq!(history.len(), 91, "without a gap");
    assert_eq!(value_on(&history, days_ago(1)), Some("2345.67"));
}

#[tokio::test]
async fn a_calculated_balance_can_be_deleted_and_replaced_by_a_statement() {
    use base64::Engine;
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    let t = Some(c.token.as_str());
    let connection = s.connect_bank(&m, &c).await;
    let savings = s.path_to(&c, "Tagesgeld").await;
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

#[tokio::test]
async fn a_refused_end_of_the_consent_is_reported() {
    for what in ["connection", "application"] {
        let m: Shared = Arc::default();
        let s = Server::new(&mock(m.clone()).await).await;
        let c = s.customer().await;
        let t = Some(c.token.as_str());
        let connections = format!("{}/connections", c.base);
        let connection = s.connect_bank(&m, &c).await;
        let uri = match what {
            "connection" => format!("{connections}/{connection}"),
            _ => "/api/v1/enable-banking/app".to_owned(),
        };

        // Out of reach for now: nothing is lost, so it can be tried again.
        for error in [
            (StatusCode::BAD_GATEWAY, "ASPSP_ERROR"),
            (StatusCode::REQUEST_TIMEOUT, ""),
            (StatusCode::BAD_REQUEST, "ASPSP_TIMEOUT"),
            (StatusCode::TOO_MANY_REQUESTS, ""),
        ] {
            m.lock().unwrap().end_error = Some(error);
            let (status, body, _) = s.call(Method::DELETE, &uri, t, None).await;
            assert_eq!(status, 502, "{what}, {error:?}: {body}");
            let list = s.ok(Method::GET, &connections, t, None).await;
            assert_eq!(list.as_array().unwrap().len(), 1, "{what}, {error:?}");
        }

        m.lock().unwrap().end_error = Some((StatusCode::UNAUTHORIZED, "UNAUTHORIZED_ACCESS"));
        let body = s.ok(Method::DELETE, &uri, t, None).await;
        let open = json!([{"bank_name": "Testbank", "valid_until": "2099-01-01T00:00:00Z"}]);
        assert_eq!(body["open_consents"], open, "{what}");
        let list = s.ok(Method::GET, &connections, t, None).await;
        assert_eq!(list, json!([]), "{what}");
    }
}

#[tokio::test]
async fn a_consent_that_is_over_is_not_reported() {
    // Enable Banking says so when it is asked to end the consent …
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    let t = Some(c.token.as_str());
    let connection = s.connect_bank(&m, &c).await;
    let uri = format!("{}/connections/{connection}", c.base);
    m.lock().unwrap().end_error = Some((StatusCode::UNAUTHORIZED, "CLOSED_SESSION"));
    let body = s.ok(Method::DELETE, &uri, t, None).await;
    assert_eq!(body, json!({"open_consents": []}));

    // … or said so earlier, and now refuses for another reason.
    let connection = s.connect_bank(&m, &c).await;
    let uri = format!("{}/connections/{connection}", c.base);
    m.lock().unwrap().revoked = true;
    s.call(Method::POST, &format!("{uri}/sync"), t, None).await;
    let connections = format!("{}/connections", c.base);
    let list = s.ok(Method::GET, &connections, t, None).await;
    assert_eq!(list[0]["status"], "expired");
    m.lock().unwrap().end_error = Some((StatusCode::UNAUTHORIZED, "UNAUTHORIZED_ACCESS"));
    let body = s.ok(Method::DELETE, &uri, t, None).await;
    assert_eq!(body, json!({"open_consents": []}));

    // An outage does not matter then either.
    m.lock().unwrap().revoked = false;
    let connection = s.connect_bank(&m, &c).await;
    let uri = format!("{}/connections/{connection}", c.base);
    m.lock().unwrap().revoked = true;
    s.call(Method::POST, &format!("{uri}/sync"), t, None).await;
    m.lock().unwrap().end_error = Some((StatusCode::BAD_GATEWAY, "ASPSP_ERROR"));
    let body = s.ok(Method::DELETE, &uri, t, None).await;
    assert_eq!(body, json!({"open_consents": []}));

    // Nor does it keep the application from being removed.
    m.lock().unwrap().revoked = false;
    let connection = s.connect_bank(&m, &c).await;
    m.lock().unwrap().revoked = true;
    let sync = format!("{}/connections/{connection}/sync", c.base);
    s.call(Method::POST, &sync, t, None).await;
    let hold = Arc::new((tokio::sync::Notify::new(), tokio::sync::Notify::new()));
    m.lock().unwrap().hold_end = Some(hold.clone());
    let removal = s.ok(Method::DELETE, "/api/v1/enable-banking/app", t, None);
    let (body, ()) = tokio::join!(removal, a_minute_passes(&hold.0));
    assert_eq!(body, json!({"open_consents": []}));
}

#[tokio::test]
async fn banks_can_be_disconnected_after_bank_sync_was_turned_off() {
    for what in ["connection", "application"] {
        let m: Shared = Arc::default();
        let mut s = Server::new(&mock(m.clone()).await).await;
        let c = s.customer().await;
        let t = Some(c.token.as_str());
        let connection = s.connect_bank(&m, &c).await;
        s.turn_bank_sync_off();
        let uri = match what {
            "connection" => format!("{}/connections/{connection}", c.base),
            _ => "/api/v1/enable-banking/app".to_owned(),
        };
        let body = s.ok(Method::DELETE, &uri, t, None).await;
        assert_eq!(
            body["open_consents"][0]["bank_name"], "Testbank",
            "{what}: {body}"
        );
        assert!(m.lock().unwrap().deleted.is_empty(), "{what}");
    }
}

#[tokio::test]
async fn a_bank_connected_while_the_application_is_removed_is_disconnected_too() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    let t = Some(c.token.as_str());
    s.connect_bank(&m, &c).await;
    let bank = json!({"bank_name": "Testbank", "country": "DE"});
    s.ok(Method::POST, &format!("{}/connections", c.base), t, Some(bank))
        .await;
    let state = m.lock().unwrap().state.clone().unwrap();

    let hold = Arc::new((tokio::sync::Notify::new(), tokio::sync::Notify::new()));
    m.lock().unwrap().hold_end = Some(hold.clone());
    let remove = s.ok(Method::DELETE, "/api/v1/enable-banking/app", t, None);
    let login = async {
        hold.0.notified().await;
        let callback = format!("/api/v1/connections/enable-banking/callback?code=the-code&state={state}");
        s.call(Method::GET, &callback, None, None).await;
        hold.1.notify_one();
    };
    let (body, ()) = tokio::join!(remove, login);
    assert_eq!(body, json!({"open_consents": []}));
    // The login ends the session it replaces as well.
    assert_eq!(m.lock().unwrap().deleted.len(), 3);
    let list = s
        .ok(Method::GET, &format!("{}/connections", c.base), t, None)
        .await;
    assert_eq!(list, json!([]));
}

#[tokio::test]
async fn an_application_can_be_added_again_once_it_is_removed() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    let t = Some(c.token.as_str());
    let uri = "/api/v1/enable-banking/app";
    let app = json!({"app_id": "app-1", "private_key": s.pem});
    s.connect_bank(&m, &c).await;

    let hold = Arc::new((tokio::sync::Notify::new(), tokio::sync::Notify::new()));
    m.lock().unwrap().hold_end = Some(hold.clone());
    let removal = s.ok(Method::DELETE, uri, t, None);
    let meanwhile = async {
        hold.0.notified().await;
        for (method, body) in [(Method::PUT, Some(app.clone())), (Method::DELETE, None)] {
            let (status, body, _) = s.call(method.clone(), uri, t, body).await;
            assert_eq!(status, 409, "{method}: {body}");
        }
        hold.1.notify_one();
    };
    tokio::join!(removal, meanwhile);

    s.connect_bank(&m, &c).await;
    let list = s
        .ok(Method::GET, &format!("{}/connections", c.base), t, None)
        .await;
    assert_eq!(list.as_array().unwrap().len(), 1, "{list}");
}

#[tokio::test]
async fn a_running_sync_does_not_revive_a_consent_that_was_ended() {
    for fails in [false, true] {
        let m: Shared = Arc::default();
        let s = Server::new(&mock(m.clone()).await).await;
        let c = s.customer().await;
        let t = Some(c.token.as_str());
        let connection = s.connect_bank(&m, &c).await;

        let hold = Arc::new((tokio::sync::Notify::new(), tokio::sync::Notify::new()));
        m.lock().unwrap().hold_read = Some(hold.clone());
        let uri = format!("{}/connections/{connection}/sync", c.base);
        let sync = s.call(Method::POST, &uri, t, None);
        let ended = async {
            hold.0.notified().await;
            // As a removal leaves it that fails at another bank.
            sqlx::query(
                "UPDATE bank_connections SET status = 'expired', last_error = 'ended', last_sync_at = NULL",
            )
            .execute(&s.db)
            .await
            .unwrap();
            m.lock().unwrap().bookings_limited = fails;
            hold.1.notify_one();
        };
        let ((status, body, _), ()) = tokio::join!(sync, ended);
        assert_eq!(status, if fails { 502 } else { 200 }, "{body}");
        let list = s
            .ok(Method::GET, &format!("{}/connections", c.base), t, None)
            .await;
        assert_eq!(list[0]["status"], "expired");
        assert_eq!(list[0]["last_error"], "ended", "fails: {fails}");
        assert_eq!(list[0]["last_sync_at"].is_string(), !fails);
    }
}

/// Time stands still only for a moment: it would jump past the timeouts of
/// the database otherwise.
async fn a_minute_passes(held: &tokio::sync::Notify) {
    held.notified().await;
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(60)).await;
    tokio::time::resume();
}

#[tokio::test]
async fn a_slow_bank_does_not_hold_up_the_others() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    let t = Some(c.token.as_str());
    s.connect_bank(&m, &c).await;
    sqlx::query(
        "INSERT INTO bank_connections
           (id, portfolio_id, bank_name, bank_country, status, session_id, created_by, created_at)
         SELECT '00000000-0000-7000-8000-000000000002', portfolio_id, 'Andere Bank', bank_country, status, 's2', created_by, created_at
         FROM bank_connections",
    )
    .execute(&s.db)
    .await
    .unwrap();

    let hold = Arc::new((tokio::sync::Notify::new(), tokio::sync::Notify::new()));
    m.lock().unwrap().hold_end = Some(hold.clone());
    let uri = "/api/v1/enable-banking/app";
    let removal = s.call(Method::DELETE, uri, t, None);
    let other = async {
        hold.0.notified().await;
        for _ in 0..100 {
            if m.lock().unwrap().deleted.len() == 1 {
                m.lock().unwrap().end_error = Some((StatusCode::BAD_GATEWAY, "ASPSP_ERROR"));
                hold.1.notify_one();
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("the other bank had to wait");
    };
    let ((status, body, _), ()) = tokio::join!(removal, other);
    assert_eq!(status, 502, "{body}");

    // The slow bank failed in the end; only its consent is still valid.
    let list = s
        .ok(Method::GET, &format!("{}/connections", c.base), t, None)
        .await;
    let mut states: Vec<_> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["status"].as_str())
        .collect();
    states.sort();
    assert_eq!(states, [Some("active"), Some("expired")]);

    m.lock().unwrap().end_error = None;
    let body = s.ok(Method::DELETE, uri, t, None).await;
    assert_eq!(body, json!({"open_consents": []}));
}

#[tokio::test]
async fn a_removal_that_does_not_finish_blocks_nothing() {
    for what in ["failed", "aborted", "stuck"] {
        let m: Shared = Arc::default();
        let s = Server::new(&mock(m.clone()).await).await;
        let c = s.customer().await;
        let t = Some(c.token.as_str());
        let uri = "/api/v1/enable-banking/app";
        s.connect_bank(&m, &c).await;

        let hold = Arc::new((tokio::sync::Notify::new(), tokio::sync::Notify::new()));
        if what == "failed" {
            m.lock().unwrap().end_error = Some((StatusCode::BAD_GATEWAY, "ASPSP_ERROR"));
        } else {
            m.lock().unwrap().hold_end = Some(hold.clone());
        }
        let removal = s.call(Method::DELETE, uri, t, None);
        match what {
            "failed" => assert_eq!(removal.await.0, 502),
            "aborted" => tokio::select! {
                _ = removal => panic!("the removal should be waiting"),
                () = hold.0.notified() => {}
            },
            _ => {
                let ((status, body, _), ()) = tokio::join!(removal, a_minute_passes(&hold.0));
                assert_eq!(status, 502, "{body}");
            }
        }

        let app = json!({"app_id": "app-1", "private_key": s.pem});
        s.ok(Method::PUT, uri, t, Some(app)).await;
        m.lock().unwrap().end_error = None;
        s.ok(Method::DELETE, uri, t, None).await;
    }
}

#[tokio::test]
async fn a_renamed_account_keeps_its_name_when_the_bank_is_read_and_renewed() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    let t = Some(c.token.as_str());
    let connection = s.connect_bank(&m, &c).await;
    let giro = s.path_to(&c, "Girokonto").await;
    let uri = format!("{}{giro}", c.base);
    let rename = json!({"name": "Haushaltskonto"});
    s.ok(Method::PATCH, &uri, t, Some(rename)).await;

    let sync = format!("{}/connections/{connection}/sync", c.base);
    s.ok(Method::POST, &sync, t, None).await;
    assert_eq!(s.ok(Method::GET, &uri, t, None).await["name"], "Haushaltskonto");

    assert_ne!(s.connect_bank(&m, &c).await, connection);
    let accounts = s.ok(Method::GET, &format!("{}/accounts", c.base), t, None).await;
    let names: Vec<_> = accounts.as_array().unwrap().iter().map(|a| &a["name"]).collect();
    assert_eq!(names, ["Haushaltskonto", "Tagesgeld"]);
    assert_eq!(s.path_to(&c, "Haushaltskonto").await, giro);
}

/// Another member's connection in the customer's portfolio, made with their
/// own application.
async fn connect_as_member(s: &Server, c: &Customer) {
    let t = Some(c.token.as_str());
    let invitation = s
        .ok(Method::POST, "/api/v1/admin/invitations", t, Some(json!({})))
        .await;
    let login = json!({
        "username": "bob", "password": "correct horse battery", "invitation": invitation["token"]
    });
    let bob = s.ok(Method::POST, "/api/v1/auth/signup", None, Some(login)).await;
    let share = json!({"username": "bob", "role": "editor"});
    s.ok(Method::PUT, &format!("{}/members", c.base), t, Some(share))
        .await;
    let app = json!({"app_id": "app-2", "private_key": s.pem});
    s.ok(
        Method::PUT,
        "/api/v1/enable-banking/app",
        bob["token"].as_str(),
        Some(app),
    )
    .await;
    sqlx::query(
        "INSERT INTO bank_connections
           (id, portfolio_id, bank_name, bank_country, status, session_id, valid_until, created_by, created_at)
         SELECT '00000000-0000-7000-8000-000000000002', portfolio_id, 'Andere Bank', bank_country, status, 's2',
                valid_until, (SELECT id FROM users WHERE username = 'bob'), created_at
         FROM bank_connections",
    )
    .execute(&s.db)
    .await
    .unwrap();
}

#[tokio::test]
async fn deleting_a_portfolio_ends_the_consents_of_all_members() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    let t = Some(c.token.as_str());
    s.connect_bank(&m, &c).await;
    connect_as_member(&s, &c).await;

    let (status, body, _) = s.call(Method::DELETE, &c.base, t, None).await;
    assert_eq!((status, body), (200, json!({"open_consents": []})));
    let mut ended = m.lock().unwrap().ended_with.clone();
    ended.sort();
    let by = |app: &str, session: &str| (app.to_owned(), session.to_owned());
    assert_eq!(ended, [by("app-1", "s1"), by("app-2", "s2")]);
    assert_eq!(s.call(Method::GET, &c.base, t, None).await.0, 404);
}

#[tokio::test]
async fn a_portfolio_stays_until_its_consents_can_be_ended() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    let t = Some(c.token.as_str());
    let connections = format!("{}/connections", c.base);
    s.connect_bank(&m, &c).await;

    m.lock().unwrap().end_error = Some((StatusCode::BAD_GATEWAY, "ASPSP_ERROR"));
    let (status, body, _) = s.call(Method::DELETE, &c.base, t, None).await;
    assert_eq!(status, 502, "{body}");
    let list = s.ok(Method::GET, &connections, t, None).await;
    assert_eq!(list[0]["status"], "active", "{list}");

    m.lock().unwrap().end_error = Some((StatusCode::UNAUTHORIZED, "UNAUTHORIZED_ACCESS"));
    let body = s.ok(Method::DELETE, &c.base, t, None).await;
    let open = json!([{"bank_name": "Testbank", "valid_until": "2099-01-01T00:00:00Z"}]);
    assert_eq!(body, json!({"open_consents": open}));
    assert_eq!(s.call(Method::GET, &c.base, t, None).await.0, 404);
}

#[tokio::test]
async fn a_portfolio_stays_while_one_of_its_banks_cannot_be_reached() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    let t = Some(c.token.as_str());
    s.connect_bank(&m, &c).await;
    connect_as_member(&s, &c).await;

    let hold = Arc::new((tokio::sync::Notify::new(), tokio::sync::Notify::new()));
    m.lock().unwrap().hold_end = Some(hold.clone());
    let delete = s.call(Method::DELETE, &c.base, t, None);
    let other = async {
        hold.0.notified().await;
        for _ in 0..100 {
            if m.lock().unwrap().deleted.len() == 1 {
                m.lock().unwrap().end_error = Some((StatusCode::BAD_GATEWAY, "ASPSP_ERROR"));
                hold.1.notify_one();
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("the other bank had to wait");
    };
    let ((status, body, _), ()) = tokio::join!(delete, other);
    assert_eq!(status, 502, "{body}");
    let list = s
        .ok(Method::GET, &format!("{}/connections", c.base), t, None)
        .await;
    let mut states: Vec<_> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["status"].as_str())
        .collect();
    states.sort();
    assert_eq!(states, [Some("active"), Some("expired")]);

    m.lock().unwrap().end_error = None;
    let body = s.ok(Method::DELETE, &c.base, t, None).await;
    assert_eq!(body, json!({"open_consents": []}));
    assert_eq!(s.call(Method::GET, &c.base, t, None).await.0, 404);
}

#[tokio::test]
async fn an_expired_consent_does_not_keep_a_portfolio() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    let t = Some(c.token.as_str());
    s.connect_bank(&m, &c).await;
    sqlx::query("UPDATE bank_connections SET valid_until = '1970-01-01T00:00:01.000Z'")
        .execute(&s.db)
        .await
        .unwrap();
    m.lock().unwrap().end_error = Some((StatusCode::BAD_GATEWAY, "ASPSP_ERROR"));
    let body = s.ok(Method::DELETE, &c.base, t, None).await;
    assert_eq!(body, json!({"open_consents": []}));
    assert_eq!(s.call(Method::GET, &c.base, t, None).await.0, 404);
}

#[tokio::test]
async fn a_bank_connected_while_the_portfolio_is_deleted_is_disconnected_too() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    let t = Some(c.token.as_str());
    s.connect_bank(&m, &c).await;
    let callback = s.log_in_at_bank(&m, &c).await;

    let hold = Arc::new((tokio::sync::Notify::new(), tokio::sync::Notify::new()));
    m.lock().unwrap().hold_end = Some(hold.clone());
    let delete = s.ok(Method::DELETE, &c.base, t, None);
    let login = async {
        hold.0.notified().await;
        s.call(Method::GET, &callback, None, None).await;
        hold.1.notify_one();
    };
    let (body, ()) = tokio::join!(delete, login);
    assert_eq!(body, json!({"open_consents": []}));
    // The login ends the session it replaces as well.
    assert_eq!(m.lock().unwrap().deleted.len(), 3);
    assert_eq!(s.call(Method::GET, &c.base, t, None).await.0, 404);
}

#[tokio::test]
async fn a_login_that_ends_after_the_portfolio_was_deleted_leaves_no_consent() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    let callback = s.log_in_at_bank(&m, &c).await;
    let hold = Arc::new((tokio::sync::Notify::new(), tokio::sync::Notify::new()));
    m.lock().unwrap().hold_session = Some(hold.clone());

    let login = s.call(Method::GET, &callback, None, None);
    let delete = async {
        hold.0.notified().await;
        s.ok(Method::DELETE, &c.base, Some(&c.token), None).await;
        hold.1.notify_one();
    };
    let ((_, _, headers), ()) = tokio::join!(login, delete);
    let location = headers[header::LOCATION].to_str().unwrap();
    assert!(location.contains("bank_error=failed"), "{location}");
    assert_eq!(m.lock().unwrap().deleted, ["s1"]);
}

#[tokio::test]
async fn a_portfolio_handed_over_while_it_is_deleted_stays() {
    let m: Shared = Arc::default();
    let s = Server::new(&mock(m.clone()).await).await;
    let c = s.customer().await;
    let t = Some(c.token.as_str());
    s.connect_bank(&m, &c).await;
    connect_as_member(&s, &c).await;
    let members = s.ok(Method::GET, &format!("{}/members", c.base), t, None).await;
    let bob = members[1]["user"]["id"].clone();

    let hold = Arc::new((tokio::sync::Notify::new(), tokio::sync::Notify::new()));
    m.lock().unwrap().hold_end = Some(hold.clone());
    let delete = s.call(Method::DELETE, &c.base, t, None);
    let transfer = async {
        hold.0.notified().await;
        let uri = format!("{}/transfer", c.base);
        s.ok(Method::POST, &uri, t, Some(json!({"user_id": bob}))).await;
        hold.1.notify_one();
    };
    let ((status, body, _), ()) = tokio::join!(delete, transfer);
    assert_eq!(status, 403, "{body}");
    s.ok(Method::GET, &c.base, t, None).await;
}
