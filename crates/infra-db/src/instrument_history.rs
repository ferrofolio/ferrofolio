// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/infrastructure/repository/instrument_history/
//! instrument_price_history_repository.py`: the instrument prices, splits,
//! resolved symbols, days without prices and instruments without any that the
//! gains timeline caches. Every statement is Python's, word for word; every write
//! is a transaction of its own that does not record a change of the data
//! (`tx(skip_last_update=True)`). A write that finds Python holding the lock
//! leaves the request to Python, as every other write of Rust does.

use std::collections::BTreeSet;

use core_app::ports::{IdGenerator, InstrumentPriceHistoryPort, ReadError};
use core_domain::Dezimal;
use core_domain::dates::Date;
use core_domain::instrument::{InstrumentPricePoint, InstrumentSplit};

use crate::Database;
use crate::columns::sqlite;
use crate::write::Write;

const GET_HISTORY: &str = "SELECT date, price, currency FROM instrument_price_history \
    WHERE instrument_key = ? AND date >= ? AND date <= ? ORDER BY date ASC";
const UPSERT: &str = "INSERT INTO instrument_price_history \
    (id, instrument_key, date, price, currency, source, created_at) \
    VALUES (?, ?, ?, ?, ?, ?, CURRENT_TIMESTAMP) \
    ON CONFLICT (instrument_key, date) DO UPDATE SET \
    price = excluded.price, currency = excluded.currency, \
    source = excluded.source";
const COVERED: &str = "SELECT MIN(date) AS first_day, MAX(date) AS last_day \
    FROM instrument_price_history WHERE instrument_key = ?";
const RESOLVED: &str = "SELECT symbol, source FROM instrument_symbol_map WHERE instrument_key = ?";
const SAVE_RESOLVED: &str = "INSERT INTO instrument_symbol_map \
    (id, instrument_key, symbol, source, resolved_at) \
    VALUES (?, ?, ?, ?, CURRENT_TIMESTAMP) \
    ON CONFLICT (instrument_key) DO UPDATE SET \
    symbol = excluded.symbol, source = excluded.source, \
    resolved_at = CURRENT_TIMESTAMP";
const GET_SPLITS: &str = "SELECT date, ratio FROM instrument_split_cache \
    WHERE instrument_key = ? ORDER BY date ASC";
const SAVE_SPLIT: &str = "INSERT INTO instrument_split_cache \
    (id, instrument_key, date, ratio) VALUES (?, ?, ?, ?) \
    ON CONFLICT (instrument_key, date) DO UPDATE SET ratio = excluded.ratio";
const IS_CHECKED: &str = "SELECT 1 FROM instrument_split_checked WHERE instrument_key = ? \
    AND checked_at >= datetime('now', '-7 days')";
/// Past splits do not change, so a contiguous earlier check stays valid.
const CONTIGUOUS: &str = "excluded.checked_from IS NOT NULL AND excluded.checked_to IS NOT NULL \
    AND instrument_split_checked.checked_from IS NOT NULL \
    AND instrument_split_checked.checked_to IS NOT NULL \
    AND excluded.checked_from \
    <= date(instrument_split_checked.checked_to, '+1 day') \
    AND instrument_split_checked.checked_from \
    <= date(excluded.checked_to, '+1 day')";
const GAP_DAYS: &str = "SELECT gap_date FROM instrument_price_gap \
    WHERE instrument_key = ? AND gap_date >= ? AND gap_date <= ?";
const MARK_GAP: &str = "INSERT INTO instrument_price_gap (id, instrument_key, gap_date) \
    VALUES (?, ?, ?) \
    ON CONFLICT (instrument_key, gap_date) DO NOTHING";
const IS_NO_RESULT: &str = "SELECT 1 FROM instrument_no_result WHERE instrument_key = ?";
const MARK_NO_RESULT: &str = "INSERT INTO instrument_no_result (id, instrument_key, marked_at) \
    VALUES (?, ?, CURRENT_TIMESTAMP) \
    ON CONFLICT (instrument_key) DO NOTHING";

/// `InstrumentPriceHistorySQLRepository`, for one request.
#[derive(Debug)]
pub struct InstrumentHistoryRepository<'a> {
    database: &'a Database,
    ids: &'a dyn IdGenerator,
}

/// `date.fromisoformat` of a stored day, in the form Python writes it.
fn day(text: &str) -> Result<Date, ReadError> {
    if text.len() != 10 {
        return Err(ReadError::Unreadable(
            "an instrument history date".to_owned(),
        ));
    }
    text.parse()
        .map_err(|_| ReadError::Unreadable("an instrument history date".to_owned()))
}

