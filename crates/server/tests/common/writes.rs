// SPDX-License-Identifier: AGPL-3.0-only

//! The harness for routes that write the database.
//!
//! `tests/parity/db_routes/writes.py` records, for every case, Python's answer and
//! what the request changed in a fresh copy of the case's database: the rows it
//! added and removed per table, with the ids and times a run generates replaced
//! (`harness.changes`). Here every case gets a fresh copy as well, and Rust's
//! answer and changes are normalised the same way and compared. A request Rust
//! passes on to Python must leave the database unchanged.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use serde_json::{Map, Value, json};
use server::app::AppState;

use super::database::{BACKEND_TOKEN, Harness, PASSWORD, PROFILE_ID, UNKNOWN_TOKEN, forwarded};

/// Every row of every table, each as an object of its columns, with the values
/// as Python's `sqlite3` returns them and the dump writes them.
fn snapshot(path: &PathBuf) -> BTreeMap<String, Vec<Map<String, Value>>> {
    let connection = rusqlite::Connection::open(path).unwrap();
    connection.pragma_update(None, "key", PASSWORD).unwrap();
    let names: Vec<String> = connection
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .filter(|name: &String| !name.starts_with("sqlite_"))
        .collect();
    let mut tables = BTreeMap::new();
    for name in names {
        let mut statement = connection
            .prepare(&format!("SELECT * FROM \"{}\"", name.replace('"', "\"\"")))
            .unwrap();
        let columns: Vec<String> = statement.column_names().map(str::to_owned).collect();
        let rows = statement
            .query_map([], |row| {
                let mut object = Map::new();
                for (index, column) in columns.iter().enumerate() {
                    use rusqlite::types::ValueRef;
                    let value = match row.get_ref(index)? {
                        ValueRef::Null => Value::Null,
                        ValueRef::Integer(number) => json!(number),
                        ValueRef::Real(number) => json!(number),
                        ValueRef::Text(text) => {
                            Value::String(String::from_utf8_lossy(text).into_owned())
                        }
                        ValueRef::Blob(bytes) => {
                            let hex: String =
                                bytes.iter().map(|byte| format!("{byte:02x}")).collect();
                            json!({ "blob": hex })
                        }
                    };
                    object.insert(column.clone(), value);
                }
                Ok(object)
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        tables.insert(name, rows);
    }
    tables
}

fn strings<'v>(value: &'v Value, out: &mut Vec<&'v str>) {
    match value {
        Value::String(text) => out.push(text),
        Value::Array(items) => items.iter().for_each(|item| strings(item, out)),
        // serde_json's map is sorted by key, as the harness sorts the keys.
        Value::Object(fields) => fields.values().for_each(|item| strings(item, out)),
        _ => {}
    }
}

fn is_uuid(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    groups.iter().map(|group| group.len()).eq([8, 4, 4, 4, 12])
        && groups.iter().all(|group| {
            group
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
}

/// `secrets.token_urlsafe(32)`: 43 characters of URL-safe Base64.
fn is_token(text: &str) -> bool {
    text.len() == 43
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// `YYYY-MM-DDTHH:MM:SS[.ffffff]±HH:MM`, as `isoformat()` writes an aware time.
fn is_aware_time(text: &str) -> bool {
    let bytes = text.as_bytes();
    let shape = |pattern: &str, bytes: &[u8]| {
        pattern.len() == bytes.len()
            && pattern
                .bytes()
                .zip(bytes)
                .all(|(expected, byte)| match expected {
                    b'9' => byte.is_ascii_digit(),
                    b'S' => *byte == b'+' || *byte == b'-',
                    other => other == *byte,
                })
    };
    shape("9999-99-99T99:99:99S99:99", bytes) || shape("9999-99-99T99:99:99.999999S99:99", bytes)
}

/// `manual-{uuid4().hex}` or `manual-settlement-{uuid4().hex}`, the refs of the
/// manual investments' transactions: the prefix with `<hex>`.
fn manual_ref(text: &str) -> Option<String> {
    let prefix = ["manual-settlement-", "manual-"]
        .into_iter()
        .find(|prefix| text.starts_with(prefix))?;
    let hex = text.get(prefix.len()..)?;
    (hex.len() == 32
        && hex
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)))
    .then(|| format!("{prefix}<hex>"))
}

fn replace(value: &Value, ids: &HashMap<String, String>) -> Value {
    match value {
        Value::String(text) => {
            Value::String(ids.get(text).cloned().unwrap_or_else(|| text.clone()))
        }
        Value::Array(items) => Value::Array(items.iter().map(|item| replace(item, ids)).collect()),
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(key, item)| (key.clone(), replace(item, ids)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// `harness.changes`: the rows added and removed per table, normalised, and the
/// body with the new ids replaced.
fn changes(
    before: &BTreeMap<String, Vec<Map<String, Value>>>,
    after: &BTreeMap<String, Vec<Map<String, Value>>>,
    body: Option<&Value>,
) -> (Map<String, Value>, Option<Value>) {
    let mut known: HashSet<String> = HashSet::new();
    for rows in before.values() {
        for row in rows {
            let value = Value::Object(row.clone());
            let mut found = Vec::new();
            strings(&value, &mut found);
            known.extend(found.into_iter().map(str::to_owned));
        }
    }
    let mut ids: HashMap<String, String> = HashMap::new();
    if let Some(body) = body {
        let mut found = Vec::new();
        strings(body, &mut found);
        let (mut uuids, mut tokens) = (0, 0);
        for text in found {
            if known.contains(text) || ids.contains_key(text) {
                continue;
            }
            if is_uuid(text) {
                uuids += 1;
                ids.insert(text.to_owned(), format!("<id:{uuids}>"));
            } else if is_token(text) {
                tokens += 1;
                ids.insert(text.to_owned(), format!("<token:{tokens}>"));
            }
        }
    }
    let normalise = |text: &str| -> String {
        if let Some(id) = ids.get(text) {
            id.clone()
        } else if known.contains(text) {
            text.to_owned()
        } else if is_uuid(text) {
            "<id:?>".to_owned()
        } else if is_token(text) {
            "<token:?>".to_owned()
        } else if is_aware_time(text) {
            "<now>".to_owned()
        } else if let Some(normalised) = manual_ref(text) {
            normalised
        } else {
            text.to_owned()
        }
    };
    let empty = Vec::new();
    let mut changed = Map::new();
    let tables: HashSet<&String> = before.keys().chain(after.keys()).collect();
    for table in tables {
        let old = before.get(table).unwrap_or(&empty);
        let new = after.get(table).unwrap_or(&empty);
        let mut removed: Vec<&Map<String, Value>> = old.iter().collect();
        let mut added = Vec::new();
        for row in new {
            match removed.iter().position(|old| *old == row) {
                Some(index) => {
                    removed.remove(index);
                }
                None => added.push(row),
            }
        }
        if added.is_empty() && removed.is_empty() {
            continue;
        }
        let added: Vec<Value> = added
            .into_iter()
            .map(|row| {
                Value::Object(
                    row.iter()
                        .map(|(column, value)| {
                            let value = match value {
                                Value::String(text) => Value::String(normalise(text)),
                                other => other.clone(),
                            };
                            (column.clone(), value)
                        })
                        .collect(),
                )
            })
            .collect();
        let removed: Vec<Value> = removed
            .into_iter()
            .map(|row| Value::Object(row.clone()))
            .collect();
        changed.insert(table.clone(), json!({"added": added, "removed": removed}));
    }
    (changed, body.map(|body| replace(body, &ids)))
}

/// Whether two lists hold the same rows, in any order.
fn same_rows(left: &Value, right: &Value) -> bool {
    let (Some(left), Some(right)) = (left.as_array(), right.as_array()) else {
        return false;
    };
    let mut unmatched: Vec<&Value> = right.iter().collect();
    left.len() == right.len()
        && left.iter().all(|row| {
            match unmatched
                .iter()
                .position(|other| super::same_json(row, other))
            {
                Some(index) => {
                    unmatched.remove(index);
                    true
                }
                None => false,
            }
        })
}

fn same_changes(left: &Map<String, Value>, right: &Value) -> bool {
    let Some(right) = right.as_object() else {
        return false;
    };
    left.len() == right.len()
        && left.iter().all(|(table, change)| {
            right.get(table).is_some_and(|other| {
                same_rows(&change["added"], &other["added"])
                    && same_rows(&change["removed"], &other["removed"])
            })
        })
}

/// The request of a case, with its body.
fn request(case: &Value, token: Option<&str>) -> Request<Body> {
    let mut uri = case["path"].as_str().unwrap().to_owned();
    if let Some(query) = case.get("query").and_then(Value::as_str) {
        uri = format!("{uri}?{query}");
    }
    let mut builder = Request::builder()
        .method(case["method"].as_str().unwrap())
        .uri(uri);
    let authorization = match case.get("session").and_then(Value::as_str) {
        None => token.map(str::to_owned),
        Some("unknown") => Some(UNKNOWN_TOKEN.to_owned()),
        Some(_) => None,
    };
    if let Some(token) = authorization {
        builder = builder.header(AUTHORIZATION, format!("Bearer {token}"));
    }
    let body = if let Some(body) = case.get("body") {
        builder = builder.header(CONTENT_TYPE, "application/json");
        Body::from(body.to_string())
    } else if let Some(raw) = case.get("raw_body").and_then(Value::as_str) {
        Body::from(raw.to_owned())
    } else {
        Body::empty()
    };
    if let Some(content_type) = case.get("content_type").and_then(Value::as_str) {
        builder = builder.header(CONTENT_TYPE, content_type);
    }
    builder.body(body).unwrap()
}

/// Replays every case of a write slice, each on a fresh copy of its database,
/// with API sessions, or without them those with a valid session on unlocked data
/// and those on locked data. Returns how many it replayed and how each one that
/// differs from Python does.
pub async fn replay(
    fixtures: &Value,
    sessions: bool,
    configure: impl Fn(&mut AppState),
) -> (usize, Vec<String>) {
    let mut failures = Vec::new();
    let mut replayed = 0;
    for case in fixtures["cases"].as_array().unwrap() {
        let database = case["database"].as_str().unwrap();
        let unlocked = case.get("unlocked") != Some(&Value::Bool(false));
        let valid = case.get("session").is_none();
        if !sessions && unlocked && !valid {
            continue;
        }
        let harness = Harness::start(&format!("{database}.db"), sessions, &configure).await;
        let token = if unlocked {
            harness.login().await
        } else {
            None
        };
        let path = harness
            .state
            .data_dir
            .as_ref()
            .unwrap()
            .path()
            .join("profiles")
            .join(PROFILE_ID)
            .join("data.db");
        let before = snapshot(&path);
        let sent = request(case, token.as_deref());
        let mut expected_forward = forwarded(&sent);
        if sessions && valid && token.is_some() {
            expected_forward["authorization"] = json!(format!("Bearer {BACKEND_TOKEN}"));
        }
        let (status, body) = super::answer(&harness.app, sent).await;
        let after = snapshot(&path);
        replayed += 1;
        let (changed, body) = changes(&before, &after, body.as_ref());
        let name = case["name"].as_str().unwrap();
        if case["compare"] == "forwarded" {
            let passed_on = status == StatusCode::OK
                && body
                    .as_ref()
                    .is_some_and(|body| super::same_json(body, &expected_forward));
            if !passed_on {
                failures.push(format!(
                    "{name}\n  expected the request to be passed on to Python\n  got      {status} {}",
                    body.unwrap_or_default()
                ));
            }
            if !changed.is_empty() {
                failures.push(format!(
                    "{name}\n  passed on, but Rust changed the database: {}",
                    Value::Object(changed)
                ));
            }
            continue;
        }
        if let Some(message) = super::difference(case, status, &body) {
            failures.push(message);
        }
        if !same_changes(&changed, &case["changes"]) {
            failures.push(format!(
                "{name}\n  expected changes {}\n  got changes      {}",
                case["changes"],
                Value::Object(changed)
            ));
        }
    }
    (replayed, failures)
}
