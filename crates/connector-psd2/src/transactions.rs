// SPDX-License-Identifier: AGPL-3.0-only

//! The account movements of both providers, the port of
//! `ferrofolio/infrastructure/client/entity/financial/psd2/psd2_transactions.py`.
//!
//! A value of the provider's answer is read as Python reads what `json.loads`
//! gave it: `str()` of it where Python formats it, its truth value where Python
//! tests it. An answer of a shape Python fails on (`.get` of a list) is an error
//! of the fetch, as in Python.

use core_app::ports::open_banking::ProviderTx;
use core_domain::Dezimal;
use core_domain::dates::{Date, iso_date};
use core_domain::text::is_space;
use core_domain::transactions::{TxType, normalize_iban};
use infra_market::pyjson::PyJson;

/// `MAX_NAME_LENGTH`.
const MAX_NAME_LENGTH: usize = 250;
/// `DEFAULT_MOVEMENT_NAME`.
const DEFAULT_MOVEMENT_NAME: &str = "Movement";

/// An exception Python raises on the provider's answer, with what failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MappingError(pub String);

/// `value.get(key)` of what Python expects to be a dict; `None` for `None`.
pub(crate) fn get<'a>(value: &'a PyJson, key: &str) -> Result<Option<&'a PyJson>, MappingError> {
    match value {
        PyJson::Object(_) => Ok(value.get(key)),
        _ => Err(MappingError(format!(
            "'{}' object has no attribute 'get'",
            type_name(value)
        ))),
    }
}

/// `(value or {}).get(key)`.
pub(crate) fn get_or_empty<'a>(
    value: Option<&'a PyJson>,
    key: &str,
) -> Result<Option<&'a PyJson>, MappingError> {
    match value {
        Some(value) if value.truthy() => get(value, key),
        _ => Ok(None),
    }
}

pub(crate) fn type_name(value: &PyJson) -> &'static str {
    match value {
        PyJson::Null => "NoneType",
        PyJson::Bool(_) => "bool",
        PyJson::Number(number) if number.to_string().contains(['.', 'e', 'E']) => "float",
        PyJson::Number(_) => "int",
        PyJson::String(_) => "str",
        PyJson::Array(_) => "list",
        PyJson::Object(_) => "dict",
    }
}

/// Python's truth value of an optional value.
pub(crate) fn truthy(value: Option<&PyJson>) -> bool {
    value.is_some_and(PyJson::truthy)
}

