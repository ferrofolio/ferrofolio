// SPDX-License-Identifier: AGPL-3.0-only

//! What the ported routes that write share: the segments of their paths, the
//! ids their repositories generate, the answers of the use cases' errors, and
//! the values of a request body as Python's mappers read them.
//!
//! Where Python reads a value with a library whose messages or coercions Rust does
//! not reproduce (`int()`, `Decimal`, `str()` of a value that is not a string), the
//! reader returns [`Unsupported`] and the route passes the request on, so that
//! Python answers it as it always has.

use axum::extract::Request;
use axum::http::StatusCode;
use axum::http::header::CONTENT_TYPE;
use axum::response::{IntoResponse, Response};
use core_app::use_cases::Refusal;
use core_domain::{Dezimal, Uuid, pyuuid};
use serde_json::{Value, json};

use crate::app::PathParams;
use crate::pycompat;
use crate::routes::database::WriteReply;

/// A value Python reads in a way Rust leaves to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Unsupported(pub String);

impl Unsupported {
    pub(crate) fn new(what: &str) -> Self {
        Unsupported(what.to_owned())
    }
}

/// The value of the route's `index`th `<name>` segment; `None` for a request that
/// did not come through `app::route`, which the route passes on.
pub(crate) fn path_param(request: &Request, index: usize) -> Option<String> {
    request
        .extensions()
        .get::<PathParams>()
        .and_then(|params| params.0.get(index).cloned())
}

/// `uuid4()`.
pub(crate) fn new_id() -> Result<Uuid, Unsupported> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| Unsupported::new("no random numbers"))?;
    // Version 4, variant RFC 4122, as `uuid4()` sets them.
    if let Some(byte) = bytes.get_mut(6) {
        *byte = (*byte & 0x0f) | 0x40;
    }
    if let Some(byte) = bytes.get_mut(8) {
        *byte = (*byte & 0x3f) | 0x80;
    }
    Ok(Uuid::from_bytes(bytes))
}

/// `secrets.token_urlsafe(32)` for the use cases, from the operating system's
/// CSPRNG. A token is never logged.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct RandomTokens;

impl core_app::ports::TokenGenerator for RandomTokens {
    fn token_urlsafe(&self) -> Result<String, core_app::ports::PortError> {
        crate::sessions::token_urlsafe()
            .map_err(|_| core_app::ports::PortError("no random numbers".to_owned()))
    }
}

/// `uuid4()` for the use cases and repositories.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct RandomIds;

impl core_app::ports::IdGenerator for RandomIds {
    fn uuid4(&self) -> Result<Uuid, core_app::ports::PortError> {
        new_id().map_err(|Unsupported(reason)| core_app::ports::PortError(reason))
    }
}

/// `UUID(text)`: the id, or Python's message.
pub(crate) fn python_uuid(text: &str) -> Result<Uuid, String> {
    let canonical = pyuuid::parse(text)?;
    Uuid::parse_str(&canonical).map_err(|error| error.to_string())
}

/// `jsonify(value), status`: sorted keys and a newline.
pub(crate) fn json_answer(status: StatusCode, body: &Value) -> Response {
    (
        status,
        [(CONTENT_TYPE, "application/json")],
        format!("{body}\n"),
    )
        .into_response()
}

/// `"", 204`.
pub(crate) fn no_content() -> Response {
    StatusCode::NO_CONTENT.into_response()
}

/// `{"code": "INVALID_REQUEST", "message": message}` with `400`.
pub(crate) fn invalid_request(message: &str) -> Response {
    json_answer(
        StatusCode::BAD_REQUEST,
        &json!({"code": "INVALID_REQUEST", "message": message}),
    )
}

