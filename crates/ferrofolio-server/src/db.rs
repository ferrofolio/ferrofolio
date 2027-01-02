use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection, SqliteJournalMode, SqlitePoolOptions};
use sqlx::{AssertSqlSafe, Connection, SqlitePool};

use crate::{Config, backup};

static MIGRATIONS: Migrator = sqlx::migrate!("./migrations");

fn options(config: &Config) -> anyhow::Result<SqliteConnectOptions> {
    Ok(match &config.database_url {
        Some(url) => {
            SqliteConnectOptions::from_str(url).with_context(|| format!("invalid database URL {url}"))?
        }
        // Set the path directly so directory names need no URL encoding.
        None => SqliteConnectOptions::new().filename(config.data_dir.join("ferrofolio.db")),
    })
}

/// The database file; `None` for a database in memory.
pub fn file(config: &Config) -> anyhow::Result<Option<PathBuf>> {
    let options = options(config)?;
    let in_memory = config.database_url.as_deref().is_some_and(is_in_memory);
    Ok((!in_memory).then(|| options.get_filename().to_owned()))
}

/// As SQLx reads the URL. Files may have these words in their names.
fn is_in_memory(url: &str) -> bool {
    let url = url.trim_start_matches("sqlite://").trim_start_matches("sqlite:");
    let (name, params) = url.split_once('?').unwrap_or((url, ""));
    name == ":memory:" || params.split('&').any(|p| p == "mode=memory")
}

fn create_parent(file: &Path) -> anyhow::Result<()> {
    if let Some(dir) = file.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    Ok(())
}

/// Opens the database (creating it and its directory if needed) and applies
/// migrations, after a backup if there is something to lose.
pub async fn connect(config: &Config) -> anyhow::Result<SqlitePool> {
    let file = file(config)?;
    if let Some(file) = &file {
        create_parent(file)?;
    }
    let options = options(config)?
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .foreign_keys(true);
    let pool = SqlitePool::connect_with(options)
        .await
        .context("cannot open database")?;
    let backup = if file.is_some() && migration_pending(&pool).await? {
        let backup = backup::before_migration(&pool, config)
            .await
            .context("the database needs a migration, but backing it up first failed; nothing was changed")?;
        Some(backup)
    } else {
        None
    };
    MIGRATIONS.run(&pool).await.context("database migration failed")?;
    if let Some(backup) = backup {
        backup::after_migration(config, &backup);
    }
    Ok(pool)
}

/// Version and checksum of the migrations a database has, oldest first.
pub(crate) async fn applied(conn: &mut SqliteConnection) -> anyhow::Result<Vec<(i64, Vec<u8>)>> {
    let known: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = '_sqlx_migrations')",
    )
    .fetch_one(&mut *conn)
    .await?;
    if !known {
        return Ok(Vec::new());
    }
    Ok(
        sqlx::query_as("SELECT version, checksum FROM _sqlx_migrations ORDER BY version")
            .fetch_all(conn)
            .await?,
    )
}

/// Whether migrations are about to change a database that is already in use.
async fn migration_pending(pool: &SqlitePool) -> anyhow::Result<bool> {
    let mut conn = pool.acquire().await?;
    let applied = applied(&mut conn).await?;
    Ok(!applied.is_empty()
        && MIGRATIONS
            .iter()
            .any(|m| applied.iter().all(|(version, _)| *version != m.version)))
}

/// Refuses a database that this version could not open after a restore.
pub(crate) async fn ensure_known_schema(conn: &mut SqliteConnection) -> anyhow::Result<()> {
    for (version, checksum) in applied(conn).await? {
        ensure!(
            MIGRATIONS
                .iter()
                .any(|m| m.version == version && *m.checksum == *checksum),
            "it comes from another version of ferrofolio (database version {version}); restore it with that version"
        );
    }
    Ok(())
}

/// Opens a lock file, without write access if it exists: another user may
/// own it. A new one is never created through a symbolic link, which could
/// make a command run as root write anywhere.
pub(crate) fn open_lock(path: &Path) -> anyhow::Result<File> {
    match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(file) => {
            backup::share_owner(&file, backup::parent(path));
            Ok(file)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => File::open(path),
        Err(e) => Err(e),
    }
    .with_context(|| format!("cannot open {}", path.display()))
}

