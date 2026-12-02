// SPDX-License-Identifier: AGPL-3.0-only

//! Parity of the routes that write the database with the Python routes: the
//! settings, the labels, the labeling rules with their preview and the relabeling,
//! the labels of a transaction and the ignored recurring movements. Each case
//! compares the answer and what the request changed in the database
//! (`common::writes`).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::database::fixture;

async fn assert_slice(name: &str) {
    let fixtures = fixture(&format!("{name}.json"));
    for sessions in [true, false] {
        let (replayed, failures) = common::writes::replay(&fixtures, sessions, |_| {}).await;
        assert!(
            replayed >= 5,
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
async fn the_settings_are_written_like_python_writes_them() {
    assert_slice("settings_writes").await;
}

#[tokio::test]
async fn the_labels_are_written_like_python_writes_them() {
    assert_slice("label_writes").await;
}

#[tokio::test]
async fn the_labeling_rules_are_written_like_python_writes_them() {
    assert_slice("labeling_rule_writes").await;
}

#[tokio::test]
async fn the_labels_of_a_transaction_are_written_like_python_writes_them() {
    assert_slice("transaction_label_writes").await;
}

#[tokio::test]
async fn the_ignored_recurring_movements_are_written_like_python_writes_them() {
    assert_slice("ignored_recurring_writes").await;
}