/// The answer of the exception handler for a use case's error, or the pass-on.
pub(crate) fn refused(refusal: Refusal) -> WriteReply {
    let (status, body) = match refusal {
        Refusal::LabelNotFound => (StatusCode::NOT_FOUND, json!({"code": "LABEL_NOT_FOUND"})),
        Refusal::ProtectedLabel => (StatusCode::FORBIDDEN, json!({"code": "PROTECTED_LABEL"})),
        Refusal::LabelingRuleNotFound => (
            StatusCode::NOT_FOUND,
            json!({"code": "LABELING_RULE_NOT_FOUND"}),
        ),
        // `str(TransactionNotFound())`.
        Refusal::TransactionNotFound => (
            StatusCode::NOT_FOUND,
            json!({"code": "TX_NOT_FOUND", "message": ""}),
        ),
        // `str(TransactionNotFound(tx_id))`.
        Refusal::TransactionIdNotFound(id) => (
            StatusCode::NOT_FOUND,
            json!({"code": "TX_NOT_FOUND", "message": id.to_string()}),
        ),
        // Caught by every route that raises it.
        Refusal::ManualHistoricEntryNotFound(id) => (
            StatusCode::NOT_FOUND,
            json!({"code": "NOT_FOUND", "message": format!("Manual historic entry not found: {id}")}),
        ),
        // `handle_entity_not_found`: `str(EntityNotFound(entity_id))`.
        Refusal::EntityNotFound(id) => (
            StatusCode::NOT_FOUND,
            json!({"code": "ENTITY_NOT_FOUND", "message": id.to_string()}),
        ),
        Refusal::RealEstateNotFound(message) => (
            StatusCode::NOT_FOUND,
            json!({"code": "NOT_FOUND", "message": message}),
        ),
        Refusal::InvalidBudgetLabel => (
            StatusCode::BAD_REQUEST,
            json!({"code": "INVALID_BUDGET_LABEL"}),
        ),
        // Without a handler of the route, Quart's handler of `500` answers
        // `str(FlowNotFound())`.
        Refusal::FlowNotFound => (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"code": "UNEXPECTED_ERROR", "message": ""}),
        ),
        // `create_template` catches it.
        Refusal::TemplateAlreadyExists(message) => (
            StatusCode::CONFLICT,
            json!({"code": "TEMPLATE_ALREADY_EXISTS", "message": message}),
        ),
        // `handle_template_not_found`.
        Refusal::TemplateNotFound => (
            StatusCode::NOT_FOUND,
            json!({"code": "TEMPLATE_NOT_FOUND", "message": "Template not found"}),
        ),
        // `handle_invalid_template_default_value`.
        Refusal::InvalidTemplateDefaultValue(message) => (
            StatusCode::BAD_REQUEST,
            json!({"code": "INVALID_TEMPLATE_DEFAULT_VALUE", "message": message}),
        ),
        Refusal::InvalidLabelingRule(details) => (
            StatusCode::BAD_REQUEST,
            json!({"code": "INVALID_LABELING_RULE", "message": details}),
        ),
        // No handler is registered for `ValueError`; Quart's handler of `500`
        // answers it.
        Refusal::InvalidValue(message) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"code": "UNEXPECTED_ERROR", "message": message}),
        ),
        Refusal::PassOn(reason) => return WriteReply::PassOn(reason),
        // The errors of the position writes, which their routes answer; anywhere
        // else they are Python's to answer.
        other @ (Refusal::ManualInvestmentNotFound(_)
        | Refusal::ManualHistoricEntryNotFinal(_)
        | Refusal::ManualAccountNotFound(_)
        | Refusal::EntityNameAlreadyExists(_)
        | Refusal::RelatedAccountNotFound(_)
        | Refusal::RelatedFundPortfolioNotFound(_)
        | Refusal::MissingFields(_)) => {
            return WriteReply::PassOn(format!("an error Python answers: {other:?}"));
        }
        Refusal::ExecutionConflict => (StatusCode::CONFLICT, json!({"code": "ALREADY_EXECUTING"})),
    };
    WriteReply::Answer(json_answer(status, &body))
}

/// `_optional_str(value)`: `str(value).strip()` or `None` for nothing left. Only
/// a string or `None` is read; `str()` of anything else is Python's.
pub(crate) fn optional_str(value: Option<&Value>) -> Result<Option<String>, Unsupported> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => {
            let stripped = core_domain::text::strip(text);
            Ok((!stripped.is_empty()).then(|| stripped.to_owned()))
        }
        Some(_) => Err(Unsupported::new("str() of a value that is not a string")),
    }
}

