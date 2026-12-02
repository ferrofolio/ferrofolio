// SPDX-License-Identifier: AGPL-3.0-only

//! Reading the columns of a row as Python's repositories read them.
//!
//! Python maps a row with `UUID(...)`, `Dezimal(...)`, `datetime.fromisoformat(...)`,
//! enum constructors and pydantic, which fail with `500` on a value they cannot
//! read. Each reader here accepts what Python accepts where Rust reads it the same
//! way, and reports anything else as [`ReadError::Unreadable`], so that the route
//! passes the request on to Python, which answers from the same data. A reason
//! names the column, never the stored value.

use core_app::ports::{PortError, ReadError};
use core_domain::dates::Date;
use core_domain::datetime::DateTime;
use core_domain::{Dezimal, StrEnum, Uuid, pyuuid};
use rusqlite::types::ValueRef;

use crate::read::iso_date;

/// A failure of SQLite itself, which Python answers with `500` as well.
pub(crate) fn sqlite(error: rusqlite::Error) -> ReadError {
    ReadError::Failed(PortError(error.to_string()))
}

/// A column holds a value Rust leaves to Python.
pub(crate) fn unreadable(column: &str) -> ReadError {
    ReadError::Unreadable(column.to_owned())
}

/// The columns of one row, by name. A name that occurs twice reads the first
/// column, as Python's `sqlite3.Row` does.
#[derive(Clone, Copy)]
pub(crate) struct Columns<'r, 's> {
    row: &'r rusqlite::Row<'s>,
}

impl<'r, 's> Columns<'r, 's> {
    pub(crate) fn new(row: &'r rusqlite::Row<'s>) -> Self {
        Columns { row }
    }

