//! Single sign-on and passkey endpoints, against a mock OIDC provider.

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, header};
use axum::routing::{get, post};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use http_body_util::BodyExt;
use rsa::pkcs1v15::SigningKey;
use rsa::sha2::{Digest, Sha256};
use rsa::signature::{SignatureEncoding, Signer};
use rsa::traits::PublicKeyParts;
use serde_json::{Value, json};
use tower::ServiceExt;

use ferrofolio_server::{Config, app, db};

/// What the mock provider puts into the next ID token.
#[derive(Clone, Default)]
struct Next {
    nonce: String,
    subject: String,
    username: String,
    groups: Vec<String>,
}

#[derive(Clone)]
struct Provider {
    issuer: String,
    key: Arc<SigningKey<Sha256>>,
    jwk: Value,
    next: Arc<Mutex<Next>>,
}

async fn discovery(State(p): State<Provider>) -> axum::Json<Value> {
    axum::Json(json!({
        "issuer": p.issuer,
        "authorization_endpoint": format!("{}/authorize", p.issuer),
        "token_endpoint": format!("{}/token", p.issuer),
        "jwks_uri": format!("{}/jwks", p.issuer),
        "response_types_supported": ["code"],
        "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": ["RS256"]
    }))
}

async fn jwks(State(p): State<Provider>) -> axum::Json<Value> {
    axum::Json(json!({ "keys": [p.jwk] }))
}

async fn token(State(p): State<Provider>) -> axum::Json<Value> {
    let next = p.next.lock().unwrap().clone();
    let now = chrono::Utc::now().timestamp();
    let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","typ":"JWT","kid":"k1"}"#);
    let claims = URL_SAFE_NO_PAD.encode(
        json!({
            "iss": p.issuer, "sub": next.subject, "aud": "ferrofolio",
            "iat": now, "exp": now + 300, "nonce": next.nonce,
            "preferred_username": next.username, "name": "Max F.", "groups": next.groups
        })
        .to_string(),
    );
    let signing_input = format!("{header}.{claims}");
    let sig = URL_SAFE_NO_PAD.encode(p.key.sign(signing_input.as_bytes()).to_bytes());
    axum::Json(json!({
        "access_token": "at", "token_type": "Bearer", "expires_in": 300,
        "id_token": format!("{signing_input}.{sig}")
    }))
}

async fn mock_provider() -> Provider {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("http://{}", listener.local_addr().unwrap());
    let private = rsa::RsaPrivateKey::new(&mut rsa::rand_core::OsRng, 2048).unwrap();
    let public = private.to_public_key();
    let jwk = json!({
        "kty": "RSA", "use": "sig", "alg": "RS256", "kid": "k1",
        "n": URL_SAFE_NO_PAD.encode(public.n().to_bytes_be()),
        "e": URL_SAFE_NO_PAD.encode(public.e().to_bytes_be()),
    });
    let provider = Provider {
        issuer,
        key: Arc::new(SigningKey::<Sha256>::new(private)),
        jwk,
        next: Arc::default(),
    };
    let router = Router::new()
        .route("/.well-known/openid-configuration", get(discovery))
        .route("/jwks", get(jwks))
        .route("/token", post(token))
        .with_state(provider.clone());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    provider
}

struct Server {
    db: sqlx::SqlitePool,
    app: Router,
    dir: std::path::PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn server(vars: &[(&str, &str)]) -> Server {
    let dir = std::env::temp_dir().join(format!("ferrofolio-sso-{}", uuid::Uuid::now_v7()));
    let mut map: std::collections::HashMap<String, String> = vars
        .iter()
        .map(|(k, v)| (format!("FERROFOLIO_{k}"), (*v).to_owned()))
        .collect();
    map.insert("FERROFOLIO_DATA_DIR".into(), dir.to_string_lossy().into_owned());
    let config = Config::from_lookup(|k| map.get(k).cloned()).unwrap();
    let pool = db::connect(&config).await.unwrap();
    Server {
        app: app::router(config, pool.clone()).unwrap(),
        db: pool,
        dir,
    }
}

struct Res {
    status: u16,
    location: Option<String>,
    cookies: Vec<String>,
    body: Value,
}

impl Server {
    async fn send(&self, req: axum::http::request::Builder, body: Option<Value>) -> Res {
        let req = match body {
            Some(b) => req
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(b.to_string())),
            None => req.body(Body::empty()),
        };
        let res = self.app.clone().oneshot(req.unwrap()).await.unwrap();
        let status = res.status().as_u16();
        let location = res
            .headers()
            .get(header::LOCATION)
            .map(|v| v.to_str().unwrap().to_owned());
        let cookies = res
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|v| v.to_str().unwrap().to_owned())
            .collect();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Res {
            status,
            location,
            cookies,
            body,
        }
    }

    /// Runs a full login through the mock provider; returns the final
    /// redirect and the session cookie, if any.
    async fn sso(
        &self,
        p: &Provider,
        subject: &str,
        username: &str,
        query: &str,
    ) -> (String, Option<String>) {
        self.sso_in(p, subject, username, query, &["ferrofolio-admins"])
            .await
    }

    /// Like `sso`, with the given `groups` claim.
    async fn sso_in(
        &self,
        p: &Provider,
        subject: &str,
        username: &str,
        query: &str,
        groups: &[&str],
    ) -> (String, Option<String>) {
        let res = self
            .send(Request::get(format!("/api/v1/auth/oidc/start{query}")), None)
            .await;
        assert_eq!(res.status, 303, "{}", res.body);
        let auth_url = url::Url::parse(res.location.as_deref().unwrap()).unwrap();
        assert!(auth_url.as_str().starts_with(&format!("{}/authorize", p.issuer)));
        let param = |k: &str| {
            auth_url
                .query_pairs()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.into_owned())
                .unwrap()
        };
        assert_eq!(param("code_challenge_method"), "S256");
        *p.next.lock().unwrap() = Next {
            nonce: param("nonce"),
            subject: subject.into(),
            username: username.into(),
            groups: groups.iter().map(|g| (*g).to_owned()).collect(),
        };
        let flow_cookie = res.cookies[0].split(';').next().unwrap().to_owned();
        let callback = format!("/api/v1/auth/oidc/callback?code=abc&state={}", param("state"));
        let res = self
            .send(Request::get(callback).header(header::COOKIE, flow_cookie), None)
            .await;
        assert_eq!(res.status, 303);
        let session = res
            .cookies
            .iter()
            .find(|c| c.starts_with("ferrofolio_session=") && !c.contains("Max-Age=0"))
            .map(|c| c.split(';').next().unwrap().to_owned());
        (res.location.unwrap(), session)
    }
}