/// Brings a copy of a backup up to this version's schema and refuses one that
/// nobody could log in to.
pub(crate) async fn upgrade_copy(copy: &Path) -> anyhow::Result<()> {
    let options = SqliteConnectOptions::new()
        .filename(copy)
        .journal_mode(SqliteJournalMode::Delete)
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await?;
    let upgraded = async {
        MIGRATIONS.run(&pool).await.context("its migration failed")?;
        let users: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM users WHERE status = 'active')")
            .fetch_one(&pool)
            .await?;
        // On a server without accounts, whoever comes first becomes admin.
        ensure!(users, "it has no accounts");
        anyhow::Ok(())
    }
    .await;
    pool.close().await;
    upgraded
}

/// Replaces all data with that of `source`, which has the same schema, in one
/// transaction: other connections see either all of it or nothing. Nobody
/// stays signed in, and open invitations end, since they may have been used
/// or revoked after the backup.
pub(crate) async fn replace_data(config: &Config, source: &Path) -> anyhow::Result<()> {
    // Without foreign keys, deleting from one table leaves the others alone.
    let options = options(config)?.foreign_keys(false);
    let mut conn = SqliteConnection::connect_with(&options).await?;
    let replaced = copy_tables(&mut conn, source).await;
    if replaced.is_ok() {
        let _ = sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
            .execute(&mut conn)
            .await;
    }
    let _ = conn.close().await;
    replaced
}

