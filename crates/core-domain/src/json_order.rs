// SPDX-License-Identifier: AGPL-3.0-only

//! The order of the keys of a JSON object as Python's `json` module keeps it.
//!
//! A Python `dict` keeps its keys in the order of the text, each at the place of
//! its first occurrence with the value of its last, while serde_json's map sorts
//! them. Where the order reaches what Python stores, such as a dict it merges and
//! writes back, it is read from the text once more.

use std::fmt;

use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};

/// The key under which serde_json's `arbitrary_precision` hands on a number.
const NUMBER_TOKEN: &str = "$serde_json::private::Number";

/// Reads the keys of the object at `path`: each element of `path` names a key of
/// the object above it, of which the last occurrence counts, as in Python.
struct Keys<'p> {
    path: &'p [&'p str],
}

impl<'de> DeserializeSeed<'de> for Keys<'_> {
    type Value = Option<Vec<String>>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Keys<'_> {
    type Value = Option<Vec<String>>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("any JSON value")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        match self.path.split_first() {
            None => {
                let mut keys: Vec<String> = Vec::new();
                while let Some(key) = map.next_key::<String>()? {
                    map.next_value::<IgnoredAny>()?;
                    if !keys.contains(&key) {
                        keys.push(key);
                    }
                }
                // serde_json hands a number on as an object of its private token.
                if keys.len() == 1 && keys.first().is_some_and(|key| key == NUMBER_TOKEN) {
                    return Ok(None);
                }
                Ok(Some(keys))
            }
            Some((first, rest)) => {
                let mut found = None;
                while let Some(key) = map.next_key::<String>()? {
                    if key == *first {
                        found = map.next_value_seed(Keys { path: rest })?;
                    } else {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
                Ok(found)
            }
        }
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(None)
    }

    fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(None)
    }
}

/// The keys of the object at `path` in JSON text, in Python's order; `None` when
/// the text is not JSON serde_json reads or the value there is not an object.
pub fn object_keys(text: &[u8], path: &[&str]) -> Option<Vec<String>> {
    let mut deserializer = serde_json::Deserializer::from_slice(text);
    let keys = Keys { path }.deserialize(&mut deserializer).ok()?;
    deserializer.end().ok()?;
    keys
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_order_of_the_text() {
        let text = br#"{"a": {"crypto": {}, "budget": {"x": [1]}, "crypto": 2}, "b": 1}"#;
        assert_eq!(
            object_keys(text, &["a"]),
            Some(vec!["crypto".to_owned(), "budget".to_owned()])
        );
        assert_eq!(
            object_keys(br#"{"b": 1, "a": 2}"#, &[]),
            Some(vec!["b".to_owned(), "a".to_owned()])
        );
        // The last occurrence of a key of the path counts.
        assert_eq!(object_keys(br#"{"a": {"x": 1}, "a": 5}"#, &["a"]), None);
        assert_eq!(object_keys(b"[1]", &[]), None);
        assert_eq!(object_keys(b"{} x", &[]), None);
    }
}
