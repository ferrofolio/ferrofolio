use std::str::FromStr;

use anyhow::Context;
use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode};

use crate::Config;

/// Opens the database (creating it and its directory if needed) and applies
/// migrations.
pub async fn connect(config: &Config) -> anyhow::Result<SqlitePool> {
    let options = match &config.database_url {
        Some(url) => {
            SqliteConnectOptions::from_str(url).with_context(|| format!("invalid database URL {url}"))?
        }
        // Set the path directly so directory names need no URL encoding.
        None => SqliteConnectOptions::new().filename(config.data_dir.join("ferrofolio.db")),
    };
    // Use the decoded filename; in-memory databases have no parent directory.
    if let Some(dir) = options.get_filename().parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    let options = options
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .foreign_keys(true);
    let pool = SqlitePool::connect_with(options)
        .await
        .context("cannot open database")?;
    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .context("database migration failed")?;
    Ok(pool)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn creates_the_data_directory_even_with_url_characters_in_its_name() {
        let base = std::env::temp_dir().join(format!("ferrofolio-db-{}", std::process::id()));
        let dir = base.join("data?archive #1");
        let dir_str = dir.to_str().unwrap().to_owned();
        let config = Config::from_lookup(|k| (k == "FERROFOLIO_DATA_DIR").then(|| dir_str.clone())).unwrap();
        connect(&config).await.unwrap();
        assert!(dir.join("ferrofolio.db").exists());
        std::fs::remove_dir_all(base).unwrap();
    }

    /// Endpoints that combine several reads (a position with its ledger)
    /// rely on this: every read of one transaction sees the same snapshot,
    /// even when another connection commits in between.
    #[tokio::test]
    async fn reads_in_one_transaction_share_a_snapshot() {
        let base = std::env::temp_dir().join(format!("ferrofolio-snapshot-{}", std::process::id()));
        let dir_str = base.to_str().unwrap().to_owned();
        let config = Config::from_lookup(|k| (k == "FERROFOLIO_DATA_DIR").then(|| dir_str.clone())).unwrap();
        let pool = connect(&config).await.unwrap();
        sqlx::query("CREATE TABLE snapshot_probe (n INTEGER NOT NULL)")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO snapshot_probe (n) VALUES (10)")
            .execute(&pool)
            .await
            .unwrap();

        let mut tx = pool.begin().await.unwrap();
        let read = "SELECT n FROM snapshot_probe";
        let before: i64 = sqlx::query_scalar(read).fetch_one(&mut *tx).await.unwrap();
        sqlx::query("UPDATE snapshot_probe SET n = 0")
            .execute(&pool)
            .await
            .unwrap();
        let during: i64 = sqlx::query_scalar(read).fetch_one(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        let after: i64 = sqlx::query_scalar(read).fetch_one(&pool).await.unwrap();

        assert_eq!((before, during, after), (10, 10, 0));
        pool.close().await;
        std::fs::remove_dir_all(base).unwrap();
    }
}