async fn copy_tables(conn: &mut SqliteConnection, source: &Path) -> anyhow::Result<()> {
    let source = source.to_str().context("the path is not valid UTF-8")?;
    sqlx::query("ATTACH DATABASE ? AS restored")
        .bind(source)
        .execute(&mut *conn)
        .await?;
    let mut tx = conn.begin_with("BEGIN IMMEDIATE").await?;
    let schema = "SELECT type, name, sql FROM {db}.sqlite_master WHERE substr(name, 1, 7) <> 'sqlite_' ORDER BY type, name";
    let mut schemas: Vec<Vec<(String, String, Option<String>)>> = Vec::new();
    for db in ["main", "restored"] {
        let query = AssertSqlSafe(schema.replace("{db}", db));
        schemas.push(sqlx::query_as(query).fetch_all(&mut *tx).await?);
    }
    ensure!(
        schemas[0] == schemas[1],
        "the tables of the backup differ from those of the database"
    );
    let tables: Vec<String> = schemas
        .swap_remove(0)
        .into_iter()
        .filter(|(kind, _, _)| kind == "table")
        .map(|(_, name, _)| name)
        .collect();
    for name in tables {
        let table = quote(&name);
        let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info(?, 'main')")
            .bind(&name)
            .fetch_all(&mut *tx)
            .await?;
        let columns = columns.iter().map(|c| quote(c)).collect::<Vec<_>>().join(", ");
        for statement in [
            format!("DELETE FROM main.{table}"),
            format!(
                "INSERT INTO main.{table} ({columns}) SELECT {columns} FROM restored.{table} ORDER BY rowid"
            ),
        ] {
            sqlx::query(AssertSqlSafe(statement)).execute(&mut *tx).await?;
        }
    }
    for statement in [
        "DELETE FROM main.sessions",
        "DELETE FROM main.invitations WHERE used_by IS NULL",
    ] {
        sqlx::query(statement).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn lock_file(database: &Path) -> anyhow::Result<File> {
    create_parent(database)?;
    // The same lock for whoever reaches the file through a symbolic link.
    let database = std::fs::canonicalize(database).unwrap_or_else(|_| database.to_owned());
    open_lock(&backup::with_suffix(&database, ".lock"))
}

/// Marks the database as in use until the returned file is dropped, so that
/// no backup is restored under a running server or command.
pub fn lock_for_use(config: &Config) -> anyhow::Result<Option<File>> {
    let Some(database) = file(config)? else {
        return Ok(None);
    };
    let lock = lock_file(&database)?;
    match lock.try_lock_shared() {
        Ok(()) => {
            // Of a restore that was killed: none is running now.
            let database = std::fs::canonicalize(&database).unwrap_or(database);
            let _ = std::fs::remove_file(backup::with_suffix(&database, backup::RESTORING));
            Ok(Some(lock))
        }
        Err(TryLockError::WouldBlock) => bail!("a backup is being restored; try again afterwards"),
        Err(TryLockError::Error(e)) => {
            tracing::warn!(error = %e, "cannot lock the database; stop the server before restoring a backup");
            Ok(None)
        }
    }
}

pub(crate) fn lock_for_restore(database: &Path) -> anyhow::Result<File> {
    let lock = lock_file(database)?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(TryLockError::WouldBlock) => bail!(IN_USE),
        Err(TryLockError::Error(e)) => Err(e).context("cannot tell whether the server is running"),
    }
}

const IN_USE: &str = "the database is in use; stop the server before restoring a backup";

/// Moves what is still in the write-ahead log into the database file. Fails
/// if anyone has the database open; one that cannot be read is left as it is.
pub(crate) async fn fold_wal(database: &Path) -> anyhow::Result<()> {
    let options = SqliteConnectOptions::new()
        .filename(database)
        .busy_timeout(Duration::from_secs(2));
    let folded = async {
        let mut conn = SqliteConnection::connect_with(&options).await?;
        let mode = sqlx::query_scalar::<_, String>("PRAGMA journal_mode = DELETE")
            .fetch_one(&mut conn)
            .await;
        let _ = conn.close().await;
        mode
    }
    .await;
    match folded {
        Ok(mode) => ensure!(mode == "delete", IN_USE),
        Err(e) if is_busy(&e) => bail!(IN_USE),
        Err(e) => tracing::warn!(error = %e, "the database to be replaced could not be closed cleanly"),
    }
    Ok(())
}

fn is_busy(error: &sqlx::Error) -> bool {
    const BUSY: i32 = 5;
    const LOCKED: i32 = 6;
    error
        .as_database_error()
        .and_then(|e| e.code())
        .and_then(|code| code.parse::<i32>().ok())
        .is_some_and(|code| matches!(code & 0xff, BUSY | LOCKED))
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

    async fn at_version_13(name: &str) -> (PathBuf, Config, SqlitePool) {
        let base = std::env::temp_dir().join(format!("ferrofolio-{name}-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&base).unwrap();
        let dir = base.to_str().unwrap().to_owned();
        let config = Config::from_lookup(|k| match k {
            "FERROFOLIO_DATA_DIR" => Some(dir.clone()),
            "FERROFOLIO_BACKUP_KEEP" => Some("1".into()),
            _ => None,
        })
        .unwrap();
        let pool = SqlitePool::connect_with(
            options(&config)
                .unwrap()
                .create_if_missing(true)
                .journal_mode(SqliteJournalMode::Wal),
        )
        .await
        .unwrap();
        MIGRATIONS.run_to(13, &pool).await.unwrap();
        (base, config, pool)
    }

    #[tokio::test]
    async fn a_new_database_needs_no_backup_and_an_old_one_gets_one_before_its_migration() {
        let (base, config, pool) = at_version_13("migration").await;
        sqlx::query("INSERT INTO portfolios (id, name) VALUES ('p', 'Mine')")
            .execute(&pool)
            .await
            .unwrap();

        connect(&config).await.unwrap().close().await;
        let backups = backup::list(&config).unwrap();
        assert_eq!(backups.len(), 1);
        assert_eq!(backups[0].kind, backup::Kind::Migration);
        assert_eq!(backup::verify(&backups[0].path).await.unwrap(), 13);

        connect(&config).await.unwrap().close().await;
        assert_eq!(backup::list(&config).unwrap(), backups);

        let fresh = base.join("fresh");
        let dir = fresh.to_str().unwrap().to_owned();
        let config = Config::from_lookup(|k| (k == "FERROFOLIO_DATA_DIR").then(|| dir.clone())).unwrap();
        connect(&config).await.unwrap().close().await;
        assert!(backup::list(&config).unwrap().is_empty());
        pool.close().await;
        std::fs::remove_dir_all(base).unwrap();
    }

    #[tokio::test]
    async fn an_older_backup_is_brought_up_to_date_before_it_replaces_the_data() {
        let (base, config, pool) = at_version_13("older").await;
        sqlx::raw_sql(
            "INSERT INTO users (id, username, display_name) VALUES ('u', 'alice', 'Alice');
             INSERT INTO portfolios (id, name) VALUES ('p', 'Mine');
             INSERT INTO reserves (id, portfolio_id, name, kind, target_amount, target_currency)
                 VALUES ('r', 'p', 'Holiday', 'instant_access', '5000', 'EUR');",
        )
        .execute(&pool)
        .await
        .unwrap();
        let old = backup::create(&pool, &config, backup::Kind::Manual)
            .await
            .unwrap();
        pool.close().await;
        let pool = connect(&config).await.unwrap();
        sqlx::query("DELETE FROM portfolios")
            .execute(&pool)
            .await
            .unwrap();

        let copy = base.join("copy");
        backup::prepare(&old.path, &copy).await.unwrap();
        replace_data(&config, &copy).await.unwrap();

        let goals: Vec<String> = sqlx::query_scalar("SELECT name FROM savings_goals")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(goals, ["Holiday"]);
        assert_eq!(backup::verify(&old.path).await.unwrap(), 13);
        assert!(!migration_pending(&pool).await.unwrap());
        pool.close().await;
        std::fs::remove_dir_all(base).unwrap();
    }

    #[tokio::test]
    async fn without_a_backup_nothing_is_migrated() {
        let (base, config, pool) = at_version_13("no-backup").await;
        std::fs::write(base.join("backups"), "in the way").unwrap();

        let error = format!("{:#}", connect(&config).await.unwrap_err());
        assert!(
            error.contains("nothing was changed") && error.contains("backups"),
            "{error}"
        );
        let applied = applied(&mut pool.acquire().await.unwrap()).await.unwrap();
        assert_eq!(applied.last().unwrap().0, 13);
        pool.close().await;
        std::fs::remove_dir_all(base).unwrap();
    }

    #[tokio::test]
    async fn a_migration_that_keeps_failing_does_not_pile_up_backups() {
        let (base, config, pool) = at_version_13("failing").await;
        // In the way of 0014.
        sqlx::query("CREATE TABLE savings_goals (id TEXT)")
            .execute(&pool)
            .await
            .unwrap();
        connect(&config).await.unwrap_err();
        let first = backup::list(&config).unwrap();
        assert_eq!(first.len(), 1);
        for _ in 0..2 {
            connect(&config).await.unwrap_err();
        }
        assert_eq!(backup::list(&config).unwrap(), first);

        // Made while the clock was wrong.
        let future = backup::dir(&config).join("ferrofolio-20990101T000000.000Z-migration.db");
        std::fs::write(&future, "").unwrap();
        connect(&config).await.unwrap_err();
        assert_eq!(backup::list(&config).unwrap().len(), 2);
        std::fs::remove_file(future).unwrap();

        // Changed data gets a backup of its own, and the old one stays until
        // the migration goes through.
        sqlx::query("INSERT INTO portfolios (id, name) VALUES ('p', 'Mine')")
            .execute(&pool)
            .await
            .unwrap();
        connect(&config).await.unwrap_err();
        assert_eq!(backup::list(&config).unwrap().len(), 2);
        sqlx::query("DROP TABLE savings_goals")
            .execute(&pool)
            .await
            .unwrap();
        connect(&config).await.unwrap().close().await;
        assert_eq!(backup::list(&config).unwrap().len(), 2);
        pool.close().await;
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

    /// Older databases kept some times as Unix seconds, ids without hyphens
    /// and amounts with trailing zeros.
    #[tokio::test]
    async fn older_values_get_the_uniform_form_and_nothing_is_lost() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        MIGRATIONS.run_to(14, &pool).await.unwrap();
        sqlx::raw_sql(
            "INSERT INTO users (id, username, display_name) VALUES ('u', 'u', 'U');
             INSERT INTO portfolios (id, name) VALUES ('p', 'Mine');
             INSERT INTO accounts (id, portfolio_id, name, kind, currency, interest_rate) VALUES
                 ('a', 'p', 'Giro', 'checking', 'EUR', '2.50');
             INSERT INTO sessions (token_hash, user_id, created_at, last_seen_at, expires_at) VALUES
                 ('s', 'u', 1798731298, 1798731299, 1801323298),
                 ('endless', 'u', 1798731298, 1798731299, 9223372036854775807);
             INSERT INTO invitations (id, token_hash, expires_at, used_at, created_at) VALUES
                 ('open', 'i1', 1799336098, NULL, 1798731298),
                 ('used', 'i2', 1799336098, 1798731300, 1798731298);
             INSERT INTO enable_banking_apps (user_id, app_id, private_key, checked_at) VALUES
                 ('u', 'app', 'key', 1798731298);
             INSERT INTO bank_connections (id, portfolio_id, bank_name, bank_country, status, created_by, created_at,
                                           valid_until, last_sync_at, paused_until) VALUES
                 ('c', 'p', 'Bank', 'DE', 'active', 'u', 1798731298, 4070908800, 1798731300, NULL),
                 ('d', 'p', 'Bank', 'DE', 'active', 'u', 1798731298, NULL, NULL, 1798731300),
                 ('e', 'p', 'Bank', 'DE', 'active', 'u', 1798731298, 9223372036854775807, NULL, NULL);
             INSERT INTO bank_accounts (id, connection_id, uid, account_id) VALUES ('b', 'c', 'uid', 'a');
             INSERT INTO instruments (id, key, isin) VALUES
                 ('0123456789abcdef0123456789abcdef', 'IE00B4L5Y983', 'IE00B4L5Y983'),
                 ('01a2ccbd-785c-756b-8c5a-da0ddda44551', 'DE0008404005', 'DE0008404005');
             INSERT INTO holdings (id, account_id, name, isin, asset_class, quantity, instrument_id) VALUES
                 ('h', 'a', 'World', 'IE00B4L5Y983', 'etf', '10.00', '0123456789abcdef0123456789abcdef'),
                 ('h2', 'a', 'Allianz', 'DE0008404005', 'stock', '100', '01a2ccbd-785c-756b-8c5a-da0ddda44551');
             INSERT INTO quotes (instrument_id, day, source, close, currency, time) VALUES
                 ('0123456789abcdef0123456789abcdef', '2026-12-30', 'yahoo', '100.10', 'EUR', '2026-12-30T13:06:01.000Z');
             INSERT INTO quote_sync_state (instrument_id) VALUES ('0123456789abcdef0123456789abcdef');
             INSERT INTO balances (id, account_id, as_of, amount) VALUES ('n', 'a', '2026-12-30', '-0.50');
             INSERT INTO savings_goals (id, portfolio_id, name, priority, target_amount, target_currency) VALUES
                 ('g', 'p', 'Goal', 1, '0.00', 'EUR');
             INSERT INTO transactions (id, holding_id, kind, day, amount, note, source) VALUES
                 ('t1', 'h', 'buy', '2026-12-30', '1000', 'Anfangsbestand', 'opening'),
                 ('t2', 'h', 'buy', '2026-12-30', '1000', 'Anfangsbestand', 'manual');",
        )
        .execute(&pool)
        .await
        .unwrap();
        MIGRATIONS.run(&pool).await.unwrap();

        for (sql, expected) in [
            (
                "SELECT created_at || ' ' || last_seen_at || ' ' || expires_at FROM sessions ORDER BY token_hash DESC",
                "2026-12-31T15:34:58.000Z 2026-12-31T15:34:59.000Z 2027-01-30T15:34:58.000Z",
            ),
            (
                "SELECT expires_at FROM sessions WHERE token_hash = 'endless'",
                "9999-12-31T23:59:59.000Z",
            ),
            (
                "SELECT group_concat(id || ' ' || expires_at || ' ' || COALESCE(used_at, '-') || ' ' || created_at, ' ')
                 FROM invitations",
                "open 2027-01-07T15:34:58.000Z - 2026-12-31T15:34:58.000Z \
                 used 2027-01-07T15:34:58.000Z 2026-12-31T15:35:00.000Z 2026-12-31T15:34:58.000Z",
            ),
            ("SELECT checked_at FROM enable_banking_apps", "2026-12-31T15:34:58.000Z"),
            (
                "SELECT valid_until || ' ' || last_sync_at || ' ' || COALESCE(paused_until, '-') || ' ' || created_at
                 FROM bank_connections WHERE id = 'c'",
                "2099-01-01T00:00:00.000Z 2026-12-31T15:35:00.000Z - 2026-12-31T15:34:58.000Z",
            ),
            (
                "SELECT group_concat(COALESCE(valid_until, '-') || ' ' || COALESCE(paused_until, '-'), ' ')
                 FROM bank_connections WHERE id <> 'c'",
                "- 2026-12-31T15:35:00.000Z 9999-12-31T23:59:59.000Z -",
            ),
            ("SELECT connection_id FROM bank_accounts", "c"),
            (
                "SELECT i.id FROM instruments i JOIN holdings h ON h.instrument_id = i.id
                 JOIN quotes q ON q.instrument_id = i.id JOIN quote_sync_state s ON s.instrument_id = i.id
                 WHERE h.id = 'h'",
                "01234567-89ab-cdef-0123-456789abcdef",
            ),
            (
                "SELECT instrument_id FROM holdings WHERE id = 'h2'",
                "01a2ccbd-785c-756b-8c5a-da0ddda44551",
            ),
            ("SELECT group_concat(quantity, ' ') FROM holdings", "10 100"),
            ("SELECT close FROM quotes", "100.1"),
            ("SELECT amount FROM balances", "-0.5"),
            ("SELECT target_amount FROM savings_goals", "0"),
            ("SELECT interest_rate FROM accounts", "2.5"),
            (
                "SELECT group_concat(id || COALESCE(note, ''), ' ') FROM transactions",
                "t1 t2Anfangsbestand",
            ),
        ] {
            let value: String = sqlx::query_scalar(sql).fetch_one(&pool).await.unwrap();
            assert_eq!(value, expected, "{sql}");
        }
        let broken: Vec<(String,)> = sqlx::query_as("SELECT \"table\" FROM pragma_foreign_key_check")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert!(broken.is_empty(), "{broken:?}");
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

        MIGRATIONS.run_to(14, &pool).await.unwrap();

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
