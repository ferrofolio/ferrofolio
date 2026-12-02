// SPDX-License-Identifier: AGPL-3.0-only

//! The external entity repository, the port of
//! `ferrofolio/infrastructure/repository/entity/external_entity_repository.py`.
//! The payloads hold what the providers answered: they are stored as Python
//! stores them, `json.dumps` text in the encrypted database, and never logged.

use core_app::ports::open_banking::ExternalEntityStore;
use core_app::ports::{ExternalEntityPort, ReadError};
use core_domain::Uuid;
use core_domain::external_entity::{ExternalEntity, ExternalEntityStatus};
use serde_json::Value as Json;

use crate::Database;
use crate::columns::{Columns, sqlite, unreadable};

/// `ExternalEntityQueries.GET_BY_ENTITY_ID`.
const GET_BY_ENTITY_ID: &str = "SELECT * FROM external_entities WHERE entity_id = ?";

/// `ExternalEntityRepository`, for one request on the database a login opened.
#[derive(Debug)]
pub struct ExternalEntityRepository<'a> {
    database: &'a Database,
}

impl<'a> ExternalEntityRepository<'a> {
    pub fn new(database: &'a Database) -> Self {
        ExternalEntityRepository { database }
    }
}

/// `json.loads(payload) if payload else None`, which pydantic requires to be a
/// `dict` or `None`. The payload is kept as its text and never logged.
fn payload(columns: Columns<'_, '_>) -> Result<Option<String>, ReadError> {
    let Some(text) = columns.truthy_text("payload")? else {
        return Ok(None);
    };
    match serde_json::from_str::<Json>(text) {
        Ok(Json::Object(_)) => Ok(Some(text.to_owned())),
        Ok(Json::Null) => Ok(None),
        _ => Err(unreadable("payload")),
    }
}

/// `_map_row`.
fn map_row(columns: Columns<'_, '_>) -> Result<ExternalEntity, ReadError> {
    Ok(ExternalEntity {
        id: columns.uuid("id")?,
        entity_id: columns.uuid("entity_id")?,
        status: columns.enumeration("status")?,
        provider: columns.enumeration("provider")?,
        date: Some(columns.datetime("date")?),
        provider_instance_id: columns.string("provider_instance_id")?,
        payload: payload(columns)?,
    })
}

impl ExternalEntityPort for ExternalEntityRepository<'_> {
    fn get_by_entity_id(&self, entity_id: Uuid) -> Result<Option<ExternalEntity>, ReadError> {
        let mut statement = self
            .database
            .connection
            .prepare(GET_BY_ENTITY_ID)
            .map_err(sqlite)?;
        let mut rows = statement.query([entity_id.to_string()]).map_err(sqlite)?;
        match rows.next().map_err(sqlite)? {
            Some(row) => map_row(Columns::new(row)).map(Some),
            None => Ok(None),
        }
    }
}

/// The first row of a query of external entities, mapped.
fn first(
    database: &Database,
    sql: &str,
    value: &str,
) -> Result<Option<ExternalEntity>, ReadError> {
    let mut statement = database.connection.prepare(sql).map_err(sqlite)?;
    let mut rows = statement.query([value]).map_err(sqlite)?;
    match rows.next().map_err(sqlite)? {
        Some(row) => map_row(Columns::new(row)).map(Some),
        None => Ok(None),
    }
}

impl ExternalEntityStore for ExternalEntityRepository<'_> {
    /// `get_by_id(ee_id)`, with `str(ee_id)` bound.
    fn get_by_id(&self, id: &str) -> Result<Option<ExternalEntity>, ReadError> {
        first(
            self.database,
            "SELECT * FROM external_entities WHERE id = ?",
            id,
        )
    }

    fn get_by_entity_id(&self, entity_id: Uuid) -> Result<Option<ExternalEntity>, ReadError> {
        first(self.database, GET_BY_ENTITY_ID, &entity_id.to_string())
    }

    fn get_all(&self) -> Result<Vec<ExternalEntity>, ReadError> {
        let mut statement = self
            .database
            .connection
            .prepare("SELECT * FROM external_entities")
            .map_err(sqlite)?;
        let mut rows = statement.query([]).map_err(sqlite)?;
        let mut entities = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            entities.push(map_row(Columns::new(row))?);
        }
        Ok(entities)
    }

    /// `ExternalEntityQueries.UPSERT`.
    fn upsert(&self, external: &ExternalEntity) -> Result<(), ReadError> {
        let date = external
            .date
            .ok_or_else(|| unreadable("an external entity without a date"))?;
        self.database
            .execute(
                "
        INSERT INTO external_entities
            (id, entity_id, status, provider, date, provider_instance_id, payload)
        VALUES (?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT
            (id)
        DO UPDATE SET
            status = excluded.status,
            provider_instance_id = excluded.provider_instance_id,
            date = excluded.date,
            payload = excluded.payload
    ",
                rusqlite::params![
                    external.id.to_string(),
                    external.entity_id.to_string(),
                    external.status.as_str(),
                    external.provider.as_str(),
                    date.isoformat(),
                    external.provider_instance_id,
                    external.payload,
                ],
            )
            .map_err(crate::write::failed)?;
        Ok(())
    }

    fn update_status(&self, id: Uuid, status: ExternalEntityStatus) -> Result<(), ReadError> {
        self.database
            .execute(
                "
        UPDATE external_entities
        SET status = ?
        WHERE id = ?
    ",
                rusqlite::params![status.as_str(), id.to_string()],
            )
            .map_err(crate::write::failed)?;
        Ok(())
    }

    fn delete_by_id(&self, id: Uuid) -> Result<(), ReadError> {
        self.database
            .execute(
                "DELETE FROM external_entities WHERE id = ?",
                [id.to_string()],
            )
            .map_err(crate::write::failed)?;
        Ok(())
    }
}
