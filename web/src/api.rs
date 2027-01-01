//! Talks to the ferrofolio backend. The API URL comes from `/config.json`,
//! which the web container writes at start-up from FERROFOLIO_API_URL.
//!
//! The session lives in an HttpOnly cookie set by the backend; requests send
//! it with `credentials: include` and add the CSRF header the backend wants
//! for writes.
//!
//! No request uses the browser's cache: a page that a proxy sent in place of
//! an answer while the backend was starting would otherwise stay there. What
//! can be read without a connection is kept by [`crate::offline`].

use crate::t;
use std::cell::{Cell, RefCell};

use ferrofolio_types::SystemInfo;
use ferrofolio_types::auth::User;
use ferrofolio_types::portfolio::Portfolio;
use ferrofolio_types::version::BuildInfo;
use gloo_net::http::{Method, Request, RequestBuilder, Response};
use serde::Serialize;
use serde::de::DeserializeOwned;
use web_sys::{AbortSignal, RequestCache, RequestCredentials};

use crate::offline;
use crate::problem::{Answer, Sent, api_base, bad_config, excerpt, position};

const SYSTEM: &str = "/api/v1/system";
const ME: &str = "/api/v1/auth/me";
const PORTFOLIOS: &str = "/api/v1/portfolios";
/// Without a VPN, requests to a server at home often get no answer at all.
const REACH_TIMEOUT_MS: u32 = 4_000;
/// Only used where a kept answer can take over.
const TIMEOUT_MS: u32 = 6_000;

/// `code` of answers that did not come from the backend.
pub const FOREIGN: &str = "foreign";

thread_local! {
    static BASE: RefCell<Option<String>> = const { RefCell::new(None) };
    static REACHED: Cell<bool> = const { Cell::new(false) };
}

#[derive(Debug, Clone, serde::Deserialize)]
struct WebConfig {
    api_url: String,
}

/// Base URL of the backend, loaded once.
pub async fn base() -> Result<String, Error> {
    if let Some(b) = BASE.with(|b| b.borrow().clone()) {
        return Ok(b);
    }
    let sent = sent("GET", "/config.json");
    let read = async {
        let res = Request::get("/config.json")
            .cache(RequestCache::NoStore)
            .send()
            .await?;
        Ok::<_, gloo_net::Error>((res.ok(), res.status(), res.text().await?))
    };
    let (ok, status, text) = read
        .await
        .map_err(|e| sent.web_ui_gone(&e.to_string(), offline()))?;
    if !ok {
        return Err(sent.web_ui_gone(&format!("HTTP {status}"), false));
    }
    let cfg: WebConfig =
        serde_json::from_str(&text).map_err(|e| bad_config(format!("config.json: {}", position(&e))))?;
    let base = api_base(&cfg.api_url)?;
    BASE.with(|b| *b.borrow_mut() = Some(base.clone()));
    Ok(base)
}

/// Why a request failed. Show it as a [`crate::problem::Problem`].
#[derive(Debug, Clone, PartialEq)]
pub struct Error {
    pub status: u16,
    pub code: String,
    /// Heading where the error takes up the whole page.
    pub title: &'static str,
    pub message: String,
    pub details: Option<String>,
}

impl Error {
    /// Something in the browser failed, not the backend.
    fn browser(message: &str, reason: String) -> Self {
        Self {
            status: 0,
            code: "browser".into(),
            title: t!("Something went wrong in the browser"),
            message: message.into(),
            details: Some(reason),
        }
    }

    fn not_kept() -> Self {
        Self {
            status: 0,
            code: "network".into(),
            title: t!("No connection to the server"),
            message: t!(
                "This has not been loaded on this device yet and is not available without a connection."
            )
            .into(),
            details: None,
        }
    }

    /// The backend knows no session, as opposed to a proxy's own 401.
    pub fn is_unauthorized(&self) -> bool {
        self.status == 401 && self.code != FOREIGN
    }

    /// No answer from the backend, which may have done what was asked all the
    /// same.
    pub fn is_unanswered(&self) -> bool {
        self.status == 0 || self.code == FOREIGN
    }

    /// Neither the backend nor anything that speaks for it was reached. A
    /// proxy that refuses access is something else.
    pub fn is_down(&self) -> bool {
        match self.code.as_str() {
            "network" => true,
            FOREIGN => matches!(self.status, 404 | 502..=504 | 520..=524 | 530),
            _ => false,
        }
    }

    /// The backend says that this login cannot see what was asked for.
    pub fn is_out_of_reach(&self) -> bool {
        matches!(self.status, 401 | 403 | 404) && self.code != FOREIGN
    }
}

fn sent(method: &str, url: &str) -> Sent {
    let now: String = js_sys::Date::new_0().to_iso_string().into();
    Sent {
        time: now.chars().take(19).chain(['Z']).collect(),
        method: method.to_owned(),
        url: url.to_owned(),
        page: leptos::prelude::window().location().origin().unwrap_or_default(),
        reached: REACHED.with(Cell::get),
    }
}

fn offline() -> bool {
    !leptos::prelude::window().navigator().on_line()
}

