//! Restoring a backup through the API while the server runs.

use std::collections::HashMap;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use ferrofolio_server::{Config, app, db};

const PASSWORD: &str = "correct horse battery";
const BACKUPS: &str = "/api/v1/admin/backups";

#[derive(Clone)]
struct Client {
    app: Router,
    state: app::AppState,
}

struct Server {
    client: Client,
    dir: std::path::PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl std::ops::Deref for Server {
    type Target = Client;

    fn deref(&self) -> &Client {
        &self.client
    }
}

async fn server() -> Server {
    server_with(&[]).await
}

async fn server_with(settings: &[(&'static str, &str)]) -> Server {
    let dir = std::env::temp_dir().join(format!("ferrofolio-restore-{}", uuid::Uuid::now_v7()));
    let mut map: HashMap<&str, String> = [
        ("FERROFOLIO_DATA_DIR", dir.to_string_lossy().into_owned()),
        ("FERROFOLIO_QUOTES_PROVIDERS", "off".into()),
        ("FERROFOLIO_FX_RATES", "off".into()),
    ]
    .into();
    map.extend(settings.iter().map(|(k, v)| (*k, (*v).to_owned())));
    let config = Config::from_lookup(|k| map.get(k).cloned()).unwrap();
    let pool = db::connect(&config).await.unwrap();
    let state = app::state(config, pool).unwrap();
    Server {
        client: Client {
            app: app::router_with(state.clone()),
            state,
        },
        dir,
    }
}

impl Client {
    async fn call(
        &self,
        req: axum::http::request::Builder,
        token: &str,
        body: Option<Value>,
    ) -> (u16, Value) {
        let req = req
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))
            .unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        let status = res.status().as_u16();
        if status == 204 {
            let cookie = res.headers()[header::SET_COOKIE].to_str().unwrap();
            assert!(cookie.contains("Max-Age=0"), "{cookie}");
        }
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn get(&self, uri: &str, token: &str) -> (u16, Value) {
        self.call(Request::get(uri), token, None).await
    }

    async fn post(&self, uri: &str, token: &str, body: Value) -> (u16, Value) {
        self.call(Request::post(uri), token, Some(body)).await
    }

    async fn sign_up(&self, name: &str, invitation: Option<&str>) -> String {
        let body = json!({ "username": name, "password": PASSWORD, "invitation": invitation });
        let (status, body) = self.post("/api/v1/auth/signup", "", body).await;
        assert_eq!(status, 201, "{body}");
        body["token"].as_str().unwrap().to_owned()
    }

    async fn login(&self, name: &str) -> (u16, String) {
        let body = json!({ "username": name, "password": PASSWORD });
        let (status, body) = self.post("/api/v1/auth/login", "", body).await;
        (status, body["token"].as_str().unwrap_or_default().to_owned())
    }

    async fn invite(&self, token: &str) -> String {
        let (status, body) = self.post("/api/v1/admin/invitations", token, json!({})).await;
        assert_eq!(status, 201, "{body}");
        body["token"].as_str().unwrap().to_owned()
    }

    async fn backup(&self, token: &str) -> String {
        let (status, body) = self.post(BACKUPS, token, json!({})).await;
        assert_eq!(status, 201, "{body}");
        body["name"].as_str().unwrap().to_owned()
    }

    async fn restore(&self, token: &str, name: &str) -> (u16, Value) {
        let body = json!({ "current_password": PASSWORD });
        self.post(&format!("{BACKUPS}/{name}/restore"), token, body).await
    }

    async fn add_portfolio(&self, token: &str, name: &str) {
        let (status, body) = self
            .post("/api/v1/portfolios", token, json!({ "name": name }))
            .await;
        assert_eq!(status, 201, "{body}");
    }

    async fn portfolios(&self, token: &str) -> Vec<String> {
        let (status, body) = self.get("/api/v1/portfolios", token).await;
        assert_eq!(status, 200, "{body}");
        body.as_array()
            .unwrap()
            .iter()
            .map(|p| p["name"].as_str().unwrap().to_owned())
            .collect()
    }
}

/// An admin with a backup, and a portfolio added after it.
async fn changed_since_backup(s: &Server) -> (String, String) {
    let admin = s.sign_up("alice", None).await;
    let name = s.backup(&admin).await;
    s.add_portfolio(&admin, "Later").await;
    (admin, name)
}

async fn assert_untouched(s: &Server, admin: &str) {
    assert!(s.portfolios(admin).await.contains(&"Later".to_owned()));
    let leftovers: Vec<_> = std::fs::read_dir(&s.dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.contains("restoring"))
        .collect();
    assert_eq!(leftovers, [""; 0]);
}

#[tokio::test]
async fn a_restore_brings_back_everything_and_signs_everyone_out() {
    let s = server().await;
    let admin = s.sign_up("alice", None).await;
    s.add_portfolio(&admin, "Before").await;
    let invitation = s.invite(&admin).await;
    let before = s.portfolios(&admin).await;
    let name = s.backup(&admin).await;
    let bob = s.sign_up("bob", Some(&invitation)).await;
    s.add_portfolio(&admin, "After").await;
    let after = s.portfolios(&admin).await;

    let (status, body) = s.restore(&admin, &name).await;
    assert_eq!(status, 204, "{body}");
    for token in [&admin, &bob] {
        assert_eq!(s.get("/api/v1/auth/me", token).await.0, 401);
    }
    assert_eq!(s.login("bob").await.0, 401);
    // It was used after the backup, which does not know that.
    let again = json!({ "username": "mallory", "password": PASSWORD, "invitation": invitation });
    assert_eq!(s.post("/api/v1/auth/signup", "", again).await.0, 403);
    let (status, admin) = s.login("alice").await;
    assert_eq!(status, 200);
    assert_eq!(s.portfolios(&admin).await, before);

    // The undo.
    let (_, list) = s.get(BACKUPS, &admin).await;
    assert_eq!(list["backups"][0]["kind"], "restore");
    let undo = list["backups"][0]["name"].as_str().unwrap();
    assert_eq!(s.restore(&admin, undo).await.0, 204);
    assert_eq!(s.login("bob").await.0, 200);
    let (_, admin) = s.login("alice").await;
    assert_eq!(s.portfolios(&admin).await, after);
    let problems: Vec<String> = sqlx::query_scalar("SELECT \"table\" FROM pragma_foreign_key_check")
        .fetch_all(&s.state.db)
        .await
        .unwrap();
    assert_eq!(problems, [""; 0]);
}

#[tokio::test]
async fn a_restore_needs_an_admin_who_confirms() {
    let s = server().await;
    let (admin, name) = changed_since_backup(&s).await;
    let invitation = s.invite(&admin).await;
    let bob = s.sign_up("bob", Some(&invitation)).await;
    let path = format!("{BACKUPS}/{name}/restore");

    assert_eq!(s.restore("", &name).await.0, 401);
    assert_eq!(s.restore(&bob, &name).await.0, 403);
    assert_eq!(s.post(&path, &admin, json!({})).await.0, 422);
    let wrong = json!({ "current_password": "wrong" });
    let (status, body) = s.post(&path, &admin, wrong).await;
    assert_eq!((status, &body["code"]), (401, &json!("bad_credentials")));
    for unknown in [
        "ferrofolio-20200101T000000.000Z-manual.db",
        "..%2Fferrofolio.db",
        "%2Fetc%2Fpasswd",
    ] {
        assert_eq!(s.restore(&admin, unknown).await.0, 404, "{unknown}");
    }
    assert_untouched(&s, &admin).await;
}

#[tokio::test]
async fn an_unusable_backup_changes_nothing() {
    let s = server().await;
    let without_accounts = {
        let (db, config) = (&s.state.db, &s.state.config);
        ferrofolio_server::backup::create(db, config, ferrofolio_server::backup::Kind::Scheduled)
            .await
            .unwrap()
            .name()
    };
    let (admin, damaged) = changed_since_backup(&s).await;
    let file = s.dir.join("backups").join(&damaged);
    let bytes = std::fs::read(&file).unwrap();
    std::fs::write(&file, &bytes[..bytes.len() / 2]).unwrap();
    let incomplete = s.backup(&admin).await;
    std::fs::write(s.dir.join("backups").join(format!("{incomplete}-wal")), "x").unwrap();

    for (name, reason) in [
        (&damaged, "damaged"),
        (&without_accounts, "no accounts"),
        (&incomplete, "was not closed"),
    ] {
        let (status, body) = s.restore(&admin, name).await;
        assert_eq!(status, 422, "{body}");
        assert!(body["message"].as_str().unwrap().contains(reason), "{body}");
        assert_untouched(&s, &admin).await;
    }
}

async fn wait_until_started(s: &Server) {
    let copy = s.dir.join("ferrofolio.db.restoring-live");
    for _ in 0..1000 {
        if copy.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the restore never started");
}

async fn wait_until_closed(s: &Client) {
    for _ in 0..200 {
        if s.get("/api/v1/system", "").await.0 == 503 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the server never closed");
}

#[tokio::test]
async fn a_restore_waits_for_running_jobs_and_refuses_requests_meanwhile() {
    let s = server().await;
    let (admin, name) = changed_since_backup(&s).await;
    let job = s.state.gate.enter().await;
    let restore = tokio::spawn({
        let (client, admin, name) = (s.client.clone(), admin.clone(), name.clone());
        async move { client.restore(&admin, &name).await }
    });
    wait_until_closed(&s).await;
    let (status, body) = s.get("/api/v1/portfolios", &admin).await;
    assert_eq!((status, &body["code"]), (503, &json!("maintenance")));
    assert_eq!(s.get("/healthz", "").await.0, 200);
    let (status, body) = s.restore(&admin, &name).await;
    assert_eq!(status, 409, "{body}");
    assert!(!restore.is_finished());

    drop(job);
    let (status, body) = restore.await.unwrap();
    assert_eq!(status, 204, "{body}");
    let (_, admin) = s.login("alice").await;
    assert!(!s.portfolios(&admin).await.contains(&"Later".to_owned()));
}

#[tokio::test]
async fn a_confirmation_ends_with_the_password_it_came_from() {
    let s = server().await;
    let (admin, name) = changed_since_backup(&s).await;
    let job = s.state.gate.enter().await;
    let restore = tokio::spawn({
        let (client, admin) = (s.client.clone(), admin.clone());
        async move { client.restore(&admin, &name).await }
    });
    wait_until_closed(&s).await;
    sqlx::query("UPDATE credentials SET password_hash = 'changed'")
        .execute(&s.state.db)
        .await
        .unwrap();
    drop(job);
    let (status, body) = restore.await.unwrap();
    assert_eq!(status, 403, "{body}");
    assert_untouched(&s, &admin).await;
}

#[tokio::test]
async fn a_busy_server_gives_up_on_the_restore_and_goes_on() {
    let s = server().await;
    let (admin, _) = changed_since_backup(&s).await;
    let job = s.state.gate.enter().await;
    let soon = || tokio::time::Instant::now() + Duration::from_millis(50);
    let closed = s.state.gate.close(soon()).await;
    assert!(closed.is_err());
    assert_untouched(&s, &admin).await;
    drop(job);
    assert!(s.state.gate.close(soon()).await.is_ok());
}

#[tokio::test]
async fn the_server_stays_open_while_another_process_backs_up() {
    let s = server().await;
    let (admin, name) = changed_since_backup(&s).await;
    let other = std::fs::File::open(s.dir.join("backups/.lock")).unwrap();
    other.lock().unwrap();
    let restore = tokio::spawn({
        let (client, admin) = (s.client.clone(), admin.clone());
        async move { client.restore(&admin, &name).await }
    });
    // Until then the backup below would win, and wait for `other` forever.
    wait_until_started(&s).await;
    for _ in 0..25 {
        assert!(s.portfolios(&admin).await.contains(&"Later".to_owned()));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!restore.is_finished());
    assert_eq!(s.post(BACKUPS, &admin, json!({})).await.0, 409);

    drop(other);
    let (status, body) = restore.await.unwrap();
    assert_eq!(status, 204, "{body}");
}

#[tokio::test]
async fn the_copy_of_another_server_stays_while_it_restores() {
    let s = server().await;
    let (admin, name) = changed_since_backup(&s).await;
    let copy = s.dir.join("ferrofolio.db.restoring-live");
    std::fs::write(&copy, "theirs").unwrap();
    let other = std::fs::File::create(s.dir.join("ferrofolio.db.restore.lock")).unwrap();
    other.lock().unwrap();

    ferrofolio_server::backup::clean_up(&s.state.config);
    let (status, body) = s.restore(&admin, &name).await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(std::fs::read_to_string(&copy).unwrap(), "theirs");

    drop(other);
    ferrofolio_server::backup::clean_up(&s.state.config);
    assert_untouched(&s, &admin).await;
    assert_eq!(s.restore(&admin, &name).await.0, 204);
}

#[tokio::test]
async fn trying_several_backups_keeps_the_data_from_before() {
    let s = server_with(&[("FERROFOLIO_BACKUP_KEEP", "1")]).await;
    let (mut admin, name) = changed_since_backup(&s).await;
    for _ in 0..3 {
        assert_eq!(s.restore(&admin, &name).await.0, 204);
        admin = s.login("alice").await.1;
    }
    let (_, list) = s.get(BACKUPS, &admin).await;
    let undo = list["backups"]
        .as_array()
        .unwrap()
        .iter()
        .rfind(|b| b["kind"] == "restore")
        .unwrap();
    assert_eq!(s.restore(&admin, undo["name"].as_str().unwrap()).await.0, 204);
    let (_, admin) = s.login("alice").await;
    assert!(s.portfolios(&admin).await.contains(&"Later".to_owned()));
}

#[tokio::test]
async fn whoever_stops_being_an_admin_meanwhile_restores_nothing() {
    for change in ["is_admin = 0", "status = 'disabled'"] {
        let s = server().await;
        let (admin, name) = changed_since_backup(&s).await;
        let job = s.state.gate.enter().await;
        let restore = tokio::spawn({
            let (client, admin) = (s.client.clone(), admin.clone());
            async move { client.restore(&admin, &name).await }
        });
        wait_until_closed(&s).await;
        let update = format!("UPDATE users SET {change}");
        sqlx::query(sqlx::AssertSqlSafe(update))
            .execute(&s.state.db)
            .await
            .unwrap();
        drop(job);
        let (status, body) = restore.await.unwrap();
        assert_eq!(status, 403, "{change}: {body}");
        let later: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM portfolios WHERE name = 'Later')")
            .fetch_one(&s.state.db)
            .await
            .unwrap();
        assert!(later, "{change}");
    }
}
