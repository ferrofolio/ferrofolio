//! Backups while the server writes, their retention, and the command line.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use ferrofolio_server::backup::{self, Kind};
use ferrofolio_server::{Config, db};
use sqlx::SqlitePool;

struct Data(PathBuf);

impl Drop for Data {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Data {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("ferrofolio-backup-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        Data(dir)
    }

    fn config(&self, vars: &[(&str, &str)]) -> Config {
        let mut map: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| (format!("FERROFOLIO_{k}"), (*v).to_owned()))
            .collect();
        map.insert("FERROFOLIO_DATA_DIR".into(), self.0.to_str().unwrap().into());
        Config::from_lookup(|k| map.get(k).cloned()).unwrap()
    }

    fn database(&self) -> PathBuf {
        self.0.join("ferrofolio.db")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ferrofolio"));
        command
            .args(args)
            .env_remove("FERROFOLIO_DATABASE_URL")
            .env_remove("FERROFOLIO_DATABASE_URL_FILE")
            .env("FERROFOLIO_DATA_DIR", &self.0)
            .env("FERROFOLIO_LOG", "warn");
        command
    }

    fn cli(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }
}

#[track_caller]
fn stdout(output: Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[track_caller]
fn failure(output: Output) -> String {
    assert!(!output.status.success(), "{output:?}");
    String::from_utf8(output.stderr).unwrap()
}

async fn add(pool: &SqlitePool, name: &str) {
    sqlx::query("INSERT INTO portfolios (id, name) VALUES (?, ?)")
        .bind(uuid::Uuid::now_v7().to_string())
        .bind(name)
        .execute(pool)
        .await
        .unwrap();
}

async fn names(file: &Path) -> Vec<String> {
    let pool = SqlitePool::connect_with(sqlx::sqlite::SqliteConnectOptions::new().filename(file))
        .await
        .unwrap();
    let names = sqlx::query_scalar("SELECT name FROM portfolios ORDER BY id")
        .fetch_all(&pool)
        .await
        .unwrap();
    pool.close().await;
    names
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backup_made_while_others_write_has_everything_committed_before() {
    let data = Data::new();
    let config = data.config(&[]);
    let pool = db::connect(&config).await.unwrap();
    for i in 0..50 {
        add(&pool, &format!("before {i}")).await;
    }
    let writer = tokio::spawn({
        let pool = pool.clone();
        async move {
            loop {
                add(&pool, "during").await;
            }
        }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    let backup = backup::create(&pool, &config, Kind::Manual).await.unwrap();
    writer.abort();

    backup::verify(&backup.path).await.unwrap();
    let names = names(&backup.path).await;
    assert_eq!(names.iter().filter(|n| n.starts_with("before")).count(), 50);
    assert_eq!(backup::list(&config).unwrap(), [backup]);
    pool.close().await;
}

#[cfg(unix)]
#[tokio::test]
async fn only_the_owner_can_read_backups() {
    use std::os::unix::fs::PermissionsExt;
    let data = Data::new();
    let config = data.config(&[]);
    let pool = db::connect(&config).await.unwrap();
    let backup = backup::create(&pool, &config, Kind::Manual).await.unwrap();
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&backup.path), 0o600);
    assert_eq!(mode(&backup::dir(&config)), 0o700);
    pool.close().await;
}

#[tokio::test]
async fn scheduled_backups_keep_to_the_interval_and_the_number() {
    let data = Data::new();
    let config = data.config(&[("BACKUP_KEEP", "2")]);
    let pool = db::connect(&config).await.unwrap();
    let day = Duration::from_secs(86_400);
    let dir = backup::dir(&config);
    std::fs::create_dir_all(&dir).unwrap();
    let old = [
        "ferrofolio-20200101T000000.000Z-scheduled.db",
        "ferrofolio-20200102T000000.000Z-scheduled.db",
        "ferrofolio-20200103T000000.000Z-scheduled.db",
        "ferrofolio-20200101T000000.000Z-manual.db",
        "ferrofolio-20200101T000000.000Z-migration.db",
        "notes.txt",
    ];
    for name in old {
        std::fs::write(dir.join(name), "").unwrap();
    }

    assert_eq!(
        backup::run_due(&pool, &config, &backup::Status::default(), day)
            .await
            .unwrap(),
        day
    );
    let left: Vec<String> = backup::list(&config)
        .unwrap()
        .iter()
        .map(backup::Backup::name)
        .collect();
    assert_eq!(left.len(), 4, "{left:?}");
    assert!(left[0].ends_with("-scheduled.db"));
    assert_eq!(left[1], old[2]);
    assert!(left.contains(&old[3].to_owned()) && left.contains(&old[4].to_owned()));
    assert!(dir.join("notes.txt").exists());

    let wait = backup::run_due(&pool, &config, &backup::Status::default(), day)
        .await
        .unwrap();
    assert!(!wait.is_zero() && wait < day);
    assert_eq!(backup::list(&config).unwrap().len(), 4);
    pool.close().await;
}

#[tokio::test]
async fn a_failed_backup_names_the_cause_and_leaves_nothing_behind() {
    let data = Data::new();
    let config = data.config(&[]);
    let pool = db::connect(&config).await.unwrap();
    std::fs::write(backup::dir(&config), "in the way").unwrap();
    let error = format!(
        "{:#}",
        backup::create(&pool, &config, Kind::Manual).await.unwrap_err()
    );
    assert!(
        error.contains("cannot create") && error.contains("backups"),
        "{error}"
    );
    std::fs::remove_file(backup::dir(&config)).unwrap();

    pool.close().await;
    let error = format!(
        "{:#}",
        backup::create(&pool, &config, Kind::Manual).await.unwrap_err()
    );
    assert!(error.contains("cannot write the backup"), "{error}");
    let left: Vec<_> = std::fs::read_dir(backup::dir(&config))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(left, [".lock"]);
}

#[tokio::test]
async fn the_command_line_creates_lists_verifies_and_restores() {
    let data = Data::new();
    let config = data.config(&[]);
    assert!(failure(data.cli(&["backup", "create"])).contains("there is no database"));
    assert_eq!(std::fs::read_dir(&data.0).unwrap().count(), 0);

    let pool = db::connect(&config).await.unwrap();
    add(&pool, "old").await;
    let name = stdout(data.cli(&["backup", "create"]));
    assert!(stdout(data.cli(&["backup", "list"])).contains(&name));
    assert!(stdout(data.cli(&["backup", "verify", &name])).contains("is intact"));

    add(&pool, "new").await;
    // The pool has the database open, as a server would.
    assert!(failure(data.cli(&["backup", "restore", &name])).contains("stop the server"));
    assert_eq!(names(&data.database()).await, ["old", "new"]);

    pool.close().await;
    let report = stdout(data.cli(&["backup", "restore", &name]));
    assert_eq!(names(&data.database()).await, ["old"]);
    let replaced = report.lines().last().unwrap();
    let replaced = replaced
        .strip_prefix("The replaced database is kept as ")
        .and_then(|r| r.strip_suffix('.'))
        .unwrap();
    assert_eq!(names(Path::new(replaced)).await, ["old", "new"]);

    // The undo.
    stdout(data.cli(&["backup", "restore", replaced]));
    let pool = db::connect(&config).await.unwrap();
    add(&pool, "newer").await;
    pool.close().await;
    assert_eq!(names(&data.database()).await, ["old", "new", "newer"]);
}

#[tokio::test]
async fn damaged_and_foreign_files_are_refused() {
    let data = Data::new();
    let config = data.config(&[]);
    let pool = db::connect(&config).await.unwrap();
    add(&pool, "mine").await;
    let good = backup::create(&pool, &config, Kind::Manual).await.unwrap();
    let bytes = std::fs::read(&good.path).unwrap();
    let file = data.0.join("copy.db");
    let path = file.to_str().unwrap();

    let mut overwritten = bytes.clone();
    let end = overwritten.len().min(5 * 4096);
    overwritten[4096..end].fill(0xAA);
    for damaged in [&bytes[..bytes.len() / 2], &overwritten, b"not a database", b""] {
        std::fs::write(&file, damaged).unwrap();
        failure(data.cli(&["backup", "verify", path]));
        failure(data.cli(&["backup", "restore", path]));
    }
    failure(data.cli(&["backup", "verify", "missing.db"]));

    // A plain copy of a running database misses what is in the log.
    std::fs::write(&file, &bytes).unwrap();
    std::fs::write(data.0.join("copy.db-wal"), "changes").unwrap();
    assert!(failure(data.cli(&["backup", "verify", path])).contains("backup create"));
    std::fs::remove_file(data.0.join("copy.db-wal")).unwrap();

    let newer = SqlitePool::connect_with(sqlx::sqlite::SqliteConnectOptions::new().filename(&file))
        .await
        .unwrap();
    sqlx::query("UPDATE _sqlx_migrations SET version = 9999 WHERE version = 14")
        .execute(&newer)
        .await
        .unwrap();
    newer.close().await;
    pool.close().await;
    assert!(failure(data.cli(&["backup", "restore", path])).contains("another version"));
    assert_eq!(names(&data.database()).await, ["mine"]);
}

#[tokio::test]
async fn a_damaged_database_can_be_replaced_and_is_kept() {
    let data = Data::new();
    let config = data.config(&[]);
    let pool = db::connect(&config).await.unwrap();
    add(&pool, "mine").await;
    let backup = backup::create(&pool, &config, Kind::Manual).await.unwrap();
    pool.close().await;
    std::fs::write(data.database(), "broken".repeat(1000)).unwrap();
    std::fs::write(data.0.join("ferrofolio.db-wal"), "log").unwrap();
    std::fs::write(data.0.join("ferrofolio.db-journal"), "journal").unwrap();

    let replaced = backup::restore(&config, &backup.path).await.unwrap().unwrap();
    for sidecar in ["ferrofolio.db-wal", "ferrofolio.db-journal"] {
        assert!(!data.0.join(sidecar).exists(), "{sidecar}");
    }
    assert_eq!(names(&data.database()).await, ["mine"]);
    assert!(std::fs::read(&replaced).unwrap().starts_with(b"broken"));
}

#[tokio::test]
async fn a_running_server_blocks_the_restore_even_when_idle() {
    let data = Data::new();
    let config = data.config(&[]);
    let pool = db::connect(&config).await.unwrap();
    let backup = backup::create(&pool, &config, Kind::Manual).await.unwrap();
    pool.close().await;

    let lock = db::lock_for_use(&config).unwrap();
    assert!(lock.is_some());
    let error = backup::restore(&config, &backup.path).await.unwrap_err();
    assert!(error.to_string().contains("stop the server"), "{error:#}");
    drop(lock);

    let mut server = data
        .command(&["serve"])
        .env("FERROFOLIO_LISTEN", "127.0.0.1:0")
        .env("FERROFOLIO_QUOTES_PROVIDERS", "off")
        .env("FERROFOLIO_UPDATE_CHECK", "false")
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut refused = false;
    for _ in 0..100 {
        if db_is_locked(&data) {
            refused = backup::restore(&config, &backup.path).await.is_err();
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    server.kill().unwrap();
    server.wait().unwrap();
    assert!(refused);
    backup::restore(&config, &backup.path).await.unwrap();
}

#[tokio::test]
async fn no_command_changes_the_database_during_a_restore() {
    let data = Data::new();
    let config = data.config(&[]);
    db::connect(&config).await.unwrap().close().await;
    let lock = std::fs::File::create(data.0.join("ferrofolio.db.lock")).unwrap();
    lock.lock().unwrap();
    for command in [&["invite"][..], &["migrate"], &["backup", "create"], &["serve"]] {
        assert!(
            failure(data.cli(command)).contains("being restored"),
            "{command:?}"
        );
    }
    assert!(backup::open_source(&config).await.is_err());
    lock.unlock().unwrap();
    stdout(data.cli(&["invite"]));
}

#[cfg(unix)]
#[tokio::test]
async fn a_lock_is_not_created_through_a_symbolic_link() {
    let data = Data::new();
    let config = data.config(&[]);
    let elsewhere = data.0.join("elsewhere");
    std::os::unix::fs::symlink(&elsewhere, data.0.join("ferrofolio.db.lock")).unwrap();
    assert!(db::lock_for_use(&config).is_err());
    assert!(!elsewhere.exists());
}

#[tokio::test]
async fn files_of_killed_processes_are_removed() {
    let data = Data::new();
    let config = data.config(&[]);
    let pool = db::connect(&config).await.unwrap();
    let dir = backup::dir(&config);
    std::fs::create_dir_all(&dir).unwrap();
    let partial = "ferrofolio-20260101T000000.000Z-migration.db.partial";
    let left = [
        dir.join(partial),
        dir.join(format!("{partial}-journal")),
        data.0.join("ferrofolio.db.restoring"),
    ];
    for file in &left {
        std::fs::write(file, "half").unwrap();
    }
    stdout(data.cli(&["backup", "create"]));
    for file in &left {
        assert!(!file.exists(), "{}", file.display());
    }
    pool.close().await;
}

#[tokio::test]
async fn backups_from_the_future_do_not_push_out_the_others() {
    let data = Data::new();
    let config = data.config(&[("BACKUP_KEEP", "2")]);
    let pool = db::connect(&config).await.unwrap();
    let dir = backup::dir(&config);
    std::fs::create_dir_all(&dir).unwrap();
    let yesterday = "ferrofolio-20260101T000000.000Z-scheduled.db";
    for name in [
        yesterday,
        "ferrofolio-20990101T000000.000Z-scheduled.db",
        "ferrofolio-20990102T000000.000Z-scheduled.db",
    ] {
        std::fs::write(dir.join(name), "").unwrap();
    }
    backup::run_due(
        &pool,
        &config,
        &backup::Status::default(),
        Duration::from_secs(3600),
    )
    .await
    .unwrap();
    let left = backup::list(&config).unwrap();
    assert_eq!(left.len(), 2);
    assert_eq!(left[1].name(), yesterday);
    pool.close().await;
}

fn db_is_locked(data: &Data) -> bool {
    std::fs::File::open(data.0.join("ferrofolio.db.lock")).is_ok_and(|f| f.try_lock().is_err())
}

#[tokio::test]
async fn a_database_in_memory_has_no_file() {
    let data = Data::new();
    for url in ["sqlite::memory:", "sqlite://x?mode=memory"] {
        let config = data.config(&[("DATABASE_URL", url)]);
        assert_eq!(db::file(&config).unwrap(), None);
        db::connect(&config).await.unwrap().close().await;
        assert!(backup::open_source(&config).await.is_err());
    }
    let named = format!("sqlite://{}/x:memory:mode=memory.db", data.0.display());
    let config = data.config(&[("DATABASE_URL", &named)]);
    let file = data.0.join("x:memory:mode=memory.db");
    assert_eq!(db::file(&config).unwrap(), Some(file));
}

#[tokio::test]
async fn servers_that_share_the_data_make_one_scheduled_backup() {
    let data = Data::new();
    let config = data.config(&[("BACKUP_KEEP", "1")]);
    let pool = db::connect(&config).await.unwrap();
    let day = Duration::from_secs(86_400);
    let runs = [(); 4].map(|()| {
        let (pool, config) = (pool.clone(), config.clone());
        tokio::spawn(async move {
            backup::run_due(&pool, &config, &backup::Status::default(), day)
                .await
                .unwrap()
        })
    });
    let mut made = 0;
    for run in runs {
        made += u32::from(run.await.unwrap() == day);
    }
    assert_eq!(made, 1);
    assert_eq!(backup::list(&config).unwrap().len(), 1);
    pool.close().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_database_has_one_lock_whatever_path_leads_to_it() {
    let (data, other) = (Data::new(), Data::new());
    db::connect(&data.config(&[])).await.unwrap().close().await;
    std::os::unix::fs::symlink(data.database(), other.database()).unwrap();
    let lock = db::lock_for_use(&other.config(&[])).unwrap();
    assert!(db_is_locked(&data));
    drop(lock);
}

#[cfg(unix)]
#[tokio::test]
async fn backups_do_not_follow_the_link_of_a_stranger() {
    let (data, disk) = (Data::new(), Data::new());
    let config = data.config(&[]);
    let link = backup::dir(&config);
    let pool = db::connect(&config).await.unwrap();
    std::os::unix::fs::symlink(&disk.0, &link).unwrap();
    backup::create(&pool, &config, Kind::Manual).await.unwrap();
    // Only root can give the link away.
    if std::os::unix::fs::lchown(&link, Some(12345), None).is_ok() {
        let error = backup::create(&pool, &config, Kind::Manual).await.unwrap_err();
        assert!(format!("{error:#}").contains("symbolic link"), "{error:#}");
    }
    pool.close().await;
}