fn amount(text: &str) -> Result<Dezimal, ReadError> {
    Dezimal::from_python_str(text)
        .map_err(|_| ReadError::Unreadable("an instrument history amount".to_owned()))
}

impl<'a> InstrumentHistoryRepository<'a> {
    pub fn new(database: &'a Database, ids: &'a dyn IdGenerator) -> Self {
        InstrumentHistoryRepository { database, ids }
    }

    fn id(&self) -> Result<String, ReadError> {
        self.ids
            .uuid4()
            .map(|id| id.to_string())
            .map_err(ReadError::Failed)
    }

    /// One transaction without a change of the data version.
    fn write(
        &self,
        work: impl FnOnce(&Database) -> Result<(), ReadError>,
    ) -> Result<(), ReadError> {
        self.database
            .write("", |database| {
                work(database).map(|()| Write::CommitUnversioned(()))
            })
            .map_err(|error| ReadError::Unreadable(format!("a write that did not run: {error}")))?
    }

    fn texts(
        &self,
        sql: &str,
        params: impl rusqlite::Params,
    ) -> Result<Vec<Vec<Option<String>>>, ReadError> {
        let mut statement = self.database.connection.prepare(sql).map_err(sqlite)?;
        let columns = statement.column_count();
        let mut rows = statement.query(params).map_err(sqlite)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            let mut values = Vec::with_capacity(columns);
            for index in 0..columns {
                let value: rusqlite::types::Value = row.get(index).map_err(sqlite)?;
                values.push(match value {
                    rusqlite::types::Value::Null => None,
                    rusqlite::types::Value::Text(text) => Some(text),
                    rusqlite::types::Value::Integer(number) => Some(number.to_string()),
                    _ => {
                        return Err(ReadError::Unreadable(
                            "an instrument history column".to_owned(),
                        ));
                    }
                });
            }
            out.push(values);
        }
        Ok(out)
    }
}

fn text(row: &[Option<String>], index: usize) -> Result<&str, ReadError> {
    row.get(index)
        .and_then(Option::as_deref)
        .ok_or_else(|| ReadError::Unreadable("an instrument history column".to_owned()))
}

