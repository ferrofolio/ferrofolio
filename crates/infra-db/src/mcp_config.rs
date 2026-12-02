// SPDX-License-Identifier: AGPL-3.0-only

//! The MCP configuration, a port of
//! `ferrofolio/infrastructure/repository/mcp/mcp_config_repository.py`.
//!
//! The token is read to be returned to the user, as Python returns it, and never
//! logged. Python's MCP server reads the row on every request, so it sees what
//! Rust writes once the transaction has committed.

use core_app::ports::{McpConfigPort, McpConfigStore, ReadError};
use core_domain::mcp::{McpCategoryAccess, McpConfig, McpToolCategory};
use indexmap::IndexMap;
use serde_json::Value as Json;

use crate::Database;
use crate::columns::{Columns, sqlite, unreadable};
use crate::pyjson::{PyJson, dumps};

/// `McpConfigQueries.GET`.
const GET: &str =
    "SELECT enabled, allow_writes, token, category_access FROM mcp_config WHERE id = 1";

/// `McpConfigQueries.UPSERT`.
const UPSERT: &str = "
        INSERT INTO mcp_config (id, enabled, allow_writes, token, category_access, updated_at)
        VALUES (1, ?, ?, ?, ?, ?)
        ON CONFLICT(id) DO UPDATE SET
            enabled = excluded.enabled,
            allow_writes = excluded.allow_writes,
            token = excluded.token,
            category_access = excluded.category_access,
            updated_at = excluded.updated_at
    ";

/// `McpConfigRepository`, for one request on the database a login opened.
#[derive(Debug)]
pub struct McpConfigRepository<'a> {
    database: &'a Database,
    now: String,
}

impl<'a> McpConfigRepository<'a> {
    pub fn new(database: &'a Database) -> Self {
        McpConfigRepository {
            database,
            now: String::new(),
        }
    }

    /// The repository for a write at `now`, `datetime.now(tzlocal()).isoformat()`.
    pub fn at(database: &'a Database, now: &str) -> Self {
        McpConfigRepository {
            database,
            now: now.to_owned(),
        }
    }
}

/// `json.dumps({category.value: asdict(access) for ...})`.
fn serialize_category_access(access: &IndexMap<McpToolCategory, McpCategoryAccess>) -> String {
    dumps(&PyJson::object(access.iter().map(|(category, access)| {
        (
            category.as_str(),
            PyJson::object([
                ("read_enabled", PyJson::Bool(access.read_enabled)),
                ("write_enabled", PyJson::Bool(access.write_enabled)),
            ]),
        )
    })))
}

impl McpConfigStore for McpConfigRepository<'_> {
    fn save(&self, config: &McpConfig) -> Result<(), ReadError> {
        self.database
            .execute(
                UPSERT,
                rusqlite::params![
                    config.enabled,
                    !config.read_only,
                    config.token,
                    serialize_category_access(&config.category_access),
                    self.now,
                ],
            )
            .map_err(crate::write::failed)?;
        Ok(())
    }
}

/// `json.loads(row["category_access"])` as pydantic validates it into
/// `dict[McpToolCategory, McpCategoryAccess]`, for the form the writer stores:
/// an object of category values, each an object of `read_enabled` and
/// `write_enabled` booleans (a missing one is `True`), where writing needs
/// reading. Every other form is left to Python, which coerces some and rejects
/// others.
///
/// The categories keep the order of the text, as the dict Python merges a
/// request into and writes back.
fn category_access(text: &str) -> Option<IndexMap<McpToolCategory, McpCategoryAccess>> {
    let Json::Object(mut entries) = serde_json::from_str::<Json>(text).ok()? else {
        return None;
    };
    let order = core_domain::json_order::object_keys(text.as_bytes(), &[])?;
    let mut access = IndexMap::new();
    for key in order {
        let value = entries.remove(&key)?;
        let category = McpToolCategory::from_value(&key)?;
        let Json::Object(fields) = value else {
            return None;
        };
        let mut entry = McpCategoryAccess::default();
        for (name, flag) in fields {
            let Json::Bool(flag) = flag else {
                return None;
            };
            match name.as_str() {
                "read_enabled" => entry.read_enabled = flag,
                "write_enabled" => entry.write_enabled = flag,
                _ => return None,
            }
        }
        if entry.write_enabled && !entry.read_enabled {
            return None;
        }
        access.insert(category, entry);
    }
    Some(access)
}

impl McpConfigPort for McpConfigRepository<'_> {
    fn get(&self) -> Result<McpConfig, ReadError> {
        let mut statement = self.database.connection.prepare(GET).map_err(sqlite)?;
        let mut rows = statement.query([]).map_err(sqlite)?;
        let Some(row) = rows.next().map_err(sqlite)? else {
            return Ok(McpConfig::default());
        };
        let columns = Columns::new(row);
        let access = columns.required_text("category_access")?;
        Ok(McpConfig {
            enabled: columns.truthy("enabled")?,
            read_only: !columns.truthy("allow_writes")?,
            token: columns.string("token")?,
            category_access: category_access(access)
                .ok_or_else(|| unreadable("category_access"))?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_written_category_access() {
        let access = category_access(
            r#"{"positions": {"read_enabled": true, "write_enabled": false}, "budget": {}}"#,
        )
        .unwrap();
        assert_eq!(access.len(), 2);
        // The order of the text, not of the names.
        assert_eq!(
            access.keys().copied().collect::<Vec<_>>(),
            [McpToolCategory::Positions, McpToolCategory::Budget]
        );
        assert!(!access[&McpToolCategory::Positions].write_enabled);
        assert!(access[&McpToolCategory::Budget].write_enabled);
        assert!(category_access(r#"{"positions": {"read_enabled": 1}}"#).is_none());
        assert!(category_access(r#"{"nothing": {}}"#).is_none());
        assert!(category_access(r#"{"crypto": {"read_enabled": false}}"#).is_none());
        assert!(category_access("[]").is_none());
        assert_eq!(
            serialize_category_access(&access),
            r#"{"positions": {"read_enabled": true, "write_enabled": false}, "budget": {"read_enabled": true, "write_enabled": true}}"#
        );
    }
}
