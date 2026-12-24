//! Talks to the ferrofolio backend. The API URL comes from `/config.json`,
//! which the web container writes at start-up from FERROFOLIO_API_URL.
//!
//! The session lives in an HttpOnly cookie set by the backend; requests send
//! it with `credentials: include` and add the CSRF header the backend wants
//! for writes.

use std::cell::RefCell;

use ferrofolio_types::ApiError;
use gloo_net::http::{Method, Request, RequestBuilder};
use serde::Serialize;
use serde::de::DeserializeOwned;
use web_sys::RequestCredentials;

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
    let cfg: WebConfig = Request::get("/config.json")
        .send()
        .await
        .map_err(|e| Error::network(format!("config.json nicht erreichbar: {e}")))?
        .json()
        .await
        .map_err(|e| Error::network(format!("config.json ist ungültig: {e}")))?;
    let base = cfg.api_url.trim_end_matches('/').to_owned();
    BASE.with(|b| *b.borrow_mut() = Some(base.clone()));
    Ok(base)
}

/// An error to show to the user.
#[derive(Debug, Clone, PartialEq)]
pub struct Error {
    pub status: u16,
    pub code: String,
    pub message: String,
}

impl Error {
    fn network(message: String) -> Self {
        Self {
            status: 0,
            code: "network".into(),
            message,
        }
    }

    pub fn is_unauthorized(&self) -> bool {
        self.status == 401
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

async fn send(method: Method, path: &str, body: Option<String>) -> Result<Option<String>, Error> {
    let url = format!("{}{path}", base().await?);
    let builder = RequestBuilder::new(&url)
        .method(method)
        .credentials(RequestCredentials::Include)
        .header("X-Ferrofolio-Csrf", "1");
    let request = match body {
        Some(json) => builder
            .header("Content-Type", "application/json")
            .body(json)
            .map_err(|e| Error::network(e.to_string()))?,
        None => builder.build().map_err(|e| Error::network(e.to_string()))?,
    };
    let res = request
        .send()
        .await
        .map_err(|e| Error::network(format!("Backend nicht erreichbar: {e}")))?;
    let status = res.status();
    let text = res.text().await.unwrap_or_default();
    if res.ok() {
        return Ok((!text.is_empty()).then_some(text));
    }
    let api: Option<ApiError> = serde_json::from_str(&text).ok();
    Err(match api {
        Some(e) => Error {
            status,
            code: e.code,
            message: translate(&e.message),
        },
        None => Error {
            status,
            code: "http".into(),
            message: format!("Backend antwortete mit HTTP {status}"),
        },
    })
}

fn decode<T: DeserializeOwned>(text: Option<String>) -> Result<T, Error> {
    serde_json::from_str(text.as_deref().unwrap_or("null"))
        .map_err(|e| Error::network(format!("Unerwartete Antwort: {e}")))
}

pub async fn get<T: DeserializeOwned>(path: &str) -> Result<T, Error> {
    decode(send(Method::GET, path, None).await?)
}

pub async fn post<B: Serialize, T: DeserializeOwned>(path: &str, body: &B) -> Result<T, Error> {
    let json = serde_json::to_string(body).map_err(|e| Error::network(e.to_string()))?;
    decode(send(Method::POST, path, Some(json)).await?)
}

pub async fn put<B: Serialize, T: DeserializeOwned>(path: &str, body: &B) -> Result<T, Error> {
    let json = serde_json::to_string(body).map_err(|e| Error::network(e.to_string()))?;
    decode(send(Method::PUT, path, Some(json)).await?)
}

pub async fn patch<B: Serialize, T: DeserializeOwned>(path: &str, body: &B) -> Result<T, Error> {
    let json = serde_json::to_string(body).map_err(|e| Error::network(e.to_string()))?;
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
    let res = RequestBuilder::new(&url)
        .method(Method::GET)
        .credentials(RequestCredentials::Include)
        .build()
        .map_err(|e| Error::network(e.to_string()))?
        .send()
        .await
        .map_err(|e| Error::network(format!("Backend nicht erreichbar: {e}")))?;
    if !res.ok() {
        let status = res.status();
        let text = res.text().await.unwrap_or_default();
        let message = serde_json::from_str::<ApiError>(&text)
            .map(|e| translate(&e.message))
            .unwrap_or_else(|_| format!("Backend antwortete mit HTTP {status}"));
        return Err(Error {
            status,
            code: "http".into(),
            message,
        });
    }
    let bytes = res.binary().await.map_err(|e| Error::network(e.to_string()))?;
    let fail = |_| Error::network("Download fehlgeschlagen".into());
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

/// German texts for the backend's most common messages.
fn translate(message: &str) -> String {
    let known = [
        (
            "wrong username or password",
            "Benutzername oder Passwort ist falsch.",
        ),
        (
            "sign-up needs an invitation",
            "Für die Registrierung brauchst du eine Einladung.",
        ),
        ("sign-up is closed", "Die Registrierung ist geschlossen."),
        (
            "sign-up is only possible with single sign-on",
            "Registrierung nur über Single Sign-on.",
        ),
        ("this username is taken", "Dieser Benutzername ist vergeben."),
        (
            "the invitation is invalid, used or expired",
            "Die Einladung ist ungültig, verbraucht oder abgelaufen.",
        ),
        (
            "passkey verification failed",
            "Der Passkey konnte nicht geprüft werden.",
        ),
        (
            "too many failed attempts; try again in 15 minutes",
            "Zu viele Fehlversuche. Bitte in 15 Minuten erneut versuchen.",
        ),
        ("sign in required", "Bitte melde dich an."),
        (
            "viewers can only read this portfolio",
            "Mit Leserechten kannst du nichts ändern.",
        ),
        ("only the owner can do this", "Das darf nur der Besitzer."),
        (
            "the target must be positive",
            "Der Zielbetrag muss über 0 liegen und darf nicht zu groß sein.",
        ),
        (
            "a portfolio can have at most 50 savings goals",
            "Mehr als 50 Sparziele sind nicht möglich.",
        ),
        (
            "a savings goal can use at most 20 accounts",
            "Ein Sparziel kann höchstens 20 Konten nutzen.",
        ),
    ];
    if let Some((_, de)) = known.iter().find(|(en, _)| message.starts_with(en)) {
        return (*de).to_owned();
    }
    if message.starts_with("password must have at least") {
        return "Das Passwort braucht mindestens 10 Zeichen.".into();
    }
    if message.starts_with("username must be") {
        return "Benutzername: 3 bis 32 Zeichen, Buchstaben, Ziffern, Punkt, Unterstrich oder Bindestrich."
            .into();
    }
    message.to_owned()
}
