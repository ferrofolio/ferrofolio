// SPDX-License-Identifier: AGPL-3.0-only

//! Rust's writes to the database, next to Python's connection
//! (docs/rust-backend.md, "Routes that write the database").
//!
//! Every write runs in one transaction that takes SQLite's write lock up front
//! (`BEGIN IMMEDIATE`), as Python's own transactions do, so that neither side ever
//! upgrades a read snapshot into a write after the other has committed, which
//! SQLite refuses at once (`SQLITE_BUSY_SNAPSHOT`). While Python holds the lock,
//! Rust waits at most `BUSY_TIMEOUT` and then gives up without having changed
//! anything; the route passes the request on to Python, which queues it behind
//! its own transaction.
//!
//! A transaction that changes the data also writes the time of the change to
//! `sys_config.last_update`, as Python's `DBClient.tx` does at the end of every
//! outermost transaction: Python keys its caches of computed data (the gains
//! timeline) by that value, so a change Rust makes invalidates them as one Python
//! makes does.

use std::time::Duration;

use rusqlite::ErrorCode;

use crate::Database;

/// How long a write waits for Python's transaction to end before it gives up.
pub const BUSY_TIMEOUT: Duration = Duration::from_secs(2);

/// `DBClient._update_last_update_date`.
const UPDATE_LAST_UPDATE: &str =
    "INSERT OR REPLACE INTO sys_config (key, value) VALUES ('last_update', ?)";

/// What a write ends with.
#[derive(Debug)]
pub enum Write<T> {
    /// Commit the changes. Python commits a transaction here, which also records
    /// the time of the change, even when its statements changed no row.
    Commit(T),
    /// Commit the changes without recording the time of the change, as Python's
    /// `tx(skip_last_update=True)` does for data no cache depends on, such as the
    /// configuration of the MCP server.
    CommitUnversioned(T),
    /// Python opens no transaction here, for example because it answers with an
    /// error first: nothing is kept.
    Discard(T),
}

/// Why a write did not run.
#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error("the database was opened read-only")]
    ReadOnly,
    #[error("another connection holds the write lock")]
    Busy,
    #[error("database error: {0}")]
    Sqlite(rusqlite::Error),
}

impl From<rusqlite::Error> for WriteError {
    fn from(error: rusqlite::Error) -> Self {
        match error.sqlite_error_code() {
            Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => WriteError::Busy,
            _ => WriteError::Sqlite(error),
        }
    }
}

/// Ends an open transaction and refuses writes again when it is dropped, also
/// when the work did not return normally.
struct Open<'a> {
    database: &'a Database,
    finished: bool,
}

impl Drop for Open<'_> {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.database.connection.execute_batch("ROLLBACK");
        }
        if let Err(error) = self
            .database
            .connection
            .pragma_update(None, "query_only", true)
        {
            tracing::error!(%error, "could not make the connection read-only again");
        }
    }
}

impl Database {
    /// Runs `work` in one transaction that holds SQLite's write lock.
    ///
    /// `work` returns what to do with the transaction: `Write::Commit` keeps its
    /// changes and records `last_update` as the time of the change, as Python's
    /// transactions do; `Write::Discard` and an error roll everything back. The
    /// outer `Err` reports a transaction that could not start or end, after which
    /// nothing has changed either; with `WriteError::Busy` Python held the write
    /// lock for longer than `BUSY_TIMEOUT`.
    pub fn write<T, E>(
        &self,
        last_update: &str,
        work: impl FnOnce(&Database) -> Result<Write<T>, E>,
    ) -> Result<Result<T, E>, WriteError> {
        if !self.writable {
            return Err(WriteError::ReadOnly);
        }
        self.connection.pragma_update(None, "query_only", false)?;
        let mut open = Open {
            database: self,
            finished: true,
        };
        self.connection.execute_batch("BEGIN IMMEDIATE")?;
        open.finished = false;
        let outcome = match work(self) {
            Ok(Write::Commit(value)) => {
                self.connection.execute(UPDATE_LAST_UPDATE, [last_update])?;
                self.connection.execute_batch("COMMIT")?;
                open.finished = true;
                Ok(value)
            }
            Ok(Write::CommitUnversioned(value)) => {
                self.connection.execute_batch("COMMIT")?;
                open.finished = true;
                Ok(value)
            }
            Ok(Write::Discard(value)) => Ok(value),
            Err(error) => Err(error),
        };
        drop(open);
        Ok(outcome)
    }