async fn answer(sent: &Sent, res: Response) -> Result<Answer, Error> {
    Ok(Answer {
        status: res.status(),
        content_type: res.headers().get("content-type").unwrap_or_default(),
        redirected_to: res.redirected().then(|| res.url()),
        body: res
            .text()
            .await
            .map_err(|e| sent.unanswered(&e.to_string(), offline()))?,
    })
}

async fn send(method: Method, path: &str, body: Option<String>) -> Result<(Sent, Answer), Error> {
    send_within(method, path, body, None).await
}

/// Deletes what is kept if the session has ended, unless someone has signed in
/// since the request was sent.
async fn refused(error: Error, asked: u32) -> Error {
    if error.is_unauthorized() && error.code == "unauthorized" && asked == offline::generation() {
        offline::forget().await;
    }
    error
}

async fn send_within(
    method: Method,
    path: &str,
    body: Option<String>,
    timeout_ms: Option<u32>,
) -> Result<(Sent, Answer), Error> {
    let url = format!("{}{path}", base().await?);
    let sent = sent(method.as_ref(), &url);
    let asked = offline::generation();
    let timeout = timeout_ms.map(AbortSignal::timeout_with_u32);
    let builder = RequestBuilder::new(&url)
        .method(method)
        .abort_signal(timeout.as_ref())
        .cache(RequestCache::NoStore)
        .credentials(RequestCredentials::Include)
        .header("X-Ferrofolio-Csrf", "1");
    let request = match body {
        Some(json) => builder.header("Content-Type", "application/json").body(json),
        None => builder.build(),
    }
    .map_err(|e| sent.unanswered(&e.to_string(), false))?;
    let res = request
        .send()
        .await
        .map_err(|e| sent.unanswered(&e.to_string(), offline()))?;
    let ok = res.ok();
    let answer = answer(&sent, res).await?;
    if ok && !answer.is_page() {
        REACHED.with(|r| r.set(true));
        offline::set_unreachable(false);
        Ok((sent, answer))
    } else {
        Err(refused(sent.failure(&answer), asked).await)
    }
}

fn decode<T: DeserializeOwned>((sent, answer): (Sent, Answer)) -> Result<T, Error> {
    sent.decode(&answer, &BuildInfo::current().label())
}

fn encode<B: Serialize>(body: &B) -> Result<String, Error> {
    serde_json::to_string(body)
        .map_err(|e| Error::browser(t!("Your input could not be sent."), e.to_string()))
}

/// Falls back to the last answer kept on this device while the backend cannot
/// be reached.
pub async fn get<T: DeserializeOwned>(path: &str) -> Result<T, Error> {
    let kept = if offline::is_kept(path) {
        offline::find(path).await
    } else {
        None
    };
    let usable = || {
        let kept = kept.as_ref().filter(|kept| kept.is_current())?;
        let value = serde_json::from_str(&kept.text).ok()?;
        offline::shown(kept);
        Some(value)
    };
    if offline::is_unreachable() {
        return usable().ok_or_else(Error::not_kept);
    }
    let asked = offline::generation();
    let timeout = match path {
        SYSTEM => REACH_TIMEOUT_MS,
        _ => TIMEOUT_MS,
    };
    let mut result = send_within(Method::GET, path, None, kept.as_ref().map(|_| timeout)).await;
    // Slow is not the same as out of reach.
    if kept.is_some()
        && path != SYSTEM
        && result.as_ref().is_err_and(|e| e.status == 0)
        && is_reachable().await
    {
        result = send(Method::GET, path, None).await;
    }
    match result {
        Ok(answered) => decode_and_keep(path, asked, answered),
        Err(e) if e.is_down() => match usable() {
            Some(value) => {
                offline::set_unreachable(true);
                Ok(value)
            }
            None => Err(e),
        },
        Err(e) => {
            if e.is_out_of_reach() && asked == offline::generation() {
                offline::drop_kept(path);
            }
            Err(e)
        }
    }
}

/// Never answers with what was kept, for decisions that need the present state.
pub async fn get_live<T: DeserializeOwned>(path: &str) -> Result<T, Error> {
    let asked = offline::generation();
    decode_and_keep(path, asked, send(Method::GET, path, None).await?)
}

fn decode_and_keep<T: DeserializeOwned>(
    path: &str,
    asked: u32,
    answered: (Sent, Answer),
) -> Result<T, Error> {
    let text = answered.1.body.clone();
    let value = decode(answered)?;
    if offline::is_kept(path) {
        offline::keep(path, &text, asked);
    }
    Ok(value)
}

/// Ends the session. Never waits long, so it says soon if that failed.
pub async fn sign_out() -> Result<(), Error> {
    let body = Some("{}".into());
    send_within(Method::POST, "/api/v1/auth/logout", body, Some(TIMEOUT_MS))
        .await
        .map(|_| ())
}

/// Keeps the list as it is after portfolios were added or left. `asked` is the
/// generation before that change.
pub fn keep_portfolios(list: &[Portfolio], asked: u32) {
    if let Ok(text) = serde_json::to_string(list) {
        offline::keep(PORTFOLIOS, &text, asked);
    }
}

