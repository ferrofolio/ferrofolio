// SPDX-License-Identifier: AGPL-3.0-only

//! Calendar arithmetic with the semantics of Python's `dateutil.relativedelta`,
//! which the Python backend uses for schedules.

use jiff::Span;
pub use jiff::civil::Date;

/// `date + relativedelta(months=months)`: moves by calendar months and clamps the
/// day to the end of the target month (31 January plus one month is 28 or 29 February).
///
/// Returns `None` outside the supported date range.
pub fn add_months(date: Date, months: i64) -> Option<Date> {
    if !in_python_range(&date) {
        return None;
    }
    let span = Span::new().try_months(months).ok()?;
    date.checked_add(span).ok().filter(in_python_range)
}

/// Python's `date` starts at 1 January of year 1; jiff goes further back.
fn in_python_range(date: &Date) -> bool {
    date.year() >= 1
}

/// `date + relativedelta(years=years)`.
pub fn add_years(date: Date, years: i64) -> Option<Date> {
    add_months(date, years.checked_mul(12)?)
}

/// `date + relativedelta(days=days)`.
pub fn add_days(date: Date, days: i64) -> Option<Date> {
    if !in_python_range(&date) {
        return None;
    }
    let span = Span::new().try_days(days).ok()?;
    date.checked_add(span).ok().filter(in_python_range)
}

/// `(later - earlier).days`: the days from `earlier` to `later`, negative when
/// `later` is before it.
pub fn days_between(later: Date, earlier: Date) -> i64 {
    later
        .since(earlier)
        .map_or(0, |span| i64::from(span.get_days()))
}

/// The calendar distance `relativedelta(later, earlier)` for `later >= earlier`,
/// expressed as whole months plus remaining days.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonthsAndDays {
    pub months: i64,
    pub days: i64,
}

/// `relativedelta(later, earlier)` for `later >= earlier`.
///
/// Follows dateutil: start from the difference of the year and month fields and step
/// back while `earlier` plus that many months lies after `later`. Returns `None` when
/// `later` is before `earlier` or a date leaves the supported range.
pub fn months_and_days_between(later: Date, earlier: Date) -> Option<MonthsAndDays> {
    if later < earlier || !in_python_range(&later) || !in_python_range(&earlier) {
        return None;
    }
    let mut months = (i64::from(later.year()) - i64::from(earlier.year())) * 12
        + (i64::from(later.month()) - i64::from(earlier.month()));
    let mut shifted = add_months(earlier, months)?;
    while later < shifted {
        months -= 1;
        shifted = add_months(earlier, months)?;
    }
    let days = i64::from(later.since(shifted).ok()?.get_days());
    Some(MonthsAndDays { months, days })
}

/// `date.fromisoformat(text)` for the formats Python accepts for dates:
/// `YYYY-MM-DD`, `YYYYMMDD`, `YYYY-Www`, `YYYYWww`, `YYYY-Www-D` and `YYYYWwwD`.
///
/// A well-formed calendar date that does not exist fails with the message of
/// Python's `date` constructor, everything else as an invalid isoformat string.
pub fn iso_date(text: &str) -> Result<Date, String> {
    let invalid = || {
        format!(
            "Invalid isoformat string: {}",
            crate::pyrepr::repr_str(text)
        )
    };
    let bytes = text.as_bytes();
    let number = |range: std::ops::Range<usize>| -> Option<u32> {
        let part = text.get(range)?;
        part.bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| part.parse().ok())?
    };
    let dash = |index: usize| bytes.get(index) == Some(&b'-');
    let week_marker = |index: usize| bytes.get(index) == Some(&b'W');
    match bytes.len() {
        10 if dash(4) && dash(7) => {
            calendar_date(number(0..4), number(5..7), number(8..10)).ok_or_else(invalid)?
        }
        // CPython 3.15 reads a ten-character compact date from its first eight
        // characters and ignores the rest ("20240101xx" is 1 January 2024).
        8 | 10 if !dash(4) && !week_marker(4) => {
            calendar_date(number(0..4), number(4..6), number(6..8)).ok_or_else(invalid)?
        }
        10 if dash(4) && week_marker(5) && dash(8) => {
            week_date(number(0..4), number(6..8), number(9..10)).ok_or_else(invalid)?
        }
        8 if dash(4) && week_marker(5) => {
            week_date(number(0..4), number(6..8), Some(1)).ok_or_else(invalid)?
        }
        // The same quirk for compact week dates: "2025W011xx" is 30 December 2024.
        // CPython counts the UTF-8 bytes, so "2025W011é" has ten as well.
        8 | 10 if week_marker(4) => {
            week_date(number(0..4), number(5..7), number(7..8)).ok_or_else(invalid)?
        }
        7 if week_marker(4) => {
            week_date(number(0..4), number(5..7), Some(1)).ok_or_else(invalid)?
        }
        _ => Err(invalid()),
    }
}