/// `" ".join(text.split())`.
fn collapse(text: &str) -> String {
    text.split(is_space)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `_clean(value)`.
pub fn clean(value: Option<&PyJson>) -> Option<String> {
    let value = value.filter(|value| value.truthy())?;
    let text = match value {
        PyJson::Array(items) => items
            .iter()
            .filter(|item| item.truthy())
            .map(PyJson::py_str)
            .collect::<Vec<_>>()
            .join(" "),
        other => other.py_str(),
    };
    let collapsed: String = collapse(&text).chars().take(MAX_NAME_LENGTH).collect();
    (!collapsed.is_empty()).then_some(collapsed)
}

/// `_parse_date(*values)`: the first value whose first ten characters
/// `date.fromisoformat` reads.
fn parse_date(values: &[Option<&PyJson>]) -> Option<Date> {
    values.iter().flatten().find_map(|value| {
        if !value.truthy() {
            return None;
        }
        let text: String = value.py_str().chars().take(10).collect();
        iso_date(&text).ok()
    })
}

/// `_fallback_ref(account_key, *parts)`: the key and the first 24 hex digits of
/// the SHA-1 of the parts.
fn fallback_ref(account_key: &str, parts: &[String]) -> String {
    let mut raw = account_key.to_owned();
    for part in parts {
        raw.push('|');
        raw.push_str(part);
    }
    let digest = infra_http::websocket::sha1(raw.as_bytes());
    let hex: String = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>()
        .chars()
        .take(24)
        .collect();
    format!("{account_key}:h{hex}")
}

/// `str(p or "")` of a part of the fallback ref.
fn part(value: Option<&PyJson>) -> String {
    value
        .filter(|value| value.truthy())
        .map(PyJson::py_str)
        .unwrap_or_default()
}

/// `Dezimal(str(raw_amount))`.
fn amount_of(value: &PyJson) -> Result<Dezimal, MappingError> {
    Dezimal::from_python_str(&value.py_str())
        .map_err(|_| MappingError("an amount Rust's Dezimal does not read".to_owned()))
}

/// `normalize_iban(iban)` of the account's IBAN as the provider gave it.
fn iban_of(iban: Option<&PyJson>) -> Option<String> {
    iban.filter(|value| value.truthy())
        .and_then(|value| normalize_iban(&value.py_str()))
}

/// `_build_tx`.
#[allow(clippy::too_many_arguments)]
fn build(
    r#ref: String,
    name: Option<String>,
    counterparty: Option<String>,
    amount: Dezimal,
    currency: String,
    r#type: TxType,
    date: Date,
    iban: Option<&PyJson>,
) -> ProviderTx {
    ProviderTx {
        r#ref,
        name: name
            .or_else(|| counterparty.clone())
            .unwrap_or_else(|| DEFAULT_MOVEMENT_NAME.to_owned()),
        counterparty,
        amount,
        currency,
        r#type,
        date,
        iban: iban_of(iban),
    }
}

/// The currency, which pydantic requires to be a string.
fn currency_of(value: &PyJson) -> Result<String, MappingError> {
    value
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| MappingError("a currency that is not a string".to_owned()))
}

/// `map_enablebanking_transaction(raw, account_key, entity, iban)`.
pub fn map_enablebanking(
    raw: &PyJson,
    account_key: &str,
    iban: Option<&PyJson>,
) -> Result<Option<ProviderTx>, MappingError> {
    // `(raw.get("status") or "BOOK") != "BOOK"`.
    if let Some(status) = get(raw, "status")?.filter(|status| status.truthy())
        && status.as_str() != Some("BOOK")
    {
        return Ok(None);
    }
    let amount_data = get(raw, "transaction_amount")?;
    let currency = get_or_empty(amount_data, "currency")?;
    let raw_amount = get_or_empty(amount_data, "amount")?;
    let date = parse_date(&[
        get(raw, "booking_date")?,
        get(raw, "value_date")?,
        get(raw, "transaction_date")?,
    ]);
    let (Some(raw_amount), Some(currency), Some(date)) = (
        raw_amount.filter(|value| !value.is_null()),
        currency.filter(|value| value.truthy()),
        date,
    ) else {
        return Ok(None);
    };
    let amount = amount_of(raw_amount)?;
    let indicator = get(raw, "credit_debit_indicator")?;
    let tx_type = match indicator.and_then(PyJson::as_str) {
        Some("DBIT") => TxType::Outflow,
        Some("CRDT") => TxType::Inflow,
        _ if amount.is_sign_negative() => TxType::Outflow,
        _ => TxType::Inflow,
    };
    let amount = amount.abs();
    if amount.is_zero() {
        return Ok(None);
    }
    let currency = currency_of(currency)?;
    let party = if tx_type == TxType::Outflow {
        get(raw, "creditor")?
    } else {
        get(raw, "debtor")?
    };
    let counterparty = clean(get_or_empty(party, "name")?);
    let name = clean(get(raw, "remittance_information")?)
        .or(clean(get_or_empty(get(raw, "bank_transaction_code")?, "description")?));
    let entry_reference = get(raw, "entry_reference")?;
    let r#ref = if truthy(entry_reference) {
        format!("{account_key}:{}", part(entry_reference))
    } else {
        let balance_after = get_or_empty(get(raw, "balance_after_transaction")?, "amount")?;
        fallback_ref(
            account_key,
            &[
                date.to_string(),
                amount.to_string(),
                currency.clone(),
                part(indicator),
                name.clone().unwrap_or_default(),
                counterparty.clone().unwrap_or_default(),
                part(balance_after),
            ],
        )
    };
    Ok(Some(build(
        r#ref,
        name,
        counterparty,
        amount,
        currency,
        tx_type,
        date,
        iban,
    )))
}