fn oidc_vars(p: &Provider) -> Vec<(&'static str, String)> {
    vec![
        ("PUBLIC_URL", "https://finanzen.example.org".into()),
        ("CORS_ORIGINS", "https://app.example.org".into()),
        ("OIDC_ISSUER", p.issuer.clone()),
        ("OIDC_CLIENT_ID", "ferrofolio".into()),
        ("OIDC_ADMIN_GROUP", "ferrofolio-admins".into()),
        ("SIGNUP", "oidc_only".into()),
    ]
}

#[tokio::test]
async fn oidc_login_creates_the_account_and_signs_in() {
    let p = mock_provider().await;
    let vars = oidc_vars(&p);
    let vars: Vec<(&str, &str)> = vars.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let s = server(&vars).await;

    let (location, session) = s
        .sso(
            &p,
            "sub-1",
            "max@example.org",
            "?return_to=https://app.example.org/dashboard",
        )
        .await;
    assert_eq!(location, "https://app.example.org/dashboard");
    let session = session.expect("signed in");
    let me = s
        .send(
            Request::get("/api/v1/auth/me").header(header::COOKIE, &session),
            None,
        )
        .await;
    assert_eq!(me.body["username"], "max");
    assert_eq!(me.body["display_name"], "Max F.");
    assert_eq!(me.body["is_admin"], true);

    let (_, again) = s.sso(&p, "sub-1", "renamed", "").await;
    let me2 = s
        .send(
            Request::get("/api/v1/auth/me").header(header::COOKIE, again.unwrap()),
            None,
        )
        .await;
    assert_eq!(me2.body["id"], me.body["id"]);

    // Another identity with a clashing username gets a suffix; oidc_only
    // allows sign-up through single sign-on.
    let (_, other) = s.sso(&p, "sub-2", "max", "").await;
    let me3 = s
        .send(
            Request::get("/api/v1/auth/me").header(header::COOKIE, other.unwrap()),
            None,
        )
        .await;
    assert_eq!(me3.body["username"], "max-2");
    assert_eq!(me3.body["is_admin"], true);

    // Leaving the admin group takes back the rights it gave, but not the
    // bootstrap admin's.
    let is_admin = |cookie: Option<String>| async {
        s.send(
            Request::get("/api/v1/auth/me").header(header::COOKIE, cookie.unwrap()),
            None,
        )
        .await
        .body["is_admin"]
            .clone()
    };
    let (_, other) = s.sso_in(&p, "sub-2", "max", "", &[]).await;
    assert_eq!(is_admin(other).await, false);
    let (_, first) = s.sso_in(&p, "sub-1", "max", "", &[]).await;
    assert_eq!(is_admin(first).await, true);

    // Password sign-up stays closed in oidc_only mode.
    let res = s
        .send(
            Request::post("/api/v1/auth/signup"),
            Some(json!({"username": "eve", "password": "correct horse battery"})),
        )
        .await;
    assert_eq!(res.status, 403);
}

#[tokio::test]
async fn oidc_rejects_foreign_redirects_and_unbound_callbacks() {
    let p = mock_provider().await;
    let vars = oidc_vars(&p);
    let vars: Vec<(&str, &str)> = vars.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let s = server(&vars).await;

    // `%09` is a tab, which the URL parser drops: "/\t/evil" means "//evil".
    for target in [
        "https://evil.example.com/",
        "//evil.example.com/x",
        "/%09/evil.example.com/x",
    ] {
        let res = s
            .send(
                Request::get(format!("/api/v1/auth/oidc/start?return_to={target}")),
                None,
            )
            .await;
        assert_eq!(res.status, 422, "{target}");
    }

    // A callback without the flow cookie (e.g. forged by someone else) is
    // refused and signs nobody in.
    let res = s.send(Request::get("/api/v1/auth/oidc/start"), None).await;
    let auth_url = url::Url::parse(res.location.as_deref().unwrap()).unwrap();
    let state = auth_url
        .query_pairs()
        .find(|(k, _)| k == "state")
        .unwrap()
        .1
        .into_owned();
    let res = s
        .send(
            Request::get(format!("/api/v1/auth/oidc/callback?code=abc&state={state}")),
            None,
        )
        .await;
    assert_eq!(res.status, 303);
    assert!(res.location.unwrap().contains("login_error=expired"));
    assert!(
        !res.cookies
            .iter()
            .any(|c| c.starts_with("ferrofolio_session=") && !c.contains("Max-Age=0"))
    );
}