    /// Runs a statement of a write. Outside `write` SQLite refuses it.
    pub(crate) fn execute(
        &self,
        sql: &str,
        params: impl rusqlite::Params,
    ) -> Result<usize, rusqlite::Error> {
        self.connection.execute(sql, params)
    }
}

/// A statement of a write that failed: Python fails in the same place, so the
/// request goes to Python, which answers with its own message.
pub(crate) fn failed(error: rusqlite::Error) -> core_app::ports::ReadError {
    core_app::ports::ReadError::Failed(core_app::ports::PortError(error.to_string()))
}

/// `str(Dezimal)` of an amount read from the database, where a use case writes it
/// back: only a text Rust's `Dezimal` writes the same, as Python's `f` format
/// writes the text its own writer stored; any other is left to Python.
pub(crate) fn canonical(
    amount: core_domain::Dezimal,
    stored: &str,
    what: &str,
) -> Result<core_domain::Dezimal, String> {
    if amount.to_string() == stored {
        Ok(amount)
    } else {
        Err(what.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn database() -> Database {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE sys_config (key TEXT PRIMARY KEY, value TEXT);
                 CREATE TABLE items (id INTEGER PRIMARY KEY);
                 PRAGMA query_only = ON;",
            )
            .unwrap();
        Database {
            connection,
            writable: true,
        }
    }

    fn count(database: &Database, sql: &str) -> i64 {
        database
            .connection
            .query_row(sql, [], |row| row.get(0))
            .unwrap()
    }

    #[test]
    fn commits_with_the_time_of_the_change() {
        let database = database();
        let written = database
            .write("2026-12-01T10:00:00+01:00", |database| {
                database.execute("INSERT INTO items (id) VALUES (1)", [])?;
                Ok::<_, rusqlite::Error>(Write::Commit(7))
            })
            .unwrap();
        assert_eq!(written.unwrap(), 7);
        assert_eq!(count(&database, "SELECT count(*) FROM items"), 1);
        let version: String = database
            .connection
            .query_row(
                "SELECT value FROM sys_config WHERE key = 'last_update'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(version, "2026-12-01T10:00:00+01:00");
        // Reads cannot write afterwards.
        assert!(
            database
                .execute("INSERT INTO items (id) VALUES (2)", [])
                .is_err()
        );
    }

    #[test]
    fn commits_without_the_time_of_the_change() {
        let database = database();
        database
            .write("2026-12-01T10:00:00+01:00", |database| {
                database.execute("INSERT INTO items (id) VALUES (1)", [])?;
                Ok::<_, rusqlite::Error>(Write::CommitUnversioned(()))
            })
            .unwrap()
            .unwrap();
        assert_eq!(count(&database, "SELECT count(*) FROM items"), 1);
        assert_eq!(count(&database, "SELECT count(*) FROM sys_config"), 0);
    }

    #[test]
    fn discards_and_errors_change_nothing() {
        let database = database();
        let discarded = database
            .write("now", |database| {
                database.execute("INSERT INTO items (id) VALUES (1)", [])?;
                Ok::<_, rusqlite::Error>(Write::Discard(()))
            })
            .unwrap();
        assert!(discarded.is_ok());
        let failed = database
            .write("now", |database| {
                database
                    .execute("INSERT INTO items (id) VALUES (1)", [])
                    .map_err(|_| "insert")?;
                Err::<Write<()>, _>("pass on")
            })
            .unwrap();
        assert_eq!(failed.unwrap_err(), "pass on");
        assert_eq!(count(&database, "SELECT count(*) FROM items"), 0);
        assert_eq!(count(&database, "SELECT count(*) FROM sys_config"), 0);
        assert!(
            database
                .execute("INSERT INTO items (id) VALUES (2)", [])
                .is_err()
        );
    }

    #[test]
    fn a_read_only_database_refuses_writes() {
        let mut database = database();
        database.writable = false;
        assert!(matches!(
            database.write("now", |_| Ok::<_, ()>(Write::Commit(()))),
            Err(WriteError::ReadOnly)
        ));
    }
}
