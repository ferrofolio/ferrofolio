// SPDX-License-Identifier: AGPL-3.0-only

//! The ignored recurring movements,
//! `ferrofolio/infrastructure/repository/cashflow/ignored_recurring_movement_repository.py`.

use core_app::ports::{IgnoredRecurringMovementPort, IgnoredRecurringMovementStore, ReadError};
use core_domain::Uuid;
use core_domain::cashflow::IgnoredRecurringMovement;

use crate::Database;
use crate::columns::{Columns, sqlite};

/// `IgnoredRecurringMovementQueries.INSERT`.
const INSERT: &str = "
        INSERT INTO ignored_recurring_movements (id, key, type, currency, amount, created_at)
        VALUES (?, ?, ?, ?, ?, ?)
    ";

/// `IgnoredRecurringMovementQueries.DELETE`.
const DELETE: &str = "DELETE FROM ignored_recurring_movements WHERE id = ?";

/// `IgnoredRecurringMovementQueries.GET_ALL`.
const GET_ALL: &str = "
        SELECT id, key, type, currency, amount
        FROM ignored_recurring_movements
        ORDER BY created_at
    ";

/// `IgnoredRecurringMovementRepository`, for one request on the database a login
/// opened.
#[derive(Debug)]
pub struct IgnoredRecurringMovementRepository<'a> {
    database: &'a Database,
    /// The time the rows it writes are stamped with.
    now: String,
}

impl<'a> IgnoredRecurringMovementRepository<'a> {
    pub fn new(database: &'a Database) -> Self {
        IgnoredRecurringMovementRepository {
            database,
            now: String::new(),
        }
    }

    /// The repository for a write at `now`, `datetime.now(tzlocal()).isoformat()`.
    pub fn at(database: &'a Database, now: &str) -> Self {
        IgnoredRecurringMovementRepository {
            database,
            now: now.to_owned(),
        }
    }
}

impl IgnoredRecurringMovementStore for IgnoredRecurringMovementRepository<'_> {
    fn save(&self, movement: &IgnoredRecurringMovement) -> Result<(), ReadError> {
        self.database
            .execute(
                INSERT,
                rusqlite::params![
                    movement.id.map(|id| id.to_string()),
                    movement.key,
                    movement.r#type.as_str(),
                    movement.currency,
                    movement.amount.to_string(),
                    self.now,
                ],
            )
            .map_err(sqlite)?;
        Ok(())
    }

    fn delete(&self, ignored_id: Uuid) -> Result<(), ReadError> {
        self.database
            .execute(DELETE, [ignored_id.to_string()])
            .map_err(sqlite)?;
        Ok(())
    }
}

impl IgnoredRecurringMovementPort for IgnoredRecurringMovementRepository<'_> {
    fn get_all(&self) -> Result<Vec<IgnoredRecurringMovement>, ReadError> {
        let mut statement = self.database.connection.prepare(GET_ALL).map_err(sqlite)?;
        let mut rows = statement.query([]).map_err(sqlite)?;
        let mut entries = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            let columns = Columns::new(row);
            entries.push(IgnoredRecurringMovement {
                id: Some(columns.uuid("id")?),
                key: columns.required_string("key")?,
                r#type: columns.enumeration("type")?,
                currency: columns.required_string("currency")?,
                amount: columns.amount("amount")?,
            });
        }
        Ok(entries)
    }
}