#[tokio::test]
async fn signed_in_users_can_link_their_provider_identity() {
    let p = mock_provider().await;
    let mut vars = oidc_vars(&p);
    vars.retain(|(k, _)| *k != "SIGNUP");
    let vars: Vec<(&str, &str)> = vars.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let s = server(&vars).await;
    let res = s
        .send(
            Request::post("/api/v1/auth/signup"),
            Some(json!({"username": "alice", "password": "correct horse battery"})),
        )
        .await;
    let cookie = format!("ferrofolio_session={}", res.body["token"].as_str().unwrap());

    let start = s
        .send(
            Request::post("/api/v1/auth/oidc/link")
                .header(header::COOKIE, &cookie)
                .header("x-ferrofolio-csrf", "1"),
            Some(json!({"current_password": "correct horse battery"})),
        )
        .await;
    assert_eq!(start.status, 200, "{}", start.body);
    let auth_url = url::Url::parse(start.body["url"].as_str().unwrap()).unwrap();
    let q = |k: &str| {
        auth_url
            .query_pairs()
            .find(|(n, _)| n == k)
            .unwrap()
            .1
            .into_owned()
    };
    *p.next.lock().unwrap() = Next {
        nonce: q("nonce"),
        subject: "alice-sub".into(),
        username: "alice".into(),
        groups: vec![],
    };
    let flow = start.cookies[0].split(';').next().unwrap().to_owned();
    let res = s
        .send(
            Request::get(format!(
                "/api/v1/auth/oidc/callback?code=abc&state={}",
                q("state")
            ))
            .header(header::COOKIE, format!("{flow}; {cookie}")),
            None,
        )
        .await;
    assert_eq!(res.status, 303);
    assert!(!res.location.unwrap().contains("login_error"));

    let creds = s
        .send(
            Request::get("/api/v1/auth/credentials").header(header::COOKIE, &cookie),
            None,
        )
        .await;
    let kinds: Vec<_> = creds
        .body
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["kind"].clone())
        .collect();
    assert_eq!(kinds, vec![json!("password"), json!("oidc")]);

    let pw = creds.body[0]["id"].as_str().unwrap();
    let delete_pw = || {
        s.send(
            Request::delete(format!("/api/v1/auth/credentials/{pw}"))
                .header(header::COOKIE, &cookie)
                .header("x-ferrofolio-csrf", "1"),
            None,
        )
    };

    // A link whose issuer differs (even by a trailing slash) can't sign in,
    // so it doesn't count as another way to log in.
    sqlx::query("UPDATE credentials SET oidc_issuer = oidc_issuer || '/' WHERE kind = 'oidc'")
        .execute(&s.db)
        .await
        .unwrap();
    assert_eq!(delete_pw().await.status, 422);
    sqlx::query("UPDATE credentials SET oidc_issuer = rtrim(oidc_issuer, '/') WHERE kind = 'oidc'")
        .execute(&s.db)
        .await
        .unwrap();

    // Now the password can go; the single sign-on link remains.
    let res = s
        .send(
            Request::delete(format!("/api/v1/auth/credentials/{pw}"))
                .header(header::COOKIE, &cookie)
                .header("x-ferrofolio-csrf", "1"),
            None,
        )
        .await;
    assert_eq!(res.status, 204);
    let last = creds.body[1]["id"].as_str().unwrap();
    let res = s
        .send(
            Request::delete(format!("/api/v1/auth/credentials/{last}"))
                .header(header::COOKIE, &cookie)
                .header("x-ferrofolio-csrf", "1"),
            None,
        )
        .await;
    assert_eq!(res.status, 422);

    // Logging in through the provider now reaches alice's account.
    let (_, session) = s.sso(&p, "alice-sub", "whatever", "").await;
    let me = s
        .send(
            Request::get("/api/v1/auth/me").header(header::COOKIE, session.unwrap()),
            None,
        )
        .await;
    assert_eq!(me.body["username"], "alice");
}

