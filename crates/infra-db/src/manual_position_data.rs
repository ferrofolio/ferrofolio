// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/infrastructure/repository/position/manual_position_data_repository.py`:
//! how the positions the user entered are tracked.

use core_app::ports::{ManualPositionDataStore, ReadError};
use core_domain::Uuid;
use core_domain::global_position::{ManualEntryData, ManualPositionData};
use rusqlite::types::Value;

use crate::Database;
use crate::columns::{Columns, parse_amount, sqlite, unreadable};
use crate::read::iso_date;
use crate::write::failed;

const INSERT: &str = "
        INSERT INTO manual_position_data (
            entry_id, global_position_id, product_type, track_ticker, tracker_key, track_loan,
            tracking_ref_outstanding, tracking_ref_date
        )
        VALUES (?, ?, ?, ?, ?, ?, ?, ?)
    ";

const GET_TRACKABLE: &str = "
        SELECT entry_id, global_position_id, product_type, tracker_key
        FROM manual_position_data
        WHERE track_ticker = 1 AND tracker_key IS NOT NULL
    ";

const GET_TRACKABLE_LOANS: &str = "
        SELECT entry_id, global_position_id, product_type,
               tracking_ref_outstanding, tracking_ref_date
        FROM manual_position_data
        WHERE track_loan = 1 AND product_type = 'LOAN'
    ";

/// `ManualPositionDataSQLRepository`, for one request on the database a login
/// opened.
#[derive(Debug)]
pub struct ManualPositionDataRepository<'a> {
    database: &'a Database,
}

impl<'a> ManualPositionDataRepository<'a> {
    pub fn new(database: &'a Database) -> Self {
        ManualPositionDataRepository { database }
    }

    fn rows(
        &self,
        sql: &str,
        mut map: impl FnMut(Columns<'_, '_>) -> Result<ManualEntryData, ReadError>,
    ) -> Result<Vec<ManualPositionData>, ReadError> {
        let mut statement = self.database.connection.prepare(sql).map_err(sqlite)?;
        let mut rows = statement.query([]).map_err(sqlite)?;
        let mut result = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            let columns = Columns::new(row);
            result.push(ManualPositionData {
                entry_id: columns.uuid("entry_id")?,
                global_position_id: columns.uuid("global_position_id")?,
                product_type: columns.enumeration("product_type")?,
                data: map(columns)?,
            });
        }
        Ok(result)
    }
}

impl ManualPositionDataStore for ManualPositionDataRepository<'_> {
    fn save(&self, entries: &[ManualPositionData]) -> Result<(), ReadError> {
        for entry in entries {
            let data = &entry.data;
            // `bool(entry.data and entry.data.tracker_key)`.
            let track_ticker = data
                .tracker_key
                .as_deref()
                .is_some_and(|key| !key.is_empty());
            let values = [
                Value::Text(entry.entry_id.to_string()),
                Value::Text(entry.global_position_id.to_string()),
                Value::Text(entry.product_type.as_str().to_owned()),
                Value::Integer(i64::from(track_ticker)),
                data.tracker_key.clone().map_or(Value::Null, Value::Text),
                Value::Integer(i64::from(data.track)),
                data.tracking_ref_outstanding
                    .map_or(Value::Null, |amount| Value::Text(amount.to_string())),
                data.tracking_ref_date
                    .map_or(Value::Null, |date| Value::Text(date.to_string())),
            ];
            self.database
                .execute(INSERT, rusqlite::params_from_iter(values))
                .map_err(failed)?;
        }
        Ok(())
    }

    fn delete_by_position_id(&self, global_position_id: Uuid) -> Result<(), ReadError> {
        self.database
            .execute(
                "DELETE FROM manual_position_data WHERE global_position_id = ?",
                [global_position_id.to_string()],
            )
            .map_err(failed)?;
        Ok(())
    }

    fn get_trackable(&self) -> Result<Vec<ManualPositionData>, ReadError> {
        self.rows(GET_TRACKABLE, |columns| {
            Ok(ManualEntryData {
                tracker_key: columns.string("tracker_key")?,
                ..ManualEntryData::default()
            })
        })
    }

    fn get_trackable_loans(&self) -> Result<Vec<ManualPositionData>, ReadError> {
        self.rows(GET_TRACKABLE_LOANS, |columns| {
            let outstanding = match columns.truthy_text("tracking_ref_outstanding")? {
                Some(text) => Some(parse_amount(text, "tracking_ref_outstanding")?),
                None => None,
            };
            // `date.fromisoformat(...)`, whose forms beyond `YYYY-MM-DD` go to Python.
            let date = match columns.truthy_text("tracking_ref_date")? {
                Some(text) => Some(iso_date(text).ok_or_else(|| unreadable("tracking_ref_date"))?),
                None => None,
            };
            Ok(ManualEntryData {
                tracker_key: None,
                track: true,
                tracking_ref_outstanding: outstanding,
                tracking_ref_date: date,
            })
        })
    }
}