/// A calendar date with the range checks of Python's `date(year, month, day)`.
/// `None` when a component is not a number.
fn calendar_date(
    year: Option<u32>,
    month: Option<u32>,
    day: Option<u32>,
) -> Option<Result<Date, String>> {
    let (year, month, day) = (year?, month?, day?);
    if !(1..=9999).contains(&year) {
        return Some(Err(format!("year must be in 1..9999, not {year}")));
    }
    if !(1..=12).contains(&month) {
        return Some(Err(format!("month must be in 1..12, not {month}")));
    }
    let year_number = i16::try_from(year).ok()?;
    let month_number = i8::try_from(month).ok()?;
    let days_in_month = Date::new(year_number, month_number, 1)
        .ok()?
        .days_in_month();
    let date = i8::try_from(day)
        .ok()
        .and_then(|day| Date::new(year_number, month_number, day).ok());
    Some(date.ok_or_else(|| {
        format!("day {day} must be in range 1..{days_in_month} for month {month} in year {year}")
    }))
}

/// An ISO week date; `None` when the week or weekday does not exist or a part is not
/// a number. A date after 9999-12-31 fails like Python's `date` constructor.
fn week_date(
    year: Option<u32>,
    week: Option<u32>,
    weekday: Option<u32>,
) -> Option<Result<Date, String>> {
    let weekday = match weekday? {
        1 => jiff::civil::Weekday::Monday,
        2 => jiff::civil::Weekday::Tuesday,
        3 => jiff::civil::Weekday::Wednesday,
        4 => jiff::civil::Weekday::Thursday,
        5 => jiff::civil::Weekday::Friday,
        6 => jiff::civil::Weekday::Saturday,
        7 => jiff::civil::Weekday::Sunday,
        _ => return None,
    };
    let year = i16::try_from(year?).ok()?;
    let week = i8::try_from(week?).ok()?;
    match jiff::civil::ISOWeekDate::new(year, week, weekday) {
        Ok(date) => {
            Some(Ok(date.date())).filter(|date| date.as_ref().is_ok_and(|date| date.year() >= 1))
        }
        // The week exists, but this day of it falls into year 10000.
        Err(_)
            if year == 9999
                && jiff::civil::ISOWeekDate::new(year, week, jiff::civil::Weekday::Monday)
                    .is_ok() =>
        {
            Some(Err("year must be in 1..9999, not 10000".to_owned()))
        }
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(value: &str) -> Date {
        value.parse().unwrap()
    }

    #[test]
    fn adding_months_clamps_to_month_end() {
        assert_eq!(add_months(date("2025-01-31"), 1), Some(date("2025-02-28")));
        assert_eq!(add_months(date("2024-01-31"), 1), Some(date("2024-02-29")));
        assert_eq!(add_months(date("2024-03-31"), -1), Some(date("2024-02-29")));
        assert_eq!(add_years(date("2024-02-29"), 1), Some(date("2025-02-28")));
        assert_eq!(add_days(date("2024-02-28"), 2), Some(date("2024-03-01")));
        assert_eq!(add_days(date("2024-03-01"), -1), Some(date("2024-02-29")));
        assert_eq!(add_years(date("9999-01-01"), 1), None);
        assert_eq!(add_days(date("0001-01-01"), -1), None);
        assert_eq!(add_months(date("0001-01-31"), -1), None);
        // A date before year 1 is outside Python's range even when the result is not.
        assert_eq!(add_days(date("0000-12-31"), 1), None);
        assert_eq!(add_months(date("0000-12-31"), 1), None);
        assert_eq!(
            months_and_days_between(date("0001-01-31"), date("0000-12-31")),
            None
        );
        assert_eq!(add_days(date("0001-01-02"), -1), Some(date("0001-01-01")));
    }

    #[test]
    fn months_between_follows_dateutil() {
        let between = |later, earlier| months_and_days_between(date(later), date(earlier)).unwrap();
        assert_eq!(
            between("2025-03-15", "2025-01-15"),
            MonthsAndDays { months: 2, days: 0 }
        );
        assert_eq!(
            between("2025-03-14", "2025-01-15"),
            MonthsAndDays {
                months: 1,
                days: 27
            }
        );
        // 31 January plus one month is 28 February, so a full month has passed.
        assert_eq!(
            between("2025-02-28", "2025-01-31"),
            MonthsAndDays { months: 1, days: 0 }
        );
        assert_eq!(
            between("2025-03-30", "2025-01-31"),
            MonthsAndDays {
                months: 1,
                days: 30
            }
        );
        assert_eq!(
            between("2027-01-01", "2025-01-01"),
            MonthsAndDays {
                months: 24,
                days: 0
            }
        );
        assert_eq!(
            between("2025-01-01", "2025-01-01"),
            MonthsAndDays { months: 0, days: 0 }
        );
        assert_eq!(
            months_and_days_between(date("2025-01-01"), date("2025-01-02")),
            None
        );
    }
}