#[tokio::test]
async fn a_link_started_before_logout_is_refused() {
    let p = mock_provider().await;
    let mut vars = oidc_vars(&p);
    vars.retain(|(k, _)| *k != "SIGNUP");
    let vars: Vec<(&str, &str)> = vars.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let s = server(&vars).await;
    let res = s
        .send(
            Request::post("/api/v1/auth/signup"),
            Some(json!({"username": "alice", "password": "correct horse battery"})),
        )
        .await;
    let cookie = format!("ferrofolio_session={}", res.body["token"].as_str().unwrap());
    let start = s
        .send(
            Request::post("/api/v1/auth/oidc/link")
                .header(header::COOKIE, &cookie)
                .header("x-ferrofolio-csrf", "1"),
            Some(json!({"current_password": "correct horse battery"})),
        )
        .await;
    let auth_url = url::Url::parse(start.body["url"].as_str().unwrap()).unwrap();
    let q = |k: &str| {
        auth_url
            .query_pairs()
            .find(|(n, _)| n == k)
            .unwrap()
            .1
            .into_owned()
    };
    *p.next.lock().unwrap() = Next {
        nonce: q("nonce"),
        subject: "alice-sub".into(),
        username: "alice".into(),
        groups: vec![],
    };
    let res = s
        .send(
            Request::post("/api/v1/auth/logout")
                .header(header::COOKIE, &cookie)
                .header("x-ferrofolio-csrf", "1"),
            None,
        )
        .await;
    assert_eq!(res.status, 204);
    let flow = start.cookies[0].split(';').next().unwrap().to_owned();
    let res = s
        .send(
            Request::get(format!(
                "/api/v1/auth/oidc/callback?code=abc&state={}",
                q("state")
            ))
            .header(header::COOKIE, flow),
            None,
        )
        .await;
    assert_eq!(res.status, 303);
    assert!(res.location.unwrap().contains("login_error"));
    // Nothing was linked: the provider identity has no account.
    let (_, session) = s.sso_in(&p, "alice-sub", "alice", "", &[]).await;
    if let Some(session) = session {
        let me = s
            .send(
                Request::get("/api/v1/auth/me").header(header::COOKIE, session),
                None,
            )
            .await;
        assert_ne!(me.body["username"], "alice");
    }
}

async fn sso_server(p: &Provider) -> Server {
    let vars = oidc_vars(p);
    let vars: Vec<(&str, &str)> = vars.iter().map(|(k, v)| (*k, v.as_str())).collect();
    server(&vars).await
}

async fn start_linking(s: &Server, token: &str, body: Value) -> Res {
    s.send(
        Request::post("/api/v1/auth/oidc/link").header(header::AUTHORIZATION, format!("Bearer {token}")),
        Some(body),
    )
    .await
}

/// Lets the provider vouch for `alice-sub` and returns the final redirect.
async fn finish_linking(s: &Server, p: &Provider, start: &Res) -> String {
    let url = url::Url::parse(start.body["url"].as_str().unwrap()).unwrap();
    let q = |k: &str| url.query_pairs().find(|(n, _)| n == k).unwrap().1.into_owned();
    *p.next.lock().unwrap() = Next {
        nonce: q("nonce"),
        subject: "alice-sub".into(),
        username: "alice".into(),
        groups: vec![],
    };
    let callback = format!("/api/v1/auth/oidc/callback?code=abc&state={}", q("state"));
    let flow = start.cookies[0].split(';').next().unwrap();
    let res = s
        .send(Request::get(callback).header(header::COOKIE, flow), None)
        .await;
    assert_eq!(res.status, 303);
    res.location.unwrap()
}

async fn linked(s: &Server) -> bool {
    sqlx::query("SELECT 1 FROM credentials WHERE kind = 'oidc'")
        .fetch_optional(&s.db)
        .await
        .unwrap()
        .is_some()
}

#[tokio::test]
async fn a_session_alone_cannot_link_single_sign_on() {
    let p = mock_provider().await;
    let s = sso_server(&p).await;
    let token = password_user(&s).await;

    let old = Request::get("/api/v1/auth/oidc/start?link=true")
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
    assert_eq!(s.send(old, None).await.status, 422);
    assert_eq!(start_linking(&s, &token, json!({})).await.status, 422);
    let wrong = json!({"current_password": "wrong password"});
    let res = start_linking(&s, &token, wrong).await;
    assert_eq!(res.status, 401, "{}", res.body);
    assert!(res.cookies.is_empty());

    let forged =
        Request::post("/api/v1/auth/oidc/link").header(header::COOKIE, format!("ferrofolio_session={token}"));
    let right = json!({"current_password": "correct horse battery"});
    assert_eq!(s.send(forged, Some(right)).await.status, 403);
}

#[tokio::test]
async fn a_passkey_account_links_single_sign_on_after_confirming() {
    let p = mock_provider().await;
    let s = sso_server(&p).await;
    let key = SoftKey::new();
    let token = passkey_only_user(&s, "alice", &key).await;

    assert_eq!(start_linking(&s, &token, json!({})).await.status, 422);
    let ask = passkeys(&s, "register/confirm", &token, json!({})).await.body;
    let mut body = json!({"confirmation": answer(&ask, key.get(&ask)), "return_to": "https://evil.example"});
    assert_eq!(start_linking(&s, &token, body.clone()).await.status, 422);
    body["return_to"] = json!("/");
    let start = start_linking(&s, &token, body.clone()).await;
    assert_eq!(start.status, 200, "{}", start.body);
    assert_eq!(start_linking(&s, &token, body.clone()).await.status, 403);
    assert_eq!(start_adding_passkey(&s, &token, body).await.status, 403);
    let end = finish_linking(&s, &p, &start).await;
    assert!(!end.contains("login_error"), "{end}");
    assert!(linked(&s).await);
}

