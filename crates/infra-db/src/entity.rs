// SPDX-License-Identifier: AGPL-3.0-only

//! The entity repository, the reading half of
//! `ferrofolio/infrastructure/repository/entity/entity_repository.py`.

use core_app::ports::{EntityByNaturalId, EntityPort, EntityStore, ReadError};
use core_domain::Uuid;
use core_domain::entity::Entity;
use core_domain::pyuuid;

use crate::Database;
use crate::columns::{Columns, sqlite};

/// `EntityQueries.GET_ALL`.
const GET_ALL: &str = "SELECT * FROM entities";

/// `EntityQueries.GET_DISABLED_ENTITIES`, word for word.
const GET_DISABLED: &str = "
    WITH latest_manual AS (
        SELECT DISTINCT entity_id
        FROM virtual_data_imports
        WHERE import_id = (
            SELECT import_id
            FROM virtual_data_imports
            ORDER BY date DESC
            LIMIT 1
        )
        AND entity_id IS NOT NULL
    )
    SELECT e.*
    FROM entities e
        LEFT JOIN entity_accounts ea ON e.id = ea.entity_id AND ea.deleted_at IS NULL
        LEFT JOIN external_entities ee ON e.id = ee.entity_id
        LEFT JOIN latest_manual lm ON e.id = lm.entity_id
    WHERE (
        e.origin = 'EXTERNALLY_PROVIDED' AND ee.entity_id IS NULL
    )
    OR (
        e.origin = 'NATIVE'
        AND e.type IN ('FINANCIAL_INSTITUTION', 'CRYPTO_EXCHANGE')
        AND ea.entity_id IS NULL
    )
    OR (
        e.origin = 'MANUAL' AND e.type = 'FINANCIAL_INSTITUTION' AND lm.entity_id IS NULL
    )
";

/// `EntityRepository`, for one request on the database a login opened.
#[derive(Debug)]
pub struct EntityRepository<'a> {
    database: &'a Database,
}

impl<'a> EntityRepository<'a> {
    pub fn new(database: &'a Database) -> Self {
        EntityRepository { database }
    }
}

fn id(text: &str) -> Result<Uuid, ReadError> {
    let unreadable = || ReadError::Unreadable("entity id".to_owned());
    let canonical = pyuuid::parse(text).map_err(|_| unreadable())?;
    Uuid::parse_str(&canonical).map_err(|_| unreadable())
}

impl EntityPort for EntityRepository<'_> {
    fn get_disabled_entities(&self) -> Result<Vec<Uuid>, ReadError> {
        let mut statement = self
            .database
            .connection
            .prepare(GET_DISABLED)
            .map_err(sqlite)?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>("id"))
            .map_err(sqlite)?;
        let mut entities = Vec::new();
        for row in rows {
            entities.push(id(&row.map_err(sqlite)?)?);
        }
        Ok(entities)
    }

    fn get_all(&self) -> Result<Vec<Entity>, ReadError> {
        let mut statement = self.database.connection.prepare(GET_ALL).map_err(sqlite)?;
        let mut rows = statement.query([]).map_err(sqlite)?;
        let mut entities = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            entities.push(map_entity(Columns::new(row))?);
        }
        Ok(entities)
    }
}

impl EntityByNaturalId for EntityRepository<'_> {
    /// `EntityQueries.GET_BY_NATURAL_ID`.
    fn get_by_natural_id(&self, natural_id: &str) -> Result<Option<Entity>, ReadError> {
        let mut statement = self
            .database
            .connection
            .prepare("SELECT * FROM entities WHERE natural_id = ?")
            .map_err(sqlite)?;
        let mut rows = statement.query([natural_id]).map_err(sqlite)?;
        match rows.next().map_err(sqlite)? {
            Some(row) => Ok(Some(map_entity(Columns::new(row))?)),
            None => Ok(None),
        }
    }
}

