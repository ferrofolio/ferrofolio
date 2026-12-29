//! Small helpers shared by the route modules.

use chrono::{Datelike, NaiveDate};
use rust_decimal::Decimal;
use serde::Serialize;
use serde::de::DeserializeOwned;
use uuid::Uuid;

use crate::error::{ApiResult, AppError};

/// Current time in unix seconds.
pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// A unit-like enum as the snake_case string serde gives it, for storage.
pub fn to_db<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(s)) => s,
        other => unreachable!("not a string enum: {other:?}"),
    }
}

/// Reads back a value stored with [`to_db`].
pub fn from_db<T: DeserializeOwned>(s: &str) -> anyhow::Result<T> {
    serde_json::from_value(serde_json::Value::String(s.to_owned()))
        .map_err(|e| anyhow::anyhow!("unexpected value {s:?} in database: {e}"))
}

pub fn parse_uuid(s: &str) -> anyhow::Result<Uuid> {
    Uuid::parse_str(s).map_err(|e| anyhow::anyhow!("invalid id {s:?} in database: {e}"))
}

/// Largest quantity, price or amount (10^14): beyond anything real, and small
/// enough that quantity × price fits, and so does any sum of amounts.
pub const MAX_FIGURE: Decimal = Decimal::from_parts(276_447_232, 23_283, 0, false, 0);

pub fn check_figure(field: &str, value: Decimal) -> ApiResult<Decimal> {
    if value.abs() > MAX_FIGURE {
        return Err(AppError::invalid(format!("{field} is too large")));
    }
    Ok(value)
}

/// Whether a day can be meant. A date field makes the year 26 out of
/// `28.12.26`, and a chart from there on would show nothing else.
pub fn is_plausible(day: NaiveDate) -> bool {
    (1900..=2200).contains(&day.year())
}

/// The day of a request, today if it names none.
pub fn day_or_today(day: Option<NaiveDate>) -> ApiResult<NaiveDate> {
    let day = day.unwrap_or_else(|| chrono::Utc::now().date_naive());
    if !is_plausible(day) {
        return Err(AppError::invalid("dates must be between 1900 and 2200"));
    }
    Ok(day)
}

/// Trims a required name and checks its length.
pub fn clean_name(field: &str, value: &str, max: usize) -> ApiResult<String> {
    let value = value.trim();
    if value.is_empty() {
        return Err(AppError::invalid(format!("{field} must not be empty")));
    }
    if value.chars().count() > max {
        return Err(AppError::invalid(format!(
            "{field} is longer than {max} characters"
        )));
    }
    Ok(value.to_owned())
}

/// Trims an optional text field; empty becomes `None`.
pub fn clean_optional(field: &str, value: Option<&str>, max: usize) -> ApiResult<Option<String>> {
    match value.map(str::trim).filter(|v| !v.is_empty()) {
        None => Ok(None),
        Some(v) => clean_name(field, v, max).map(Some),
    }
}
