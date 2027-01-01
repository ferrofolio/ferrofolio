//! Small helpers shared by the route modules.

use chrono::{DateTime, Datelike, Duration, NaiveDate, SecondsFormat, SubsecRound, Utc};
use rust_decimal::Decimal;
use serde::Serialize;
use serde::de::DeserializeOwned;
use sqlx::encode::IsNull;
use sqlx::error::BoxDynError;
use sqlx::{Database, Decode, Encode, Sqlite, Type};
use uuid::Uuid;

use crate::error::{ApiResult, AppError};

/// A time as the database stores it: `2026-12-31T15:34:58.823Z`. The fixed
/// width makes the text sort like the times.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Timestamp(DateTime<Utc>);

impl Timestamp {
    /// The last second whose year has four digits.
    const MAX_SECS: i64 = 253_402_300_799;

    pub fn now() -> Self {
        Utc::now().into()
    }

    /// Stops at the first and last time that can be stored.
    pub fn plus_secs(self, secs: i64) -> Self {
        let secs = self.0.timestamp().saturating_add(secs).clamp(0, Self::MAX_SECS);
        DateTime::from_timestamp(secs, self.0.timestamp_subsec_nanos())
            .unwrap_or(self.0)
            .into()
    }

    pub fn secs_since(self, earlier: Self) -> i64 {
        (self.0 - earlier.0).num_seconds()
    }
}

impl From<DateTime<Utc>> for Timestamp {
    fn from(time: DateTime<Utc>) -> Self {
        let last = DateTime::from_timestamp(Self::MAX_SECS, 0).unwrap_or(DateTime::UNIX_EPOCH);
        Self(
            time.clamp(DateTime::UNIX_EPOCH, last + Duration::milliseconds(999))
                .trunc_subsecs(3),
        )
    }
}

impl From<Timestamp> for DateTime<Utc> {
    fn from(time: Timestamp) -> Self {
        time.0
    }
}

impl Type<Sqlite> for Timestamp {
    fn type_info() -> <Sqlite as Database>::TypeInfo {
        <String as Type<Sqlite>>::type_info()
    }
}

impl Encode<'_, Sqlite> for Timestamp {
    fn encode_by_ref(&self, buf: &mut <Sqlite as Database>::ArgumentBuffer) -> Result<IsNull, BoxDynError> {
        self.0.to_rfc3339_opts(SecondsFormat::Millis, true).encode(buf)
    }
}

impl<'r> Decode<'r, Sqlite> for Timestamp {
    fn decode(value: <Sqlite as Database>::ValueRef<'r>) -> Result<Self, BoxDynError> {
        Ok(DateTime::parse_from_rfc3339(<&str>::decode(value)?)?
            .to_utc()
            .into())
    }
}

/// An amount, quantity, price or rate as the database stores it: `1234.5`,
/// without trailing zeros.
pub fn decimal_to_db(value: Decimal) -> String {
    value.normalize().to_string()
}

/// A day as the database stores it: `2026-12-31`.
pub fn day_to_db(day: NaiveDate) -> String {
    day.format("%Y-%m-%d").to_string()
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

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::dec;

    #[test]
    fn decimals_are_stored_without_trailing_zeros() {
        for (value, stored) in [
            (dec!(1500.00), "1500"),
            (dec!(1234.50), "1234.5"),
            (dec!(100), "100"),
            (dec!(-0.00), "0"),
            (dec!(0.00000001), "0.00000001"),
        ] {
            assert_eq!(decimal_to_db(value), stored);
        }
    }

    #[test]
    fn times_stay_within_what_can_be_stored() {
        let now = Timestamp::now();
        assert_eq!(now.plus_secs(90).secs_since(now), 90);
        let year = |t: Timestamp| DateTime::<Utc>::from(t).year();
        assert_eq!(year(now.plus_secs(i64::MAX)), 9999);
        assert_eq!(year(now.plus_secs(i64::MIN)), 1970);
        assert_eq!(year(DateTime::<Utc>::MAX_UTC.into()), 9999);
        assert!(now.plus_secs(i64::MAX) >= now.plus_secs(i64::MAX).plus_secs(1));
    }

    #[tokio::test]
    async fn times_are_stored_as_text_and_read_back() {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let now = Timestamp::now();
        let (text, back): (String, Timestamp) = sqlx::query_as("SELECT ?1, ?1")
            .bind(now)
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(text.len(), "2026-12-31T15:34:58.823Z".len());
        assert!(text.ends_with('Z'), "{text}");
        assert_eq!(back, now);
    }
}
