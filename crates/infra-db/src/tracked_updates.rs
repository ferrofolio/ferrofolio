// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/infrastructure/repository/tracked_updates`: when the
//! tracked quotes and loans were updated last.

use core_app::ports::{ReadError, TrackedUpdatesStore};
use core_domain::Uuid;
use core_domain::datetime::DateTime;

use crate::Database;
use crate::columns::{Columns, sqlite};
use crate::write::failed;

/// `TrackedUpdatesRepository`.
#[derive(Debug)]
pub struct TrackedUpdatesRepository<'a> {
    database: &'a Database,
}

impl<'a> TrackedUpdatesRepository<'a> {
    pub fn new(database: &'a Database) -> Self {
        TrackedUpdatesRepository { database }
    }
}

impl TrackedUpdatesStore for TrackedUpdatesRepository<'_> {
    fn get_last_executed(&self, use_case_name: &str) -> Result<Option<DateTime>, ReadError> {
        let mut statement = self
            .database
            .connection
            .prepare("SELECT last_executed_at FROM tracked_updates WHERE use_case_name = ?")
            .map_err(sqlite)?;
        let mut rows = statement.query([use_case_name]).map_err(sqlite)?;
        match rows.next().map_err(sqlite)? {
            Some(row) => Ok(Some(Columns::new(row).datetime("last_executed_at")?)),
            None => Ok(None),
        }
    }

    fn update_last_executed(
        &self,
        use_case_name: &str,
        executed_at: &DateTime,
        id: Uuid,
    ) -> Result<(), ReadError> {
        self.database
            .execute(
                "
        INSERT OR REPLACE INTO tracked_updates (id, use_case_name, last_executed_at)
        VALUES (?, ?, ?)
    ",
                [
                    id.to_string(),
                    use_case_name.to_owned(),
                    executed_at.isoformat(),
                ],
            )
            .map_err(failed)?;
        Ok(())
    }
}
