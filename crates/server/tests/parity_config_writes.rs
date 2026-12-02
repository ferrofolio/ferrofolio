// SPDX-License-Identifier: AGPL-3.0-only

//! Parity of the writes of the templates and of the MCP configuration with the
//! Python routes (slice P7). Each case compares the answer and what the request
//! changed in the database (`common::writes`); a generated MCP token is compared
//! as `<token:N>`, so that the fixtures never hold one in clear.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::database::fixture;
use serde_json::Value;

async fn assert_slice(name: &str) {
    let fixtures = fixture(&format!("{name}.json"));
    for sessions in [true, false] {
        let (replayed, failures) = common::writes::replay(&fixtures, sessions, |_| {}).await;
        assert!(
            replayed >= 4,
            "{name}: the fixtures look truncated ({sessions})"
        );
        assert!(
            failures.is_empty(),
            "{name} ({sessions}): {} cases differ from Python:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }
}

#[tokio::test]
async fn templates_are_created_like_python_creates_them() {
    assert_slice("template_creates").await;
}

#[tokio::test]
async fn templates_are_updated_like_python_updates_them() {
    assert_slice("template_updates").await;
}

#[tokio::test]
async fn templates_are_deleted_like_python_deletes_them() {
    assert_slice("template_deletes").await;
}

#[tokio::test]
async fn the_mcp_configuration_is_written_like_python_writes_it() {
    assert_slice("mcp_config_writes").await;
}

/// Every string of a value.
fn strings<'v>(value: &'v Value, out: &mut Vec<&'v str>) {
    match value {
        Value::String(text) => out.push(text),
        Value::Array(items) => items.iter().for_each(|item| strings(item, out)),
        Value::Object(fields) => fields.values().for_each(|item| strings(item, out)),
        _ => {}
    }
}

#[test]
fn the_fixtures_hold_no_generated_token() {
    let fixtures = fixture("mcp_config_writes.json");
    let mut found = Vec::new();
    strings(&fixtures, &mut found);
    let tokens: Vec<&&str> = found
        .iter()
        .filter(|text| {
            text.len() == 43
                && text
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        })
        .collect();
    assert!(tokens.is_empty(), "tokens in clear: {}", tokens.len());
    assert!(found.iter().any(|text| text.starts_with("<token:")));
}
