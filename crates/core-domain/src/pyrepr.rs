// SPDX-License-Identifier: AGPL-3.0-only

//! Python's `repr()` of a string, which error messages of the Python backend quote
//! values with, `repr()` of a float, and `int()` of a text.

use crate::python_printable::is_printable;

/// `repr()` of a Python string.
pub fn repr_str(text: &str) -> String {
    repr_str_limited(text, usize::MAX)
}

/// `%.{limit}R` in CPython's error messages: the first `limit` characters of the
/// `repr()`, built without the rest of a long string.
pub fn repr_str_limited(text: &str, limit: usize) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(text.len().min(limit).saturating_add(2));
    let mut written = 0_usize;
    // Appends a piece up to the limit; false once the limit is reached.
    let mut push = |out: &mut String, piece: &str| {
        for character in piece.chars() {
            if written >= limit {
                return false;
            }
            out.push(character);
            written = written.saturating_add(1);
        }
        true
    };
    let mut buffer = [0_u8; 4];
    if !push(&mut out, quote.encode_utf8(&mut buffer)) {
        return out;
    }
    for character in text.chars() {
        let escaped: String;
        let piece: &str = match character {
            '\\' => "\\\\",
            '\n' => "\\n",
            '\r' => "\\r",
            '\t' => "\\t",
            c if c == quote && quote == '"' => "\\\"",
            c if c == quote => "\\'",
            c if is_printable(c) => c.encode_utf8(&mut buffer),
            c => {
                let code = u32::from(c);
                escaped = if code < 0x100 {
                    format!("\\x{code:02x}")
                } else if code < 0x1_0000 {
                    format!("\\u{code:04x}")
                } else {
                    format!("\\U{code:08x}")
                };
                &escaped
            }
        };
        if !push(&mut out, piece) {
            return out;
        }
    }
    push(&mut out, quote.encode_utf8(&mut buffer));
    out
}

/// `repr()` of a Python `bytes` value.
pub fn repr_bytes(bytes: &[u8]) -> String {
    let quote = if bytes.contains(&b'\'') && !bytes.contains(&b'"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(bytes.len().saturating_add(3));
    out.push('b');
    out.push(quote);
    for &byte in bytes {
        match byte {
            b'\\' => out.push_str("\\\\"),
            b'\t' => out.push_str("\\t"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\'' if quote == '\'' => out.push_str("\\'"),
            0x20..=0x7E => out.push(char::from(byte)),
            other => out.push_str(&format!("\\x{other:02x}")),
        }
    }
    out.push(quote);
    out
}

/// `repr()` of a Python float: the shortest round-trip digits, with an exponent of
/// at least two digits and an explicit sign (`1e+16`, `1e-05`).
pub fn repr_float(float: f64) -> String {
    let debug = format!("{float:?}");
    match debug.split_once('e') {
        Some((mantissa, exponent)) => {
            let (sign, digits) = match exponent.strip_prefix('-') {
                Some(digits) => ('-', digits),
                None => ('+', exponent),
            };
            format!("{mantissa}e{sign}{digits:0>2}")
        }
        None => debug,
    }
}

/// What `int(text)` gives for a text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PyInt {
    /// An integer in the range of `i64`.
    Value(i64),
    /// Python fails with a `ValueError`.
    Invalid,
    /// An integer outside the range of `i64`, which Python reads exactly, or fails
    /// to read when it has more than 4300 digits.
    OutOfRange,
}

/// `int(text)`: whitespace around, a sign, and decimal digits of any script with
/// single underscores between them. CPython keeps ASCII characters as they are
/// and strips only ASCII whitespace among them, so unlike `str.strip()` it keeps
/// the separators U+001C to U+001F, as Rust's `trim` does.
pub fn py_int(text: &str) -> PyInt {
    let stripped = text.trim();
    let (negative, digits) = match stripped.chars().next() {
        Some('-') => (true, stripped.get(1..).unwrap_or_default()),
        Some('+') => (false, stripped.get(1..).unwrap_or_default()),
        _ => (false, stripped),
    };
    let mut value: i128 = 0;
    let mut out_of_range = false;
    let mut previous_digit = false;
    let mut any = false;
    // CPython refuses more than 4300 digits, leading zeros included; Rust leaves
    // such a text to Python as one out of range.
    let mut count: usize = 0;
    for character in digits.chars() {
        if character == '_' {
            if !previous_digit {
                return PyInt::Invalid;
            }
            previous_digit = false;
            continue;
        }
        let Some(digit) = crate::unicode_digits::decimal_digit(character) else {
            return PyInt::Invalid;
        };
        previous_digit = true;
        any = true;
        count += 1;
        out_of_range |= count > 4300;
        if !out_of_range {
            value = value * 10 + i128::from(digit);
            out_of_range = value > i128::from(i64::MAX) + 1;
        }
    }
    if !any || !previous_digit {
        return PyInt::Invalid;
    }
    let signed = if negative { -value } else { value };
    match i64::try_from(signed) {
        Ok(value) if !out_of_range => PyInt::Value(value),
        _ => PyInt::OutOfRange,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_bytes_like_python() {
        // Recorded from Python 3.15.
        assert_eq!(repr_bytes(b"INCOME"), "b'INCOME'");
        assert_eq!(repr_bytes(b"it's\x00\xff\\"), "b\"it's\\x00\\xff\\\\\"");
        assert_eq!(repr_bytes(b"a'b\"c\n"), "b'a\\'b\"c\\n'");
    }
}
