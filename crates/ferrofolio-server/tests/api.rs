//! End-to-end tests of the HTTP API against a temporary SQLite database.

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use ferrofolio_server::{Config, app, db};

mod stored;

struct TestServer {
    app: Router,
    dir: std::path::PathBuf,
    db: sqlx::SqlitePool,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

struct Res {
    status: u16,
    body: Value,
    set_cookie: Option<String>,
}

impl TestServer {
    async fn new(vars: &[(&str, &str)]) -> Self {
        let dir = std::env::temp_dir().join(format!("ferrofolio-it-{}", uuid::Uuid::now_v7()));
        let mut map: std::collections::HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| (format!("FERROFOLIO_{k}"), (*v).to_owned()))
            .collect();
        map.insert("FERROFOLIO_DATA_DIR".into(), dir.to_string_lossy().into_owned());
        // No market data from the internet in tests; tests/market.rs mocks it.
        map.entry("FERROFOLIO_QUOTES_PROVIDERS".into())
            .or_insert_with(|| "off".into());
        map.entry("FERROFOLIO_FX_RATES".into())
            .or_insert_with(|| "off".into());
        let config = Config::from_lookup(|k| map.get(k).cloned()).unwrap();
        let pool = db::connect(&config).await.unwrap();
        TestServer {
            app: app::router(config, pool.clone()).unwrap(),
            dir,
            db: pool,
        }
    }

