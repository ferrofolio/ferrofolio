// SPDX-License-Identifier: AGPL-3.0-only

//! The providers' JSON values as Python's `Dezimal(...)` reads them.
//!
//! Python's `json` module reads a number with a fraction or an exponent as a float
//! and an integer exactly; `Dezimal(float)` is `Decimal(str(float))`, the shortest
//! text that reads back as the same float. serde_json keeps each number's text
//! (`arbitrary_precision`), from which Rust takes the same value: the integer as
//! written, or the float its text rounds to, written as Python's `repr`.

use crate::Dezimal;
use crate::pyrepr::repr_float;
use serde_json::Value;

/// `str(value)` of a JSON number as Python reads it: the integer's digits, or the
/// `repr` of the float; `None` for a float beyond the range, which Python reads as
/// infinity, never a valid rate or price.
fn number_text(text: &str) -> Option<String> {
    if text.contains(['.', 'e', 'E']) {
        let float: f64 = text.parse().ok()?;
        float.is_finite().then(|| repr_float(float))
    } else {
        Some(text.to_owned())
    }
}

/// `Dezimal(value)` of a JSON value: a number as above, a string as
/// `Decimal(str)`, a boolean as 1 or 0 (`bool` is an `int` in Python). `None` for
/// what Python rejects and for values Rust's `Dezimal` does not hold (`NaN`,
/// infinities, more than 38 significant digits).
pub fn dezimal(value: &Value) -> Option<Dezimal> {
    match value {
        Value::Number(number) => Dezimal::from_python_str(&number_text(&number.to_string())?).ok(),
        Value::String(text) => Dezimal::from_python_str(text).ok(),
        Value::Bool(flag) => Some(if *flag { Dezimal::ONE } else { Dezimal::ZERO }),
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
}

/// `Dezimal(str(value))` of a JSON value: as [`dezimal`], but `str(True)` is not
/// a number.
pub fn dezimal_of_str(value: &Value) -> Option<Dezimal> {
    match value {
        Value::Bool(_) => None,
        other => dezimal(other),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn read(text: &str) -> Option<String> {
        let value: Value = serde_json::from_str(text).unwrap();
        dezimal(&value).map(|value| value.to_string())
    }

    #[test]
    fn reads_numbers_as_python_does() {
        assert_eq!(read("1.08").as_deref(), Some("1.08"));
        assert_eq!(read("0.1").as_deref(), Some("0.1"));
        // The float nearest to the text, then its repr.
        assert_eq!(read("1.000000000000000000001").as_deref(), Some("1.0"));
        assert_eq!(read("1e-7").as_deref(), Some("0.0000001"));
        assert_eq!(read("95000").as_deref(), Some("95000"));
        assert_eq!(read("1e400"), None);
        assert_eq!(read("\"2.50\"").as_deref(), Some("2.50"));
        assert_eq!(read("true").as_deref(), Some("1"));
        assert_eq!(read("null"), None);
        assert_eq!(dezimal_of_str(&Value::Bool(true)), None);
    }
}

/// A JSON value as Python's `json` module reads it into dicts: the keys of an
/// object in the order of the text, a repeated key at its first place with its
/// last value. serde_json's map sorts its keys, which changes what Python's code
/// takes first where it iterates a dict.
#[derive(Debug, Clone, PartialEq)]
pub enum PyJson {
    Null,
    Bool(bool),
    Number(serde_json::Number),
    String(String),
    Array(Vec<PyJson>),
    Object(Vec<(String, PyJson)>),
}

impl PyJson {
    /// Parses JSON text.
    pub fn parse(text: &[u8]) -> Result<PyJson, serde_json::Error> {
        let mut deserializer = serde_json::Deserializer::from_slice(text);
        let value = serde::Deserialize::deserialize(&mut deserializer)?;
        deserializer.end()?;
        Ok(value)
    }

    /// `value.get(key)` of an object, `None` for anything else.
    pub fn get(&self, key: &str) -> Option<&PyJson> {
        match self {
            PyJson::Object(entries) => entries
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            PyJson::String(text) => Some(text),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[PyJson]> {
        match self {
            PyJson::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<&[(String, PyJson)]> {
        match self {
            PyJson::Object(entries) => Some(entries),
            _ => None,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, PyJson::Null)
    }

    /// The value as serde_json's, the order of the keys lost.
    pub fn to_value(&self) -> Value {
        match self {
            PyJson::Null => Value::Null,
            PyJson::Bool(flag) => Value::Bool(*flag),
            PyJson::Number(number) => Value::Number(number.clone()),
            PyJson::String(text) => Value::String(text.clone()),
            PyJson::Array(items) => Value::Array(items.iter().map(PyJson::to_value).collect()),
            PyJson::Object(entries) => Value::Object(
                entries
                    .iter()
                    .map(|(key, value)| (key.clone(), value.to_value()))
                    .collect(),
            ),
        }
    }

    /// Python's truth value.
    pub fn truthy(&self) -> bool {
        match self {
            PyJson::Null => false,
            PyJson::Bool(flag) => *flag,
            PyJson::Number(number) => number
                .to_string()
                .bytes()
                .take_while(|byte| !matches!(byte, b'e' | b'E'))
                .any(|byte| matches!(byte, b'1'..=b'9')),
            PyJson::String(text) => !text.is_empty(),
            PyJson::Array(items) => !items.is_empty(),
            PyJson::Object(entries) => !entries.is_empty(),
        }
    }
}

impl PyJson {
    /// `json.dumps(value)` of what Python's `json.loads` read: its defaults
    /// (`", "` and `": "`, `ensure_ascii`), keys in the order of the text, an
    /// integer as written, a float as its `repr`.
    pub fn dumps(&self) -> String {
        let mut out = String::new();
        self.write_json(&mut out);
        out
    }

    fn write_json(&self, out: &mut String) {
        match self {
            PyJson::Null => out.push_str("null"),
            PyJson::Bool(true) => out.push_str("true"),
            PyJson::Bool(false) => out.push_str("false"),
            PyJson::Number(number) => out.push_str(&python_number(&number.to_string(), true)),
            PyJson::String(text) => write_json_str(out, text),
            PyJson::Array(items) => {
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push_str(", ");
                    }
                    item.write_json(out);
                }
                out.push(']');
            }
            PyJson::Object(entries) => {
                out.push('{');
                for (index, (key, item)) in entries.iter().enumerate() {
                    if index > 0 {
                        out.push_str(", ");
                    }
                    write_json_str(out, key);
                    out.push_str(": ");
                    item.write_json(out);
                }
                out.push('}');
            }
        }
    }

    /// `str(value)` of what `json.loads` read.
    pub fn py_str(&self) -> String {
        match self {
            PyJson::String(text) => text.clone(),
            other => other.py_repr(),
        }
    }

    /// `repr(value)` of what `json.loads` read.
    pub fn py_repr(&self) -> String {
        match self {
            PyJson::Null => "None".to_owned(),
            PyJson::Bool(true) => "True".to_owned(),
            PyJson::Bool(false) => "False".to_owned(),
            PyJson::Number(number) => python_number(&number.to_string(), false),
            PyJson::String(text) => crate::pyrepr::repr_str(text),
            PyJson::Array(items) => format!(
                "[{}]",
                items
                    .iter()
                    .map(PyJson::py_repr)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            PyJson::Object(entries) => format!(
                "{{{}}}",
                entries
                    .iter()
                    .map(|(key, value)| format!(
                        "{}: {}",
                        crate::pyrepr::repr_str(key),
                        value.py_repr()
                    ))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
}

/// A JSON number as Python writes it back: an integer as `int` writes it, a
/// number with a fraction or an exponent as `repr(float)`, which `json.dumps`
/// writes as `Infinity` beyond the range and `repr` as `inf`.
fn python_number(text: &str, json: bool) -> String {
    if text.contains(['.', 'e', 'E']) {
        let float: f64 = text.parse().unwrap_or(f64::NAN);
        if float.is_infinite() {
            let name = if json { "Infinity" } else { "inf" };
            return if float < 0.0 { format!("-{name}") } else { name.to_owned() };
        }
        repr_float(float)
    } else if text.trim_start_matches('-').trim_start_matches('0').is_empty() {
        "0".to_owned()
    } else {
        text.to_owned()
    }
}

/// `py_encode_basestring_ascii`.
fn write_json_str(out: &mut String, text: &str) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ' '..='~' => out.push(character),
            _ => {
                let mut units = [0u16; 2];
                for unit in character.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    out.push('"');
}

struct PyJsonVisitor;

impl<'de> serde::de::Visitor<'de> for PyJsonVisitor {
    type Value = PyJson;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_bool<E>(self, value: bool) -> Result<PyJson, E> {
        Ok(PyJson::Bool(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<PyJson, E> {
        Ok(PyJson::Number(value.into()))
    }

    fn visit_u64<E>(self, value: u64) -> Result<PyJson, E> {
        Ok(PyJson::Number(value.into()))
    }

    fn visit_f64<E: serde::de::Error>(self, value: f64) -> Result<PyJson, E> {
        serde_json::Number::from_f64(value)
            .map(PyJson::Number)
            .ok_or_else(|| E::custom("a number that is not finite"))
    }

    fn visit_str<E>(self, value: &str) -> Result<PyJson, E> {
        Ok(PyJson::String(value.to_owned()))
    }

    fn visit_string<E>(self, value: String) -> Result<PyJson, E> {
        Ok(PyJson::String(value))
    }

    fn visit_unit<E>(self) -> Result<PyJson, E> {
        Ok(PyJson::Null)
    }

    fn visit_none<E>(self) -> Result<PyJson, E> {
        Ok(PyJson::Null)
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<PyJson, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element()? {
            items.push(item);
        }
        Ok(PyJson::Array(items))
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<PyJson, A::Error> {
        // With `arbitrary_precision`, serde_json hands a number over as a map
        // with one private key; it is read back through serde_json's own type.
        let mut entries: Vec<(String, PyJson)> = Vec::new();
        while let Some(key) = map.next_key::<String>()? {
            if key == "$serde_json::private::Number" {
                let text: String = map.next_value()?;
                let number: serde_json::Number = text
                    .parse()
                    .map_err(|_| serde::de::Error::custom("an invalid number"))?;
                return Ok(PyJson::Number(number));
            }
            let value: PyJson = map.next_value()?;
            match entries.iter_mut().find(|(name, _)| *name == key) {
                Some(entry) => entry.1 = value,
                None => entries.push((key, value)),
            }
        }
        Ok(PyJson::Object(entries))
    }
}

impl<'de> serde::Deserialize<'de> for PyJson {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<PyJson, D::Error> {
        deserializer.deserialize_any(PyJsonVisitor)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod py_json_tests {
    use super::*;

    #[test]
    fn keeps_the_order_of_the_text() {
        let value = PyJson::parse(br#"{"b": 1, "a": [1.50, "x"], "b": 2}"#).unwrap();
        let keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, _)| k.as_str())
            .collect();
        assert_eq!(keys, ["b", "a"]);
        assert_eq!(value.get("b").unwrap().to_value(), serde_json::json!(2));
        assert_eq!(
            value.get("a").unwrap().to_value().to_string(),
            r#"[1.50,"x"]"#
        );
    }
}
