use std::str::FromStr;

use anyhow::Context;
use sqlx::SqlitePool;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode};

use crate::Config;

static MIGRATIONS: Migrator = sqlx::migrate!("./migrations");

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
    MIGRATIONS.run(&pool).await.context("database migration failed")?;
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

    /// Reserves used to split an account by rules; 0014 turns them into
    /// savings goals.
    #[tokio::test]
    async fn reserves_become_savings_goals_and_keep_their_accounts() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        MIGRATIONS.run_to(13, &pool).await.unwrap();
        sqlx::raw_sql(
            "INSERT INTO portfolios (id, name) VALUES ('p', 'Mine');
             INSERT INTO accounts (id, portfolio_id, name, kind, currency, archived) VALUES
                 ('giro', 'p', 'Giro', 'checking', 'EUR', 0),
                 ('cash', 'p', 'Cash', 'cash', 'EUR', 0),
                 ('cashusd', 'p', 'Cash in dollars', 'cash', 'USD', 0),
                 ('old', 'p', 'Old', 'cash', 'EUR', 1),
                 ('savings', 'p', 'Savings', 'savings', 'EUR', 0),
                 ('dollars', 'p', 'A dollar account', 'savings', 'USD', 0),
                 ('fixed', 'p', 'Fixed', 'fixed_term', 'EUR', 0),
                 ('card', 'p', 'Card', 'credit_card', 'EUR', 0),
                 ('depot', 'p', 'Depot', 'brokerage', 'EUR', 0),
                 ('oldusd', 'p', 'A closed dollar account', 'savings', 'USD', 1),
                 ('francs', 'p', 'Francs', 'savings', 'CHF', 0);
             INSERT INTO reserves (id, portfolio_id, name, kind, target_amount, target_currency, created_at) VALUES
                 ('costs', 'p', 'Running costs', 'cashflow', NULL, NULL, '1'),
                 ('costs2', 'p', 'More costs', 'cashflow', NULL, NULL, '2'),
                 ('emergency', 'p', 'Emergency', 'emergency', NULL, NULL, '3'),
                 ('holiday', 'p', 'Holiday', 'instant_access', '5000', 'EUR', '4'),
                 ('car', 'p', 'Car', 'custom', '20000', 'EUR', '5'),
                 ('trip', 'p', 'Trip', 'custom', NULL, NULL, '6'),
                 ('mixed', 'p', 'Mixed', 'custom', NULL, NULL, '7'),
                 ('huge', 'p', 'Huge', 'custom', NULL, NULL, '8'),
                 ('partly', 'p', 'Partly archived', 'custom', NULL, NULL, '91'),
                 ('moved', 'p', 'Moved to francs', 'custom', NULL, NULL, '92'),
                 ('beyond', 'p', 'Beyond the limit', 'custom', '100000000000001', 'EUR', '93');
             INSERT INTO allocations (account_id, reserve_id, position, type, value) VALUES
                 ('savings', 'emergency', 0, 'fixed', '6000'),
                 ('savings', 'holiday', 1, 'remainder', NULL),
                 ('depot', 'emergency', 0, 'fixed', '1500.5'),
                 ('depot', 'car', 1, 'fixed', '100'),
                 ('card', 'car', 0, 'remainder', NULL),
                 ('dollars', 'holiday', 0, 'percent', '50'),
                 ('dollars', 'trip', 1, 'percent', '50'),
                 ('dollars', 'mixed', 2, 'fixed', '100'),
                 ('depot', 'mixed', 2, 'fixed', '300'),
                 ('savings', 'huge', 2, 'fixed', '50000000000000000000000000000'),
                 ('depot', 'huge', 3, 'fixed', '50000000000000000000000000000'),
                 ('depot', 'partly', 4, 'fixed', '200'),
                 ('old', 'partly', 0, 'fixed', '700'),
                 ('oldusd', 'moved', 0, 'fixed', '700'),
                 ('francs', 'moved', 0, 'remainder', NULL);",
        )
        .execute(&pool)
        .await
        .unwrap();

        MIGRATIONS.run(&pool).await.unwrap();

        let new: Vec<String> = sqlx::query_scalar("SELECT id FROM savings_goals WHERE name LIKE '%(USD)'")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(new.len(), 4);
        assert!(
            new.iter()
                .all(|id| uuid::Uuid::parse_str(id).is_ok_and(|u| u.to_string() == *id))
        );
        // The ids of these are random, so call them by name.
        sqlx::raw_sql(
            "PRAGMA foreign_keys = OFF;
             UPDATE savings_goal_accounts SET goal_id =
                 (SELECT name FROM savings_goals g WHERE g.id = goal_id) WHERE length(goal_id) = 36;
             UPDATE savings_goals SET id = name WHERE length(id) = 36;",
        )
        .execute(&pool)
        .await
        .unwrap();

        let goals: Vec<(String, i64, String, String)> = sqlx::query_as(
            "SELECT id, priority, target_amount, target_currency FROM savings_goals
             ORDER BY created_at, target_currency <> 'USD' DESC, id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        let goal = |id: &str, priority, target: &str, currency: &str| {
            (id.to_owned(), priority, target.to_owned(), currency.to_owned())
        };
        assert_eq!(
            goals,
            [
                goal("costs", 2, "0.00", "EUR"),
                // A goal has one currency, so the others get their own.
                goal("Running costs (USD)", 2, "0.00", "USD"),
                goal("costs2", 2, "0.00", "EUR"),
                goal("emergency", 1, "7500.50", "EUR"),
                goal("holiday", 2, "5000", "EUR"),
                goal("Holiday (USD)", 2, "0.00", "USD"),
                goal("car", 1, "20000", "EUR"),
                goal("trip", 2, "0.00", "USD"),
                // The portfolio's currency comes first, if any account has it.
                goal("mixed", 1, "300.00", "EUR"),
                goal("Mixed (USD)", 1, "100.00", "USD"),
                // The sum would not fit a `Decimal`, and nothing could read it.
                goal("huge", 1, "100000000000000.00", "EUR"),
                // An archived account never counted.
                goal("partly", 1, "200.00", "EUR"),
                goal("moved", 2, "0.00", "CHF"),
                goal("Moved to francs (USD)", 2, "0.00", "USD"),
                goal("beyond", 2, "100000000000000", "EUR"),
            ]
        );
        let links: Vec<(String, String, i64)> = sqlx::query_as(
            "SELECT goal_id, account_id, position FROM savings_goal_accounts ORDER BY goal_id, position",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        let link = |goal: &str, account: &str, position| (goal.to_owned(), account.to_owned(), position);
        assert_eq!(
            links,
            [
                link("Holiday (USD)", "dollars", 0),
                link("Mixed (USD)", "dollars", 0),
                link("Moved to francs (USD)", "oldusd", 0),
                link("Running costs (USD)", "cashusd", 0),
                link("car", "depot", 0),
                // Accounts without rules belonged to the first reserve for
                // their kind.
                link("costs", "cash", 0),
                link("costs", "giro", 1),
                link("emergency", "depot", 0),
                link("emergency", "savings", 1),
                link("holiday", "savings", 0),
                link("huge", "depot", 0),
                link("huge", "savings", 1),
                link("mixed", "depot", 0),
                link("moved", "francs", 0),
                link("partly", "depot", 0),
                link("partly", "old", 1),
                link("trip", "dollars", 0),
            ]
        );
    }
}