#[tokio::test]
async fn a_passkey_account_links_only_one_identity_even_with_an_earlier_confirmation() {
    let p = mock_provider().await;
    let s = sso_server(&p).await;
    let key = SoftKey::new();
    let token = passkey_only_user(&s, "alice", &key).await;
    let ask = passkeys(&s, "register/confirm", &token, json!({})).await.body;
    link_sso(&s).await;

    let body = json!({"confirmation": answer(&ask, key.get(&ask))});
    let start = start_linking(&s, &token, body).await;
    assert_eq!(start.status, 200, "{}", start.body);
    let end = finish_linking(&s, &p, &start).await;
    assert!(end.contains("login_error"), "{end}");
    let (identities,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM credentials WHERE kind = 'oidc'")
        .fetch_one(&s.db)
        .await
        .unwrap();
    assert_eq!(identities, 1);
}

#[tokio::test]
async fn single_sign_on_is_not_linked_once_the_password_that_allowed_it_is_changed() {
    let p = mock_provider().await;
    let s = sso_server(&p).await;
    let token = password_user(&s).await;
    let right = "correct horse battery";
    let start = start_linking(&s, &token, json!({"current_password": right})).await;
    assert_eq!(start.status, 200, "{}", start.body);
    let change = s
        .send(
            Request::post("/api/v1/auth/password").header(header::AUTHORIZATION, format!("Bearer {token}")),
            Some(json!({"current_password": right, "new_password": "an even longer password"})),
        )
        .await;
    assert_eq!(change.status, 204, "{}", change.body);

    let end = finish_linking(&s, &p, &start).await;
    assert!(end.contains("login_error"), "{end}");
    assert!(!linked(&s).await);
}

#[tokio::test]
async fn passkey_challenges_use_the_public_url_and_expire() {
    let s = server(&[("PUBLIC_URL", "https://finanzen.example.org"), ("SIGNUP", "open")]).await;

    let res = s
        .send(
            Request::post("/api/v1/auth/passkeys/signup/start"),
            Some(json!({"username": "alice"})),
        )
        .await;
    assert_eq!(res.status, 200, "{}", res.body);
    assert_eq!(
        res.body["options"]["publicKey"]["rp"]["id"],
        "finanzen.example.org"
    );
    assert_eq!(res.body["options"]["publicKey"]["user"]["name"], "alice");

    // An answer that is not a credential is rejected; the challenge is then
    // used up.
    let challenge = res.body["challenge_id"].clone();
    let bad = json!({"challenge_id": challenge, "credential": {"id": "x"}});
    let res = s
        .send(
            Request::post("/api/v1/auth/passkeys/signup/finish"),
            Some(bad.clone()),
        )
        .await;
    assert_eq!(res.status, 422);
    let res = s
        .send(Request::post("/api/v1/auth/passkeys/signup/finish"), Some(bad))
        .await;
    assert_eq!(res.status, 403);

    // Unknown users get a discoverable challenge, like everyone without
    // passkeys, so the answer reveals nothing.
    let res = s
        .send(
            Request::post("/api/v1/auth/passkeys/login/start"),
            Some(json!({"username": "nobody"})),
        )
        .await;
    assert_eq!(res.status, 200);
    assert_eq!(res.body["options"]["publicKey"]["allowCredentials"], json!([]));

    // Without a public URL, passkeys are off.
    let off = server(&[]).await;
    let res = off
        .send(
            Request::post("/api/v1/auth/passkeys/login/start"),
            Some(json!({})),
        )
        .await;
    assert_eq!(res.status, 403);
}

/// Signs up `alice` and returns her session token.
async fn password_user(s: &Server) -> String {
    let res = s
        .send(
            Request::post("/api/v1/auth/signup"),
            Some(json!({"username": "alice", "password": "correct horse battery"})),
        )
        .await;
    assert_eq!(res.status, 201, "{}", res.body);
    res.body["token"].as_str().unwrap().to_owned()
}

async fn start_adding_passkey(s: &Server, token: &str, body: Value) -> Res {
    s.send(
        Request::post("/api/v1/auth/passkeys/register/start")
            .header(header::AUTHORIZATION, format!("Bearer {token}")),
        Some(body),
    )
    .await
}

#[tokio::test]
async fn adding_a_passkey_needs_the_current_password() {
    let s = server(&[("PUBLIC_URL", "https://finanzen.example.org")]).await;
    let token = password_user(&s).await;

    let res = start_adding_passkey(&s, &token, json!({})).await;
    assert_eq!(res.status, 422, "{}", res.body);
    for wrong in ["", "wrong password", &"x".repeat(1025)] {
        let res = start_adding_passkey(&s, &token, json!({"current_password": wrong})).await;
        assert_eq!(res.status, 401, "{}", res.body);
        assert_eq!(res.body["code"], "bad_credentials");
        assert_eq!(res.body["challenge_id"], json!(null));
    }

    let res = start_adding_passkey(&s, &token, json!({"current_password": "correct horse battery"})).await;
    assert_eq!(res.status, 200, "{}", res.body);
    assert_eq!(res.body["options"]["publicKey"]["user"]["name"], "alice");
}

/// A software authenticator that holds one passkey for `ORIGIN`.
struct SoftKey {
    id: String,
    key: SigningKey<Sha256>,
    counter: std::cell::Cell<u32>,
}

const ORIGIN: &str = "https://finanzen.example.org";

impl SoftKey {
    fn new() -> Self {
        Self {
            id: URL_SAFE_NO_PAD.encode(uuid::Uuid::new_v4()),
            key: SigningKey::new(rsa::RsaPrivateKey::new(&mut rsa::rand_core::OsRng, 2048).unwrap()),
            counter: std::cell::Cell::new(0),
        }
    }

    /// Hash of the relying party ID, flags and signature counter.
    fn auth_data(&self, flags: u8) -> Vec<u8> {
        self.counter.set(self.counter.get() + 1);
        let mut data = Sha256::digest("finanzen.example.org").to_vec();
        data.push(flags);
        data.extend(self.counter.get().to_be_bytes());
        data
    }

    fn client_data(kind: &str, challenge: &Value) -> String {
        json!({
            "type": kind, "origin": ORIGIN, "crossOrigin": false,
            "challenge": challenge["options"]["publicKey"]["challenge"]
        })
        .to_string()
    }

    /// Answers `navigator.credentials.create()`.
    fn create(&self, challenge: &Value) -> Value {
        let id = URL_SAFE_NO_PAD.decode(&self.id).unwrap();
        let public = self.key.as_ref().to_public_key();
        // User present and verified, with credential data.
        let mut data = self.auth_data(0x45);
        data.extend([0; 16]);
        data.extend(u16::try_from(id.len()).unwrap().to_be_bytes());
        data.extend(&id);
        // COSE key in CBOR: {1: 3 (RSA), 3: -257 (RS256), -1: n, -2: e}.
        data.extend([0xa4, 0x01, 0x03, 0x03, 0x39, 0x01, 0x00, 0x20, 0x59, 0x01, 0x00]);
        data.extend(public.n().to_bytes_be());
        data.extend([0x21, 0x43]);
        data.extend(public.e().to_bytes_be());
        // {"fmt": "none", "attStmt": {}, "authData": data}
        let mut attestation = b"\xa3\x63fmt\x64none\x67attStmt\xa0\x68authData\x59".to_vec();
        attestation.extend(u16::try_from(data.len()).unwrap().to_be_bytes());
        attestation.extend(data);
        json!({
            "id": self.id, "rawId": self.id, "type": "public-key", "extensions": {},
            "response": {
                "attestationObject": URL_SAFE_NO_PAD.encode(attestation),
                "clientDataJSON": URL_SAFE_NO_PAD.encode(Self::client_data("webauthn.create", challenge))
            }
        })
    }

    /// Answers `navigator.credentials.get()`.
    fn get(&self, challenge: &Value) -> Value {
        let client_data = Self::client_data("webauthn.get", challenge);
        let data = self.auth_data(0x05);
        let mut signed = data.clone();
        signed.extend(Sha256::digest(&client_data));
        json!({
            "id": self.id, "rawId": self.id, "type": "public-key", "extensions": {},
            "response": {
                "authenticatorData": URL_SAFE_NO_PAD.encode(data),
                "clientDataJSON": URL_SAFE_NO_PAD.encode(client_data),
                "signature": URL_SAFE_NO_PAD.encode(self.key.sign(&signed).to_bytes()),
                "userHandle": null
            }
        })
    }
}

fn answer(challenge: &Value, credential: Value) -> Value {
    json!({"challenge_id": challenge["challenge_id"], "credential": credential})
}

async fn passkeys(s: &Server, step: &str, token: &str, body: Value) -> Res {
    s.send(
        Request::post(format!("/api/v1/auth/passkeys/{step}"))
            .header(header::AUTHORIZATION, format!("Bearer {token}")),
        Some(body),
    )
    .await
}

/// Signs up `username` with `key` alone and returns the session token.
async fn passkey_only_user(s: &Server, username: &str, key: &SoftKey) -> String {
    let start = passkeys(s, "signup/start", "", json!({"username": username})).await;
    assert_eq!(start.status, 200, "{}", start.body);
    let body = answer(&start.body, key.create(&start.body));
    let res = passkeys(s, "signup/finish", "", body).await;
    assert_eq!(res.status, 201, "{}", res.body);
    res.body["token"].as_str().unwrap().to_owned()
}

async fn passkey_server() -> Server {
    server(&[("PUBLIC_URL", ORIGIN), ("SIGNUP", "open")]).await
}

async fn link_sso(s: &Server) {
    sqlx::query(
        "INSERT INTO credentials (id, user_id, kind, oidc_issuer, oidc_subject)
         SELECT ?, id, 'oidc', 'https://id.example.org', 'sub-1' FROM users",
    )
    .bind(uuid::Uuid::now_v7().to_string())
    .execute(&s.db)
    .await
    .unwrap();
}

#[tokio::test]
async fn a_passkey_account_adds_another_after_confirming_with_the_first() {
    let s = passkey_server().await;
    let (first, second) = (SoftKey::new(), SoftKey::new());
    let token = passkey_only_user(&s, "alice", &first).await;

    for unconfirmed in [json!({}), json!({"current_password": "correct horse battery"})] {
        let res = start_adding_passkey(&s, &token, unconfirmed).await;
        assert_eq!(res.status, 422, "{}", res.body);
    }

    let ask = passkeys(&s, "register/confirm", &token, json!({})).await;
    assert_eq!(ask.status, 200, "{}", ask.body);
    let allowed = &ask.body["options"]["publicKey"]["allowCredentials"];
    assert_eq!(allowed.as_array().unwrap().len(), 1);
    assert_eq!(allowed[0]["id"], first.id.as_str());

    let confirmed = json!({"confirmation": answer(&ask.body, first.get(&ask.body))});
    let start = start_adding_passkey(&s, &token, confirmed.clone()).await;
    assert_eq!(start.status, 200, "{}", start.body);
    let again = start_adding_passkey(&s, &token, confirmed).await;
    assert_eq!(again.status, 403, "{}", again.body);

    let body = answer(&start.body, second.create(&start.body));
    let res = passkeys(&s, "register/finish", &token, body).await;
    assert_eq!(res.status, 201, "{}", res.body);

    let login = passkeys(&s, "login/start", "", json!({"username": "alice"})).await;
    let body = answer(&login.body, second.get(&login.body));
    let res = passkeys(&s, "login/finish", "", body).await;
    assert_eq!(res.status, 200, "{}", res.body);
}

#[tokio::test]
async fn only_a_passkey_of_the_account_confirms_and_only_for_the_session_that_asked() {
    let s = passkey_server().await;
    let (own, foreign) = (SoftKey::new(), SoftKey::new());
    let token = passkey_only_user(&s, "alice", &own).await;
    let other = passkey_only_user(&s, "bob", &foreign).await;

    let ask = passkeys(&s, "register/confirm", &token, json!({})).await.body;
    let body = json!({"confirmation": answer(&ask, foreign.get(&ask))});
    assert_eq!(start_adding_passkey(&s, &token, body).await.status, 403);

    let ask = passkeys(&s, "register/confirm", &token, json!({})).await.body;
    let body = json!({"confirmation": answer(&ask, own.get(&ask))});
    assert_eq!(start_adding_passkey(&s, &other, body.clone()).await.status, 403);
    let login = passkeys(&s, "login/start", "", json!({"username": "alice"}))
        .await
        .body;
    let sign_in = answer(&login, own.get(&login));
    let res = start_adding_passkey(&s, &token, json!({"confirmation": sign_in})).await;
    assert_eq!(res.status, 403, "{}", res.body);

    let login = passkeys(&s, "login/start", "", json!({"username": "alice"}))
        .await
        .body;
    let second = passkeys(&s, "login/finish", "", answer(&login, own.get(&login))).await;
    assert_eq!(second.status, 200, "{}", second.body);
    let second = second.body["token"].as_str().unwrap();
    assert_eq!(start_adding_passkey(&s, second, body.clone()).await.status, 403);

    // Another session's attempt does not use up the confirmation.
    assert_eq!(start_adding_passkey(&s, &token, body).await.status, 200);
}

#[tokio::test]
async fn a_passkey_is_not_added_once_the_password_that_allowed_it_is_changed() {
    let s = passkey_server().await;
    let token = password_user(&s).await;
    let right = "correct horse battery";
    let start = start_adding_passkey(&s, &token, json!({"current_password": right})).await;
    assert_eq!(start.status, 200, "{}", start.body);

    let change = s
        .send(
            Request::post("/api/v1/auth/password").header(header::AUTHORIZATION, format!("Bearer {token}")),
            Some(json!({"current_password": right, "new_password": "an even longer password"})),
        )
        .await;
    assert_eq!(change.status, 204, "{}", change.body);

    let body = answer(&start.body, SoftKey::new().create(&start.body));
    let res = passkeys(&s, "register/finish", &token, body).await;
    assert_eq!(res.status, 403, "{}", res.body);
}

#[tokio::test]
async fn a_passkey_is_not_added_once_the_one_that_confirmed_it_is_removed() {
    let s = passkey_server().await;
    let (lost, kept) = (SoftKey::new(), SoftKey::new());
    let token = passkey_only_user(&s, "alice", &lost).await;
    let confirm_with_lost = async || {
        let ask = passkeys(&s, "register/confirm", &token, json!({})).await.body;
        let body = json!({"confirmation": answer(&ask, lost.get(&ask))});
        start_adding_passkey(&s, &token, body).await.body
    };
    let start = confirm_with_lost().await;
    let body = answer(&start, kept.create(&start));
    assert_eq!(passkeys(&s, "register/finish", &token, body).await.status, 201);

    let start = confirm_with_lost().await;
    sqlx::query("DELETE FROM credentials WHERE passkey_id = ?")
        .bind(&lost.id)
        .execute(&s.db)
        .await
        .unwrap();
    let body = answer(&start, SoftKey::new().create(&start));
    let res = passkeys(&s, "register/finish", &token, body).await;
    assert_eq!(res.status, 403, "{}", res.body);
}

#[tokio::test]
async fn an_account_with_a_password_cannot_confirm_with_a_passkey_instead() {
    let s = passkey_server().await;
    let key = SoftKey::new();
    let token = password_user(&s).await;
    let start = start_adding_passkey(&s, &token, json!({"current_password": "correct horse battery"})).await;
    let body = answer(&start.body, key.create(&start.body));
    assert_eq!(passkeys(&s, "register/finish", &token, body).await.status, 201);

    let res = passkeys(&s, "register/confirm", &token, json!({})).await;
    assert_eq!(res.status, 403, "{}", res.body);
}

#[tokio::test]
async fn accounts_with_single_sign_on_cannot_add_passkeys() {
    let s = passkey_server().await;
    let password = json!({"current_password": "correct horse battery"});
    let token = password_user(&s).await;
    let key = SoftKey::new();
    let start = start_adding_passkey(&s, &token, password.clone()).await;
    assert_eq!(start.status, 200, "{}", start.body);
    link_sso(&s).await;

    // Linked after the password was checked.
    let body = answer(&start.body, key.create(&start.body));
    let res = passkeys(&s, "register/finish", &token, body).await;
    assert_eq!(res.status, 403, "{}", res.body);

    assert_eq!(start_adding_passkey(&s, &token, password).await.status, 403);
    sqlx::query("DELETE FROM credentials WHERE kind = 'password'")
        .execute(&s.db)
        .await
        .unwrap();
    assert_eq!(start_adding_passkey(&s, &token, json!({})).await.status, 403);
    let res = passkeys(&s, "register/confirm", &token, json!({})).await;
    assert_eq!(res.status, 403, "{}", res.body);
}

#[tokio::test]
async fn a_passkey_account_with_single_sign_on_keeps_its_passkey_but_cannot_add_one() {
    let s = passkey_server().await;
    let key = SoftKey::new();
    let token = passkey_only_user(&s, "alice", &key).await;
    let ask = passkeys(&s, "register/confirm", &token, json!({})).await.body;
    link_sso(&s).await;

    let body = json!({"confirmation": answer(&ask, key.get(&ask))});
    assert_eq!(start_adding_passkey(&s, &token, body).await.status, 403);
    let login = passkeys(&s, "login/start", "", json!({"username": "alice"}))
        .await
        .body;
    let res = passkeys(&s, "login/finish", "", answer(&login, key.get(&login))).await;
    assert_eq!(res.status, 200, "{}", res.body);
}

#[tokio::test]
async fn guesses_when_adding_a_passkey_and_changing_the_password_count_together() {
    let s = server(&[("PUBLIC_URL", "https://finanzen.example.org")]).await;
    let token = password_user(&s).await;
    let change = |current: &str| {
        s.send(
            Request::post("/api/v1/auth/password").header(header::AUTHORIZATION, format!("Bearer {token}")),
            Some(json!({"current_password": current, "new_password": "an even longer password"})),
        )
    };

    for _ in 0..5 {
        let res = start_adding_passkey(&s, &token, json!({"current_password": "wrong password"})).await;
        assert_eq!(res.status, 401, "{}", res.body);
        assert_eq!(change("wrong password").await.status, 401);
    }

    let right = "correct horse battery";
    let res = start_adding_passkey(&s, &token, json!({"current_password": right})).await;
    assert_eq!(res.status, 429, "{}", res.body);
    assert_eq!(change(right).await.status, 429);
}

#[tokio::test]
async fn repeated_wrong_passwords_are_throttled() {
    let s = server(&[]).await;
    s.send(
        Request::post("/api/v1/auth/signup"),
        Some(json!({"username": "alice", "password": "correct horse battery"})),
    )
    .await;
    let attempt = |pw: &str| json!({"username": "alice", "password": pw});
    for _ in 0..10 {
        let res = s
            .send(
                Request::post("/api/v1/auth/login"),
                Some(attempt("wrong password")),
            )
            .await;
        assert_eq!(res.status, 401);
    }
    let res = s
        .send(
            Request::post("/api/v1/auth/login"),
            Some(attempt("correct horse battery")),
        )
        .await;
    assert_eq!(res.status, 429);
}

#[tokio::test]
async fn an_admin_without_a_password_restores_a_backup_with_a_passkey() {
    let s = passkey_server().await;
    let key = SoftKey::new();
    let token = passkey_only_user(&s, "alice", &key).await;
    let call = async |path: &str, body: Value| {
        let req = Request::post(path).header(header::AUTHORIZATION, format!("Bearer {token}"));
        s.send(req, Some(body)).await
    };
    let made = call("/api/v1/admin/backups", json!({})).await;
    assert_eq!(made.status, 201, "{}", made.body);
    let path = format!(
        "/api/v1/admin/backups/{}/restore",
        made.body["name"].as_str().unwrap()
    );
    assert_eq!(call(&path, json!({})).await.status, 422);

    let ask = passkeys(&s, "register/confirm", &token, json!({})).await;
    let confirmed = json!({"confirmation": answer(&ask.body, key.get(&ask.body))});
    let res = call(&path, confirmed.clone()).await;
    assert_eq!(res.status, 204, "{}", res.body);
    assert_eq!(call(&path, confirmed).await.status, 401);
    let login = passkeys(&s, "login/start", "", json!({"username": "alice"})).await;
    let body = answer(&login.body, key.get(&login.body));
    let res = passkeys(&s, "login/finish", "", body).await;
    assert_eq!(res.status, 200, "{}", res.body);
}
