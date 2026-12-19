//! End-to-end tests of the HTTP API against a temporary SQLite database.

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use ferrofolio_server::{Config, app, db};

struct TestServer {
    app: Router,
    dir: std::path::PathBuf,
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
        let config = Config::from_lookup(|k| map.get(k).cloned()).unwrap();
        let pool = db::connect(&config).await.unwrap();
        TestServer {
            app: app::router(config, pool).unwrap(),
            dir,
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
            serde_json::from_slice(&bytes).unwrap()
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
            json!({ "username": username, "password": "a long password", "invitation": invitation }),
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
    let res = s.signup("alice", None).await;
    assert_eq!(res.status, 201);
    assert_eq!(res.body["user"]["is_admin"], true);
    let admin = res.body["token"].as_str().unwrap().to_owned();
    assert!(res.set_cookie.unwrap().contains("HttpOnly"));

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
            json!({"username": "nobody", "password": "a long password"}),
        )
        .await;
    assert_eq!(unknown.status, 401);

    let res = s
        .post(
            "/api/v1/auth/login",
            None,
            json!({"username": "ALICE", "password": "a long password"}),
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
            json!({"current_password": "a long password", "new_password": "an even longer password"}),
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

    assert_eq!(s.send(Method::DELETE, &base, Some(&bob), None).await.status, 204);
    assert_eq!(s.get(&base, &bob).await.status, 404);
}

#[tokio::test]
async fn accounts_balances_reserves_and_summary() {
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

    let reserve = |name: &str, kind: &str| json!({"name": name, "kind": kind});
    let tagesgeld = s
        .post(
            &format!("{base}/reserves"),
            Some(&t),
            reserve("Tagesgeld", "instant_access"),
        )
        .await;
    assert_eq!(tagesgeld.status, 201, "{}", tagesgeld.body);
    let emergency = s
        .post(
            &format!("{base}/reserves"),
            Some(&t),
            json!({"name": "Notgroschen", "kind": "emergency", "target": {"amount": "10000", "currency": "EUR"}}),
        )
        .await;
    let cashflow = s
        .post(
            &format!("{base}/reserves"),
            Some(&t),
            reserve("Cashflow", "cashflow"),
        )
        .await;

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

    let res = s
        .send(
            Method::PUT,
            &format!("{base}/accounts/{tg_id}/allocations"),
            Some(&t),
            Some(json!([
                {"reserve_id": emergency.body["id"], "allocation": {"type": "fixed", "value": "6000"}},
                {"reserve_id": tagesgeld.body["id"], "allocation": {"type": "remainder"}}
            ])),
        )
        .await;
    assert_eq!(res.status, 200, "{}", res.body);
    assert_eq!(res.body["allocations"].as_array().unwrap().len(), 2);
    assert_eq!(res.body["balance"]["amount"]["amount"], "10000");

    let summary = s.get(&format!("{base}/summary"), &t).await;
    assert_eq!(summary.status, 200, "{}", summary.body);
    assert_eq!(
        summary.body["net_worth"],
        json!([{"amount": "11499.5", "currency": "EUR"}])
    );
    let totals: Vec<_> = summary.body["reserves"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["reserve"]["name"].as_str().unwrap().to_owned(),
                r["total"][0]["amount"].clone(),
            )
        })
        .collect();
    assert_eq!(
        totals,
        vec![
            ("Tagesgeld".to_owned(), json!("4000")),
            ("Notgroschen".to_owned(), json!("6000")),
            ("Cashflow".to_owned(), json!("1499.5")),
        ]
    );
    assert_eq!(
        summary.body["unallocated_cash"],
        json!([{"amount": "0", "currency": "EUR"}])
    );
    assert_eq!(cashflow.status, 201);

    // A reserve of another portfolio cannot be used.
    let other = s
        .post("/api/v1/portfolios", Some(&t), json!({"name": "Other"}))
        .await
        .body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let foreign = s
        .post(
            &format!("/api/v1/portfolios/{other}/reserves"),
            Some(&t),
            reserve("X", "custom"),
        )
        .await;
    let res = s
        .send(
            Method::PUT,
            &format!("{base}/accounts/{tg_id}/allocations"),
            Some(&t),
            Some(json!([{"reserve_id": foreign.body["id"], "allocation": {"type": "remainder"}}])),
        )
        .await;
    assert_eq!(res.status, 404);
    // Nor can an account be reached through another portfolio.
    assert_eq!(
        s.get(&format!("/api/v1/portfolios/{other}/accounts/{tg_id}"), &t)
            .await
            .status,
        404
    );

    // Archive and update.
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

#[tokio::test]
async fn openapi_lists_every_route_and_the_session_scheme() {
    let s = TestServer::new(&[]).await;
    let t = s.user("alice", None).await;
    let doc = s.get("/api/v1/openapi.json", &t).await.body;
    for path in [
        "/api/v1/auth/signup",
        "/api/v1/auth/login",
        "/api/v1/portfolios/{id}/members",
        "/api/v1/portfolios/{id}/accounts/{account_id}/allocations",
        "/api/v1/portfolios/{id}/summary",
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
            json!({"username": "alice", "password": "a long password"}),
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
    assert!(doc["components"]["schemas"]["Allocation"].is_object());
}