/// Who is signed in. Asks again if someone has signed in through another window
/// in the meantime, because the answer may be about the user before.
pub async fn me() -> Result<User, Error> {
    loop {
        let asked = offline::generation();
        let result = get(ME).await;
        let overtaken = asked != offline::generation()
            // A refusal changes the generation itself, but leaves no owner.
            && (result.is_ok() || offline::has_owner());
        if !overtaken {
            return result;
        }
    }
}

/// Keeps what the app needs to open without a connection. The page loads both
/// before a login, when nothing is kept yet.
pub async fn keep_session() {
    let _ = get::<SystemInfo>(SYSTEM).await;
    let _ = get::<User>(ME).await;
    let _ = get::<Vec<Portfolio>>(PORTFOLIOS).await;
}

pub async fn is_reachable() -> bool {
    send_within(Method::GET, SYSTEM, None, Some(REACH_TIMEOUT_MS))
        .await
        .is_ok()
}

pub async fn post<B: Serialize, T: DeserializeOwned>(path: &str, body: &B) -> Result<T, Error> {
    let json = encode(body)?;
    decode(send(Method::POST, path, Some(json)).await?)
}

pub async fn put<B: Serialize, T: DeserializeOwned>(path: &str, body: &B) -> Result<T, Error> {
    let json = encode(body)?;
    decode(send(Method::PUT, path, Some(json)).await?)
}

pub async fn patch<B: Serialize, T: DeserializeOwned>(path: &str, body: &B) -> Result<T, Error> {
    let json = encode(body)?;
    decode(send(Method::PATCH, path, Some(json)).await?)
}

/// For endpoints that answer 204 No Content.
pub async fn delete(path: &str) -> Result<(), Error> {
    send(Method::DELETE, path, None).await.map(|_| ())
}

/// For deletions that report something back. An older backend answers 204
/// without a body, although it deleted.
pub async fn delete_with_answer<T: DeserializeOwned + Default>(path: &str) -> Result<T, Error> {
    let answer: Option<T> = decode(send(Method::DELETE, path, None).await?)?;
    Ok(answer.unwrap_or_default())
}

/// Fetches a file (e.g. a CSV export) and hands it to the browser as a
/// download under `filename`. The bytes are kept as they are, so a BOM
/// for Excel survives.
pub async fn download(path: &str, filename: &str) -> Result<(), Error> {
    use wasm_bindgen::JsCast;
    let url = format!("{}{path}", base().await?);
    let sent = sent("GET", &url);
    let asked = offline::generation();
    let res = RequestBuilder::new(&url)
        .method(Method::GET)
        .cache(RequestCache::NoStore)
        .credentials(RequestCredentials::Include)
        .build()
        .map_err(|e| sent.unanswered(&e.to_string(), false))?
        .send()
        .await
        .map_err(|e| sent.unanswered(&e.to_string(), offline()))?;
    let is_page = res
        .headers()
        .get("content-type")
        .is_some_and(|t| t.starts_with("text/html"));
    if !res.ok() || is_page {
        return Err(refused(sent.failure(&answer(&sent, res).await?), asked).await);
    }
    let bytes = res
        .binary()
        .await
        .map_err(|e| sent.unanswered(&e.to_string(), offline()))?;
    let fail = |e: wasm_bindgen::JsValue| {
        Error::browser(
            t!("The browser could not save the file."),
            excerpt(&format!("{e:?}")),
        )
    };
    let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes.as_slice()));
    let options = web_sys::BlobPropertyBag::new();
    options.set_type("text/csv;charset=utf-8");
    let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &options).map_err(fail)?;
    let href = web_sys::Url::create_object_url_with_blob(&blob).map_err(fail)?;
    let document = web_sys::window()
        .and_then(|w| w.document())
        .ok_or_else(|| fail(wasm_bindgen::JsValue::NULL))?;
    let a: web_sys::HtmlAnchorElement = document.create_element("a").map_err(fail)?.unchecked_into();
    a.set_href(&href);
    a.set_download(filename);
    a.click();
    let _ = web_sys::Url::revoke_object_url(&href);
    Ok(())
}

/// `ferrofolio-<name>-<today>.csv`, as the backend names its exports.
pub fn file_name(name: &str) -> String {
    let today: String = String::from(js_sys::Date::new_0().to_iso_string())
        .chars()
        .take(10)
        .collect();
    format!("ferrofolio-{}-{today}.csv", slug(name))
}

/// `Haushalt & Depot` → `haushalt-depot`, for file names.
fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        match c {
            'ä' => out.push_str("ae"),
            'ö' => out.push_str("oe"),
            'ü' => out.push_str("ue"),
            'ß' => out.push_str("ss"),
            c if c.is_ascii_alphanumeric() => out.push(c),
            _ if !out.ends_with('-') && !out.is_empty() => out.push('-'),
            _ => {}
        }
    }
    let out = out.trim_end_matches('-');
    if out.is_empty() {
        "export".into()
    } else {
        out.chars().take(60).collect()
    }
}