/// `str(value)` of an amount written in plain digits, as Python's `Decimal` keeps
/// it: an optional minus, digits and an optional fraction; `None` for any other
/// form. Leading zeros of the integer part go, those of the fraction stay.
fn plain_decimal_text(text: &str) -> Option<String> {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (integral, fraction) = match digits.split_once('.') {
        Some((integral, fraction)) => (integral, Some(fraction)),
        None => (digits, None),
    };
    let all_digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    if !all_digits(integral) || fraction.is_some_and(|fraction| !all_digits(fraction)) {
        return None;
    }
    let integral = integral.trim_start_matches('0');
    let mut out = String::new();
    if negative {
        out.push('-');
    }
    match fraction {
        None => out.push_str(if integral.is_empty() { "0" } else { integral }),
        Some(fraction) => {
            out.push_str(if integral.is_empty() { "0" } else { integral });
            out.push('.');
            out.push_str(fraction);
        }
    }
    Some(out)
}

/// `Dezimal(text)` of an amount Python stores as `str(Dezimal)`, where Rust stores
/// the same text: plain digits that Rust's `Dezimal` writes back unchanged, with
/// their trailing zeros (`1.50`), within 38 digits.
fn stored_amount(python_text: &str) -> Result<Dezimal, Unsupported> {
    let amount = Dezimal::from_python_str(python_text)
        .map_err(|_| Unsupported::new("an amount Rust's Dezimal does not hold"))?;
    if amount.to_string() == python_text {
        Ok(amount)
    } else {
        Err(Unsupported::new("an amount whose text Python keeps"))
    }
}

/// The text `str(value)` gives Python's `Dezimal` for a JSON value: a string as it
/// is, an integer by its digits, a float by its `repr`; `None` for values Python
/// fails on in another way.
fn amount_text(value: &Value) -> Result<String, Unsupported> {
    match value {
        Value::String(text) => Ok(text.clone()),
        Value::Number(number) => {
            let token = number.to_string();
            if token.contains(['.', 'e', 'E']) {
                let float = number
                    .as_f64()
                    .ok_or_else(|| Unsupported::new("a float beyond its range"))?;
                Ok(pycompat::repr_float(float))
            } else {
                Ok(token)
            }
        }
        _ => Err(Unsupported::new("an amount of another type")),
    }
}

/// `Dezimal(str(value))` of an amount, such as the amounts of rule conditions,
/// for the forms whose stored text Rust writes as Python does.
pub(crate) fn amount(value: &Value) -> Result<Dezimal, Unsupported> {
    let text = amount_text(value)?;
    let python = plain_decimal_text(&text)
        .ok_or_else(|| Unsupported::new("an amount in a form Python's Decimal reads"))?;
    stored_amount(&python)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_text_of_plain_amounts() {
        assert_eq!(plain_decimal_text("007.50").as_deref(), Some("7.50"));
        assert_eq!(plain_decimal_text("-0").as_deref(), Some("-0"));
        assert_eq!(plain_decimal_text("000.050").as_deref(), Some("0.050"));
        assert_eq!(plain_decimal_text("12").as_deref(), Some("12"));
        for other in ["", ".5", "5.", "1e3", " 1", "+1", "1_000", "١"] {
            assert_eq!(plain_decimal_text(other), None, "{other}");
        }
        assert_eq!(
            amount(&json!("12.5")).map(|a| a.to_string()),
            Ok("12.5".to_owned())
        );
        // `Dezimal` keeps the text Python's `Decimal` keeps.
        assert_eq!(
            amount(&json!("12.50")).map(|a| a.to_string()),
            Ok("12.50".to_owned())
        );
        assert_eq!(
            amount(&json!(10.0)).map(|a| a.to_string()),
            Ok("10.0".to_owned())
        );
        assert_eq!(
            amount(&json!(10.25)).map(|a| a.to_string()),
            Ok("10.25".to_owned())
        );
        assert_eq!(amount(&json!(7)).map(|a| a.to_string()), Ok("7".to_owned()));
        assert!(amount(&json!(1e20)).is_err());
        assert!(amount(&json!(true)).is_err());
    }
}
