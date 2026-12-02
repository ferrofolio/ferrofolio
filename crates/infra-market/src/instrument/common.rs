// SPDX-License-Identifier: AGPL-3.0-only

//! What the instrument providers share: the failure of a provider, the browser
//! User-Agent several of them send, and Python's readings of JSON values.

use http::{HeaderName, HeaderValue};
use infra_http::{Client, Request, Response};
use serde_json::Value;

use crate::crypto::dataset::truthy;

/// The User-Agent of `finect_client.py`, `extraetf_client.py` and
/// `tradingview_client.py`.
pub const FIREFOX: &str =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:144.0) Gecko/20100101 Firefox/144.0";
/// justETF blocks default User-Agents (`jetf_client/helpers.py`).
pub const JUSTETF_AGENT: &str = "My User Agent 1.0";
/// `etf_profile.DEFAULT_HEADERS`.
pub const CHROME: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";

/// A provider failed: Python raised, and the adapter falls back to the next
/// provider. The message names no query value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure(pub String);

impl std::fmt::Display for Failure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl From<infra_http::Error> for Failure {
    fn from(error: infra_http::Error) -> Self {
        Failure(error.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Failure>;

pub fn header(name: &'static str, value: &str) -> (HeaderName, HeaderValue) {
    (
        HeaderName::from_static(name),
        HeaderValue::from_str(value).unwrap_or(HeaderValue::from_static("")),
    )
}

/// Sends the request with the headers.
pub async fn send(
    http: &Client,
    mut request: Request,
    headers: &[(HeaderName, HeaderValue)],
) -> Result<Response> {
    for (name, value) in headers {
        request = request.header(name.clone(), value.clone());
    }
    Ok(http.send(&request).await?)
}

/// `response.json()` of a `2xx` answer.
pub fn json(response: &Response) -> Result<Value> {
    Ok(response.json_value()?)
}

/// `raise_for_status()` of an answer that is not `2xx`.
pub fn status_failure(response: &Response) -> Failure {
    Failure(format!("{} from {}", response.status, response.url))
}

/// `value or None` for a field pydantic reads as `Optional[str]`: a falsy value
/// is `None`, a string itself, anything else fails the validation.
pub fn optional_str(value: Option<&Value>) -> Result<Option<String>> {
    match value {
        None => Ok(None),
        Some(value) if !truthy(value) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(Failure("a field that is not a string".to_owned())),
    }
}

/// A required `str` of pydantic: a string, anything else fails.
pub fn required_str(value: &Value) -> Result<String> {
    match value {
        Value::String(text) => Ok(text.clone()),
        _ => Err(Failure("a field that is not a string".to_owned())),
    }
}

/// `str(value)` of a JSON scalar, as Python writes it.
pub fn py_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Null => "None".to_owned(),
        Value::Number(number) => {
            let text = number.to_string();
            if text.contains(['.', 'e', 'E']) {
                text.parse::<f64>()
                    .map(core_domain::pyrepr::repr_float)
                    .unwrap_or(text)
            } else {
                text
            }
        }
        other => other.to_string(),
    }
}

/// `x.get(key)` of a value that may not be a dict, as `(x or {}).get(key)`
/// reads it: `None` for a falsy value, a failure for another type.
pub fn get_in<'a>(value: Option<&'a Value>, key: &str) -> Result<Option<&'a Value>> {
    match value {
        None => Ok(None),
        Some(value) if !truthy(value) => Ok(None),
        Some(Value::Object(map)) => Ok(map.get(key)),
        Some(_) => Err(Failure("a value that is not an object".to_owned())),
    }
}
