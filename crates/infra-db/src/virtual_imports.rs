// SPDX-License-Identifier: AGPL-3.0-only

//! The virtual import repository, the reading half of
//! `ferrofolio/infrastructure/repository/virtual/virtual_import_repository.py`.

use core_app::ports::{ReadError, SharedPositions, VirtualImportRegistry, VirtualImportStore};
use core_domain::Uuid;
use core_domain::entity::Feature;
use core_domain::virtual_data::VirtualDataImport;

use crate::Database;
use crate::columns::{Columns, sqlite, unreadable};
use crate::write::failed;

/// `VirtualImportQueries.GET_LAST_IMPORT_RECORDS_BASE` without a source.
const GET_LAST_IMPORT_RECORDS: &str = "
        WITH latest_import_details AS (
            SELECT import_id
            FROM virtual_data_imports
            ORDER BY date DESC
            LIMIT 1
        )
        SELECT vdi.*
        FROM virtual_data_imports vdi
            JOIN latest_import_details lid ON vdi.import_id = lid.import_id
    ";

/// `VirtualImportRepository`, for one request on the database a login opened.
#[derive(Debug)]
pub struct VirtualImportRepository<'a> {
    database: &'a Database,
}

impl<'a> VirtualImportRepository<'a> {
    pub fn new(database: &'a Database) -> Self {
        VirtualImportRepository { database }
    }
}

/// `Feature[row["feature"]] if row["feature"] else None`: a member by its name,
/// which is its value for every feature.
fn feature(columns: Columns<'_, '_>) -> Result<Option<Feature>, ReadError> {
    columns
        .truthy_text("feature")?
        .map(|name| Feature::from_value(name).ok_or_else(|| unreadable("feature")))
        .transpose()
}

/// `GET_LAST_IMPORT_RECORDS_BASE` formatted with `source`'s condition.
const GET_LAST_MANUAL_IMPORT_RECORDS: &str = "
        WITH latest_import_details AS (
            SELECT import_id
            FROM virtual_data_imports
             WHERE source = ? 
            ORDER BY date DESC
            LIMIT 1
        )
        SELECT vdi.*
        FROM virtual_data_imports vdi
            JOIN latest_import_details lid ON vdi.import_id = lid.import_id
    ";

const INSERT: &str = "
        INSERT INTO virtual_data_imports (id, import_id, global_position_id, source, date, feature, entity_id)
        VALUES (?, ?, ?, ?, ?, ?, ?)
    ";

impl VirtualImportRepository<'_> {
    fn records(&self, sql: &str, values: &[&str]) -> Result<Vec<VirtualDataImport>, ReadError> {
        let mut statement = self.database.connection.prepare(sql).map_err(sqlite)?;
        let mut rows = statement
            .query(rusqlite::params_from_iter(values.iter()))
            .map_err(sqlite)?;
        let mut records = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            let columns = Columns::new(row);
            records.push(VirtualDataImport {
                import_id: columns.uuid("import_id")?,
                global_position_id: columns.truthy_uuid("global_position_id")?,
                source: columns.enumeration("source")?,
                date: columns.datetime("date")?,
                feature: feature(columns)?,
                entity_id: columns.truthy_uuid("entity_id")?,
            });
        }
        Ok(records)
    }
}

impl VirtualImportRegistry for VirtualImportRepository<'_> {
    fn get_last_import_records(&self) -> Result<Vec<VirtualDataImport>, ReadError> {
        self.records(GET_LAST_IMPORT_RECORDS, &[])
    }
}

impl VirtualImportStore for VirtualImportRepository<'_> {
    fn get_last_manual_import_records(&self) -> Result<Vec<VirtualDataImport>, ReadError> {
        self.records(GET_LAST_MANUAL_IMPORT_RECORDS, &["MANUAL"])
    }

    fn insert(&self, entries: &[(Uuid, VirtualDataImport)]) -> Result<(), ReadError> {
        for (id, entry) in entries {
            self.database
                .execute(
                    INSERT,
                    rusqlite::params![
                        id.to_string(),
                        entry.import_id.to_string(),
                        entry.global_position_id.map(|id| id.to_string()),
                        entry.source.as_str(),
                        entry.date.isoformat(),
                        entry.feature.map(|feature| feature.as_str()),
                        entry.entity_id.map(|id| id.to_string()),
                    ],
                )
                .map_err(failed)?;
        }
        Ok(())
    }

    fn delete_by_import_and_feature(
        &self,
        import_id: Uuid,
        feature: Feature,
    ) -> Result<(), ReadError> {
        self.database
            .execute(
                "
        DELETE
        FROM virtual_data_imports
        WHERE import_id = ?
          AND feature = ?
    ",
                [import_id.to_string(), feature.as_str().to_owned()],
            )
            .map_err(failed)?;
        Ok(())
    }

    fn delete_by_import_feature_and_entity(
        &self,
        import_id: Uuid,
        feature: Feature,
        entity_id: Uuid,
    ) -> Result<(), ReadError> {
        self.database
            .execute(
                "
        DELETE FROM virtual_data_imports
        WHERE import_id = ? AND feature = ? AND entity_id = ?
    ",
                [
                    import_id.to_string(),
                    feature.as_str().to_owned(),
                    entity_id.to_string(),
                ],
            )
            .map_err(failed)?;
        Ok(())
    }
}

impl SharedPositions for VirtualImportRepository<'_> {
    fn is_position_shared(
        &self,
        global_position_id: Uuid,
        current_import_id: Uuid,
    ) -> Result<bool, ReadError> {
        let mut statement = self
            .database
            .connection
            .prepare(
                "
        SELECT 1 FROM virtual_data_imports
        WHERE global_position_id = ? AND import_id != ?
        LIMIT 1
    ",
            )
            .map_err(sqlite)?;
        let mut rows = statement
            .query([
                global_position_id.to_string(),
                current_import_id.to_string(),
            ])
            .map_err(sqlite)?;
        Ok(rows.next().map_err(sqlite)?.is_some())
    }
}
