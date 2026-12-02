// SPDX-License-Identifier: AGPL-3.0-only

//! JSON text as Python's `json.dumps(value)` writes it with its defaults, for the
//! values the backend stores as JSON (settings sections, labeling rule
//! conditions): `", "` and `": "` as separators, every character outside printable
//! ASCII escaped (`ensure_ascii`), keys in the order of the dict.

/// A JSON value with the order of its object keys, as a Python dict keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PyJson {
    Null,
    Bool(bool),
    Int(i64),
    /// A number as Python's `json` module writes it: the digits of an `int`, or
    /// the `repr` of a float.
    Number(String),
    Str(String),
    List(Vec<PyJson>),
    Object(Vec<(String, PyJson)>),
}

impl PyJson {
    /// An object from its fields in order.
    pub fn object<K: Into<String>>(fields: impl IntoIterator<Item = (K, PyJson)>) -> PyJson {
        PyJson::Object(
            fields
                .into_iter()
                .map(|(key, value)| (key.into(), value))
                .collect(),
        )
    }

    pub fn str(text: impl Into<String>) -> PyJson {
        PyJson::Str(text.into())
    }

    /// A string or `None`.
    pub fn optional_str(text: Option<&str>) -> PyJson {
        text.map_or(PyJson::Null, PyJson::str)
    }

    /// A list of strings.
    pub fn strings<S: AsRef<str>>(items: impl IntoIterator<Item = S>) -> PyJson {
        PyJson::List(
            items
                .into_iter()
                .map(|item| PyJson::str(item.as_ref()))
                .collect(),
        )
    }
}

/// `json.dumps(value)`.
pub fn dumps(value: &PyJson) -> String {
    let mut out = String::new();
    write(&mut out, value);
    out
}

fn write(out: &mut String, value: &PyJson) {
    match value {
        PyJson::Null => out.push_str("null"),
        PyJson::Bool(true) => out.push_str("true"),
        PyJson::Bool(false) => out.push_str("false"),
        PyJson::Int(number) => out.push_str(&number.to_string()),
        PyJson::Number(text) => out.push_str(text),
        PyJson::Str(text) => write_str(out, text),
        PyJson::List(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                write(out, item);
            }
            out.push(']');
        }
        PyJson::Object(fields) => {
            out.push('{');
            for (index, (key, item)) in fields.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                write_str(out, key);
                out.push_str(": ");
                write(out, item);
            }
            out.push('}');
        }
    }
}

/// `py_encode_basestring_ascii`: the short escapes for quote, backslash and five
/// control characters, `\uXXXX` in lower case for everything else outside
/// `' '..='~'`, with surrogate pairs beyond the Basic Multilingual Plane.
fn write_str(out: &mut String, text: &str) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_like_json_dumps() {
        let value = PyJson::List(vec![PyJson::object([
            ("types", PyJson::strings(["INTEREST"])),
            ("text", PyJson::str("Caf\u{e9} \"x\"\\\n\u{7f}\u{1}😀")),
            ("n", PyJson::Int(-3)),
            ("none", PyJson::Null),
            ("flag", PyJson::Bool(true)),
            ("empty", PyJson::Object(Vec::new())),
        ])]);
        assert_eq!(
            dumps(&value),
            r#"[{"types": ["INTEREST"], "text": "Caf\u00e9 \"x\"\\\n\u007f\u0001\ud83d\ude00", "n": -3, "none": null, "flag": true, "empty": {}}]"#
        );
    }
}