    pub(crate) fn value(&self, name: &str) -> Result<ValueRef<'r>, ReadError> {
        self.row.get_ref(name).map_err(sqlite)
    }

    /// A text column, `None` for NULL; any other type is left to Python.
    pub(crate) fn text(&self, name: &str) -> Result<Option<&'r str>, ReadError> {
        match self.value(name)? {
            ValueRef::Null => Ok(None),
            ValueRef::Text(bytes) => std::str::from_utf8(bytes)
                .map(Some)
                .map_err(|_| unreadable(name)),
            _ => Err(unreadable(name)),
        }
    }

    /// A text column that Python reads where a value is required.
    pub(crate) fn required_text(&self, name: &str) -> Result<&'r str, ReadError> {
        self.text(name)?.ok_or_else(|| unreadable(name))
    }

    /// `row[name] or None` for a text: an empty text counts as missing.
    pub(crate) fn truthy_text(&self, name: &str) -> Result<Option<&'r str>, ReadError> {
        Ok(self.text(name)?.filter(|text| !text.is_empty()))
    }

    /// A string field of a pydantic dataclass: a text or `None`.
    pub(crate) fn string(&self, name: &str) -> Result<Option<String>, ReadError> {
        Ok(self.text(name)?.map(str::to_owned))
    }

    /// A required string field of a pydantic dataclass.
    pub(crate) fn required_string(&self, name: &str) -> Result<String, ReadError> {
        Ok(self.required_text(name)?.to_owned())
    }

    /// `UUID(row[name])`.
    pub(crate) fn uuid(&self, name: &str) -> Result<Uuid, ReadError> {
        parse_uuid(self.required_text(name)?, name)
    }

    /// `UUID(row[name]) if row[name] else None`.
    pub(crate) fn truthy_uuid(&self, name: &str) -> Result<Option<Uuid>, ReadError> {
        self.truthy_text(name)?
            .map(|text| parse_uuid(text, name))
            .transpose()
    }

    /// A `UUID` field pydantic reads from the text `str(UUID)` writes; other
    /// spellings are left to Python.
    pub(crate) fn canonical_uuid(&self, name: &str) -> Result<Option<Uuid>, ReadError> {
        match self.text(name)? {
            None => Ok(None),
            Some(text) => {
                let id = Uuid::parse_str(text).map_err(|_| unreadable(name))?;
                if id.to_string() == text {
                    Ok(Some(id))
                } else {
                    Err(unreadable(name))
                }
            }
        }
    }

    /// `Dezimal(row[name])`. A number that a float cannot hold, which Python would
    /// answer as `Infinity` or `NaN`, is left to Python.
    pub(crate) fn amount(&self, name: &str) -> Result<Dezimal, ReadError> {
        parse_amount(self.required_text(name)?, name)
    }

    /// `Dezimal(row[name]) if row[name] else None`.
    pub(crate) fn truthy_amount(&self, name: &str) -> Result<Option<Dezimal>, ReadError> {
        self.truthy_text(name)?
            .map(|text| parse_amount(text, name))
            .transpose()
    }

    /// `Dezimal(row[name]) if row[name] is not None else None`.
    pub(crate) fn optional_amount(&self, name: &str) -> Result<Option<Dezimal>, ReadError> {
        self.text(name)?
            .map(|text| parse_amount(text, name))
            .transpose()
    }

    /// `datetime.fromisoformat(row[name])`.
    pub(crate) fn datetime(&self, name: &str) -> Result<DateTime, ReadError> {
        DateTime::from_isoformat(self.required_text(name)?).map_err(|_| unreadable(name))
    }

    /// `datetime.fromisoformat(row[name]) if row[name] else None`.
    pub(crate) fn truthy_datetime(&self, name: &str) -> Result<Option<DateTime>, ReadError> {
        self.truthy_text(name)?
            .map(|text| DateTime::from_isoformat(text).map_err(|_| unreadable(name)))
            .transpose()
    }

    /// `datetime.fromisoformat(row[name]).date()`.
    pub(crate) fn date_of_datetime(&self, name: &str) -> Result<Date, ReadError> {
        self.datetime(name)?.date().ok_or_else(|| unreadable(name))
    }

    /// `datetime.fromisoformat(row[name]).date() if row[name] else None`.
    pub(crate) fn truthy_date_of_datetime(&self, name: &str) -> Result<Option<Date>, ReadError> {
        self.truthy_datetime(name)?
            .map(|datetime| datetime.date().ok_or_else(|| unreadable(name)))
            .transpose()
    }

    /// `date.fromisoformat(row[name]) if row[name] else None`, for the form
    /// `date.isoformat()` writes; the other forms Python reads go to Python.
    pub(crate) fn truthy_iso_date(&self, name: &str) -> Result<Option<Date>, ReadError> {
        self.truthy_text(name)?
            .map(|text| iso_date(text).ok_or_else(|| unreadable(name)))
            .transpose()
    }

    /// `bool(row[name])`, Python's truth value of the stored value.
    pub(crate) fn truthy(&self, name: &str) -> Result<bool, ReadError> {
        Ok(match self.value(name)? {
            ValueRef::Null => false,
            ValueRef::Integer(value) => value != 0,
            ValueRef::Real(value) => value != 0.0,
            ValueRef::Text(bytes) | ValueRef::Blob(bytes) => !bytes.is_empty(),
        })
    }

    /// Whether the column is NULL.
    pub(crate) fn is_null(&self, name: &str) -> Result<bool, ReadError> {
        Ok(matches!(self.value(name)?, ValueRef::Null))
    }

    /// `SomeEnum(row[name])`, or a pydantic enum field read from a text.
    pub(crate) fn enumeration<E: StrEnum>(&self, name: &str) -> Result<E, ReadError> {
        E::from_value(self.required_text(name)?).ok_or_else(|| unreadable(name))
    }

    /// `SomeEnum(row[name]) if row[name] else None`.
    pub(crate) fn truthy_enumeration<E: StrEnum>(
        &self,
        name: &str,
    ) -> Result<Option<E>, ReadError> {
        self.truthy_text(name)?
            .map(|text| E::from_value(text).ok_or_else(|| unreadable(name)))
            .transpose()
    }
}

/// `UUID(text)`.
pub(crate) fn parse_uuid(text: &str, name: &str) -> Result<Uuid, ReadError> {
    let canonical = pyuuid::parse(text).map_err(|_| unreadable(name))?;
    Uuid::parse_str(&canonical).map_err(|_| unreadable(name))
}

/// `Dezimal(text)` of an amount the API returns as a float.
pub(crate) fn parse_amount(text: &str, name: &str) -> Result<Dezimal, ReadError> {
    match Dezimal::from_python_str(text) {
        Ok(amount) if amount.to_f64_for_api().is_finite() => Ok(amount),
        _ => Err(unreadable(name)),
    }
}
