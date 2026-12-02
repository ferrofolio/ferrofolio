// SPDX-License-Identifier: AGPL-3.0-only

//! The credentials repository, the reading half of
//! `ferrofolio/infrastructure/repository/credentials/credentials_repository.py`.
//!
//! Python reads every column of `entity_credentials` and maps all but the
//! credentials themselves; Rust selects only those, so the credentials are never
//! read.

use core_app::ports::{CredentialsPort, ReadError};
use core_domain::native_entity::FinancialEntityCredentialsEntry;

use crate::Database;
use crate::columns::{Columns, sqlite};

/// `CredentialQueries.GET_ALL` without the credentials column.
const GET_ALL: &str = "SELECT entity_id, entity_account_id, created_at, last_used_at, expiration \
                       FROM entity_credentials";

/// `CredentialsRepository`, for one request on the database a login opened.
#[derive(Debug)]
pub struct CredentialsRepository<'a> {
    database: &'a Database,
}

impl<'a> CredentialsRepository<'a> {
    pub fn new(database: &'a Database) -> Self {
        CredentialsRepository { database }
    }
}

impl CredentialsPort for CredentialsRepository<'_> {
    fn get_available_entities(&self) -> Result<Vec<FinancialEntityCredentialsEntry>, ReadError> {
        let mut statement = self.database.connection.prepare(GET_ALL).map_err(sqlite)?;
        let mut rows = statement.query([]).map_err(sqlite)?;
        let mut entries = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            let columns = Columns::new(row);
            entries.push(FinancialEntityCredentialsEntry {
                entity_id: columns.uuid("entity_id")?,
                entity_account_id: Some(columns.uuid("entity_account_id")?),
                created_at: Some(columns.datetime("created_at")?),
                last_used_at: columns.truthy_datetime("last_used_at")?,
                expiration: columns.truthy_datetime("expiration")?,
            });
        }
        Ok(entries)
    }
}