/// The entity of a row of the position queries, which name its columns
/// `entity_name`, `entity_natural_id` and so on, with the id already read.
impl EntityStore for EntityRepository<'_> {
    fn get_by_id(&self, entity_id: Uuid) -> Result<Option<Entity>, ReadError> {
        let mut statement = self
            .database
            .connection
            .prepare("SELECT * FROM entities WHERE id = ?")
            .map_err(sqlite)?;
        let mut rows = statement.query([entity_id.to_string()]).map_err(sqlite)?;
        match rows.next().map_err(sqlite)? {
            Some(row) => Ok(Some(map_entity(Columns::new(row))?)),
            None => Ok(None),
        }
    }

    fn get_by_name(&self, name: &str) -> Result<Option<Entity>, ReadError> {
        let mut statement = self
            .database
            .connection
            .prepare("SELECT * FROM entities WHERE name = ?")
            .map_err(sqlite)?;
        let mut rows = statement.query([name]).map_err(sqlite)?;
        match rows.next().map_err(sqlite)? {
            Some(row) => Ok(Some(map_entity(Columns::new(row))?)),
            None => Ok(None),
        }
    }

    fn insert(&self, entity: &Entity) -> Result<(), ReadError> {
        let id = entity
            .id
            .ok_or_else(|| crate::columns::unreadable("an entity without an id"))?;
        self.database
            .execute(
                "
        INSERT INTO entities (id, name, natural_id, type, origin, icon_url)
        VALUES (?, ?, ?, ?, ?, ?)
    ",
                rusqlite::params![
                    id.to_string(),
                    entity.name,
                    entity.natural_id,
                    entity.r#type.as_str(),
                    entity.origin.as_str(),
                    entity.icon_url
                ],
            )
            .map_err(crate::write::failed)?;
        Ok(())
    }
}

impl core_app::ports::open_banking::EntityWrites for EntityRepository<'_> {
    /// `EntityQueries.UPDATE`.
    fn update(&self, entity: &Entity) -> Result<(), ReadError> {
        let id = entity
            .id
            .ok_or_else(|| crate::columns::unreadable("an entity without an id"))?;
        self.database
            .execute(
                "
        UPDATE entities
        SET name       = ?,
            natural_id = ?,
            type       = ?,
            origin     = ?,
            icon_url   = ?
        WHERE id = ?
    ",
                rusqlite::params![
                    entity.name,
                    entity.natural_id,
                    entity.r#type.as_str(),
                    entity.origin.as_str(),
                    entity.icon_url,
                    id.to_string()
                ],
            )
            .map_err(crate::write::failed)?;
        Ok(())
    }

    fn delete_by_id(&self, entity_id: Uuid) -> Result<(), ReadError> {
        self.database
            .execute("DELETE FROM entities WHERE id = ?", [entity_id.to_string()])
            .map_err(crate::write::failed)?;
        Ok(())
    }
}

pub(crate) fn map_entity_columns(columns: Columns<'_, '_>, id: Uuid) -> Result<Entity, ReadError> {
    Ok(Entity {
        id: Some(id),
        name: columns.required_string("entity_name")?,
        natural_id: columns.string("entity_natural_id")?,
        r#type: columns.enumeration("entity_type")?,
        origin: columns.enumeration("entity_origin")?,
        icon_url: columns.string("icon_url")?,
    })
}

/// `_map_entity`: an `Entity` of the columns of `entities`, with pydantic reading
/// the type and the origin from their values.
pub(crate) fn map_entity(columns: Columns<'_, '_>) -> Result<Entity, ReadError> {
    Ok(Entity {
        id: Some(columns.uuid("id")?),
        name: columns.required_string("name")?,
        natural_id: columns.string("natural_id")?,
        r#type: columns.enumeration("type")?,
        origin: columns.enumeration("origin")?,
        icon_url: columns.string("icon_url")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    #[test]
    fn reads_only_disabled_entities() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE entities (id TEXT, name TEXT, natural_id TEXT, type TEXT, origin TEXT, icon_url TEXT);
                 CREATE TABLE entity_accounts (id TEXT, entity_id TEXT, deleted_at TEXT);
                 CREATE TABLE external_entities (id TEXT, entity_id TEXT);
                 CREATE TABLE virtual_data_imports (import_id TEXT, entity_id TEXT, date TEXT);",
            )
            .unwrap();
        let insert = |id: &str, origin: &str, kind: &str| {
            connection
                .execute(
                    "INSERT INTO entities VALUES (?, ?, NULL, ?, ?, NULL)",
                    rusqlite::params![id, "e", kind, origin],
                )
                .unwrap();
        };
        insert(
            "550e8400-e29b-41d4-a716-446655440001",
            "NATIVE",
            "FINANCIAL_INSTITUTION",
        );
        insert(
            "550e8400-e29b-41d4-a716-446655440002",
            "NATIVE",
            "CRYPTO_WALLET",
        );
        insert(
            "550e8400-e29b-41d4-a716-446655440003",
            "MANUAL",
            "FINANCIAL_INSTITUTION",
        );
        let database = Database {
            connection,
            writable: false,
        };
        let repository = EntityRepository::new(&database);
        assert_eq!(
            repository.get_disabled_entities().unwrap(),
            vec![
                "550e8400-e29b-41d4-a716-446655440001"
                    .parse::<Uuid>()
                    .unwrap(),
                "550e8400-e29b-41d4-a716-446655440003"
                    .parse::<Uuid>()
                    .unwrap(),
            ]
        );
    }
}
