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
use rsa::sha2::Sha256;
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
            Request::get("/api/v1/auth/oidc/start?link=true").header(header::COOKIE, &cookie),
            None,
        )
        .await;
    assert_eq!(start.status, 303);
    let auth_url = url::Url::parse(start.location.as_deref().unwrap()).unwrap();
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
            Request::get("/api/v1/auth/oidc/start?link=true").header(header::COOKIE, &cookie),
            None,
        )
        .await;
    let auth_url = url::Url::parse(start.location.as_deref().unwrap()).unwrap();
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

#[tokio::test]
async fn an_account_without_a_password_cannot_add_a_passkey() {
    let s = server(&[("PUBLIC_URL", "https://finanzen.example.org")]).await;
    let token = password_user(&s).await;
    sqlx::query("DELETE FROM credentials")
        .execute(&s.db)
        .await
        .unwrap();

    for password in ["", "correct horse battery"] {
        let res = start_adding_passkey(&s, &token, json!({"current_password": password})).await;
        assert_eq!(res.status, 403, "{}", res.body);
    }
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