/// `map_gocardless_transaction(raw, account_key, entity, iban)`.
pub fn map_gocardless(
    raw: &PyJson,
    account_key: &str,
    iban: Option<&PyJson>,
) -> Result<Option<ProviderTx>, MappingError> {
    let amount_data = get(raw, "transactionAmount")?;
    let currency = get_or_empty(amount_data, "currency")?;
    let raw_amount = get_or_empty(amount_data, "amount")?;
    let date = parse_date(&[
        get(raw, "bookingDate")?,
        get(raw, "valueDate")?,
        get(raw, "bookingDateTime")?,
    ]);
    let (Some(raw_amount), Some(currency), Some(date)) = (
        raw_amount.filter(|value| !value.is_null()),
        currency.filter(|value| value.truthy()),
        date,
    ) else {
        return Ok(None);
    };
    let signed = amount_of(raw_amount)?;
    if signed.is_zero() {
        return Ok(None);
    }
    let tx_type = if signed.is_sign_negative() {
        TxType::Outflow
    } else {
        TxType::Inflow
    };
    let amount = signed.abs();
    let currency = currency_of(currency)?;
    let counterparty = clean(if tx_type == TxType::Outflow {
        get(raw, "creditorName")?
    } else {
        get(raw, "debtorName")?
    });
    let name = clean(get(raw, "remittanceInformationUnstructured")?)
        .or(clean(get(raw, "remittanceInformationUnstructuredArray")?))
        .or(clean(get(raw, "remittanceInformationStructured")?))
        .or(clean(get(raw, "additionalInformation")?));
    let transaction_id = get(raw, "transactionId")?.filter(|value| value.truthy());
    let tx_id = match transaction_id {
        Some(id) => Some(id),
        None => get(raw, "internalTransactionId")?.filter(|value| value.truthy()),
    };
    let r#ref = match tx_id {
        Some(id) => format!("{account_key}:{}", id.py_str()),
        None => fallback_ref(
            account_key,
            &[
                date.to_string(),
                signed.to_string(),
                currency.clone(),
                name.clone().unwrap_or_default(),
                counterparty.clone().unwrap_or_default(),
                part(get(raw, "entryReference")?),
            ],
        ),
    };
    Ok(Some(build(
        r#ref,
        name,
        counterparty,
        amount,
        currency,
        tx_type,
        date,
        iban,
    )))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn json(text: &str) -> PyJson {
        PyJson::parse(text.as_bytes()).unwrap()
    }

    #[test]
    fn cleans_names_as_python_does() {
        assert_eq!(clean(Some(&json(r#"" a \n b ""#))).as_deref(), Some("a b"));
        assert_eq!(clean(Some(&json(r#"["x", "", 3, null]"#))).as_deref(), Some("x 3"));
        assert_eq!(clean(Some(&json(r#""   ""#))), None);
        assert_eq!(clean(Some(&json("0"))), None);
    }

    #[test]
    fn maps_a_debit() {
        let raw = json(
            r#"{"transaction_amount": {"amount": "12.50", "currency": "EUR"},
                "credit_debit_indicator": "DBIT", "booking_date": "2026-11-03",
                "creditor": {"name": "Shop"}, "entry_reference": "E1"}"#,
        );
        let tx = map_enablebanking(&raw, "KEY", None).unwrap().unwrap();
        assert_eq!(tx.r#ref, "KEY:E1");
        assert_eq!(tx.name, "Shop");
        assert_eq!(tx.amount.to_string(), "12.50");
        assert_eq!(tx.r#type, TxType::Outflow);
    }
}