    async fn send(&self, method: Method, uri: &str, token: Option<&str>, body: Option<Value>) -> Res {
        let mut req = Request::builder().method(method).uri(uri);
        if let Some(t) = token {
            req = req.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        self.dispatch(req, body).await
    }

    async fn dispatch(&self, mut req: axum::http::request::Builder, body: Option<Value>) -> Res {
        let body = match body {
            Some(v) => {
                req = req.header(header::CONTENT_TYPE, "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let res = self.app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
        let status = res.status().as_u16();
        let set_cookie = res
            .headers()
            .get(header::SET_COOKIE)
            .map(|v| v.to_str().unwrap().to_owned());
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            // CSV downloads and other text come back as a string.
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
        };
        Res {
            status,
            body,
            set_cookie,
        }
    }

    async fn get(&self, uri: &str, token: &str) -> Res {
        self.send(Method::GET, uri, Some(token), None).await
    }

    async fn post(&self, uri: &str, token: Option<&str>, body: Value) -> Res {
        self.send(Method::POST, uri, token, Some(body)).await
    }

    async fn signup(&self, username: &str, invitation: Option<&str>) -> Res {
        self.post(
            "/api/v1/auth/signup",
            None,
            json!({ "username": username, "password": "correct horse battery", "invitation": invitation }),
        )
        .await
    }

    /// Signs up and returns the session token.
    async fn user(&self, username: &str, invitation: Option<&str>) -> String {
        let res = self.signup(username, invitation).await;
        assert_eq!(res.status, 201, "{}", res.body);
        res.body["token"].as_str().unwrap().to_owned()
    }

    async fn invite(&self, admin_token: &str) -> String {
        let res = self
            .post("/api/v1/admin/invitations", Some(admin_token), json!({}))
            .await;
        assert_eq!(res.status, 201, "{}", res.body);
        res.body["token"].as_str().unwrap().to_owned()
    }
}

#[tokio::test]
async fn first_account_is_admin_and_invitations_gate_sign_up() {
    let s = TestServer::new(&[]).await;
    assert_eq!(s.get("/api/v1/system", "").await.body["setup"], true);
    let res = s.signup("alice", None).await;
    assert_eq!(res.status, 201);
    assert_eq!(res.body["user"]["is_admin"], true);
    let admin = res.body["token"].as_str().unwrap().to_owned();
    assert!(res.set_cookie.unwrap().contains("HttpOnly"));
    assert_eq!(s.get("/api/v1/system", "").await.body["setup"], false);

    // Default sign-up mode is `invite`.
    let res = s.signup("bob", None).await;
    assert_eq!(res.status, 403);
    assert_eq!(s.signup("bob", Some("made-up")).await.status, 403);

    let invitation = s.invite(&admin).await;
    let res = s.signup("bob", Some(&invitation)).await;
    assert_eq!(res.status, 201, "{}", res.body);
    assert_eq!(res.body["user"]["is_admin"], false);
    let bob = res.body["token"].as_str().unwrap().to_owned();

    // Used up, and only admins may invite.
    assert_eq!(s.signup("carol", Some(&invitation)).await.status, 403);
    assert_eq!(
        s.post("/api/v1/admin/invitations", Some(&bob), json!({}))
            .await
            .status,
        403
    );

    let list = s.get("/api/v1/admin/invitations", &admin).await;
    assert_eq!(list.body[0]["used_by"]["username"], "bob");
    assert!(list.body[0].get("token").is_none());

    // Usernames are unique regardless of case.
    let invitation = s.invite(&admin).await;
    assert_eq!(s.signup("BOB", Some(&invitation)).await.status, 409);
    stored::assert_uniform(&s.db, &["users", "sessions", "invitations"]).await;
}

#[tokio::test]
async fn admin_users_restrict_who_can_claim_a_new_server() {
    let s = TestServer::new(&[("ADMIN_USERS", "root"), ("SIGNUP", "open")]).await;
    assert_eq!(s.signup("mallory", None).await.status, 403);
    assert_eq!(s.signup("root", None).await.status, 201);
    // Open sign-up afterwards.
    let res = s.signup("mallory", None).await;
    assert_eq!(res.status, 201);
    assert_eq!(res.body["user"]["is_admin"], false);
}

#[tokio::test]
async fn login_logout_and_password_change() {
    let s = TestServer::new(&[]).await;
    let first = s.user("alice", None).await;

    let wrong = s
        .post(
            "/api/v1/auth/login",
            None,
            json!({"username": "alice", "password": "not the password"}),
        )
        .await;
    assert_eq!(wrong.status, 401);
    assert_eq!(wrong.body["code"], "bad_credentials");
    let unknown = s
        .post(
            "/api/v1/auth/login",
            None,
            json!({"username": "nobody", "password": "correct horse battery"}),
        )
        .await;
    assert_eq!(unknown.status, 401);

    let res = s
        .post(
            "/api/v1/auth/login",
            None,
            json!({"username": "ALICE", "password": "correct horse battery"}),
        )
        .await;
    assert_eq!(res.status, 200, "{}", res.body);
    let second = res.body["token"].as_str().unwrap().to_owned();
    assert_eq!(s.get("/api/v1/auth/me", &second).await.body["username"], "alice");

    // Changing the password ends the other sessions.
    let res = s
        .post(
            "/api/v1/auth/password",
            Some(&second),
            json!({"current_password": "correct horse battery", "new_password": "an even longer password"}),
        )
        .await;
    assert_eq!(res.status, 204, "{}", res.body);
    assert_eq!(s.get("/api/v1/auth/me", &first).await.status, 401);
    assert_eq!(s.get("/api/v1/auth/me", &second).await.status, 200);

    // Logging out through the session's own cookie clears that cookie.
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/auth/logout")
        .header(header::COOKIE, format!("ferrofolio_session={second}"))
        .header("x-ferrofolio-csrf", "1");
    let res = s.dispatch(req, None).await;
    assert_eq!(res.status, 204);
    assert!(res.set_cookie.unwrap().contains("Max-Age=0"));
    assert_eq!(s.get("/api/v1/auth/me", &second).await.status, 401);
}

/// How many of `count` requests sent at the same time get 200, 401 and 429.
async fn at_once(s: &TestServer, count: usize, uri: &str, token: Option<&str>, body: Value) -> [usize; 3] {
    let requests = (0..count).map(|_| s.post(uri, token, body.clone()));
    let answers = futures_util::future::join_all(requests).await;
    [200, 401, 429].map(|status| answers.iter().filter(|a| a.status == status).count())
}

#[tokio::test]
async fn parallel_logins_get_no_extra_attempts() {
    let s = TestServer::new(&[]).await;
    s.user("alice", None).await;
    let wrong = json!({"username": "alice", "password": "not the password"});
    let [_, refused, blocked] = at_once(&s, 15, "/api/v1/auth/login", None, wrong).await;
    assert_eq!((refused, blocked), (10, 5));
}

#[tokio::test]
async fn only_checked_passwords_count_as_attempts() {
    let s = TestServer::new(&[]).await;
    s.user("alice", None).await;
    let uri = "/api/v1/auth/login";
    let right = json!({"username": "alice", "password": "correct horse battery"});
    assert_eq!(at_once(&s, 30, uri, None, right.clone()).await, [30, 0, 0]);

    // Clients that hang up while others are being served.
    let requests = (0..100).map(|_| s.post(uri, None, right.clone()));
    let all = futures_util::future::join_all(requests);
    let _ = tokio::time::timeout(std::time::Duration::from_millis(20), all).await;
    assert_eq!(s.post(uri, None, right).await.status, 200);
}

#[tokio::test]
async fn a_session_cannot_be_used_to_guess_the_password() {
    let s = TestServer::new(&[]).await;
    let t = s.user("alice", None).await;
    let change = |current: &str| json!({"current_password": current, "new_password": "Kaffee Fenster Wolke"});
    let uri = "/api/v1/auth/password";
    let [_, refused, blocked] = at_once(&s, 15, uri, Some(&t), change("not the password")).await;
    assert_eq!((refused, blocked), (10, 5));
    let right = change("correct horse battery");
    assert_eq!(s.post(uri, Some(&t), right).await.status, 429);

    // Whoever knows the password can still sign in and change it.
    let login = json!({"username": "alice", "password": "correct horse battery"});
    let res = s.post("/api/v1/auth/login", None, login).await;
    assert_eq!(res.status, 200, "{}", res.body);
    let fresh = res.body["token"].as_str().unwrap().to_owned();
    let right = change("correct horse battery");
    assert_eq!(s.post(uri, Some(&fresh), right).await.status, 204);
    assert_eq!(s.get("/api/v1/auth/me", &t).await.status, 401);
}

#[tokio::test]
async fn signing_in_clears_away_expired_sessions() {
    let s = TestServer::new(&[]).await;
    s.user("alice", None).await;
    let login = json!({"username": "alice", "password": "correct horse battery"});
    s.post("/api/v1/auth/login", None, login.clone()).await;
    sqlx::query("UPDATE sessions SET expires_at = '1970-01-01T00:00:01.000Z' WHERE rowid = (SELECT MIN(rowid) FROM sessions)")
        .execute(&s.db)
        .await
        .unwrap();

    s.post("/api/v1/auth/login", None, login).await;

    let expiries: Vec<String> = sqlx::query_scalar("SELECT expires_at FROM sessions")
        .fetch_all(&s.db)
        .await
        .unwrap();
    assert_eq!(expiries.len(), 2);
    assert!(expiries.iter().all(|e| e.as_str() > "2026"));
}

#[tokio::test]
async fn new_passwords_must_be_long_and_hard_to_guess() {
    let s = TestServer::new(&[]).await;
    let weak = [
        ("vT7#kQ2m!xLp9", "invalid"),
        ("Passwort123456", "weak_password"),
        ("mustermann-2026", "weak_password"),
    ];

    for (password, code) in weak {
        let body = json!({"username": "erika.mustermann", "password": password});
        let res = s.post("/api/v1/auth/signup", None, body).await;
        assert_eq!(res.status, 422, "{}", res.body);
        assert_eq!(res.body["code"], code, "{}", res.body);
    }

    let body =
        json!({"username": "erika", "password": "mustermann-2026", "display_name": "Erika Mustermann"});
    let res = s.post("/api/v1/auth/signup", None, body).await;
    assert_eq!(res.body["code"], "weak_password", "{}", res.body);

    let token = s.user("erika.mustermann", None).await;
    for (password, code) in weak {
        let body = json!({"current_password": "correct horse battery", "new_password": password});
        let res = s.post("/api/v1/auth/password", Some(&token), body).await;
        assert_eq!(res.status, 422, "{}", res.body);
        assert_eq!(res.body["code"], code, "{}", res.body);
    }
}

#[tokio::test]
async fn a_useless_invitation_is_reported_before_a_weak_password() {
    let s = TestServer::new(&[("SIGNUP", "invite")]).await;
    s.user("alice", None).await;

    for password in ["Passwort", "Passwort123456"] {
        let body = json!({"username": "bob", "password": password, "invitation": "unknown"});
        let res = s.post("/api/v1/auth/signup", None, body).await;
        assert_eq!(res.status, 403, "{}", res.body);
    }
}

#[tokio::test]
async fn a_taken_username_is_reported_before_a_weak_password() {
    let s = TestServer::new(&[("SIGNUP", "open")]).await;
    s.user("bob", None).await;

    for password in ["Passwort", "Passwort123456"] {
        let body = json!({"username": "BOB", "password": password});
        let res = s.post("/api/v1/auth/signup", None, body).await;
        assert_eq!(res.status, 409, "{}", res.body);
    }
}

#[tokio::test]
async fn a_wrong_current_password_is_reported_before_a_weak_new_one() {
    let s = TestServer::new(&[]).await;
    let token = s.user("alice", None).await;

    for current in ["wrong password", &"x".repeat(1025)] {
        let body = json!({"current_password": current, "new_password": "Passwort123456"});
        let res = s.post("/api/v1/auth/password", Some(&token), body).await;
        assert_eq!(res.status, 401, "{}", res.body);
    }
}

#[tokio::test]
async fn an_account_without_a_password_cannot_change_it_whatever_the_new_one() {
    let s = TestServer::new(&[]).await;
    let token = s.user("alice", None).await;
    sqlx::query("DELETE FROM credentials")
        .execute(&s.db)
        .await
        .unwrap();

    for password in ["Passwort", "Passwort123456"] {
        let body = json!({"current_password": "", "new_password": password});
        let res = s.post("/api/v1/auth/password", Some(&token), body).await;
        assert_eq!(res.status, 403, "{}", res.body);
    }
}

#[tokio::test]
async fn a_password_from_before_the_rules_still_works_until_it_is_changed() {
    let s = TestServer::new(&[]).await;
    s.user("alice", None).await;
    let short = "x".repeat(5);
    let hash = ferrofolio_server::auth::password::hash(short.clone())
        .await
        .unwrap();
    sqlx::query("UPDATE credentials SET password_hash = ?")
        .bind(hash)
        .execute(&s.db)
        .await
        .unwrap();

    let body = json!({"username": "alice", "password": short});
    let res = s.post("/api/v1/auth/login", None, body).await;
    assert_eq!(res.status, 200, "{}", res.body);
    let token = res.body["token"].as_str().unwrap().to_owned();

    let body = json!({"current_password": short, "new_password": "an even longer password"});
    let res = s.post("/api/v1/auth/password", Some(&token), body).await;
    assert_eq!(res.status, 204, "{}", res.body);
}

#[tokio::test]
async fn cookie_sessions_need_the_csrf_header_to_change_data() {
    let s = TestServer::new(&[]).await;
    let token = s.user("alice", None).await;
    let cookie = format!("theme=dark; ferrofolio_session={token}");

    let read = Request::get("/api/v1/auth/me").header(header::COOKIE, &cookie);
    assert_eq!(s.dispatch(read, None).await.status, 200);

    let body = json!({"name": "Family"});
    let forged = Request::post("/api/v1/portfolios").header(header::COOKIE, &cookie);
    assert_eq!(s.dispatch(forged, Some(body.clone())).await.status, 403);

    let ok = Request::post("/api/v1/portfolios")
        .header(header::COOKIE, &cookie)
        .header("x-ferrofolio-csrf", "1");
    assert_eq!(s.dispatch(ok, Some(body)).await.status, 201);
}

#[tokio::test]
async fn a_login_method_can_be_removed_while_something_else_is_stored() {
    let s = TestServer::new(&[]).await;
    let token = s.user("alice", None).await;
    let passkey = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO credentials (id, user_id, kind, passkey) SELECT ?, id, 'passkey', '{}' FROM users",
    )
    .bind(passkey.to_string())
    .execute(&s.db)
    .await
    .unwrap();

    let other = s.db.begin_with("BEGIN IMMEDIATE").await.unwrap();
    let uri = format!("/api/v1/auth/credentials/{passkey}");
    let remove = s.send(Method::DELETE, &uri, Some(&token), None);
    let finish = async {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        other.commit().await.unwrap();
    };
    let (res, ()) = tokio::join!(remove, finish);
    assert_eq!(res.status, 204, "{}", res.body);
}

#[tokio::test]
async fn portfolios_are_private_until_shared() {
    let s = TestServer::new(&[("SIGNUP", "open")]).await;
    let alice = s.user("alice", None).await;
    let bob = s.user("bob", None).await;
    let bob_id = s.get("/api/v1/auth/me", &bob).await.body["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let p = s
        .post("/api/v1/portfolios", Some(&alice), json!({"name": "Family"}))
        .await;
    assert_eq!(p.status, 201, "{}", p.body);
    assert_eq!(p.body["role"], "owner");
    assert_eq!(p.body["base_currency"], "EUR");
    let pid = p.body["id"].as_str().unwrap().to_owned();
    let base = format!("/api/v1/portfolios/{pid}");

    // Not shared: invisible to bob.
    assert_eq!(s.get(&base, &bob).await.status, 404);
    assert_eq!(s.get("/api/v1/portfolios", &bob).await.body, json!([]));

    // Viewer: may read, not write.
    let share = |role: &str| json!({"username": "bob", "role": role});
    let res = s
        .send(
            Method::PUT,
            &format!("{base}/members"),
            Some(&alice),
            Some(share("viewer")),
        )
        .await;
    assert_eq!(res.status, 200, "{}", res.body);
    assert_eq!(res.body[0]["role"], "owner");
    assert_eq!(res.body[1]["role"], "viewer");
    assert_eq!(s.get(&base, &bob).await.body["role"], "viewer");
    let account = json!({"name": "Girokonto", "kind": "checking"});
    assert_eq!(
        s.post(&format!("{base}/accounts"), Some(&bob), account.clone())
            .await
            .status,
        403
    );

    // Editor: may write, but not share.
    s.send(
        Method::PUT,
        &format!("{base}/members"),
        Some(&alice),
        Some(share("editor")),
    )
    .await;
    assert_eq!(
        s.post(&format!("{base}/accounts"), Some(&bob), account)
            .await
            .status,
        201
    );
    let res = s
        .send(
            Method::PUT,
            &format!("{base}/members"),
            Some(&bob),
            Some(share("viewer")),
        )
        .await;
    assert_eq!(res.status, 403);

    // Transfer: bob owns it, alice becomes editor; still exactly one owner.
    let res = s
        .post(
            &format!("{base}/transfer"),
            Some(&alice),
            json!({"user_id": bob_id}),
        )
        .await;
    assert_eq!(res.status, 200, "{}", res.body);
    let owners: Vec<_> = res
        .body
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "owner")
        .collect();
    assert_eq!(owners.len(), 1);
    assert_eq!(owners[0]["user"]["username"], "bob");
    assert_eq!(
        s.send(Method::DELETE, &base, Some(&alice), None).await.status,
        403
    );

    // The owner cannot leave; others can.
    let res = s
        .send(
            Method::DELETE,
            &format!("{base}/members/{bob_id}"),
            Some(&bob),
            None,
        )
        .await;
    assert_eq!(res.status, 422);
    let alice_id = s.get("/api/v1/auth/me", &alice).await.body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let res = s
        .send(
            Method::DELETE,
            &format!("{base}/members/{alice_id}"),
            Some(&alice),
            None,
        )
        .await;
    assert_eq!(res.status, 204);
    assert_eq!(s.get(&base, &alice).await.status, 404);

    assert_eq!(s.send(Method::DELETE, &base, Some(&bob), None).await.status, 200);
    assert_eq!(s.get(&base, &bob).await.status, 404);
}

#[tokio::test]
async fn accounts_balances_and_summary() {
    let s = TestServer::new(&[]).await;
    let t = s.user("alice", None).await;
    let pid = s
        .post("/api/v1/portfolios", Some(&t), json!({"name": "Mine"}))
        .await
        .body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let base = format!("/api/v1/portfolios/{pid}");

    let giro = s
        .post(
            &format!("{base}/accounts"),
            Some(&t),
            json!({"name": "Girokonto", "kind": "checking", "iban": "de89 3704 0044 0532 0130 00"}),
        )
        .await;
    assert_eq!(giro.status, 201, "{}", giro.body);
    assert_eq!(giro.body["iban"], "DE89370400440532013000");
    assert_eq!(giro.body["currency"], "EUR");
    let giro_id = giro.body["id"].as_str().unwrap().to_owned();
    let tg = s
        .post(
            &format!("{base}/accounts"),
            Some(&t),
            json!({"name": "Tagesgeld", "kind": "savings"}),
        )
        .await;
    let tg_id = tg.body["id"].as_str().unwrap().to_owned();

    let balance = |amount: &str, as_of: &str| json!({"amount": amount, "as_of": as_of});
    let res = s
        .post(
            &format!("{base}/accounts/{giro_id}/balances"),
            Some(&t),
            balance("1000", "2026-11-30"),
        )
        .await;
    assert_eq!(res.status, 201, "{}", res.body);
    // A second snapshot for the same day replaces the first.
    s.post(
        &format!("{base}/accounts/{giro_id}/balances"),
        Some(&t),
        balance("1500.50", "2026-12-01"),
    )
    .await;
    s.post(
        &format!("{base}/accounts/{giro_id}/balances"),
        Some(&t),
        balance("1499.50", "2026-12-01"),
    )
    .await;
    s.post(
        &format!("{base}/accounts/{tg_id}/balances"),
        Some(&t),
        balance("10000.00", "2026-12-01"),
    )
    .await;
    let history = s.get(&format!("{base}/accounts/{giro_id}/balances"), &t).await;
    assert_eq!(history.body.as_array().unwrap().len(), 2);
    assert_eq!(history.body[0]["amount"]["amount"], "1499.5");

    let summary = s.get(&format!("{base}/summary"), &t).await;
    assert_eq!(summary.status, 200, "{}", summary.body);
    assert_eq!(
        summary.body["net_worth"],
        json!([{"amount": "11499.5", "currency": "EUR"}])
    );
    assert_eq!(
        summary.body["unallocated_cash"],
        json!([{"amount": "11499.5", "currency": "EUR"}])
    );

    // An account cannot be reached through another portfolio.
    let other = s
        .post("/api/v1/portfolios", Some(&t), json!({"name": "Other"}))
        .await
        .body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        s.get(&format!("/api/v1/portfolios/{other}/accounts/{tg_id}"), &t)
            .await
            .status,
        404
    );

    let res = s
        .send(
            Method::PATCH,
            &format!("{base}/accounts/{giro_id}"),
            Some(&t),
            Some(json!({"archived": true, "iban": ""})),
        )
        .await;
    assert_eq!(res.status, 200, "{}", res.body);
    assert_eq!(res.body["archived"], true);
    assert_eq!(res.body["iban"], Value::Null);
    assert_eq!(res.body["name"], "Girokonto");
    let summary = s.get(&format!("{base}/summary"), &t).await;
    assert_eq!(
        summary.body["net_worth"],
        json!([{"amount": "10000", "currency": "EUR"}])
    );

    // Bad input is rejected with a JSON error.
    let res = s
        .post(
            &format!("{base}/accounts"),
            Some(&t),
            json!({"name": "X", "kind": "spaceship"}),
        )
        .await;
    assert_eq!(res.status, 422);
    assert_eq!(res.body["code"], "invalid");
}

/// A portfolio with accounts that hold the given balances.
async fn portfolio_with(
    s: &TestServer,
    token: &str,
    accounts: &[(&str, &str, &str)],
) -> (String, Vec<String>) {
    let id = |body: &Value| body["id"].as_str().unwrap().to_owned();
    let portfolio = s
        .post("/api/v1/portfolios", Some(token), json!({"name": "Mine"}))
        .await;
    let base = format!("/api/v1/portfolios/{}", id(&portfolio.body));
    let mut ids = Vec::new();
    for (name, kind, balance) in accounts {
        let account = s
            .post(
                &format!("{base}/accounts"),
                Some(token),
                json!({"name": name, "kind": kind}),
            )
            .await;
        ids.push(id(&account.body));
        let balances = format!("{base}/accounts/{}/balances", id(&account.body));
        let res = s.post(&balances, Some(token), json!({"amount": balance})).await;
        assert_eq!(res.status, 201, "{}", res.body);
    }
    (base, ids)
}

fn eur(amount: &str) -> Value {
    json!({"amount": amount, "currency": "EUR"})
}

#[tokio::test]
async fn savings_goals_share_accounts_by_priority_and_weight() {
    let s = TestServer::new(&[]).await;
    let t = s.user("alice", None).await;
    let accounts = [
        ("Girokonto", "checking", "1100"),
        ("Tagesgeld", "savings", "2000"),
        ("Bargeld", "cash", "150"),
    ];
    let (base, ids) = portfolio_with(&s, &t, &accounts).await;
    let [giro, tagesgeld, cash] = &ids[..] else {
        panic!("three accounts")
    };
    let mut goals = Vec::new();
    for (name, priority, target, from) in [
        ("Notgroschen", 1, "2500", [tagesgeld, giro]),
        ("Urlaub", 2, "1000", [cash, giro]),
        ("Auto", 2, "3000", [tagesgeld, giro]),
    ] {
        let res = s
            .post(
                &format!("{base}/savings-goals"),
                Some(&t),
                json!({"name": name, "priority": priority, "target": eur(target), "account_ids": from}),
            )
            .await;
        assert_eq!(res.status, 201, "{}", res.body);
        assert_eq!(res.body["account_ids"], json!(from));
        goals.push(res.body["id"].as_str().unwrap().to_owned());
    }
    let [emergency, holiday, car] = &goals[..] else {
        panic!("three goals")
    };
    let progress = async || -> Vec<(String, String)> {
        let summary = s.get(&format!("{base}/summary"), &t).await;
        assert_eq!(summary.status, 200, "{}", summary.body);
        let text = |v: &Value| v["amount"].as_str().unwrap().to_owned();
        let goals = summary.body["savings_goals"].as_array().unwrap();
        goals
            .iter()
            .map(|g| (text(&g["saved"]), text(&g["missing"])))
            .collect()
    };
    let amounts = |list: [(&str, &str); 3]| list.map(|(a, b)| (a.to_owned(), b.to_owned()));
    assert_eq!(
        progress().await,
        amounts([("2500", "0"), ("300", "700"), ("450", "2550")])
    );

    let weighting = json!({"mode": "custom", "weights": [
        {"goal_id": holiday, "weight": 60},
        {"goal_id": car, "weight": 40}
    ]});
    let uri = format!("{base}/accounts/{giro}/goal-weighting");
    let res = s.send(Method::PUT, &uri, Some(&t), Some(weighting.clone())).await;
    assert_eq!(res.status, 200, "{}", res.body);
    assert_eq!(res.body["goal_weighting"], weighting);
    assert_eq!(
        progress().await,
        amounts([("2500", "0"), ("510", "490"), ("240", "2760")])
    );
    let summary = s.get(&format!("{base}/summary"), &t).await.body;
    assert_eq!(
        summary["savings_goals"][1]["accounts"],
        json!([
            {"account_id": cash, "amount": eur("150")},
            {"account_id": giro, "amount": eur("360")}
        ])
    );
    assert_eq!(summary["unallocated_cash"], json!([eur("0")]));

    // A new order of accounts keeps the weights.
    let goal = format!("{base}/savings-goals/{holiday}");
    let change = json!({"account_ids": [giro, cash], "priority": 1, "target": eur("400"), "name": "Reise"});
    let res = s.send(Method::PATCH, &goal, Some(&t), Some(change)).await;
    assert_eq!(res.status, 200, "{}", res.body);
    assert_eq!(res.body["account_ids"], json!([giro, cash]));
    assert_eq!(
        (&res.body["name"], &res.body["priority"]),
        (&json!("Reise"), &json!(1))
    );
    let account = s.get(&format!("{base}/accounts/{giro}"), &t).await;
    assert_eq!(account.body["goal_weighting"], weighting);

    assert_eq!(s.send(Method::DELETE, &goal, Some(&t), None).await.status, 204);
    assert_eq!(s.send(Method::DELETE, &goal, Some(&t), None).await.status, 404);
    let res = s
        .post(
            &format!("{base}/savings-goals"),
            Some(&t),
            json!({"name": "Rad", "priority": 5, "target": eur("10")}),
        )
        .await;
    assert_eq!(res.status, 201, "{}", res.body);

    // The summary has the accounts it was worked out from.
    let summary = s.get(&format!("{base}/summary"), &t).await.body;
    let list = s.get(&format!("{base}/accounts"), &t).await.body;
    assert_eq!(summary["accounts"], list);

    // A credit card cannot hold savings, so the goals have to let go first.
    let card = json!({"kind": "credit_card"});
    let uri = format!("{base}/accounts/{giro}");
    let res = s.send(Method::PATCH, &uri, Some(&t), Some(card.clone())).await;
    assert_eq!(res.status, 409, "{}", res.body);
    for id in [emergency, car] {
        let goal = format!("{base}/savings-goals/{id}");
        let change = json!({"account_ids": [tagesgeld]});
        let res = s.send(Method::PATCH, &goal, Some(&t), Some(change)).await;
        assert_eq!(res.status, 200, "{}", res.body);
    }
    let res = s.send(Method::PATCH, &uri, Some(&t), Some(card)).await;
    assert_eq!(res.status, 200, "{}", res.body);
    stored::assert_uniform(&s.db, &["savings_goals", "accounts"]).await;
}

#[tokio::test]
async fn savings_goals_can_be_changed_at_the_same_time() {
    let s = std::sync::Arc::new(TestServer::new(&[]).await);
    let t = s.user("alice", None).await;
    let (base, ids) = portfolio_with(&s, &t, &[("Giro", "checking", "100")]).await;
    let goals = format!("{base}/savings-goals");
    let goal = json!({"name": "Urlaub", "priority": 1, "target": eur("10"), "account_ids": ids});
    let id = s.post(&goals, Some(&t), goal.clone()).await.body["id"].clone();
    let weighting = json!({"mode": "custom", "weights": [{"goal_id": id, "weight": 50}]});
    let requests = [
        (Method::POST, goals.clone(), goal, 201),
        (
            Method::PATCH,
            format!("{goals}/{}", id.as_str().unwrap()),
            json!({"priority": 2, "account_ids": ids}),
            200,
        ),
        (
            Method::PUT,
            format!("{base}/accounts/{}/goal-weighting", ids[0]),
            weighting,
            200,
        ),
    ];
    let mut running = tokio::task::JoinSet::new();
    for (method, uri, body, status) in requests.iter().cycle().take(30).cloned() {
        let (s, t) = (s.clone(), t.clone());
        running.spawn(async move {
            let res = s.send(method.clone(), &uri, Some(&t), Some(body)).await;
            assert_eq!(res.status, status, "{method} {uri}: {}", res.body);
        });
    }
    while let Some(done) = running.join_next().await {
        done.unwrap();
    }
    assert_eq!(s.get(&goals, &t).await.body.as_array().unwrap().len(), 11);
}

/// Reserves had no limit, so a goal made from one can have more accounts.
#[tokio::test]
async fn a_savings_goal_with_too_many_accounts_can_still_be_changed() {
    let s = TestServer::new(&[]).await;
    let t = s.user("alice", None).await;
    let names: Vec<String> = (0..23).map(|i| format!("Konto {i}")).collect();
    let accounts: Vec<_> = names.iter().map(|n| (n.as_str(), "savings", "10")).collect();
    let (base, ids) = portfolio_with(&s, &t, &accounts).await;
    let goal = json!({"name": "Urlaub", "priority": 1, "target": eur("10")});
    let created = s.post(&format!("{base}/savings-goals"), Some(&t), goal).await;
    let id = created.body["id"].as_str().unwrap();
    for (position, account) in ids[..22].iter().enumerate() {
        sqlx::query("INSERT INTO savings_goal_accounts (goal_id, account_id, position) VALUES (?, ?, ?)")
            .bind(id)
            .bind(account)
            .bind(position as i64)
            .execute(&s.db)
            .await
            .unwrap();
    }
    let reversed: Vec<_> = ids[..22].iter().rev().collect();
    let swapped: Vec<_> = ids[1..23].iter().collect();
    let fewer: Vec<_> = ids[..21].iter().collect();
    for (linked, status) in [(reversed, 200), (swapped, 422), (fewer, 200)] {
        let change = json!({"account_ids": linked});
        let uri = format!("{base}/savings-goals/{id}");
        let res = s.send(Method::PATCH, &uri, Some(&t), Some(change)).await;
        assert_eq!(res.status, status, "{} accounts: {}", linked.len(), res.body);
    }
}

#[tokio::test]
async fn a_savings_goal_can_change_its_currency() {
    let s = TestServer::new(&[]).await;
    let t = s.user("alice", None).await;
    let (base, ids) = portfolio_with(&s, &t, &[("Giro", "checking", "500")]).await;
    let new = json!({"name": "Trip", "priority": 1, "target": eur("100"), "account_ids": ids});
    let goals = format!("{base}/savings-goals");
    let id = s.post(&goals, Some(&t), new).await.body["id"].clone();
    let goal = format!("{goals}/{}", id.as_str().unwrap());
    let patch = async |uri: &str, change: Value| s.send(Method::PATCH, uri, Some(&t), Some(change)).await;
    let target = |amount: &str, currency: &str| json!({"target": {"amount": amount, "currency": currency}});

    assert_eq!(patch(&goal, target("100", "USD")).await.status, 422);
    let mut change = target("100", "USD");
    change["account_ids"] = json!([]);
    assert_eq!(patch(&goal, change).await.status, 200);

    // A goal that was a reserve without a target has none yet.
    sqlx::query("UPDATE savings_goals SET target_amount = '0.00'")
        .execute(&s.db)
        .await
        .unwrap();
    let res = patch(&goal, target("0", "EUR")).await;
    assert_eq!(
        (res.status, &res.body["target"]["currency"]),
        (200, &json!("EUR"))
    );
    assert_eq!(patch(&goal, target("5", "EUR")).await.status, 200);
    assert_eq!(patch(&goal, target("0", "EUR")).await.status, 422);
}

#[tokio::test]
async fn a_savings_goal_sent_twice_is_created_once() {
    let s = TestServer::new(&[]).await;
    let t = s.user("alice", None).await;
    let (base, ids) = portfolio_with(&s, &t, &[("Giro", "checking", "500")]).await;
    let (other, _) = portfolio_with(&s, &t, &[]).await;
    let new = json!({
        "id": uuid::Uuid::now_v7(), "name": "Trip", "priority": 1, "target": eur("100"), "account_ids": ids
    });
    let post = async |base: &str, new: &Value| {
        s.post(&format!("{base}/savings-goals"), Some(&t), new.clone())
            .await
    };
    let first = post(&base, &new).await;
    assert_eq!((first.status, &first.body["id"]), (201, &new["id"]));

    let mut again = new.clone();
    again["name"] = json!("Holiday");
    let second = post(&base, &again).await;
    assert_eq!((second.status, &second.body), (200, &first.body));
    let list = s.get(&format!("{base}/savings-goals"), &t).await.body;
    assert_eq!(list, json!([first.body]));

    again["account_ids"] = json!([]);
    assert_eq!(post(&other, &again).await.status, 409);

    // The request comes again after someone deleted the goal.
    let goal = format!("{base}/savings-goals/{}", new["id"].as_str().unwrap());
    assert_eq!(s.send(Method::DELETE, &goal, Some(&t), None).await.status, 204);
    for base in [&base, &other] {
        assert_eq!(post(base, &again).await.status, 409);
    }
    let list = s.get(&format!("{base}/savings-goals"), &t).await.body;
    assert_eq!(list, json!([]));
    assert_eq!(s.send(Method::DELETE, &base, Some(&t), None).await.status, 200);
}

#[tokio::test]
async fn a_refused_account_change_books_no_interest() {
    let s = TestServer::new(&[]).await;
    let t = s.user("alice", None).await;
    let (base, ids) = portfolio_with(&s, &t, &[("Tagesgeld", "savings", "1000")]).await;
    let goal = json!({"name": "Trip", "priority": 1, "target": eur("100"), "account_ids": ids});
    s.post(&format!("{base}/savings-goals"), Some(&t), goal).await;
    let account = format!("{base}/accounts/{}", ids[0]);
    let patch = async |change: Value| {
        s.send(Method::PATCH, &account, Some(&t), Some(change))
            .await
            .status
    };
    let bookings = async || {
        let list = s.get(&format!("{account}/bookings"), &t).await.body;
        list.as_array().unwrap().len()
    };
    let interest = json!({"rate": "3", "interval": "monthly", "auto_book": true});
    assert_eq!(patch(json!({"interest": interest})).await, 200);
    for due in [
        "UPDATE accounts SET interest_booked_until = '2025-01-31'",
        "UPDATE balances SET as_of = '2025-01-01'",
    ] {
        sqlx::query(due).execute(&s.db).await.unwrap();
    }

    let refused = json!({"interest": interest, "kind": "credit_card"});
    assert_eq!(patch(refused).await, 409);
    let refused = json!({"interest": interest, "iban": "DE00"});
    assert_eq!(patch(refused).await, 422);
    assert_eq!(bookings().await, 0);
    assert_eq!(patch(json!({"interest": interest})).await, 200);
    assert!(bookings().await > 0);
}

#[tokio::test]
async fn savings_goals_reject_what_they_cannot_use() {
    let s = TestServer::new(&[]).await;
    let t = s.user("alice", None).await;
    let accounts = [("Giro", "checking", "100"), ("Karte", "credit_card", "-50")];
    let (base, ids) = portfolio_with(&s, &t, &accounts).await;
    let (_, foreign) = portfolio_with(&s, &t, &[("Giro", "checking", "100")]).await;
    let usd = s
        .post(
            &format!("{base}/accounts"),
            Some(&t),
            json!({"name": "Dollar", "kind": "savings", "currency": "USD"}),
        )
        .await;
    let goals = format!("{base}/savings-goals");
    let goal = |change: Value| {
        let mut body =
            json!({"name": "Urlaub", "priority": 1, "target": eur("1000"), "account_ids": [ids[0]]});
        body.as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        body
    };
    let created = s.post(&goals, Some(&t), goal(json!({}))).await;
    assert_eq!(created.status, 201, "{}", created.body);
    let uri = format!("{goals}/{}", created.body["id"].as_str().unwrap());
    for (change, status) in [
        (json!({"name": " "}), 422),
        (json!({"priority": 0}), 422),
        (json!({"priority": 6}), 422),
        (json!({"target": eur("0")}), 422),
        (json!({"target": eur("-5")}), 422),
        (json!({"target": eur("1000000000000000")}), 422),
        (json!({"target": {"amount": "5", "currency": "USD"}}), 422),
        (json!({"account_ids": [ids[0], ids[0]]}), 422),
        (json!({"account_ids": [ids[1]]}), 422),
        (json!({"account_ids": [usd.body["id"]]}), 422),
        (json!({"account_ids": [foreign[0]]}), 404),
    ] {
        let res = s.post(&goals, Some(&t), goal(change.clone())).await;
        assert_eq!(res.status, status, "create {change}: {}", res.body);
        let res = s.send(Method::PATCH, &uri, Some(&t), Some(change.clone())).await;
        assert_eq!(res.status, status, "update {change}: {}", res.body);
    }
    let list = s.get(&goals, &t).await;
    assert_eq!(list.body, json!([created.body]));
    for _ in 1..50 {
        let res = s.post(&goals, Some(&t), goal(json!({}))).await;
        assert_eq!(res.status, 201, "{}", res.body);
    }
    assert_eq!(s.post(&goals, Some(&t), goal(json!({}))).await.status, 422);

    let mut many = vec![json!(ids[0])];
    for i in 1..21 {
        let account = json!({"name": format!("Konto {i}"), "kind": "savings"});
        let res = s.post(&format!("{base}/accounts"), Some(&t), account).await;
        many.push(res.body["id"].clone());
    }
    for (accounts, status) in [(&many[..], 422), (&many[..20], 200), (&many[..1], 200)] {
        let change = json!({"account_ids": accounts});
        let res = s.send(Method::PATCH, &uri, Some(&t), Some(change)).await;
        assert_eq!(res.status, status, "{} accounts: {}", accounts.len(), res.body);
    }

    let id = &created.body["id"];
    for (weights, account, status) in [
        (json!([{"goal_id": id, "weight": 101}]), &ids[0], 422),
        (
            json!([{"goal_id": id, "weight": 1}, {"goal_id": id, "weight": 2}]),
            &ids[0],
            422,
        ),
        // The goal does not use this account.
        (json!([{"goal_id": id, "weight": 1}]), &ids[1], 404),
    ] {
        let res = s
            .send(
                Method::PUT,
                &format!("{base}/accounts/{account}/goal-weighting"),
                Some(&t),
                Some(json!({"mode": "custom", "weights": weights})),
            )
            .await;
        assert_eq!(res.status, status, "{weights}: {}", res.body);
    }

    // Viewers see goals but cannot change them.
    let code = s.invite(&t).await;
    let bob = s.user("bob", Some(&code)).await;
    let share = json!({"username": "bob", "role": "viewer"});
    s.send(Method::PUT, &format!("{base}/members"), Some(&t), Some(share))
        .await;
    assert_eq!(s.get(&goals, &bob).await.status, 200);
    let carol = s.user("carol", Some(&s.invite(&t).await)).await;
    let weighting = format!("{base}/accounts/{}/goal-weighting", ids[0]);
    for (method, uri, body) in [
        (Method::POST, &goals, Some(goal(json!({})))),
        (Method::PATCH, &uri, Some(json!({"name": "Meins"}))),
        (Method::DELETE, &uri, None),
        (
            Method::PUT,
            &weighting,
            Some(json!({"mode": "custom", "weights": []})),
        ),
    ] {
        for (user, status) in [(&bob, 403), (&carol, 404)] {
            let res = s.send(method.clone(), uri, Some(user), body.clone()).await;
            assert_eq!(res.status, status, "{method} {uri}: {}", res.body);
        }
    }
    assert_eq!(s.get(&goals, &carol).await.status, 404);

    // Carol cannot reach the goal through a portfolio of her own either.
    let (hers, her_ids) = portfolio_with(&s, &carol, &[("Giro", "checking", "100")]).await;
    let through = format!("{hers}/savings-goals/{}", id.as_str().unwrap());
    let weights = json!({"mode": "custom", "weights": [{"goal_id": id, "weight": 1}]});
    let weighting = format!("{hers}/accounts/{}/goal-weighting", her_ids[0]);
    for (method, uri, body) in [
        (Method::PATCH, through.clone(), Some(json!({"name": "Meins"}))),
        (Method::DELETE, through, None),
        (Method::PUT, weighting, Some(weights)),
    ] {
        let res = s.send(method.clone(), &uri, Some(&carol), body).await;
        assert_eq!(res.status, 404, "{method} {uri}: {}", res.body);
    }
}

#[tokio::test]
async fn holdings_savings_plans_and_the_investment_summary() {
    let s = TestServer::new(&[]).await;
    let t = s.user("alice", None).await;
    let code = s.invite(&t).await;
    let bob = s.user("bob", Some(&code)).await;
    let pid = s
        .post("/api/v1/portfolios", Some(&t), json!({"name": "Mine"}))
        .await
        .body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let base = format!("/api/v1/portfolios/{pid}");
    let account = |name: &str, kind: &str| json!({"name": name, "kind": kind});
    let depot = s
        .post(
            &format!("{base}/accounts"),
            Some(&t),
            account("Depot", "brokerage"),
        )
        .await;
    let depot_id = depot.body["id"].as_str().unwrap().to_owned();
    let giro = s
        .post(&format!("{base}/accounts"), Some(&t), account("Giro", "checking"))
        .await;
    let giro_id = giro.body["id"].as_str().unwrap().to_owned();
    s.post(
        &format!("{base}/accounts/{giro_id}/balances"),
        Some(&t),
        json!({"amount": "2000", "as_of": "2026-12-01"}),
    )
    .await;

    let holdings = format!("{base}/accounts/{depot_id}/holdings");
    let world = s
        .post(
            &holdings,
            Some(&t),
            json!({"name": "MSCI World", "isin": "ie00b4l5y983", "asset_class": "etf",
                   "quantity": "100", "cost_basis": "8000", "price": "100", "price_as_of": "2026-12-15"}),
        )
        .await;
    assert_eq!(world.status, 201, "{}", world.body);
    assert_eq!(world.body["isin"], "IE00B4L5Y983");
    assert_eq!(world.body["value"]["amount"], "10000");
    assert_eq!(world.body["gain"]["amount"], "2000");
    let world_id = world.body["id"].as_str().unwrap().to_owned();

    // quantity × price would not fit a Decimal: refused before anything is stored.
    let huge = s
        .post(
            &holdings,
            Some(&t),
            json!({"name": "Huge", "asset_class": "other", "quantity": "100000000000000000000", "price": "1000000000"}),
        )
        .await;
    assert_eq!(huge.status, 422, "{}", huge.body);

    // A symbol-only position that turns out to be crypto moves to a crypto instrument.
    let btc = s
        .post(
            &holdings,
            Some(&t),
            json!({"name": "Bitcoin", "symbol": "BTC", "asset_class": "stock", "quantity": "0", "price_mode": "manual"}),
        )
        .await;
    assert_eq!(btc.status, 201, "{}", btc.body);
    let btc_id = btc.body["id"].as_str().unwrap().to_owned();
    let moved = s
        .send(
            Method::PATCH,
            &format!("{base}/holdings/{btc_id}"),
            Some(&t),
            Some(json!({"asset_class": "crypto"})),
        )
        .await;
    assert_eq!(moved.status, 200, "{}", moved.body);
    let kind: String = sqlx::query_scalar(
        "SELECT i.kind FROM holdings h JOIN instruments i ON i.id = h.instrument_id WHERE h.id = ?",
    )
    .bind(&btc_id)
    .fetch_one(&s.db)
    .await
    .unwrap();
    assert_eq!(kind, "crypto");
    let gone = s
        .send(
            Method::DELETE,
            &format!("{base}/holdings/{btc_id}"),
            Some(&t),
            None,
        )
        .await;
    assert_eq!(gone.status, 204, "{}", gone.body);

    let bad = s
        .post(
            &holdings,
            Some(&t),
            json!({"name": "X", "isin": "IE00B4L5Y984", "asset_class": "etf", "quantity": "1"}),
        )
        .await;
    assert_eq!(bad.status, 422, "{}", bad.body);
    let dup = s
        .post(
            &holdings,
            Some(&t),
            json!({"name": "Again", "isin": "IE00B4L5Y983", "asset_class": "etf", "quantity": "1"}),
        )
        .await;
    assert_eq!(dup.status, 409, "{}", dup.body);
    let stock = s
        .post(
            &holdings,
            Some(&t),
            json!({"name": "Apple", "asset_class": "stock", "quantity": "10", "cost_basis": "1500"}),
        )
        .await;
    assert_eq!(stock.status, 201, "{}", stock.body);
    assert!(stock.body["value"].is_null());
    assert_eq!(
        s.post(
            &holdings,
            Some(&bob),
            json!({"name": "Nope", "asset_class": "stock", "quantity": "1"})
        )
        .await
        .status,
        404
    );

    // A new price updates value and gain.
    let res = s
        .send(
            Method::PATCH,
            &format!("{base}/holdings/{world_id}"),
            Some(&t),
            Some(json!({"price": "110"})),
        )
        .await;
    assert_eq!(res.status, 200, "{}", res.body);
    assert_eq!(res.body["value"]["amount"], "11000");
    assert_eq!(res.body["gain"]["amount"], "3000");

    let plans = format!("{base}/savings-plans");
    let plan = s
        .post(
            &plans,
            Some(&t),
            json!({"account_id": depot_id, "holding_id": world_id, "amount": "300",
                   "interval": "monthly", "day_of_month": 15}),
        )
        .await;
    assert_eq!(plan.status, 201, "{}", plan.body);
    assert_eq!(plan.body["name"], "MSCI World");
    assert_eq!(plan.body["isin"], "IE00B4L5Y983");
    assert_eq!(plan.body["monthly"]["amount"], "300");
    assert!(plan.body["next_execution"].is_string());
    let quarterly = s
        .post(
            &plans,
            Some(&t),
            json!({"account_id": depot_id, "name": "Apple", "amount": "150", "interval": "quarterly"}),
        )
        .await;
    assert_eq!(quarterly.status, 201, "{}", quarterly.body);
    assert_eq!(quarterly.body["monthly"]["amount"], "50");
    let bad_day = s
        .post(
            &plans,
            Some(&t),
            json!({"account_id": depot_id, "name": "X", "amount": "1", "interval": "monthly", "day_of_month": 31}),
        )
        .await;
    assert_eq!(bad_day.status, 422, "{}", bad_day.body);
    let q_id = quarterly.body["id"].as_str().unwrap().to_owned();
    let paused = s
        .send(
            Method::PATCH,
            &format!("{plans}/{q_id}"),
            Some(&t),
            Some(json!({"active": false})),
        )
        .await;
    assert_eq!(paused.status, 200, "{}", paused.body);
    assert!(paused.body["next_execution"].is_null());

    let summary = s.get(&format!("{base}/summary"), &t).await.body;
    // Depot 11000 (ETF) + 1500 (stock at cost) + 2000 cash.
    assert_eq!(summary["net_worth"][0]["amount"], "14500");
    assert_eq!(summary["investments"][0]["amount"], "12500");
    // Both known costs: 8000 (priced ETF) + 1500 (unpriced stock).
    assert_eq!(summary["invested"][0]["amount"], "9500");
    assert_eq!(summary["gain"][0]["amount"], "3000");
    assert_eq!(summary["savings_per_month"][0]["amount"], "300");
    assert_eq!(summary["cash"][0]["amount"], "2000");
    let groups: Vec<&str> = summary["allocation"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["group"].as_str().unwrap())
        .collect();
    assert_eq!(groups, ["etf", "cash", "stock"]);
    let accounts = s.get(&format!("{base}/accounts"), &t).await.body;
    let depot = accounts
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == depot_id)
        .unwrap();
    assert_eq!(depot["value"]["amount"], "12500");

