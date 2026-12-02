// SPDX-License-Identifier: AGPL-3.0-only

//! The entity account repository, the reading half of
//! `ferrofolio/infrastructure/repository/entity_account/entity_account_repository.py`.

use core_app::ports::{EntityAccountPort, ReadError};
use core_domain::Uuid;
use core_domain::entity_account::EntityAccount;
use rusqlite::types::Value;

use crate::Database;
use crate::columns::{Columns, sqlite};

/// `EntityAccountRepository`, for one request on the database a login opened.
#[derive(Debug)]
pub struct EntityAccountRepository<'a> {
    database: &'a Database,
}

impl<'a> EntityAccountRepository<'a> {
    pub fn new(database: &'a Database) -> Self {
        EntityAccountRepository { database }
    }
}

/// `_map_row`.
fn map_row(columns: Columns<'_, '_>) -> Result<EntityAccount, ReadError> {
    Ok(EntityAccount {
        id: columns.uuid("id")?,
        name: columns.string("name")?,
        entity_id: columns.uuid("entity_id")?,
        created_at: columns.datetime("created_at")?,
        deleted_at: columns.truthy_datetime("deleted_at")?,
    })
}

impl EntityAccountPort for EntityAccountRepository<'_> {
    fn get_by_ids(&self, ids: &[Uuid]) -> Result<Vec<EntityAccount>, ReadError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        // `EntityAccountQueries.get_by_ids(count)`.
        let placeholders = vec!["?"; ids.len()].join(",");
        let sql = format!(
            "
            SELECT id, name, entity_id, created_at, deleted_at
            FROM entity_accounts
            WHERE id IN ({placeholders}) AND deleted_at IS NULL
        "
        );
        let values: Vec<Value> = ids.iter().map(|id| Value::Text(id.to_string())).collect();
        let mut statement = self.database.connection.prepare(&sql).map_err(sqlite)?;
        let mut rows = statement
            .query(rusqlite::params_from_iter(values.iter()))
            .map_err(sqlite)?;
        let mut accounts = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            accounts.push(map_row(Columns::new(row))?);
        }
        Ok(accounts)
    }
}
