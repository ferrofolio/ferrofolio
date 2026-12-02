// SPDX-License-Identifier: AGPL-3.0-only

//! The last fetches repository, the reading half of
//! `ferrofolio/infrastructure/repository/fetch/last_fetches_repository.py`.

use core_app::ports::open_banking::LastFetchesDelete;
use core_app::ports::{LastFetchesPort, LastFetchesStore, ReadError};
use core_domain::Uuid;
use core_domain::fetch_record::FetchRecord;

use crate::Database;
use crate::columns::{Columns, sqlite};

/// `LastFetchesQueries.GET_BY_ENTITY_ID`.
const GET_BY_ENTITY_ID: &str =
    "SELECT entity_id, feature, date, entity_account_id FROM last_fetches WHERE entity_id = ?";

/// `LastFetchesRepository`, for one request on the database a login opened.
#[derive(Debug)]
pub struct LastFetchesRepository<'a> {
    database: &'a Database,
}

impl<'a> LastFetchesRepository<'a> {
    pub fn new(database: &'a Database) -> Self {
        LastFetchesRepository { database }
    }
}

impl LastFetchesPort for LastFetchesRepository<'_> {
    fn get_by_entity_id(&self, entity_id: Uuid) -> Result<Vec<FetchRecord>, ReadError> {
        let mut statement = self
            .database
            .connection
            .prepare(GET_BY_ENTITY_ID)
            .map_err(sqlite)?;
        let mut rows = statement.query([entity_id.to_string()]).map_err(sqlite)?;
        let mut records = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            let columns = Columns::new(row);
            records.push(FetchRecord {
                entity_id: columns.uuid("entity_id")?,
                feature: columns.enumeration("feature")?,
                date: columns.datetime("date")?,
                entity_account_id: columns.truthy_uuid("entity_account_id")?,
            });
        }
        Ok(records)
    }
}

impl LastFetchesStore for LastFetchesRepository<'_> {
    fn save(&self, records: &[(Uuid, FetchRecord)]) -> Result<(), ReadError> {
        for (id, record) in records {
            self.database
                .execute(
                    "
        INSERT OR REPLACE INTO last_fetches (id, entity_id, feature, date, entity_account_id)
        VALUES (?, ?, ?, ?, ?)
    ",
                    rusqlite::params![
                        id.to_string(),
                        record.entity_id.to_string(),
                        record.feature.as_str(),
                        record.date.isoformat(),
                        record.entity_account_id.map(|id| id.to_string()),
                    ],
                )
                .map_err(crate::write::failed)?;
        }
        Ok(())
    }
}

impl LastFetchesDelete for LastFetchesRepository<'_> {
    /// `LastFetchesQueries.DELETE_BY_ENTITY_ID`.
    fn delete_by_entity_id(&self, entity_id: Uuid) -> Result<(), ReadError> {
        self.database
            .execute(
                "DELETE FROM last_fetches WHERE entity_id = ?",
                [entity_id.to_string()],
            )
            .map_err(crate::write::failed)?;
        Ok(())
    }
}