    // Deleting a position keeps its plan but unlinks it.
    let res = s
        .send(
            Method::DELETE,
            &format!("{base}/holdings/{world_id}"),
            Some(&t),
            None,
        )
        .await;
    assert_eq!(res.status, 204);
    let list = s.get(&plans, &t).await.body;
    let plan = list
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "MSCI World")
        .unwrap();
    assert!(plan["holding_id"].is_null());
    assert_eq!(
        s.get(&format!("{base}/holdings"), &t)
            .await
            .body
            .as_array()
            .unwrap()
            .len(),
        1
    );
    stored::assert_uniform(&s.db, &["holdings", "instruments"]).await;
}

#[tokio::test]
async fn transactions_drive_quantity_and_cost_and_the_histories() {
    let s = TestServer::new(&[]).await;
    let t = s.user("alice", None).await;
    let code = s.invite(&t).await;
    let bob = s.user("bob", Some(&code)).await;
    let pid = s
        .post("/api/v1/portfolios", Some(&t), json!({"name": "Mine"}))
        .await
        .body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let base = format!("/api/v1/portfolios/{pid}");
    let depot = s
        .post(
            &format!("{base}/accounts"),
            Some(&t),
            json!({"name": "Depot", "kind": "brokerage"}),
        )
        .await
        .body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let holding = s
        .post(
            &format!("{base}/accounts/{depot}/holdings"),
            Some(&t),
            json!({"name": "Apple", "asset_class": "stock", "quantity": "10", "cost_basis": "1000",
                   "price": "150", "price_as_of": "2026-12-15", "price_mode": "manual"}),
        )
        .await;
    assert_eq!(holding.status, 201, "{}", holding.body);
    let hid = holding.body["id"].as_str().unwrap().to_owned();
    let txs = format!("{base}/holdings/{hid}/transactions");

    // The first transaction takes over the 10 units as an opening buy.
    let sell = s
        .post(
            &txs,
            Some(&t),
            json!({"kind": "sell", "day": "2026-12-16", "quantity": "4", "price": "150", "fees": "1"}),
        )
        .await;
    assert_eq!(sell.status, 201, "{}", sell.body);
    assert_eq!(sell.body["amount"]["amount"], "600");
    let div = s
        .post(
            &txs,
            Some(&t),
            json!({"kind": "dividend", "day": "2026-12-17", "amount": "5", "taxes": "1.32", "fees": "0.5"}),
        )
        .await;
    assert_eq!(div.status, 201, "{}", div.body);
    let ledger = s.get(&txs, &t).await.body;
    assert_eq!(ledger["transactions"].as_array().unwrap().len(), 3, "{ledger}");
    assert_eq!(ledger["transactions"][2]["source"], "opening");
    assert_eq!(ledger["transactions"][2]["note"], Value::Null);
    // 600 − 1 fee − 400 average cost.
    assert_eq!(ledger["realized_gain"]["amount"], "199");
    // Net of taxes and fees.
    assert_eq!(ledger["dividends"]["amount"], "3.18");
    // The position comes along, from the same snapshot as the ledger.
    assert_eq!(ledger["holding"]["id"], hid.as_str());
    assert_eq!(ledger["holding"]["quantity"], "6");
    assert_eq!(ledger["holding"]["cost_basis"]["amount"], "600");
    let h = s.get(&format!("{base}/holdings"), &t).await.body;
    assert_eq!(h[0]["quantity"], "6");
    assert_eq!(h[0]["cost_basis"]["amount"], "600");

    // Price and gross amount that contradict each other are refused.
    let conflicting = s
        .post(
            &txs,
            Some(&t),
            json!({"kind": "buy", "quantity": "10", "price": "100", "amount": "500"}),
        )
        .await;
    assert_eq!(conflicting.status, 422, "{}", conflicting.body);

    // Selling more than held is refused and changes nothing.
    let too_much = s
        .post(
            &txs,
            Some(&t),
            json!({"kind": "sell", "quantity": "7", "price": "150"}),
        )
        .await;
    assert_eq!(too_much.status, 422, "{}", too_much.body);
    assert_eq!(
        s.get(&format!("{base}/holdings"), &t).await.body[0]["quantity"],
        "6"
    );
    // Quantity can no longer be set by hand.
    let patch = s
        .send(
            Method::PATCH,
            &format!("{base}/holdings/{hid}"),
            Some(&t),
            Some(json!({"quantity": "1"})),
        )
        .await;
    assert_eq!(patch.status, 422, "{}", patch.body);
    // The price still can.
    let patch = s
        .send(
            Method::PATCH,
            &format!("{base}/holdings/{hid}"),
            Some(&t),
            Some(json!({"price": "150", "price_mode": "manual"})),
        )
        .await;
    assert_eq!(patch.status, 200, "{}", patch.body);
    // A position whose purchase cost is unknown needs it before its first
    // transaction; it would otherwise count as bought for nothing.
    let unknown = s
        .post(
            &format!("{base}/accounts/{depot}/holdings"),
            Some(&t),
            json!({"name": "Gift", "asset_class": "stock", "quantity": "3"}),
        )
        .await
        .body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let res = s
        .post(
            &format!("{base}/holdings/{unknown}/transactions"),
            Some(&t),
            json!({"kind": "dividend", "amount": "1"}),
        )
        .await;
    assert_eq!(res.status, 422, "{}", res.body);
    // Trades too large to represent are refused, not a crash.
    let res = s
        .post(
            &txs,
            Some(&t),
            json!({"kind": "buy", "quantity": "100000000000000000000", "price": "1000000000"}),
        )
        .await;
    assert_eq!(res.status, 422, "{}", res.body);
    assert_eq!(
        s.send(
            Method::DELETE,
            &format!("{base}/holdings/{unknown}"),
            Some(&t),
            None
        )
        .await
        .status,
        204
    );
    // Deleting the opening buy would leave the sell uncovered.
    let opening = ledger["transactions"][2]["id"].as_str().unwrap();
    let res = s
        .send(Method::DELETE, &format!("{txs}/{opening}"), Some(&t), None)
        .await;
    assert_eq!(res.status, 422, "{}", res.body);
    let sell_id = sell.body["id"].as_str().unwrap();
    let res = s
        .send(Method::DELETE, &format!("{txs}/{sell_id}"), Some(&t), None)
        .await;
    assert_eq!(res.status, 204);
    assert_eq!(
        s.get(&format!("{base}/holdings"), &t).await.body[0]["quantity"],
        "10"
    );

    // Without quotes the history is the manual price.
    let history = s.get(&format!("{base}/holdings/{hid}/history"), &t).await;
    assert_eq!(history.status, 200, "{}", history.body);
    assert_eq!(history.body["source"], "manual");
    assert_eq!(history.body["points"][0]["value"], "150");
    let account = s.get(&format!("{base}/accounts/{depot}/history"), &t).await;
    assert_eq!(account.status, 200, "{}", account.body);
    let net_worth = s.get(&format!("{base}/history"), &t).await;
    assert_eq!(net_worth.status, 200, "{}", net_worth.body);
    assert_eq!(net_worth.body["source"], "net_worth");
    // 10 units at the manual 150, bought for 1000.
    let last = net_worth.body["points"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    assert_eq!(last["value"], "1500", "{last}");
    assert_eq!(last["invested"], "1000", "{last}");
    assert_eq!(last["cost"], "1000", "{last}");
    assert_eq!(s.get(&format!("{base}/history"), &bob).await.status, 404);

    // A position with only a purchase cost still shows up in the history,
    // at cost, from the day it was added; also outside a brokerage account.
    let other = s
        .post(
            &format!("{base}/accounts"),
            Some(&t),
            json!({"name": "Giro", "kind": "checking"}),
        )
        .await
        .body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let res = s
        .post(
            &format!("{base}/accounts/{other}/holdings"),
            Some(&t),
            json!({"name": "Fonds", "asset_class": "fund", "quantity": "10", "cost_basis": "1500"}),
        )
        .await;
    assert_eq!(res.status, 201, "{}", res.body);
    let res = s.get(&format!("{base}/accounts/{other}/history"), &t).await;
    assert_eq!(res.body["source"], "positions", "{}", res.body);
    assert_eq!(res.body["points"][0]["value"], "1500", "{}", res.body);

    // Others see nothing.
    assert_eq!(s.get(&txs, &bob).await.status, 404);
    assert_eq!(
        s.get(&format!("{base}/holdings/{hid}/history"), &bob)
            .await
            .status,
        404
    );
    stored::assert_uniform(&s.db, &["transactions"]).await;
}

#[tokio::test]
async fn dates_and_amounts_beyond_anything_real_are_refused() {
    let s = TestServer::new(&[]).await;
    let t = s.user("alice", None).await;
    let (base, ids) = portfolio_with(
        &s,
        &t,
        &[("Giro", "checking", "100"), ("Depot", "brokerage", "0")],
    )
    .await;
    let holding = s
        .post(
            &format!("{base}/accounts/{}/holdings", ids[1]),
            Some(&t),
            json!({"name": "Apple", "asset_class": "stock", "quantity": "0"}),
        )
        .await;
    let holding = format!("{base}/holdings/{}", holding.body["id"].as_str().unwrap());
    let giro = format!("{base}/accounts/{}", ids[0]);

    // The date field of a browser makes the year 26 out of "28.12.26".
    for day in ["0026-12-28", "2201-01-01", "+262000-01-01"] {
        for (method, uri, body) in [
            (
                Method::POST,
                format!("{giro}/balances"),
                json!({"amount": "5", "as_of": day}),
            ),
            (
                Method::POST,
                format!("{giro}/bookings"),
                json!({"kind": "deposit", "amount": "5", "day": day}),
            ),
            (
                Method::POST,
                format!("{holding}/transactions"),
                json!({"kind": "buy", "quantity": "1", "price": "5", "day": day}),
            ),
            (
                Method::PATCH,
                holding.clone(),
                json!({"price": "5", "price_as_of": day}),
            ),
            (
                Method::POST,
                format!("{base}/accounts/{}/holdings", ids[1]),
                json!({"name": "SAP", "asset_class": "stock", "quantity": "1", "price": "5", "price_as_of": day}),
            ),
        ] {
            let res = s.send(method, &uri, Some(&t), Some(body)).await;
            assert_eq!(res.status, 422, "{uri} {day}: {}", res.body);
        }
    }

    // Two of these could no longer be added up, and then the overview of the
    // portfolio would not open any more.
    let huge = "70000000000000000000000000000";
    for (uri, body) in [
        (format!("{giro}/balances"), json!({"amount": huge})),
        (format!("{giro}/balances"), json!({"amount": format!("-{huge}")})),
        (
            format!("{giro}/bookings"),
            json!({"kind": "deposit", "amount": huge}),
        ),
        (
            format!("{holding}/transactions"),
            json!({"kind": "buy", "quantity": "1", "price": huge}),
        ),
        (
            format!("{holding}/transactions"),
            json!({"kind": "buy", "quantity": "100000000000", "price": "100000000000"}),
        ),
        (
            format!("{holding}/transactions"),
            json!({"kind": "buy", "quantity": "0.00000000000000000001", "amount": "1"}),
        ),
        (
            format!("{holding}/transactions"),
            json!({"kind": "dividend", "amount": huge}),
        ),
        (
            format!("{holding}/transactions"),
            json!({"kind": "dividend", "amount": "1", "taxes": huge}),
        ),
    ] {
        let res = s.post(&uri, Some(&t), body).await;
        assert_eq!(res.status, 422, "{uri}: {}", res.body);
    }

    // The price of what the position held before its first transaction.
    let tiny = json!({"name": "Tiny", "asset_class": "other", "quantity": "0.00000000000000000001",
        "cost_basis": "1"});
    let tiny = s
        .post(&format!("{base}/accounts/{}/holdings", ids[1]), Some(&t), tiny)
        .await;
    let uri = format!(
        "{base}/holdings/{}/transactions",
        tiny.body["id"].as_str().unwrap()
    );
    let buy = json!({"kind": "buy", "quantity": "1", "price": "1"});
    let res = s.post(&uri, Some(&t), buy).await;
    assert_eq!(res.status, 422, "{}", res.body);

    let plan = json!({"name": "Plan", "amount": "1000000000000000", "interval": "monthly", "day_of_month": 1,
        "account_id": ids[1], "start_date": "2026-12-01"});
    let res = s.post(&format!("{base}/savings-plans"), Some(&t), plan).await;
    assert_eq!(res.body["message"], "amount is too large", "{}", res.body);

    let content = {
        use base64::Engine;
        let csv = format!("Datum;Betrag;Saldo\n28.12.2026;5,00;{huge}\n28.12.2026;{huge};5,00\n");
        base64::engine::general_purpose::STANDARD.encode(csv)
    };
    let import = json!({"target": "bookings", "content": content});
    let res = s.post(&format!("{giro}/import"), Some(&t), import).await;
    assert_eq!(res.body["imported"], 1, "{}", res.body);
    assert_eq!(res.body["errors"], 1, "{}", res.body);
    assert_eq!(res.body["balances"], 0, "{}", res.body);
}

#[tokio::test]
async fn openapi_lists_every_route_and_the_session_scheme() {
    let s = TestServer::new(&[]).await;
    let t = s.user("alice", None).await;
    let doc = s.get("/api/v1/openapi.json", &t).await.body;
    for path in [
        "/api/v1/auth/signup",
        "/api/v1/auth/login",
        "/api/v1/portfolios/{id}/members",
        "/api/v1/portfolios/{id}/accounts/{account_id}/goal-weighting",
        "/api/v1/portfolios/{id}/savings-goals",
        "/api/v1/portfolios/{id}/savings-goals/{goal_id}",
        "/api/v1/portfolios/{id}/summary",
        "/api/v1/portfolios/{id}/accounts/{account_id}/holdings",
        "/api/v1/portfolios/{id}/savings-plans/{plan_id}",
        "/api/v1/portfolios/{id}/holdings/{holding_id}/transactions",
        "/api/v1/portfolios/{id}/holdings/{holding_id}/history",
        "/api/v1/portfolios/{id}/accounts/{account_id}/history",
        "/api/v1/portfolios/{id}/history",
        "/api/v1/admin/invitations",
    ] {
        assert!(doc["paths"][path].is_object(), "missing {path}");
    }
    assert!(doc["components"]["securitySchemes"]["session"].is_object());
    let me = &doc["paths"]["/api/v1/auth/me"]["get"]["security"];
    assert_eq!(me[1]["session_cookie"], json!([]), "{me}");

    // Extractor rejections use the JSON error shape too.
    let bad = s.get("/api/v1/portfolios/not-a-uuid", &t).await;
    assert_eq!(bad.status, 400);
    assert_eq!(bad.body["code"], "invalid", "{}", bad.body);

    // Logging out a bearer session leaves another session's cookie alone.
    let other = s
        .post(
            "/api/v1/auth/login",
            None,
            json!({"username": "alice", "password": "correct horse battery"}),
        )
        .await;
    let other_token = other.body["token"].as_str().unwrap().to_owned();
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/auth/logout")
        .header(header::AUTHORIZATION, format!("Bearer {t}"))
        .header(header::COOKIE, format!("ferrofolio_session={other_token}"));
    let res = s.dispatch(req, None).await;
    assert_eq!(res.status, 204);
    assert!(res.set_cookie.is_none());
    assert_eq!(s.get("/api/v1/auth/me", &other_token).await.status, 200);
    assert!(doc["components"]["schemas"]["GoalWeighting"].is_object());
}

#[tokio::test]
async fn a_newer_manual_price_ends_the_quote_history() {
    let s = TestServer::new(&[]).await;
    let t = s.user("alice", None).await;
    let pid = s
        .post("/api/v1/portfolios", Some(&t), json!({"name": "Mine"}))
        .await
        .body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let base = format!("/api/v1/portfolios/{pid}");
    let depot = s
        .post(
            &format!("{base}/accounts"),
            Some(&t),
            json!({"name": "Depot", "kind": "brokerage"}),
        )
        .await
        .body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let holding = s
        .post(
            &format!("{base}/accounts/{depot}/holdings"),
            Some(&t),
            json!({"name": "Apple", "asset_class": "stock", "quantity": "10", "cost_basis": "1000",
                   "price": "150", "price_as_of": "2026-12-15", "price_mode": "auto"}),
        )
        .await;
    assert_eq!(holding.status, 201, "{}", holding.body);
    let hid = holding.body["id"].as_str().unwrap().to_owned();
    // Older cached quotes for the instrument.
    sqlx::query("INSERT INTO instruments (id, key, isin) VALUES ('i1', 'US0378331005', 'US0378331005')")
        .execute(&s.db)
        .await
        .unwrap();
    for (day, close) in [("2026-12-10", "100"), ("2026-12-11", "110")] {
        sqlx::query(
            "INSERT INTO quotes (instrument_id, day, source, close, currency, time)
             VALUES ('i1', ?, 'test', ?, 'EUR', ?)",
        )
        .bind(day)
        .bind(close)
        .bind(format!("{day}T17:30:00Z"))
        .execute(&s.db)
        .await
        .unwrap();
    }
    sqlx::query("UPDATE holdings SET instrument_id = 'i1' WHERE id = ?")
        .bind(&hid)
        .execute(&s.db)
        .await
        .unwrap();

    let h = s.get(&format!("{base}/holdings/{hid}/history"), &t).await;
    assert_eq!(h.status, 200, "{}", h.body);
    assert_eq!(h.body["source"], "quotes");
    let points = h.body["points"].as_array().unwrap();
    assert_eq!(points.len(), 3, "{}", h.body);
    assert_eq!(points[2]["day"], "2026-12-15");
    assert_eq!(points[2]["value"], "150");

    let a = s.get(&format!("{base}/accounts/{depot}/history"), &t).await;
    assert_eq!(a.status, 200, "{}", a.body);
    let last = a.body["points"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(last["day"], "2026-12-15", "{last}");
    assert_eq!(last["value"], "1500", "{last}");
}

/// The web UI saves changes in the background, so another one can come at any
/// time.
#[tokio::test]
async fn a_change_waits_for_another_one_to_finish() {
    let s = TestServer::new(&[]).await;
    let alice = s.user("alice", None).await;
    let bob = s.user("bob", Some(&s.invite(&alice).await)).await;
    let (base, ids) = portfolio_with(&s, &alice, &[("Tagesgeld", "savings", "100")]).await;
    let savings = format!("{base}/accounts/{}", ids[0]);
    let meanwhile = async |method: Method, uri: String, body: Value| {
        let other = s.db.begin_with("BEGIN IMMEDIATE").await.unwrap();
        let finish = async {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            other.commit().await.unwrap();
        };
        let (res, ()) = tokio::join!(s.send(method.clone(), &uri, Some(&alice), Some(body)), finish);
        assert!(res.status < 300, "{method} {uri}: {}", res.body);
        res.body
    };

    for (list, new) in [
        ("balances", json!({"amount": "200", "as_of": "2026-01-01"})),
        ("bookings", json!({"kind": "deposit", "amount": "5"})),
    ] {
        let list = format!("{savings}/{list}");
        let new = meanwhile(Method::POST, list.clone(), new).await;
        let uri = format!("{list}/{}", new["id"].as_str().unwrap());
        meanwhile(Method::DELETE, uri, Value::Null).await;
    }
    let interest = json!({"interest": {"rate": "3", "interval": "monthly", "auto_book": true}});
    meanwhile(Method::PATCH, savings, interest).await;

    let bob = s.get("/api/v1/auth/me", &bob).await.body["id"].clone();
    let share = json!({"username": "bob", "role": "editor"});
    meanwhile(Method::PUT, format!("{base}/members"), share).await;
    meanwhile(Method::POST, format!("{base}/transfer"), json!({"user_id": bob})).await;
    let alice = s.get("/api/v1/auth/me", &alice).await.body["id"].clone();
    let leave = format!("{base}/members/{}", alice.as_str().unwrap());
    meanwhile(Method::DELETE, leave, Value::Null).await;
}

#[tokio::test]
async fn interest_on_a_savings_account() {
    use chrono::{Datelike, Days, NaiveDate, Utc};

    let s = TestServer::new(&[]).await;
    let token = s.user("alice", None).await;
    let pid = s
        .post("/api/v1/portfolios", Some(&token), json!({"name": "Family"}))
        .await
        .body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let accounts = format!("/api/v1/portfolios/{pid}/accounts");
    let res = s
        .post(
            &accounts,
            Some(&token),
            json!({"name": "Tagesgeld", "kind": "savings",
                   "interest": {"rate": "3.00", "interval": "monthly"}}),
        )
        .await;
    assert_eq!(res.status, 201, "{}", res.body);
    assert_eq!(res.body["interest"]["rate"], "3");
    assert_eq!(res.body["interest"]["auto_book"], false);
    let aid = res.body["id"].as_str().unwrap().to_owned();
    let account = format!("{accounts}/{aid}");

    // A rate out of range is refused.
    let bad = s
        .send(
            Method::PATCH,
            &account,
            Some(&token),
            Some(json!({"interest": {"rate": "250", "interval": "yearly"}})),
        )
        .await;
    assert_eq!(bad.status, 422);

    // 12,000 since three months ago.
    let today = Utc::now().date_naive();
    let start = NaiveDate::from_ymd_opt(today.year(), today.month(), 1)
        .unwrap()
        .checked_sub_months(chrono::Months::new(3))
        .unwrap();
    let res = s
        .post(
            &format!("{account}/balances"),
            Some(&token),
            json!({"amount": "12000", "as_of": start}),
        )
        .await;
    assert_eq!(res.status, 201, "{}", res.body);

    // Interest, booked by hand, with taxes, raises the balance by the net.
    let res = s
        .post(
            &format!("{account}/bookings"),
            Some(&token),
            json!({"kind": "interest", "day": start + Days::new(30), "amount": "30", "taxes": "7.91",
                   "update_balance": true}),
        )
        .await;
    assert_eq!(res.status, 201, "{}", res.body);
    let balances = s.get(&format!("{account}/balances"), &token).await.body;
    assert_eq!(balances[0]["amount"]["amount"], "12022.09");
    assert_eq!(balances[0]["source"], "booking");

    // Changing the balance before a newer one is refused, without booking.
    let res = s
        .post(
            &format!("{account}/bookings"),
            Some(&token),
            json!({"kind": "deposit", "day": start, "amount": "500", "update_balance": true}),
        )
        .await;
    assert_eq!(res.status, 422);
    let res = s
        .post(
            &format!("{account}/bookings"),
            Some(&token),
            json!({"kind": "fee", "amount": "1", "taxes": "1"}),
        )
        .await;
    assert_eq!(res.status, 422, "taxes only on interest");
    let list = s.get(&format!("{account}/bookings"), &token).await.body;
    assert_eq!(list.as_array().unwrap().len(), 1);

    let summary = s.get(&format!("{account}/interest"), &token).await;
    assert_eq!(summary.status, 200, "{}", summary.body);
    assert_eq!(summary.body["received"]["amount"], "30");
    assert_eq!(summary.body["taxes"]["amount"], "7.91");
    assert_eq!(summary.body["terms"]["interval"], "monthly");
    assert!(summary.body["current"]["estimate"]["amount"].is_string());
    assert!(summary.body["effective_rate"].is_string());

    // Automatic booking starts with the running period: nothing is due yet.
    let res = s
        .send(
            Method::PATCH,
            &account,
            Some(&token),
            Some(json!({"interest": {"rate": "3", "interval": "monthly", "auto_book": true}})),
        )
        .await;
    assert_eq!(res.status, 200, "{}", res.body);
    assert_eq!(
        ferrofolio_server::bookings::book_due(&s.db, today).await.unwrap(),
        0
    );
    // The bank credited the running period already (a few days after its
    // end): the scheduler leaves that period alone.
    let month_end = NaiveDate::from_ymd_opt(today.year(), today.month(), 1)
        .unwrap()
        .checked_add_months(chrono::Months::new(1))
        .unwrap()
        .pred_opt()
        .unwrap();
    sqlx::query(
        "INSERT INTO bookings (id, account_id, kind, day, amount, source) VALUES (?, ?, 'interest', ?, '29.5', 'manual')",
    )
    .bind(uuid::Uuid::now_v7().to_string())
    .bind(&aid)
    .bind((month_end + Days::new(3)).format("%Y-%m-%d").to_string())
    .execute(&s.db)
    .await
    .unwrap();
    // Two months later only the other period that ended since is booked.
    let later = today.checked_add_months(chrono::Months::new(2)).unwrap();
    assert_eq!(
        ferrofolio_server::bookings::book_due(&s.db, later).await.unwrap(),
        1
    );
    assert_eq!(
        ferrofolio_server::bookings::book_due(&s.db, later).await.unwrap(),
        0
    );
    let list = s.get(&format!("{account}/bookings"), &token).await.body;
    assert_eq!(list.as_array().unwrap().len(), 3);
    assert_eq!(list[0]["source"], "calculated");
    // The balance grew by the calculated credit.
    let balances = s.get(&format!("{account}/balances"), &token).await.body;
    let latest: f64 = balances[0]["amount"]["amount"].as_str().unwrap().parse().unwrap();
    assert!(latest > 12_025.0 && latest < 12_060.0, "{latest}");
    // Booking that period's interest by hand as well is refused: it would
    // credit the balance twice.
    let calculated = list[0]["day"].as_str().unwrap();
    let res = s
        .post(
            &format!("{account}/bookings"),
            Some(&token),
            json!({"kind": "interest", "day": calculated, "amount": "29", "update_balance": true}),
        )
        .await;
    assert_eq!(res.status, 409, "{}", res.body);

    // A new interval keeps what automatic booking has done.
    let until = || async {
        sqlx::query_scalar::<_, String>("SELECT interest_booked_until FROM accounts WHERE id = ?")
            .bind(&aid)
            .fetch_one(&s.db)
            .await
            .unwrap()
    };
    let before = until().await;
    let res = s
        .send(
            Method::PATCH,
            &account,
            Some(&token),
            Some(json!({"interest": {"rate": "3", "interval": "quarterly", "auto_book": true}})),
        )
        .await;
    assert_eq!(res.status, 200, "{}", res.body);
    assert_eq!(res.body["interest"]["interval"], "quarterly");
    assert_eq!(until().await, before);

    // Removing the interest keeps that protection: it goes by the days the
    // credit covered, not by the terms.
    let res = s
        .send(
            Method::PATCH,
            &account,
            Some(&token),
            Some(json!({"interest": null})),
        )
        .await;
    assert_eq!(res.body["interest"], Value::Null);
    let manual = json!({
        "kind": "interest",
        "day": calculated,
        "amount": list[0]["amount"]["amount"],
        "update_balance": true,
    });
    let res = s
        .post(&format!("{account}/bookings"), Some(&token), manual.clone())
        .await;
    assert_eq!(res.status, 409, "{}", res.body);
    // The way out it names depends on whether a newer balance exists.
    assert!(res.body.to_string().contains("newer balance"), "{}", res.body);

    // Deleting the automatic credit undoes its balance change, so booking
    // that interest by hand afterwards credits it once.
    let latest = || async {
        let balances = s.get(&format!("{account}/balances"), &token).await.body;
        balances[0]["amount"]["amount"].as_str().unwrap().to_owned()
    };
    let with_credit = latest().await;
    let bid = list[0]["id"].as_str().unwrap();
    let res = s
        .send(
            Method::DELETE,
            &format!("{account}/bookings/{bid}"),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(res.status, 204);
    assert_ne!(latest().await, with_credit);
    let manual_template = manual.clone();
    let res = s.post(&format!("{account}/bookings"), Some(&token), manual).await;
    assert_eq!(res.status, 201, "{}", res.body);
    assert_eq!(latest().await, with_credit);

    // A balance recorded by hand that day replaces the booking's change:
    // deleting the booking leaves it as recorded.
    let bid = res.body["id"].as_str().unwrap().to_owned();
    let res = s
        .post(
            &format!("{account}/balances"),
            Some(&token),
            json!({"as_of": calculated, "amount": "20000"}),
        )
        .await;
    assert_eq!(res.status, 201, "{}", res.body);
    let res = s
        .send(
            Method::DELETE,
            &format!("{account}/bookings/{bid}"),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(res.status, 204);
    assert_eq!(latest().await, "20000");

    // That balance may already include the credit, so the replacement can be
    // booked without changing it.
    let mut replacement = manual_template;
    replacement["update_balance"] = json!(false);
    let res = s
        .post(&format!("{account}/bookings"), Some(&token), replacement)
        .await;
    assert_eq!(res.status, 201, "{}", res.body);
    assert_eq!(latest().await, "20000");

    // Same for an automatic credit with a balance recorded after it:
    // deleting the credit keeps that balance, and so does its replacement.
    let res = s
        .send(
            Method::PATCH,
            &account,
            Some(&token),
            Some(json!({"interest": {"rate": "3", "interval": "monthly", "auto_book": true}})),
        )
        .await;
    assert_eq!(res.status, 200, "{}", res.body);
    let much_later = later.checked_add_months(chrono::Months::new(2)).unwrap();
    assert!(
        ferrofolio_server::bookings::book_due(&s.db, much_later)
            .await
            .unwrap()
            > 0
    );
    let list = s.get(&format!("{account}/bookings"), &token).await.body;
    assert_eq!(list[0]["source"], "calculated");
    let auto_day = NaiveDate::parse_from_str(list[0]["day"].as_str().unwrap(), "%Y-%m-%d").unwrap();
    let res = s
        .post(
            &format!("{account}/balances"),
            Some(&token),
            json!({"as_of": auto_day + Days::new(1), "amount": "30000"}),
        )
        .await;
    assert_eq!(res.status, 201, "{}", res.body);
    let bid = list[0]["id"].as_str().unwrap();
    let res = s
        .send(
            Method::DELETE,
            &format!("{account}/bookings/{bid}"),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(res.status, 204);
    assert_eq!(latest().await, "30000");
    let res = s
        .post(
            &format!("{account}/bookings"),
            Some(&token),
            json!({"kind": "interest", "day": auto_day, "amount": list[0]["amount"]["amount"],
                   "update_balance": false}),
        )
        .await;
    assert_eq!(res.status, 201, "{}", res.body);
    assert_eq!(latest().await, "30000");
    stored::assert_uniform(&s.db, &["bookings", "balances"]).await;
}

#[tokio::test]
async fn performance_of_the_securities() {
    use chrono::{Days, Utc};

    let s = TestServer::new(&[]).await;
    let t = s.user("alice", None).await;
    let pid = s
        .post("/api/v1/portfolios", Some(&t), json!({"name": "Family"}))
        .await
        .body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let base = format!("/api/v1/portfolios/{pid}");
    let depot = s
        .post(
            &format!("{base}/accounts"),
            Some(&t),
            json!({"name": "Depot", "kind": "brokerage"}),
        )
        .await
        .body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let today = Utc::now().date_naive();
    let year_ago = today - Days::new(365);
    let holding = s
        .post(
            &format!("{base}/accounts/{depot}/holdings"),
            Some(&t),
            json!({"name": "Fonds", "asset_class": "fund", "quantity": "0",
                   "price": "120", "price_as_of": today, "price_mode": "manual"}),
        )
        .await;
    assert_eq!(holding.status, 201, "{}", holding.body);
    let hid = holding.body["id"].as_str().unwrap().to_owned();
    let res = s
        .post(
            &format!("{base}/holdings/{hid}/transactions"),
            Some(&t),
            json!({"kind": "buy", "day": year_ago, "quantity": "10", "price": "100"}),
        )
        .await;
    assert_eq!(res.status, 201, "{}", res.body);

    let p = s.get(&format!("{base}/performance"), &t).await;
    assert_eq!(p.status, 200, "{}", p.body);
    assert_eq!(p.body["range"], "max");
    let total = &p.body["total"];
    assert_eq!(total["net_inflow"]["amount"], "1000");
    assert_eq!(total["end_value"]["amount"], "1200");
    assert_eq!(total["gain"]["amount"], "200");
    assert_eq!(total["ttwror"], "20");
    // 20 % over exactly a year.
    assert_eq!(total["xirr"], "20");
    assert_eq!(p.body["accounts"][0]["account_id"], depot.as_str());
    assert_eq!(p.body["holdings"][0]["holding_id"], hid.as_str());
    assert_eq!(p.body["holdings"][0]["metrics"]["ttwror"], "20");

    // Over the last month nothing moved.
    let p = s.get(&format!("{base}/performance?range=1m"), &t).await;
    assert_eq!(p.body["range"], "1m");
    assert_eq!(p.body["total"]["ttwror"], "0");
    assert_eq!(p.body["total"]["net_inflow"]["amount"], "0");
    assert_eq!(
        s.get(&format!("{base}/performance?range=2w"), &t).await.status,
        400
    );

    // Bought within the period: the purchase is paid in, not gained. A
    // position entered without purchases does not change the gain.
    let holding = |name: &str, quantity: &str, price: &str| {
        json!({"name": name, "asset_class": "stock", "quantity": quantity,
               "price": price, "price_as_of": today, "price_mode": "manual"})
    };
    let new = s
        .post(
            &format!("{base}/accounts/{depot}/holdings"),
            Some(&t),
            holding("Neu", "0", "220"),
        )
        .await;
    assert_eq!(new.status, 201, "{}", new.body);
    let new = new.body["id"].as_str().unwrap().to_owned();
    let res = s
        .post(
            &format!("{base}/holdings/{new}/transactions"),
            Some(&t),
            json!({"kind": "buy", "day": today - Days::new(10), "quantity": "1", "price": "200"}),
        )
        .await;
    assert_eq!(res.status, 201, "{}", res.body);
    let res = s
        .post(
            &format!("{base}/accounts/{depot}/holdings"),
            Some(&t),
            holding("Alt", "5", "50"),
        )
        .await;
    assert_eq!(res.status, 201, "{}", res.body);

    let p = s.get(&format!("{base}/performance?range=1m"), &t).await;
    assert_eq!(p.status, 200, "{}", p.body);
    let bought = p.body["holdings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["holding_id"] == new.as_str())
        .unwrap();
    assert_eq!(bought["metrics"]["net_inflow"]["amount"], "200");
    assert_eq!(bought["metrics"]["gain"]["amount"], "20");
    assert_eq!(bought["metrics"]["ttwror"], "10");
    assert!(bought["metrics"]["xirr"].is_string(), "{}", bought);
    for metrics in [&p.body["total"], &p.body["accounts"][0]["metrics"]] {
        assert_eq!(metrics["gain"]["amount"], "20", "{}", p.body);
        assert_eq!(metrics["end_value"]["amount"], "1670", "{}", p.body);
    }
}

#[tokio::test]
async fn one_security_in_several_depots() {
    use chrono::{Days, Utc};

    let s = TestServer::new(&[]).await;
    let t = s.user("alice", None).await;
    let portfolio = async |name: &str| {
        let res = s
            .post("/api/v1/portfolios", Some(&t), json!({ "name": name }))
            .await;
        format!("/api/v1/portfolios/{}", res.body["id"].as_str().unwrap())
    };
    let account = async |base: &str, name: &str, kind: &str| {
        let res = s
            .post(
                &format!("{base}/accounts"),
                Some(&t),
                json!({ "name": name, "kind": kind }),
            )
            .await;
        assert_eq!(res.status, 201, "{}", res.body);
        res.body["id"].as_str().unwrap().to_owned()
    };
    let base = portfolio("Mine").await;
    let bank = account(&base, "Bank", "brokerage").await;
    let broker = account(&base, "Broker", "brokerage").await;
    let giro = account(&base, "Giro", "checking").await;

    let today = Utc::now().date_naive();
    let buy = async |depot: &str, units: &str, paid: &str, price: &str| {
        let res = s
            .post(
                &format!("{base}/accounts/{depot}/holdings"),
                Some(&t),
                json!({"name": "Apple", "isin": "US0378331005", "asset_class": "stock", "quantity": "0",
                       "price": price, "price_as_of": today, "price_mode": "manual"}),
            )
            .await;
        assert_eq!(res.status, 201, "{}", res.body);
        let id = res.body["id"].as_str().unwrap().to_owned();
        let res = s
            .post(
                &format!("{base}/holdings/{id}/transactions"),
                Some(&t),
                json!({"kind": "buy", "day": today - Days::new(30), "quantity": units, "price": paid}),
            )
            .await;
        assert_eq!(res.status, 201, "{}", res.body);
    };
    buy(&bank, "10", "100", "120").await;
    buy(&broker, "4", "200", "150").await;
    let res = s
        .post(
            &format!("{base}/accounts/{bank}/holdings"),
            Some(&t),
            json!({"name": "Unlisted", "asset_class": "other", "quantity": "0"}),
        )
        .await;
    assert_eq!(res.status, 201, "{}", res.body);

    let holdings = s.get(&format!("{base}/holdings"), &t).await;
    let find = |account: &str, name: &str| {
        holdings
            .body
            .as_array()
            .unwrap()
            .iter()
            .find(|h| h["account_id"] == account && h["name"] == name)
            .unwrap()
    };
    let (at_bank, at_broker) = (find(&bank, "Apple"), find(&broker, "Apple"));
    assert_eq!(at_bank["quantity"], "10");
    assert_eq!(at_broker["quantity"], "4");
    assert_eq!(at_bank["instrument"], "US0378331005");
    assert_eq!(at_broker["instrument"], "US0378331005");
    assert!(find(&bank, "Unlisted")["instrument"].is_null());

    let performance = async |query: &str| s.get(&format!("{base}/performance{query}"), &t).await;
    let all = performance("").await;
    assert_eq!(all.body["total"]["gain"]["amount"], "0", "{}", all.body);
    assert_eq!(all.body["accounts"].as_array().unwrap().len(), 2);

    let one = performance(&format!("?range=max&accounts={bank}")).await;
    assert_eq!(one.status, 200, "{}", one.body);
    assert_eq!(one.body["total"]["net_inflow"]["amount"], "1000");
    assert_eq!(one.body["total"]["gain"]["amount"], "200");
    assert_eq!(one.body["accounts"].as_array().unwrap().len(), 1);
    assert_eq!(one.body["accounts"][0]["account_id"], bank.as_str());
    let positions = one.body["holdings"].as_array().unwrap();
    assert!(positions.iter().all(|h| h["account_id"] == bank.as_str()));

    let both = performance(&format!("?accounts={bank},{broker}")).await;
    assert_eq!(both.body["total"], all.body["total"]);

    let cash = performance(&format!("?accounts={giro}")).await;
    assert_eq!(cash.status, 200, "{}", cash.body);
    assert!(cash.body["total"].is_null());

    let twice = performance(&format!("?accounts={bank},{bank}")).await;
    assert_eq!(twice.body["total"], one.body["total"]);

    let foreign = account(&portfolio("Other").await, "Depot", "brokerage").await;
    let unknown = uuid::Uuid::now_v7();
    assert_eq!(
        performance(&format!("?accounts={bank},{foreign}")).await.status,
        404
    );
    assert_eq!(performance(&format!("?accounts={unknown}")).await.status, 404);
    for (case, ids) in [
        ("none", String::new()),
        ("no id", "x".into()),
        ("trailing comma", format!("{bank},")),
        ("wrong separator", format!("{bank};{broker}")),
    ] {
        let res = performance(&format!("?accounts={ids}")).await;
        assert_eq!(res.status, 422, "{case}: {}", res.body);
    }

    let res = s
        .send(
            Method::PATCH,
            &format!("{base}/accounts/{broker}"),
            Some(&t),
            Some(json!({"archived": true})),
        )
        .await;
    assert_eq!(res.status, 200, "{}", res.body);
    let archived = performance(&format!("?accounts={broker}")).await;
    assert_eq!(archived.status, 200, "{}", archived.body);
    assert!(archived.body["total"].is_null());
}

/// Positions entered before prices were fetched automatically were linked to
/// an instrument only if they had an ISIN.
#[tokio::test]
async fn a_position_without_a_linked_instrument_still_says_what_it_holds() {
    let s = TestServer::new(&[]).await;
    let t = s.user("alice", None).await;
    let portfolio = s
        .post("/api/v1/portfolios", Some(&t), json!({"name": "Mine"}))
        .await;
    let base = format!("/api/v1/portfolios/{}", portfolio.body["id"].as_str().unwrap());
    let depot = s
        .post(
            &format!("{base}/accounts"),
            Some(&t),
            json!({"name": "Depot", "kind": "brokerage"}),
        )
        .await;
    let holding = s
        .post(
            &format!("{base}/accounts/{}/holdings", depot.body["id"].as_str().unwrap()),
            Some(&t),
            json!({"name": "Bitcoin", "symbol": "btc-eur", "asset_class": "crypto", "quantity": "1",
                   "price": "100", "price_mode": "manual"}),
        )
        .await;
    assert_eq!(holding.body["instrument"], "CRYPTO:BTC-EUR", "{}", holding.body);

    sqlx::query("UPDATE holdings SET instrument_id = NULL")
        .execute(&s.db)
        .await
        .unwrap();
    let holdings = s.get(&format!("{base}/holdings"), &t).await;
    assert_eq!(holdings.body[0]["instrument"], "CRYPTO:BTC-EUR");
}

#[tokio::test]
async fn csv_preview_refuses_positions_that_cannot_be_added() {
    use base64::Engine;
    let s = TestServer::new(&[]).await;
    let t = s.user("alice", None).await;
    let portfolio = s
        .post("/api/v1/portfolios", Some(&t), json!({"name": "Family"}))
        .await;
    let accounts = format!(
        "/api/v1/portfolios/{}/accounts",
        portfolio.body["id"].as_str().unwrap()
    );
    let depot = s
        .post(&accounts, Some(&t), json!({"name": "Depot", "kind": "brokerage"}))
        .await;
    let uri = format!("{accounts}/{}/import", depot.body["id"].as_str().unwrap());
    let long = "x".repeat(121);
    let content = base64::engine::general_purpose::STANDARD.encode(format!(
        "Datum,Typ,Name,ISIN,Stück,Kurs\n\
         2026-05-01,Buy,Wrong check digit,US0378331006,1,5\n\
         2026-05-02,Sell,Wrong check digit,US0378331006,1,5\n\
         2026-05-03,Buy,{long},,1,5\n\
         2026-05-04,Buy,Apple,US0378331005,1,5\n\
         2026-05-05,Buy,{long},US0378331005,1,5\n"
    ));
    let import = |dry_run: bool| json!({"target": "transactions", "content": content, "dry_run": dry_run});
    let preview = s.post(&uri, Some(&t), import(true)).await.body;
    let done = s.post(&uri, Some(&t), import(false)).await.body;
    assert_eq!(done["errors"], 3, "{done}");
    assert_eq!(done["new_positions"], json!(["Apple"]));
    assert_eq!(preview["rows"], done["rows"]);
    assert_eq!(preview["new_positions"], done["new_positions"]);
}

#[tokio::test]
async fn csv_preview_and_import_refuse_the_same_rows() {
    use base64::Engine;
    let s = TestServer::new(&[]).await;
    let t = s.user("alice", None).await;
    let portfolio = s
        .post("/api/v1/portfolios", Some(&t), json!({"name": "Family"}))
        .await;
    let accounts = format!(
        "/api/v1/portfolios/{}/accounts",
        portfolio.body["id"].as_str().unwrap()
    );
    let depot = s
        .post(&accounts, Some(&t), json!({"name": "Depot", "kind": "brokerage"}))
        .await;
    let uri = format!("{accounts}/{}/import", depot.body["id"].as_str().unwrap());
    let content = base64::engine::general_purpose::STANDARD.encode(
        "Datum,Typ,Name,Stück,Kurs\n\
         2026-05-01,Buy,Fund,100000000000,100000000000\n\
         2026-05-02,Buy,Fund,1,5\n\
         2026-05-03,Sell,Fund,2,5\n\
         2026-05-04,Buy,Other fund,100000000000,100000000000\n",
    );
    let import = |dry_run: bool| json!({"target": "transactions", "content": content, "dry_run": dry_run});
    let preview = s.post(&uri, Some(&t), import(true)).await.body;
    let done = s.post(&uri, Some(&t), import(false)).await.body;
    assert_eq!(preview["errors"], 3, "{preview}");
    assert_eq!(preview["rows"][0]["message"], "amount is too large", "{preview}");
    assert_eq!(preview["new_positions"], json!(["Fund"]));
    assert_eq!(preview["rows"], done["rows"]);
    assert_eq!(preview["new_positions"], done["new_positions"]);

    // What a position held before its first transaction has to be recorded
    // with it, whichever kind that is.
    let uri = format!("{accounts}/{}", depot.body["id"].as_str().unwrap());
    for (name, cost) in [("Tiny", json!("1")), ("No cost", json!(null))] {
        let body = json!({"name": name, "asset_class": "other", "quantity": "0.00000000000000000001",
            "cost_basis": cost});
        let res = s.post(&format!("{uri}/holdings"), Some(&t), body).await;
        assert_eq!(res.status, 201, "{}", res.body);
    }
    let content = base64::engine::general_purpose::STANDARD.encode(
        "Datum,Typ,Name,Stück,Kurs,Betrag\n\
         2026-05-01,Buy,Tiny,1,1,\n\
         2026-05-02,Dividend,Tiny,,,1\n\
         2026-05-03,Buy,No cost,1,1,\n",
    );
    let import = |dry_run: bool| json!({"target": "transactions", "content": content, "dry_run": dry_run});
    let preview = s
        .post(&format!("{uri}/import"), Some(&t), import(true))
        .await
        .body;
    let done = s
        .post(&format!("{uri}/import"), Some(&t), import(false))
        .await
        .body;
    assert_eq!(done["errors"], 3, "{done}");
    let message = "the position's quantity and cost are too far apart";
    assert_eq!(done["rows"][0]["message"], message, "{done}");
    assert_eq!(preview["rows"], done["rows"]);
}

#[tokio::test]
async fn csv_preview_checks_sales_against_what_was_held_that_day() {
    use base64::Engine;
    let s = TestServer::new(&[]).await;
    let t = s.user("alice", None).await;
    let portfolio = s
        .post("/api/v1/portfolios", Some(&t), json!({"name": "Family"}))
        .await;
    let base = format!("/api/v1/portfolios/{}", portfolio.body["id"].as_str().unwrap());
    let depot = json!({"name": "Depot", "kind": "brokerage"});
    let depot = s.post(&format!("{base}/accounts"), Some(&t), depot).await;
    let depot = format!("{base}/accounts/{}", depot.body["id"].as_str().unwrap());
    let fund = json!({"name": "Fund", "asset_class": "other", "quantity": "0"});
    let fund = s.post(&format!("{depot}/holdings"), Some(&t), fund).await;
    let ledger = format!(
        "{base}/holdings/{}/transactions",
        fund.body["id"].as_str().unwrap()
    );
    for (kind, day, quantity) in [("buy", "2026-02-01", "10"), ("sell", "2026-03-01", "8")] {
        let body = json!({"kind": kind, "day": day, "quantity": quantity, "price": "5"});
        assert_eq!(s.post(&ledger, Some(&t), body).await.status, 201);
    }

    let content = base64::engine::general_purpose::STANDARD.encode(
        "Datum,Typ,Name,Stück,Kurs\n\
         2026-01-15,Sell,Fund,1,5\n\
         2026-02-10,Sell,Fund,5,5\n\
         2026-02-20,Sell,Fund,2,5\n\
         2026-02-25,Buy,Fund,1,5\n\
         2026-03-01,Sell,Fund,2,5\n\
         2026-03-02,Sell,Fund,1,5\n",
    );
    let import = |dry_run: bool| json!({"target": "transactions", "content": content, "dry_run": dry_run});
    let uri = format!("{depot}/import");
    let preview = s.post(&uri, Some(&t), import(true)).await.body;
    let done = s.post(&uri, Some(&t), import(false)).await.body;
    let messages: Vec<_> = (0..6).map(|i| done["rows"][i]["message"].as_str()).collect();
    assert_eq!(
        messages,
        [
            Some("on 15.01.2026 only 0 units were held, not 1"),
            Some("on 01.03.2026 only 5 units were held, not 8"),
            None,
            None,
            Some("on 01.03.2026 only 1 units were held, not 2"),
            None,
        ]
    );
    assert_eq!(preview["rows"], done["rows"]);
}

#[tokio::test]
async fn csv_import_of_broker_and_bank_exports() {
    use base64::Engine;
    let b64 = |s: &[u8]| base64::engine::general_purpose::STANDARD.encode(s);

    let s = TestServer::new(&[]).await;
    let t = s.user("alice", None).await;
    let pid = s
        .post("/api/v1/portfolios", Some(&t), json!({"name": "Family"}))
        .await
        .body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let base = format!("/api/v1/portfolios/{pid}");
    let account = |name: &str, kind: &str| {
        let s = &s;
        let t = &t;
        let base = &base;
        let body = json!({"name": name, "kind": kind});
        async move {
            s.post(&format!("{base}/accounts"), Some(t), body).await.body["id"]
                .as_str()
                .unwrap()
                .to_owned()
        }
    };
    let depot = account("Depot", "brokerage").await;
    let giro = account("Giro", "checking").await;

    // A broker export: German numbers, a preamble line, a deposit to skip.
    let broker = "Depotumsätze\n\
        Datum;Typ;ISIN;Name;Stück;Kurs;Gebühren;Betrag\n\
        02.01.2026;Kauf;IE00B4L5Y983;iShares Core MSCI World UCITS ETF;10;80,00;1,00;-801,00\n\
        01.02.2026;Einzahlung;;;;;;500,00\n\
        15.03.2026;Dividende;IE00B4L5Y983;iShares Core MSCI World UCITS ETF;;;;12,34\n\
        01.04.2026;Verkauf;IE00B4L5Y983;iShares Core MSCI World UCITS ETF;4;90,00;1,00;359,00\n\
        05.04.2026;Kauf;XX;;1;1;;\n";
    let url = format!("{base}/accounts/{depot}/import");
    let preview = s
        .post(
            &url,
            Some(&t),
            json!({"target": "transactions", "content": b64(broker.as_bytes()), "dry_run": true}),
        )
        .await;
    assert_eq!(preview.status, 200, "{}", preview.body);
    let r = &preview.body;
    assert_eq!(r["mapping"]["isin"], "ISIN");
    assert_eq!(r["mapping"]["quantity"], "Stück");
    assert_eq!(r["imported"], 3, "{r}");
    assert_eq!(r["skipped"], 1, "{r}");
    assert_eq!(r["new_positions"][0], "iShares Core MSCI World UCITS ETF");
    // A dry run changes nothing.
    assert_eq!(
        s.get(&format!("{base}/holdings"), &t)
            .await
            .body
            .as_array()
            .unwrap()
            .len(),
        0
    );

    let done = s
        .post(
            &url,
            Some(&t),
            json!({"target": "transactions", "content": b64(broker.as_bytes())}),
        )
        .await;
    assert_eq!(done.status, 200, "{}", done.body);
    assert_eq!(done.body["imported"], 3, "{}", done.body);
    let holdings = s.get(&format!("{base}/holdings"), &t).await.body;
    let etf = holdings
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["isin"] == "IE00B4L5Y983")
        .expect("the position was created");
    assert_eq!(etf["asset_class"], "etf");
    assert_eq!(etf["quantity"], "6");
    let hid = etf["id"].as_str().unwrap();
    let ledger = s
        .get(&format!("{base}/holdings/{hid}/transactions"), &t)
        .await
        .body;
    let kinds: Vec<_> = ledger["transactions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tx| tx["kind"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(kinds.len(), 3, "{ledger}");
    assert!(kinds.contains(&"dividend".to_owned()));

    // The same file again adds nothing.
    let again = s
        .post(
            &url,
            Some(&t),
            json!({"target": "transactions", "content": b64(broker.as_bytes())}),
        )
        .await;
    assert_eq!(again.body["imported"], 0, "{}", again.body);
    assert_eq!(again.body["duplicates"], 3);

    // A bank statement in Windows-1252, newest first, with balances.
    let bank = "Buchungstag;Empfänger;Verwendungszweck;Betrag;Saldo\n\
        31.03.2026;Bank;Habenzinsen;1,50;2.451,50\n\
        15.03.2026;Vermieter;Miete März;-800,00;2.450,00\n\
        15.03.2026;Vermieter;Miete März;-800,00;3.250,00\n\
        01.03.2026;Arbeitgeber;Gehalt;3.000,00;4.050,00\n";
    let latin1: Vec<u8> = bank.chars().map(|c| c as u32 as u8).collect();
    let url = format!("{base}/accounts/{giro}/import");
    let res = s
        .post(
            &url,
            Some(&t),
            json!({"target": "bookings", "content": b64(&latin1)}),
        )
        .await;
    assert_eq!(res.status, 200, "{}", res.body);
    assert_eq!(res.body["imported"], 4, "{}", res.body);
    assert_eq!(res.body["balances"], 3);
    let bookings = s.get(&format!("{base}/accounts/{giro}/bookings"), &t).await.body;
    let list = bookings.as_array().unwrap();
    assert_eq!(list.len(), 4);
    assert!(
        list.iter()
            .any(|b| b["kind"] == "interest" && b["amount"]["amount"] == "1.5"),
        "{bookings}"
    );
    assert!(list.iter().any(|b| b["counterparty"] == "Vermieter"));
    let again = s
        .post(
            &url,
            Some(&t),
            json!({"target": "bookings", "content": b64(&latin1)}),
        )
        .await;
    assert_eq!(again.body["duplicates"], 4, "{}", again.body);
    let acc = s.get(&format!("{base}/accounts/{giro}"), &t).await.body;
    assert_eq!(acc["value"]["amount"], "2451.5", "{acc}");

    // The preview already refuses selling more than held, and a sale of
    // a position the account does not have.
    let short = "Datum,Typ,ISIN,Name,Stück,Kurs\n\
        2026-05-01,Sell,DE0007164600,SAP SE,2,230\n\
        2026-05-02,Sell,IE00B4L5Y983,iShares Core MSCI World UCITS ETF,7,90\n";
    let res = s
        .post(
            &format!("{base}/accounts/{depot}/import"),
            Some(&t),
            json!({"target": "transactions", "content": b64(short.as_bytes()), "dry_run": true}),
        )
        .await;
    assert_eq!(res.body["errors"], 2, "{}", res.body);

    // Transactions only go into a securities account.
    let wrong = s
        .post(
            &url,
            Some(&t),
            json!({"target": "transactions", "content": b64(broker.as_bytes())}),
        )
        .await;
    assert_eq!(wrong.status, 422);

    // Export: the depot in German Excel format, without empty columns.
    let csv = s
        .get(&format!("{base}/accounts/{depot}/export?locale=de"), &t)
        .await;
    assert_eq!(csv.status, 200);
    let text = csv.body.as_str().unwrap();
    assert!(text.starts_with('\u{feff}'), "BOM for Excel");
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    assert_eq!(
        lines.next().unwrap(),
        "Datum;Typ;ISIN;Name;Stück;Kurs;Betrag;Gebühren;Währung"
    );
    assert_eq!(
        lines.next().unwrap(),
        "02.01.2026;Kauf;IE00B4L5Y983;iShares Core MSCI World UCITS ETF;10;80;800;1;EUR"
    );
    assert_eq!(text.lines().count(), 4, "{text}");

    // The bank account, in English, imported again into a new account.
    let csv = s
        .get(&format!("{base}/accounts/{giro}/export"), &t)
        .await
        .body
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        csv.starts_with("Date,Type,Amount,Counterparty,Note,Balance,Currency\n"),
        "{csv}"
    );
    assert!(
        csv.contains("2026-03-31,Interest,1.5,Bank,Habenzinsen,2451.5,EUR"),
        "{csv}"
    );
    let copy = account("Giro (Kopie)", "checking").await;
    let res = s
        .post(
            &format!("{base}/accounts/{copy}/import"),
            Some(&t),
            json!({"target": "bookings", "content": b64(csv.as_bytes())}),
        )
        .await;
    assert_eq!(res.body["imported"], 4, "{}", res.body);
    assert_eq!(res.body["balances"], 3, "{}", res.body);
    let acc = s.get(&format!("{base}/accounts/{copy}"), &t).await.body;
    assert_eq!(acc["value"]["amount"], "2451.5", "{acc}");

    // The whole portfolio: movements of all accounts, and positions.
    let all = s.get(&format!("{base}/export?locale=en"), &t).await.body;
    let all = all.as_str().unwrap();
    assert!(all.starts_with("Account,Account type,Date,Type,"), "{all}");
    assert!(
        all.contains("Depot,Brokerage,2026-04-01,Sell,IE00B4L5Y983"),
        "{all}"
    );
    assert!(all.contains("Giro,Checking,2026-03-15,Withdrawal"), "{all}");
    let pos = s
        .get(&format!("{base}/export?view=positions&locale=de"), &t)
        .await;
    let pos = pos.body.as_str().unwrap();
    assert!(
        pos.contains("Depot;Depot;iShares Core MSCI World UCITS ETF;IE00B4L5Y983;"),
        "{pos}"
    );
    assert!(pos.contains("Giro;Girokonto;Kontostand;"), "{pos}");
    assert_eq!(s.get(&format!("{base}/export?view=nope"), &t).await.status, 400);

    // German round trip: interest taxes, notes full of separators and a
    // note a spreadsheet would run as a formula all come back unchanged.
    let savings = account("Tagesgeld", "savings").await;
    for body in [
        json!({"kind": "deposit", "amount": "1000", "day": "2026-01-02",
               "note": "=HYPERLINK(\"https://example.com\")"}),
        json!({"kind": "interest", "amount": "10", "taxes": "2.64", "day": "2026-03-31",
               "note": "Zinsen Q1; Abrechnung, 1, 2, 3, 4"}),
    ] {
        let res = s
            .post(&format!("{base}/accounts/{savings}/bookings"), Some(&t), body)
            .await;
        assert_eq!(res.status, 201, "{}", res.body);
    }
    let csv = s
        .get(&format!("{base}/accounts/{savings}/export?locale=de"), &t)
        .await
        .body
        .as_str()
        .unwrap()
        .to_owned();
    assert!(csv.contains(";\"'=HYPERLINK("), "{csv}");
    let copy = account("Tagesgeld (Kopie)", "savings").await;
    let res = s
        .post(
            &format!("{base}/accounts/{copy}/import"),
            Some(&t),
            json!({"target": "bookings", "content": b64(csv.as_bytes())}),
        )
        .await;
    assert_eq!(res.body["imported"], 2, "{}", res.body);
    let list = s.get(&format!("{base}/accounts/{copy}/bookings"), &t).await.body;
    let list = list.as_array().unwrap();
    let interest = list.iter().find(|b| b["kind"] == "interest").expect("interest");
    assert_eq!(interest["taxes"]["amount"], "2.64", "{interest}");
    assert_eq!(interest["note"], "Zinsen Q1; Abrechnung, 1, 2, 3, 4");
    assert!(
        list.iter()
            .any(|b| b["note"] == "=HYPERLINK(\"https://example.com\")"),
        "{list:?}"
    );
    stored::assert_uniform(&s.db, &["transactions", "bookings"]).await;
}

#[tokio::test]
async fn an_import_says_when_values_have_two_readings_and_takes_the_choice() {
    use base64::Engine;

    let s = TestServer::new(&[]).await;
    let t = s.user("alice", None).await;
    let (base, ids) = portfolio_with(&s, &t, &[("Giro", "checking", "0")]).await;
    let import = format!("{base}/accounts/{}/import", ids[0]);
    let send = async |csv: &str, more: Value| {
        let mut body = json!({
            "target": "bookings",
            "content": base64::engine::general_purpose::STANDARD.encode(csv),
            "dry_run": true,
        });
        body.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        let res = s.post(&import, Some(&t), body).await;
        assert_eq!(res.status, 200, "{}", res.body);
        res.body
    };
    let reading = |b: &Value| {
        [
            &b["rows"][0]["day"],
            &b["rows"][0]["amount"],
            &b["decimal_mark"],
            &b["date_order"],
            &b["unclear_numbers"],
            &b["unclear_dates"],
        ]
        .map(Value::clone)
    };

    let csv = "Date;Amount\n03/05/2026;1.234\n";
    assert_eq!(
        json!(reading(&send(csv, json!({})).await)),
        json!(["2026-05-03", "1234", "comma", "day_first", true, true])
    );
    let choice = json!({"decimal_mark": "point", "date_order": "month_first"});
    assert_eq!(
        json!(reading(&send(csv, choice.clone()).await)),
        json!(["2026-03-05", "1.234", "point", "month_first", false, false])
    );
    // One value that can only be read one way settles the others.
    let csv = "Date;Amount\n03/05/2026;1.234\n03/15/2026;0.5\n";
    assert_eq!(
        json!(reading(&send(csv, json!({})).await)),
        json!(["2026-03-05", "1.234", "point", "month_first", false, false])
    );

    let mut real = choice;
    real["dry_run"] = json!(false);
    let done = send("Date;Amount\n03/05/2026;1.234\n", real).await;
    assert_eq!(done["imported"], 1, "{done}");
    let stored: (String, String) = sqlx::query_as("SELECT day, amount FROM bookings")
        .fetch_one(&s.db)
        .await
        .unwrap();
    assert_eq!(stored, ("2026-03-05".to_owned(), "1.234".to_owned()));

    // Older versions read 0.125 as 125, so the row had the id of that amount.
    let csv = "Date;Amount\n2026-03-07;0.125\n";
    let zero = json!({"dry_run": false});
    assert_eq!(
        send(csv.replace("0.125", "125").as_str(), zero).await["imported"],
        1
    );
    let again = send(csv, json!({})).await;
    assert_eq!(again["rows"][0]["amount"], "0.125");
    assert_eq!(
        (&again["imported"], &again["imported_otherwise"]),
        (&json!(1), &json!(1))
    );

    // The same row read in another way is a new one, so the preview warns.
    let csv = "Date;Amount\n03/05/2026;1.234\n04/05/2026;1.234\n";
    let again = send(csv, json!({})).await;
    assert_eq!(
        (&again["imported"], &again["imported_otherwise"]),
        (&json!(2), &json!(1))
    );
    let same = json!({"decimal_mark": "point", "date_order": "month_first"});
    let again = send(csv, same).await;
    assert_eq!(
        (
            &again["imported"],
            &again["duplicates"],
            &again["imported_otherwise"]
        ),
        (&json!(1), &json!(1), &json!(0))
    );
}

#[tokio::test]
async fn an_import_preview_offers_the_columns_when_it_does_not_know_them() {
    use base64::Engine;

    let s = TestServer::new(&[]).await;
    let t = s.user("alice", None).await;
    let (base, ids) = portfolio_with(&s, &t, &[("Giro", "checking", "0"), ("Depot", "brokerage", "0")]).await;
    let import = format!("{base}/accounts/{}/import", ids[0]);
    let csv = "Wann;Wieviel;Wozu\n03.12.2026;-12,50;Kiosk\n04.12.2026;100,00;Flohmarkt\n";
    let content = base64::engine::general_purpose::STANDARD.encode(csv);
    let send = async |dry_run: bool, mapping: Value| {
        let body = json!({"target": "bookings", "content": content, "dry_run": dry_run, "mapping": mapping});
        s.post(&import, Some(&t), body).await
    };

    let res = send(true, Value::Null).await;
    assert_eq!(res.status, 200, "{}", res.body);
    assert_eq!(res.body["columns"], json!(["Wann", "Wieviel", "Wozu"]));
    assert_eq!(res.body["problem"], "no date column found; set it in the mapping");
    assert_eq!(
        (&res.body["rows"], &res.body["imported"]),
        (&json!([]), &json!(0))
    );

    let res = send(true, json!({"date": "Wann"})).await;
    assert_eq!(
        res.body["problem"],
        "no amount column found; set it in the mapping"
    );

    let mapping = json!({"date": "Wann", "amount": "Wieviel"});
    let res = send(true, mapping.clone()).await;
    assert_eq!(res.body["problem"], Value::Null, "{}", res.body);
    assert_eq!(res.body["imported"], 2);

    // Only a preview can wait for a column.
    let res = send(false, json!({"date": "Wann"})).await;
    assert_eq!(res.status, 422, "{}", res.body);
    assert_eq!(send(false, mapping).await.body["imported"], 2);

    let depot = format!("{base}/accounts/{}/import", ids[1]);
    let csv = "Datum;Anteile;Kurs\n03.12.2026;2;50,00\n";
    let content = base64::engine::general_purpose::STANDARD.encode(csv);
    let unnamed = "no ISIN or name column found; set one in the mapping";
    let mut trades = json!({"target": "transactions", "content": content, "dry_run": true});
    let res = s.post(&depot, Some(&t), trades.clone()).await;
    assert_eq!((res.status, &res.body["problem"]), (200, &json!(unnamed)));
    trades["dry_run"] = json!(false);
    let res = s.post(&depot, Some(&t), trades).await;
    assert_eq!((res.status, &res.body["message"]), (422, &json!(unnamed)));
}

#[tokio::test]
async fn csv_import_respects_existing_positions_and_choices() {
    use base64::Engine;
    let b64 = |s: &[u8]| base64::engine::general_purpose::STANDARD.encode(s);

    let s = TestServer::new(&[]).await;
    let t = s.user("alice", None).await;
    let pid = s
        .post("/api/v1/portfolios", Some(&t), json!({"name": "Family"}))
        .await
        .body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let base = format!("/api/v1/portfolios/{pid}");
    let new_account = |kind: &str| json!({"name": kind, "kind": kind});
    let depot = s
        .post(&format!("{base}/accounts"), Some(&t), new_account("brokerage"))
        .await
        .body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let giro = s
        .post(&format!("{base}/accounts"), Some(&t), new_account("checking"))
        .await
        .body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    for (name, isin, quantity) in [
        ("Apple", "US0378331005", "10"),
        ("Vanguard FTSE All-World", "IE00BK5BQT80", "0"),
    ] {
        let res = s
            .post(
                &format!("{base}/accounts/{depot}/holdings"),
                Some(&t),
                json!({"name": name, "isin": isin, "asset_class": "stock", "quantity": quantity,
                       "cost_basis": "1000", "price": "100", "price_mode": "manual"}),
            )
            .await;
        assert_eq!(res.status, 201, "{}", res.body);
    }

    // A note full of commas is no header; the hand-kept Apple units stay
    // and are reported; the distributing share class with the same name
    // becomes a position of its own.
    let broker = "Datum,Typ,ISIN,Name,Stück,Kurs,Notiz\n\
        2026-01-02,Kauf,US0378331005,Apple,5,150,\"Sparplan, monatlich, 1, 2, 3, 4, 5, 6\"\n\
        2026-01-03,Kauf,IE00B3RBWM25,Vanguard FTSE All-World,2,100,\n";
    let url = format!("{base}/accounts/{depot}/import");
    let res = s
        .post(
            &url,
            Some(&t),
            json!({"target": "transactions", "content": b64(broker.as_bytes()), "dry_run": true}),
        )
        .await;
    assert_eq!(res.status, 200, "{}", res.body);
    assert_eq!(res.body["imported"], 2, "{}", res.body);
    assert_eq!(res.body["kept_by_hand"], json!(["Apple"]));
    assert_eq!(res.body["new_positions"], json!(["Vanguard FTSE All-World"]));
    let res = s
        .post(
            &url,
            Some(&t),
            json!({"target": "transactions", "content": b64(broker.as_bytes())}),
        )
        .await;
    assert_eq!(res.body["imported"], 2, "{}", res.body);
    let holdings = s.get(&format!("{base}/holdings"), &t).await.body;
    let isins: Vec<_> = holdings
        .as_array()
        .unwrap()
        .iter()
        .map(|h| {
            (
                h["isin"].as_str().unwrap().to_owned(),
                h["quantity"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert!(isins.contains(&("US0378331005".into(), "15".into())), "{isins:?}");
    assert!(isins.contains(&("IE00BK5BQT80".into(), "0".into())), "{isins:?}");
    assert!(isins.contains(&("IE00B3RBWM25".into(), "2".into())), "{isins:?}");

    // A dividend keeps its amount even with units and a price per unit.
    let dividend = "Datum;Typ;ISIN;Name;Stück;Kurs;Betrag\n\
        15.03.2026;Dividende;US0378331005;Apple;15;0,25;3,75\n";
    let res = s
        .post(
            &format!("{base}/accounts/{depot}/import"),
            Some(&t),
            json!({"target": "transactions", "content": b64(dividend.as_bytes())}),
        )
        .await;
    assert_eq!(res.body["imported"], 1, "{}", res.body);

    // An empty column name drops a detected column.
    let bank = "Buchungstag;Verwendungszweck;Betrag;Saldo\n05.03.2026;Kaffee;-3,50;100,00\n";
    let url = format!("{base}/accounts/{giro}/import");
    let res = s
        .post(
            &url,
            Some(&t),
            json!({"target": "bookings", "content": b64(bank.as_bytes()), "dry_run": true,
                   "mapping": {"balance": ""}}),
        )
        .await;
    assert_eq!(res.status, 200, "{}", res.body);
    assert_eq!(res.body["balances"], 0, "{}", res.body);
    assert_eq!(res.body["mapping"]["balance"], "");
    assert_eq!(res.body["rows"][0]["kind"], "withdrawal", "{}", res.body);

    // Files up to 5 MB get past the request size limit.
    let mut big = String::from("Buchungstag;Verwendungszweck;Betrag\n");
    while big.len() < 3 * 1024 * 1024 {
        big.push_str("05.03.2026;Eine recht lange Zeile, damit die Datei groß wird, Nummer xyz;-1,00\n");
    }
    let res = s
        .post(
            &url,
            Some(&t),
            json!({"target": "bookings", "content": b64(big.as_bytes()), "dry_run": true}),
        )
        .await;
    assert_eq!(res.status, 422, "{}", res.body);
    assert_eq!(res.body["message"], "more than 20,000 rows; split the file");
}

/// On a public demo, one visitor must not be able to lock the shared login
/// for everyone else, neither by failed logins nor by changing its login
/// methods.
#[tokio::test]
async fn demo_login_cannot_be_locked_by_visitors() {
    let dir = std::env::temp_dir().join(format!("ferrofolio-it-{}", uuid::Uuid::now_v7()));
    let dir_str = dir.to_string_lossy().into_owned();
    let map: std::collections::HashMap<String, String> = [
        ("FERROFOLIO_DATA_DIR", dir_str.as_str()),
        ("FERROFOLIO_DEMO", "true"),
        ("FERROFOLIO_PUBLIC_URL", "https://demo.example.org"),
        ("FERROFOLIO_QUOTES_PROVIDERS", "off"),
        ("FERROFOLIO_FX_RATES", "off"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect();
    let config = Config::from_lookup(|k| map.get(k).cloned()).unwrap();
    let pool = db::connect(&config).await.unwrap();
    let state = app::state(config, pool.clone()).unwrap();
    ferrofolio_server::demo::ensure_seeded(&state).await.unwrap();
    let s = TestServer {
        app: app::router_with(state.clone()),
        dir,
        db: pool,
    };
    let login = |password: &'static str| {
        s.post(
            "/api/v1/auth/login",
            None,
            json!({ "username": ferrofolio_server::demo::USERNAME, "password": password }),
        )
    };

    // Many more failures than the limiter allows: the right password still works.
    for _ in 0..12 {
        assert_eq!(login("wrong").await.status, 401);
    }
    let res = login(ferrofolio_server::demo::PASSWORD).await;
    assert_eq!(res.status, 200, "{}", res.body);
    let t = res.body["token"].as_str().unwrap().to_owned();

    // Login methods stay as they are.
    let creds = s.get("/api/v1/auth/credentials", &t).await;
    assert_eq!(creds.status, 200, "{}", creds.body);
    let password_id = creds.body[0]["id"].as_str().unwrap().to_owned();
    let res = s
        .send(
            Method::DELETE,
            &format!("/api/v1/auth/credentials/{password_id}"),
            Some(&t),
            None,
        )
        .await;
    assert_eq!(res.status, 403, "{}", res.body);
    let res = s
        .post(
            "/api/v1/auth/passkeys/register/start",
            Some(&t),
            json!({ "current_password": ferrofolio_server::demo::PASSWORD }),
        )
        .await;
    assert_eq!(res.status, 403, "{}", res.body);
    let res = s
        .post(
            "/api/v1/auth/password",
            Some(&t),
            json!({ "current_password": ferrofolio_server::demo::PASSWORD, "new_password": "another long password" }),
        )
        .await;
    assert_eq!(res.status, 403, "{}", res.body);

    // A login method left over from before (as an older server allowed) is
    // gone after the reset that every demo start runs.
    let user_id: String = sqlx::query_scalar("SELECT id FROM users WHERE username = ?")
        .bind(ferrofolio_server::demo::USERNAME)
        .fetch_one(&s.db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO credentials (id, user_id, kind, oidc_issuer, oidc_subject)
         VALUES (?, ?, 'oidc', 'https://idp.example.org', 'visitor')",
    )
    .bind(uuid::Uuid::now_v7().to_string())
    .bind(&user_id)
    .execute(&s.db)
    .await
    .unwrap();
    ferrofolio_server::demo::reset(&state).await.unwrap();
    let t = login(ferrofolio_server::demo::PASSWORD).await.body["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let creds = s.get("/api/v1/auth/credentials", &t).await;
    assert_eq!(creds.body.as_array().unwrap().len(), 1, "{}", creds.body);

    // Between deleting and seeding during a reset the server is empty; a
    // visitor's sign-up then must not become the first (admin) account.
    for statement in ["DELETE FROM portfolios", "DELETE FROM users"] {
        sqlx::query(statement).execute(&s.db).await.unwrap();
    }
    let res = s.signup("intruder", None).await;
    assert_eq!(res.status, 403, "{}", res.body);

    // The reset at start leaves a database with other accounts alone.
    ferrofolio_server::demo::reset_at_start(&state).await.unwrap();
    sqlx::query("INSERT INTO users (id, username, display_name) VALUES (?, 'alice', 'Alice')")
        .bind(uuid::Uuid::now_v7().to_string())
        .execute(&s.db)
        .await
        .unwrap();
    let err = ferrofolio_server::demo::reset_at_start(&state).await.unwrap_err();
    assert!(err.to_string().contains("other account"), "{err}");
    let alice: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE username = 'alice'")
        .fetch_one(&s.db)
        .await
        .unwrap();
    assert_eq!(alice, 1);
    stored::assert_uniform(&s.db, &["savings_plans", "savings_goals"]).await;
}

/// Makes every read of the portfolios fail inside the server.
async fn break_portfolios(s: &TestServer) {
    sqlx::query("ALTER TABLE portfolios RENAME TO broken")
        .execute(&s.db)
        .await
        .unwrap();
}

#[tokio::test]
async fn internal_errors_carry_an_id_and_tell_only_admins_the_cause() {
    let s = TestServer::new(&[]).await;
    let admin = s.user("alice", None).await;
    let bob = s.user("bob", Some(&s.invite(&admin).await)).await;
    break_portfolios(&s).await;

    let res = s.get("/api/v1/portfolios", &admin).await;
    assert_eq!(res.status, 500, "{}", res.body);
    assert_eq!(res.body["code"], "internal");
    assert_eq!(res.body["message"], "internal server error");
    let id = res.body["error_id"].as_str().unwrap().to_owned();
    assert_eq!(id.len(), 8, "{id}");
    let cause = res.body["cause"].as_str().unwrap();
    assert!(cause.contains("no such table"), "{cause}");

    let res = s.get("/api/v1/portfolios", &bob).await;
    assert_eq!(res.status, 500);
    assert_ne!(res.body["error_id"], Value::Null);
    assert_ne!(res.body["error_id"], id);
    assert!(res.body.get("cause").is_none(), "{}", res.body);

    let res = s.get("/api/v1/portfolios", "not-a-session").await;
    assert_eq!(res.status, 401);
    assert!(res.body.get("error_id").is_none(), "{}", res.body);
}

#[tokio::test]
async fn internal_errors_before_the_login_hide_the_cause() {
    let s = TestServer::new(&[]).await;
    let admin = s.user("alice", None).await;
    sqlx::query("ALTER TABLE users RENAME TO broken")
        .execute(&s.db)
        .await
        .unwrap();
    // An admin's token does not help on a route that never checks it.
    for token in ["", admin.as_str()] {
        let res = s.get("/api/v1/system", token).await;
        assert_eq!(res.status, 500, "{}", res.body);
        assert_ne!(res.body["error_id"], Value::Null);
        assert!(res.body.get("cause").is_none(), "{}", res.body);
    }
}

#[tokio::test]
async fn a_demo_hides_the_cause_from_its_shared_login() {
    let s = TestServer::new(&[("DEMO", "true"), ("DEMO_RESET", "off")]).await;
    let token = "shared-session";
    for sql in [
        "INSERT INTO users (id, username, display_name, is_admin) VALUES (?1, 'demo', 'Demo', 1)",
        "INSERT INTO sessions (token_hash, user_id, created_at, last_seen_at, expires_at)
         VALUES (?2, ?1, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '2286-11-20T17:46:39.000Z')",
    ] {
        sqlx::query(sql)
            .bind("00000000-0000-7000-8000-000000000001")
            .bind(ferrofolio_server::auth::hash_token(token))
            .execute(&s.db)
            .await
            .unwrap();
    }
    assert_eq!(s.get("/api/v1/auth/me", token).await.body["is_admin"], true);
    break_portfolios(&s).await;
    let res = s.get("/api/v1/portfolios", token).await;
    assert_eq!(res.status, 500, "{}", res.body);
    assert_ne!(res.body["error_id"], Value::Null);
    assert!(res.body.get("cause").is_none(), "{}", res.body);
}

#[tokio::test]
async fn an_export_read_back_in_keeps_the_amounts_of_low_priced_units() {
    use base64::Engine;

    let s = TestServer::new(&[]).await;
    let t = s.user("alice", None).await;
    let (base, accounts) =
        portfolio_with(&s, &t, &[("Depot", "brokerage", "0"), ("Copy", "brokerage", "0")]).await;
    let [depot, copy] = [&accounts[0], &accounts[1]];
    for (name, opening, amount) in [
        (
            "Token",
            json!({"quantity": "50000000", "cost_basis": "512.34"}),
            "499.99",
        ),
        (
            "Fund",
            json!({"quantity": "100000", "cost_basis": "12345.67"}),
            "23456.78",
        ),
    ] {
        let mut new = json!({"name": name, "asset_class": "other", "price_mode": "manual"});
        new.as_object_mut()
            .unwrap()
            .extend(opening.as_object().unwrap().clone());
        let res = s
            .post(&format!("{base}/accounts/{depot}/holdings"), Some(&t), new)
            .await;
        assert_eq!(res.status, 201, "{}", res.body);
        let id = res.body["id"].as_str().unwrap();
        let res = s
            .post(
                &format!("{base}/holdings/{id}/transactions"),
                Some(&t),
                json!({"kind": "buy", "quantity": opening["quantity"], "amount": amount}),
            )
            .await;
        assert_eq!(res.status, 201, "{}", res.body);
    }

    // Before prices could have more than six decimals.
    let rounded = sqlx::query("UPDATE transactions SET price = '0.00001' WHERE amount = '499.99'")
        .execute(&s.db)
        .await
        .unwrap();
    assert_eq!(rounded.rows_affected(), 1);

    let csv = s
        .get(&format!("{base}/accounts/{depot}/export?locale=de"), &t)
        .await;
    let content = base64::engine::general_purpose::STANDARD.encode(csv.body.as_str().unwrap());
    let res = s
        .post(
            &format!("{base}/accounts/{copy}/import"),
            Some(&t),
            json!({"target": "transactions", "content": content}),
        )
        .await;
    assert_eq!(res.body["imported"], 4, "{}", res.body);

    let holdings = s.get(&format!("{base}/holdings"), &t).await.body;
    let costs = |account: &str| {
        let mut costs: Vec<(String, String)> = holdings
            .as_array()
            .unwrap()
            .iter()
            .filter(|h| h["account_id"] == account)
            .map(|h| (h["name"].to_string(), h["cost_basis"]["amount"].to_string()))
            .collect();
        costs.sort();
        costs
    };
    assert_eq!(costs(depot).len(), 2);
    assert_eq!(costs(copy), costs(depot));
}

#[tokio::test]
async fn an_export_corrects_no_price_beyond_what_an_import_takes() {
    let s = TestServer::new(&[]).await;
    let t = s.user("alice", None).await;
    let (base, accounts) = portfolio_with(&s, &t, &[("Depot", "brokerage", "0")]).await;
    let depot = &accounts[0];
    let new = json!({"name": "Relic", "asset_class": "other", "price_mode": "manual", "quantity": "1", "cost_basis": "1"});
    let res = s
        .post(&format!("{base}/accounts/{depot}/holdings"), Some(&t), new)
        .await;
    assert_eq!(res.status, 201, "{}", res.body);
    let id = res.body["id"].as_str().unwrap();
    let buy =
        json!({"kind": "buy", "quantity": "0.01", "price": "100000000000000", "amount": "1000000000000.01"});
    let res = s
        .post(&format!("{base}/holdings/{id}/transactions"), Some(&t), buy)
        .await;
    assert_eq!(res.status, 201, "{}", res.body);

    let csv = s
        .get(&format!("{base}/accounts/{depot}/export?locale=de"), &t)
        .await;
    let csv = csv.body.as_str().unwrap();
    assert!(csv.contains("100000000000000"), "{csv}");
    assert!(!csv.contains("100000000000001"), "{csv}");
}

#[tokio::test]
async fn admins_list_and_make_backups() {
    const PATH: &str = "/api/v1/admin/backups";
    let s = TestServer::new(&[("BACKUP_KEEP", "3")]).await;
    let admin = s.user("alice", None).await;
    let invitation = s.invite(&admin).await;
    let bob = s.user("bob", Some(&invitation)).await;
    assert_eq!(s.get(PATH, "").await.status, 401);
    assert_eq!(s.get(PATH, &bob).await.status, 403);
    assert_eq!(s.post(PATH, Some(&bob), json!({})).await.status, 403);
    assert!(!s.dir.join("backups").exists());

    let empty = s.get(PATH, &admin).await;
    assert_eq!(empty.status, 200, "{}", empty.body);
    assert_eq!(
        empty.body,
        json!({ "backups": [], "interval_seconds": 86_400, "keep": 3, "last_failure": null })
    );

    // Something is in the way of the directory.
    std::fs::write(s.dir.join("backups"), "").unwrap();
    let failed = s.post(PATH, Some(&admin), json!({})).await;
    assert_eq!(failed.status, 500);
    assert!(failed.body["cause"].as_str().unwrap().contains("backups"));
    std::fs::remove_file(s.dir.join("backups")).unwrap();
    let list = s.get(PATH, &admin).await.body;
    assert!(
        list["last_failure"]["cause"]
            .as_str()
            .unwrap()
            .contains("backups")
    );

    let made = s.post(PATH, Some(&admin), json!({})).await;
    assert_eq!(made.status, 201, "{}", made.body);
    assert_eq!(made.body["kind"], "manual");
    let list = s.get(PATH, &admin).await.body;
    assert_eq!(list["backups"], json!([made.body]));
    assert_eq!(list["last_failure"], Value::Null);
    let file = s.dir.join("backups").join(made.body["name"].as_str().unwrap());
    assert_eq!(
        std::fs::metadata(&file).unwrap().len(),
        made.body["size_bytes"].as_u64().unwrap()
    );
    std::fs::remove_file(file).unwrap();
    let list = s.get(PATH, &admin).await;
    assert_eq!(list.status, 200, "{}", list.body);
    assert_eq!(list.body["last_failure"], Value::Null);
}

#[tokio::test]
async fn only_one_backup_is_made_at_a_time() {
    const PATH: &str = "/api/v1/admin/backups";
    let s = TestServer::new(&[]).await;
    let admin = s.user("alice", None).await;
    let dir = s.dir.join("backups");
    std::fs::create_dir(&dir).unwrap();
    // Keeps the backup that is admitted from finishing.
    let lock = std::fs::File::create(dir.join(".lock")).unwrap();
    lock.lock().unwrap();
    let mut first = std::pin::pin!(s.post(PATH, Some(&admin), json!({})));
    let mut second = std::pin::pin!(s.post(PATH, Some(&admin), json!({})));
    let (refused, admitted) = tokio::select! {
        res = &mut first => (res, second),
        res = &mut second => (res, first),
    };
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert_eq!(
        refused.body["message"],
        "a backup is already being made or restored"
    );
    lock.unlock().unwrap();
    let made = admitted.await;
    assert_eq!(made.status, 201, "{}", made.body);

    let list = s.get(PATH, &admin).await.body;
    assert_eq!(list["backups"], json!([made.body]));
    assert_eq!(list["last_failure"], Value::Null);
}

#[tokio::test]
async fn a_demo_or_a_database_in_memory_has_no_backups() {
    const PATH: &str = "/api/v1/admin/backups";
    let s = TestServer::new(&[("DATABASE_URL", "sqlite::memory:")]).await;
    let admin = s.user("alice", None).await;
    assert_eq!(s.post(PATH, Some(&admin), json!({})).await.status, 409);

    let s = TestServer::new(&[]).await;
    let admin = s.user("alice", None).await;
    let demo = TestServer::new(&[
        ("DEMO", "true"),
        (
            "DATABASE_URL",
            &format!("sqlite://{}/ferrofolio.db", s.dir.display()),
        ),
    ])
    .await;
    assert_eq!(demo.get(PATH, &admin).await.status, 403);
    assert_eq!(demo.post(PATH, Some(&admin), json!({})).await.status, 403);
}