impl InstrumentPriceHistoryPort for InstrumentHistoryRepository<'_> {
    fn get_history(
        &self,
        instrument_key: &str,
        from_date: Date,
        to_date: Date,
    ) -> Result<Vec<InstrumentPricePoint>, ReadError> {
        let rows = self.texts(
            GET_HISTORY,
            (instrument_key, from_date.to_string(), to_date.to_string()),
        )?;
        rows.iter()
            .map(|row| {
                Ok(InstrumentPricePoint {
                    date: day(text(row, 0)?)?,
                    price: amount(text(row, 1)?)?,
                    currency: text(row, 2)?.to_owned(),
                })
            })
            .collect()
    }

    fn upsert(
        &self,
        instrument_key: &str,
        points: &[InstrumentPricePoint],
        source: &str,
    ) -> Result<(), ReadError> {
        if points.is_empty() {
            return Ok(());
        }
        let ids = points
            .iter()
            .map(|_| self.id())
            .collect::<Result<Vec<_>, _>>()?;
        self.write(|database| {
            for (point, id) in points.iter().zip(ids) {
                database
                    .execute(
                        UPSERT,
                        (
                            id,
                            instrument_key,
                            point.date.to_string(),
                            point.price.to_string(),
                            point.currency.as_str(),
                            source,
                        ),
                    )
                    .map_err(sqlite)?;
            }
            Ok(())
        })
    }

    fn get_covered_range(&self, instrument_key: &str) -> Result<Option<(Date, Date)>, ReadError> {
        let rows = self.texts(COVERED, [instrument_key])?;
        let Some(row) = rows.first() else {
            return Ok(None);
        };
        if row.first().is_none_or(Option::is_none) {
            return Ok(None);
        }
        Ok(Some((day(text(row, 0)?)?, day(text(row, 1)?)?)))
    }

    fn get_resolved_symbol(
        &self,
        instrument_key: &str,
    ) -> Result<Option<(String, String)>, ReadError> {
        let rows = self.texts(RESOLVED, [instrument_key])?;
        let Some(row) = rows.first() else {
            return Ok(None);
        };
        Ok(Some((text(row, 0)?.to_owned(), text(row, 1)?.to_owned())))
    }

    fn save_resolved_symbol(
        &self,
        instrument_key: &str,
        symbol: &str,
        source: &str,
    ) -> Result<(), ReadError> {
        let id = self.id()?;
        self.write(|database| {
            database
                .execute(SAVE_RESOLVED, (id, instrument_key, symbol, source))
                .map_err(sqlite)?;
            Ok(())
        })
    }

    fn get_splits(&self, instrument_key: &str) -> Result<Vec<InstrumentSplit>, ReadError> {
        let rows = self.texts(GET_SPLITS, [instrument_key])?;
        rows.iter()
            .map(|row| {
                Ok(InstrumentSplit {
                    date: day(text(row, 0)?)?,
                    ratio: amount(text(row, 1)?)?,
                })
            })
            .collect()
    }

    fn save_splits(
        &self,
        instrument_key: &str,
        splits: &[InstrumentSplit],
    ) -> Result<(), ReadError> {
        let ids = splits
            .iter()
            .map(|_| self.id())
            .collect::<Result<Vec<_>, _>>()?;
        self.write(|database| {
            for (split, id) in splits.iter().zip(ids) {
                database
                    .execute(
                        SAVE_SPLIT,
                        (
                            id,
                            instrument_key,
                            split.date.to_string(),
                            split.ratio.to_string(),
                        ),
                    )
                    .map_err(sqlite)?;
            }
            Ok(())
        })
    }

    fn is_splits_checked(
        &self,
        instrument_key: &str,
        from_date: Option<Date>,
        to_date: Option<Date>,
    ) -> Result<bool, ReadError> {
        let mut sql = IS_CHECKED.to_owned();
        let mut params: Vec<String> = vec![instrument_key.to_owned()];
        if let Some(from) = from_date {
            sql.push_str(" AND checked_from <= ?");
            params.push(from.to_string());
        }
        if let Some(to) = to_date {
            sql.push_str(" AND checked_to >= ?");
            params.push(to.to_string());
        }
        Ok(!self
            .texts(&sql, rusqlite::params_from_iter(params.iter()))?
            .is_empty())
    }

    fn mark_splits_checked(
        &self,
        instrument_key: &str,
        from_date: Option<Date>,
        to_date: Option<Date>,
    ) -> Result<(), ReadError> {
        let sql = format!(
            "INSERT INTO instrument_split_checked \
             (id, instrument_key, checked_at, checked_from, checked_to) \
             VALUES (?, ?, CURRENT_TIMESTAMP, ?, ?) \
             ON CONFLICT (instrument_key) DO UPDATE SET \
             checked_at = CURRENT_TIMESTAMP, \
             checked_from = CASE WHEN {CONTIGUOUS} \
             THEN MIN(instrument_split_checked.checked_from, excluded.checked_from) \
             ELSE excluded.checked_from END, \
             checked_to = CASE WHEN {CONTIGUOUS} \
             THEN MAX(instrument_split_checked.checked_to, excluded.checked_to) \
             ELSE excluded.checked_to END"
        );
        let id = self.id()?;
        self.write(|database| {
            database
                .execute(
                    &sql,
                    (
                        id,
                        instrument_key,
                        from_date.map(|day| day.to_string()),
                        to_date.map(|day| day.to_string()),
                    ),
                )
                .map_err(sqlite)?;
            Ok(())
        })
    }

    fn get_empty_gap_days(
        &self,
        instrument_key: &str,
        from_date: Date,
        to_date: Date,
    ) -> Result<BTreeSet<Date>, ReadError> {
        let rows = self.texts(
            GAP_DAYS,
            (instrument_key, from_date.to_string(), to_date.to_string()),
        )?;
        rows.iter().map(|row| day(text(row, 0)?)).collect()
    }

    fn mark_empty_gap_days(&self, instrument_key: &str, days: &[Date]) -> Result<(), ReadError> {
        if days.is_empty() {
            return Ok(());
        }
        let ids = days
            .iter()
            .map(|_| self.id())
            .collect::<Result<Vec<_>, _>>()?;
        self.write(|database| {
            for (day, id) in days.iter().zip(ids) {
                database
                    .execute(MARK_GAP, (id, instrument_key, day.to_string()))
                    .map_err(sqlite)?;
            }
            Ok(())
        })
    }

    fn is_no_result(&self, instrument_key: &str) -> Result<bool, ReadError> {
        Ok(!self.texts(IS_NO_RESULT, [instrument_key])?.is_empty())
    }

    fn mark_no_result(&self, instrument_key: &str) -> Result<(), ReadError> {
        let id = self.id()?;
        self.write(|database| {
            database
                .execute(MARK_NO_RESULT, (id, instrument_key))
                .map_err(sqlite)?;
            Ok(())
        })
    }
}
