//! Talks to the ferrofolio backend. The API URL comes from `/config.json`,
//! which the web container writes at start-up from FERROFOLIO_API_URL.
//!
//! The session lives in an HttpOnly cookie set by the backend; requests send
//! it with `credentials: include` and add the CSRF header the backend wants
//! for writes.

use std::cell::RefCell;

use ferrofolio_types::ApiError;
use ferrofolio_types::version::BuildInfo;
use gloo_net::http::{Method, Request, RequestBuilder, Response};
use serde::Serialize;
use serde::de::DeserializeOwned;
use web_sys::RequestCredentials;

use crate::problem::{Answer, Sent, bad_config};

thread_local! {
    static BASE: RefCell<Option<String>> = const { RefCell::new(None) };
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
    let res = Request::get("/config.json")
        .send()
        .await
        .map_err(|e| sent.unanswered(&e.to_string(), offline()))?;
    let status = res.status();
    let text = res.text().await.unwrap_or_default();
    let cfg: WebConfig = serde_json::from_str(&text)
        .map_err(|e| bad_config(format!("GET /config.json → HTTP {status}\n{e}")))?;
    let base = cfg.api_url.trim_end_matches('/').to_owned();
    if !(base.is_empty() || base.starts_with('/') || base.contains("://")) {
        return Err(bad_config(format!("api_url: {base}")));
    }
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
            title: "Fehler im Browser",
            message: message.into(),
            details: Some(reason),
        }
    }

    pub fn is_unauthorized(&self) -> bool {
        self.status == 401
    }
}

fn sent(method: &str, url: &str) -> Sent {
    let now: String = js_sys::Date::new_0().to_iso_string().into();
    Sent {
        time: now.chars().take(19).chain(['Z']).collect(),
        method: method.to_owned(),
        url: url.to_owned(),
        page: leptos::prelude::window().location().origin().unwrap_or_default(),
    }
}

fn offline() -> bool {
    !leptos::prelude::window().navigator().on_line()
}

async fn answer(res: Response) -> Answer {
    Answer {
        status: res.status(),
        content_type: res.headers().get("content-type").unwrap_or_default(),
        redirected_to: res.redirected().then(|| res.url()),
        body: res.text().await.unwrap_or_default(),
    }
}

fn failed(sent: &Sent, answer: &Answer) -> Error {
    match serde_json::from_str::<ApiError>(&answer.body) {
        Ok(e) => sent.refused(answer.status, e),
        Err(_) => sent.foreign(answer),
    }
}

async fn send(method: Method, path: &str, body: Option<String>) -> Result<(Sent, Answer), Error> {
    let url = format!("{}{path}", base().await?);
    let sent = sent(method.as_ref(), &url);
    let builder = RequestBuilder::new(&url)
        .method(method)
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
    let answer = answer(res).await;
    if ok {
        Ok((sent, answer))
    } else {
        Err(failed(&sent, &answer))
    }
}

fn decode<T: DeserializeOwned>((sent, answer): (Sent, Answer)) -> Result<T, Error> {
    let text = if answer.body.is_empty() {
        "null"
    } else {
        &answer.body
    };
    serde_json::from_str(text).map_err(|e| {
        if answer.body.is_empty() || e.is_syntax() || e.is_eof() {
            sent.foreign(&answer)
        } else {
            sent.unknown_format(answer.status, &e, &BuildInfo::current().label())
        }
    })
}

fn encode<B: Serialize>(body: &B) -> Result<String, Error> {
    serde_json::to_string(body)
        .map_err(|e| Error::browser("Die Eingaben ließen sich nicht übertragen.", e.to_string()))
}

pub async fn get<T: DeserializeOwned>(path: &str) -> Result<T, Error> {
    decode(send(Method::GET, path, None).await?)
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
pub async fn post_empty(path: &str) -> Result<(), Error> {
    send(Method::POST, path, Some("{}".into())).await.map(|_| ())
}

pub async fn delete(path: &str) -> Result<(), Error> {
    send(Method::DELETE, path, None).await.map(|_| ())
}

/// Fetches a file (e.g. a CSV export) and hands it to the browser as a
/// download under `filename`. The bytes are kept as they are, so a BOM
/// for Excel survives.
pub async fn download(path: &str, filename: &str) -> Result<(), Error> {
    use wasm_bindgen::JsCast;
    let url = format!("{}{path}", base().await?);
    let sent = sent("GET", &url);
    let res = RequestBuilder::new(&url)
        .method(Method::GET)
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
        return Err(failed(&sent, &answer(res).await));
    }
    let bytes = res
        .binary()
        .await
        .map_err(|e| sent.unanswered(&e.to_string(), offline()))?;
    let fail = |e: wasm_bindgen::JsValue| {
        Error::browser("Der Browser konnte die Datei nicht speichern.", format!("{e:?}"))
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
