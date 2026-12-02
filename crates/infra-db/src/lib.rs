// SPDX-License-Identifier: AGPL-3.0-only

//! The Ferrofolio database, the counterpart of `ferrofolio/infrastructure/repository/db`.
//!
//! The Python backend keeps every user's data in one SQLCipher database, encrypted
//! with the user's password. This crate opens such a database the way the backend
//! does; until the cutover the Python backend owns the schema and its migrations
//! (docs/rust-backend.md). Rust reads it and writes the tables of the routes it
//! serves, each write in one transaction (`Database::write`), next to Python's own
//! connection.

pub mod auto_contributions;
mod columns;
pub mod credentials;
pub mod crypto_assets;
pub mod crypto_wallets;
pub mod entity;
pub mod entity_accounts;
pub mod external_entities;
pub mod external_integrations;
pub mod gains_timeline;
pub mod glob;
pub mod historic;
pub mod ignored_recurring_movements;
pub mod instrument_history;
pub mod labeling;
pub mod labeling_rules;
pub mod last_fetches;
pub mod manual_position_data;
pub mod mcp_config;
pub mod networth_timeline;
pub mod pending_flows;
pub mod periodic_flows;
pub mod position;
mod position_write;
pub mod pyjson;
mod read;
pub mod real_estate;
pub mod settings;
pub mod templates;
pub mod tracked_updates;
pub mod transaction_labels;
pub mod transactions;
pub mod virtual_imports;
mod write;

use std::path::Path;

use rusqlite::{Connection, ErrorCode, OpenFlags};

pub use write::{BUSY_TIMEOUT, Write, WriteError};

/// An unlocked database.
#[derive(Debug)]
pub struct Database {
    connection: Connection,
    /// Opened for writing; outside `write` SQLite still refuses every change
    /// (`PRAGMA query_only`).
    writable: bool,
}

/// Why a database could not be opened. The messages never contain the password.
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    #[error("there is no database at the given path")]
    NotFound,
    #[error("the database cannot be decrypted: wrong password or not a database")]
    Decryption,
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

/// A migration the Python backend has applied, from its `migrations` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedMigration {
    pub version: i64,
    pub name: String,
}

impl Database {
    /// Opens the database at `path` read-only and unlocks it with `password`, as the
    /// Python backend does: SQLCipher's `PRAGMA key` with the password as passphrase.
    pub fn open_read_only(path: &Path, password: &str) -> Result<Self, OpenError> {
        Self::open_with(path, password, false)
    }

    /// Opens the database at `path` for reading and writing and unlocks it like
    /// `open_read_only`. The connection is set up as Python sets up its own
    /// (`PRAGMA foreign_keys = ON`, so that deletes cascade as in Python) and waits
    /// at most `BUSY_TIMEOUT` for Python's writer. Every statement outside
    /// `write` is refused as on a read-only connection (`PRAGMA query_only`), so a
    /// read can never change the data.
    pub fn open(path: &Path, password: &str) -> Result<Self, OpenError> {
        Self::open_with(path, password, true)
    }

    fn open_with(path: &Path, password: &str, writable: bool) -> Result<Self, OpenError> {
        if !path.is_file() {
            return Err(OpenError::NotFound);
        }
        // Never `SQLITE_OPEN_CREATE`: the file is Python's, and a missing one is
        // not replaced by an empty database.
        let mode = if writable {
            OpenFlags::SQLITE_OPEN_READ_WRITE
        } else {
            OpenFlags::SQLITE_OPEN_READ_ONLY
        };
        let connection = Connection::open_with_flags(path, mode | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
        connection.pragma_update(None, "key", password)?;
        // SQLCipher only notices a wrong key when it first reads a page.
        match connection.query_row("SELECT count(*) FROM sqlite_master", [], |row| {
            row.get::<_, i64>(0)
        }) {
            Ok(_) => {}
            Err(rusqlite::Error::SqliteFailure(error, _))
                if error.code == ErrorCode::NotADatabase =>
            {
                return Err(OpenError::Decryption);
            }
            Err(error) => return Err(error.into()),
        }
        if writable {
            connection.pragma_update(None, "foreign_keys", true)?;
            connection.busy_timeout(BUSY_TIMEOUT)?;
            connection.pragma_update(None, "query_only", true)?;
        }
        Ok(Database {
            connection,
            writable,
        })
    }

    /// The migrations the Python backend has applied, in the order it applied them.
    pub fn applied_migrations(&self) -> Result<Vec<AppliedMigration>, rusqlite::Error> {
        let mut statement = self
            .connection
            .prepare("SELECT version, name FROM migrations ORDER BY version")?;
        let rows = statement.query_map([], |row| {
            Ok(AppliedMigration {
                version: row.get(0)?,
                name: row.get(1)?,
            })
        })?;
        rows.collect()
    }
}
