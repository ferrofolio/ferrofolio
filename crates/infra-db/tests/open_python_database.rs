// SPDX-License-Identifier: AGPL-3.0-only

//! Opens the database that `tests/parity/generate_db_fixture.py` created with the
//! Python backend.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use infra_db::{AppliedMigration, Database, OpenError};
use serde_json::Value;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
/// The password of the fixture (see the generator), not a secret.
const PASSWORD: &str = "fixture pass'word ü";

/// A copy of the fixture in a directory of its own, because opening a database adds
/// WAL files next to it.
fn fixture_copy() -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let directory = std::env::temp_dir().join(format!(
        "ferrofolio-infra-db-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&directory).unwrap();
    let copy = directory.join("data.db");
    std::fs::copy(Path::new(FIXTURES).join("data.db"), &copy).unwrap();
    copy
}

#[test]
fn reads_the_migrations_python_applied() {
    let recorded: Vec<Value> = serde_json::from_str(
        &std::fs::read_to_string(Path::new(FIXTURES).join("migrations.json")).unwrap(),
    )
    .unwrap();
    let expected: Vec<AppliedMigration> = recorded
        .iter()
        .map(|entry| AppliedMigration {
            version: entry["version"].as_i64().unwrap(),
            name: entry["name"].as_str().unwrap().to_owned(),
        })
        .collect();
    assert!(!expected.is_empty());

    let database = Database::open_read_only(&fixture_copy(), PASSWORD).unwrap();
    assert_eq!(database.applied_migrations().unwrap(), expected);
}

#[test]
fn a_wrong_password_cannot_decrypt() {
    let error = Database::open_read_only(&fixture_copy(), "fixture password").unwrap_err();
    assert!(matches!(error, OpenError::Decryption), "{error}");
    assert!(!error.to_string().contains("fixture"));
}

#[test]
fn a_missing_file_is_reported() {
    let path = fixture_copy().with_file_name("absent.db");
    assert!(matches!(
        Database::open_read_only(&path, PASSWORD),
        Err(OpenError::NotFound)
    ));
}

/// Python's connection, set up as `DBManager` sets it up.
fn python_connection(path: &Path) -> rusqlite::Connection {
    let connection = rusqlite::Connection::open(path).unwrap();
    connection.pragma_update(None, "key", PASSWORD).unwrap();
    connection
        .query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))
        .unwrap();
    connection
}

fn last_update(connection: &rusqlite::Connection) -> Option<String> {
    connection
        .query_row(
            "SELECT value FROM sys_config WHERE key = 'last_update'",
            [],
            |row| row.get(0),
        )
        .ok()
}

#[test]
fn a_write_waits_for_python_and_gives_up_without_a_change() {
    let path = fixture_copy();
    let python = python_connection(&path);
    let database = Database::open(&path, PASSWORD).unwrap();
    let before = last_update(&python);

    // Python's transaction holds the write lock (`BEGIN IMMEDIATE`).
    python.execute_batch("BEGIN IMMEDIATE").unwrap();
    let started = std::time::Instant::now();
    let refused = database.write("2026-12-01T10:00:00+01:00", |_| {
        Ok::<_, ()>(infra_db::Write::Commit(()))
    });
    assert!(
        matches!(refused, Err(infra_db::WriteError::Busy)),
        "{refused:?}"
    );
    assert!(started.elapsed() >= infra_db::BUSY_TIMEOUT);
    python.execute_batch("COMMIT").unwrap();
    assert_eq!(last_update(&python), before);

    // Once Python has committed, the write runs and Python sees the new version.
    let written = database.write("2026-12-01T10:00:00+01:00", |_| {
        Ok::<_, ()>(infra_db::Write::Commit(()))
    });
    assert!(matches!(written, Ok(Ok(()))));
    assert_eq!(
        last_update(&python).as_deref(),
        Some("2026-12-01T10:00:00+01:00")
    );
    // Reads keep working, and Python can write again.
    assert!(database.applied_migrations().is_ok());
    python.execute_batch("BEGIN IMMEDIATE; COMMIT").unwrap();
}

#[test]
fn a_read_only_database_never_writes() {
    let database = Database::open_read_only(&fixture_copy(), PASSWORD).unwrap();
    let refused = database.write("now", |_| Ok::<_, ()>(infra_db::Write::Commit(())));
    assert!(matches!(refused, Err(infra_db::WriteError::ReadOnly)));
}
