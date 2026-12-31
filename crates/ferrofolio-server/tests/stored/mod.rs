//! Checks that every value in the database has the one form of its kind.

use sqlx::SqlitePool;

#[derive(Debug, Clone, Copy)]
enum Form {
    /// `2026-12-31T15:34:58.823Z`
    Time,
    /// `2026-12-31`
    Day,
    /// `1234.5`: no exponent, no grouping, no trailing zeros.
    Decimal,
    /// ISO 4217: `EUR`
    Currency,
    /// Hyphenated, lower case.
    Uuid,
    Integer,
    Text,
}

fn form(table: &str, column: &str) -> Form {
    match (table, column) {
        (_, "time" | "last_attempt" | "last_success" | "valid_until" | "paused_until") => Form::Time,
        (
            _,
            "day"
            | "as_of"
            | "price_as_of"
            | "start_date"
            | "interest_booked_until"
            | "covers_from"
            | "covers_to"
            | "synced_until"
            | "not_before"
            | "history_from",
        ) => Form::Day,
        (
            _,
            "amount" | "quantity" | "cost_basis" | "price" | "fees" | "taxes" | "target_amount"
            | "interest_rate" | "rate" | "close" | "open" | "high" | "low" | "volume",
        ) => Form::Decimal,
        (_, "currency" | "base_currency" | "target_currency") => Form::Currency,
        // Named by others.
        (_, "external_id" | "passkey_id" | "app_id" | "session_id") => Form::Text,
        (_, "id" | "created_by" | "used_by" | "invited_by") => Form::Uuid,
        (
            _,
            "is_admin" | "admin_via_oidc" | "admin" | "archived" | "interest_auto" | "day_of_month"
            | "active" | "history_loaded" | "errors" | "balance_applied" | "history_done"
            | "history_complete" | "priority" | "position" | "weight",
        ) => Form::Integer,
        (_, c) if c.ends_with("_at") => Form::Time,
        (_, c) if c.ends_with("_id") => Form::Uuid,
        (
            _,
            "username" | "display_name" | "status" | "kind" | "password_hash" | "passkey" | "oidc_issuer"
            | "oidc_subject" | "label" | "name" | "role" | "token_hash" | "user_agent" | "note"
            | "institution" | "iban" | "interest_interval" | "goal_weighting" | "source" | "isin" | "symbol"
            | "asset_class" | "price_mode" | "interval" | "key" | "provider_symbols" | "last_error"
            | "last_source" | "counterparty" | "private_key" | "environment" | "redirect_urls" | "provider"
            | "bank_name" | "bank_country" | "state_hash" | "return_to" | "psu_headers" | "uid",
        ) => Form::Text,
        _ => panic!("{table}.{column} is new: say here in which form it is stored"),
    }
}

fn fits(form: Form, value: &str) -> bool {
    match form {
        Form::Time => chrono::DateTime::parse_from_rfc3339(value)
            .is_ok_and(|t| t.to_utc().to_rfc3339_opts(chrono::SecondsFormat::Millis, true) == value),
        Form::Day => {
            chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").is_ok_and(|d| d.to_string() == value)
        }
        Form::Decimal => value
            .parse::<rust_decimal::Decimal>()
            .is_ok_and(|d| d.normalize().to_string() == value),
        Form::Currency => value.len() == 3 && value.bytes().all(|b| b.is_ascii_uppercase()),
        Form::Uuid => uuid::Uuid::parse_str(value).is_ok_and(|u| u.to_string() == value),
        Form::Integer | Form::Text => true,
    }
}

/// Panics if a value is stored in another form than its column has, or if one
/// of `tables` has none to check.
pub async fn assert_uniform(db: &SqlitePool, tables: &[&str]) {
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master
         WHERE type = 'table' AND name NOT LIKE 'sqlite%' AND name <> '_sqlx_migrations'",
    )
    .fetch_all(db)
    .await
    .unwrap();
    for table in &names {
        let columns: Vec<(String, String)> = sqlx::query_as("SELECT name, type FROM pragma_table_info(?)")
            .bind(table)
            .fetch_all(db)
            .await
            .unwrap();
        let mut checked = 0;
        for (column, declared) in columns {
            let form = form(table, &column);
            let expected = if matches!(form, Form::Integer) {
                "INTEGER"
            } else {
                "TEXT"
            };
            assert_eq!(declared, expected, "{table}.{column}");
            let values: Vec<(String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "SELECT typeof(\"{column}\"), CAST(\"{column}\" AS TEXT) FROM \"{table}\"
                 WHERE \"{column}\" IS NOT NULL"
            )))
            .fetch_all(db)
            .await
            .unwrap();
            for (stored, value) in values {
                assert_eq!(stored, expected.to_lowercase(), "{table}.{column}: {value}");
                assert!(
                    fits(form, &value),
                    "{table}.{column}: {value:?} is not stored as {form:?}"
                );
                checked += 1;
            }
        }
        assert!(
            checked > 0 || !tables.contains(&table.as_str()),
            "{table} is empty, so its values were not checked"
        );
    }
}
