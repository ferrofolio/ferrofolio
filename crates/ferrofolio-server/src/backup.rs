//! Backups of the database: on a schedule, before migrations and on the
//! command line. Each is a complete SQLite file in `backups` inside the data
//! directory and holds everything the database does, bank keys included.

use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use chrono::{DateTime, NaiveDateTime, Utc};
use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use sqlx::{Connection, SqlitePool};
use tracing::{error, info, warn};

use crate::app::AppState;
use crate::{Config, db};

const PREFIX: &str = "ferrofolio-";
const SUFFIX: &str = ".db";
const PARTIAL: &str = ".partial";
/// A backup on its way to replace the database.
pub(crate) const RESTORING: &str = ".restoring";
const STAMP: &str = "%Y%m%dT%H%M%S%.3fZ";
/// What SQLite may keep next to a database file.
const SIDECARS: [&str; 3] = ["-wal", "-shm", "-journal"];
const CHECK_EVERY: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Scheduled,
    Migration,
    Manual,
}

impl Kind {
    const ALL: [Kind; 3] = [Kind::Scheduled, Kind::Migration, Kind::Manual];

    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Scheduled => "scheduled",
            Kind::Migration => "migration",
            Kind::Manual => "manual",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backup {
    pub path: PathBuf,
    pub created: DateTime<Utc>,
    pub kind: Kind,
    pub size: u64,
}

impl Backup {
    pub fn name(&self) -> String {
        file_name(self.created, self.kind)
    }
}

pub fn dir(config: &Config) -> PathBuf {
    config.data_dir.join("backups")
}

fn file_name(created: DateTime<Utc>, kind: Kind) -> String {
    format!("{PREFIX}{}-{}{SUFFIX}", created.format(STAMP), kind.as_str())
}

fn parse_name(name: &str) -> Option<(DateTime<Utc>, Kind)> {
    let (stamp, kind) = name.strip_prefix(PREFIX)?.strip_suffix(SUFFIX)?.split_once('-')?;
    let kind = Kind::ALL.into_iter().find(|k| k.as_str() == kind)?;
    let created = NaiveDateTime::parse_from_str(stamp, STAMP).ok()?.and_utc();
    Some((created, kind))
}

/// All backups, newest first.
pub fn list(config: &Config) -> anyhow::Result<Vec<Backup>> {
    let dir = dir(config);
    let context = || format!("cannot read {}", dir.display());
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(context),
    };
    let mut backups = Vec::new();
    for entry in entries {
        let entry = entry.with_context(context)?;
        if let Some((created, kind)) = entry.file_name().to_str().and_then(parse_name) {
            backups.push(Backup {
                path: entry.path(),
                created,
                kind,
                size: entry.metadata().with_context(context)?.len(),
            });
        }
    }
    backups.sort_by_key(|b| std::cmp::Reverse(b.created));
    Ok(backups)
}

/// Writes and verifies a backup. It holds every change committed before the
/// call; others can keep writing meanwhile.
pub async fn create(pool: &SqlitePool, config: &Config, kind: Kind) -> anyhow::Result<Backup> {
    let _lock = lock_directory(config).await?;
    create_locked(pool, config, kind).await
}

/// Like [`create`], for a caller that holds [`lock_directory`].
async fn create_locked(pool: &SqlitePool, config: &Config, kind: Kind) -> anyhow::Result<Backup> {
    let created = Utc::now();
    let path = dir(config).join(file_name(created, kind));
    let partial = with_suffix(&path, PARTIAL);
    let written = write(pool, &partial, &path).await;
    if written.is_err() {
        let _ = fs::remove_file(&partial);
    }
    let size = written.with_context(|| format!("cannot write the backup {}", path.display()))?;
    // Read the time back as the name keeps it, in milliseconds.
    let created = path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(parse_name)
        .map_or(created, |(created, _)| created);
    Ok(Backup {
        path,
        created,
        kind,
        size,
    })
}

async fn write(pool: &SqlitePool, partial: &Path, path: &Path) -> anyhow::Result<u64> {
    // SQLite writes into an existing empty file, which keeps its permissions.
    create_private_file(partial)?;
    let target = partial.to_str().context("the path is not valid UTF-8")?;
    sqlx::query("VACUUM INTO ?").bind(target).execute(pool).await?;
    verify(partial).await?;
    ensure!(!path.exists(), "the file exists already");
    let (partial, path) = (partial.to_owned(), path.to_owned());
    tokio::task::spawn_blocking(move || {
        let file = File::open(&partial)?;
        file.sync_all()?;
        fs::rename(&partial, &path)?;
        sync_parent(&path)?;
        anyhow::Ok(file.metadata()?.len())
    })
    .await?
}

/// Checks that a file is an intact ferrofolio database and returns the
/// version of its schema.
pub async fn verify(path: &Path) -> anyhow::Result<i64> {
    let mut conn = open_checked(path).await?;
    let version = check(&mut conn).await;
    let _ = conn.close().await;
    version
}

async fn open_checked(path: &Path) -> anyhow::Result<SqliteConnection> {
    ensure!(path.is_file(), "{} is not a file", path.display());
    // Changes may still be waiting in there, and nothing below reads them.
    for sidecar in ["-wal", "-journal"] {
        let sidecar = with_suffix(path, sidecar);
        ensure!(
            fs::metadata(&sidecar).map_or(0, |m| m.len()) == 0,
            "{} belongs to a database that is in use or was not closed; use `ferrofolio backup create` to copy it",
            sidecar.display()
        );
    }
    let options = SqliteConnectOptions::new()
        .filename(path)
        .read_only(true)
        .immutable(true);
    Ok(SqliteConnection::connect_with(&options).await?)
}

async fn check(conn: &mut SqliteConnection) -> anyhow::Result<i64> {
    let problems: Vec<String> = sqlx::query_scalar("PRAGMA integrity_check(5)")
        .fetch_all(&mut *conn)
        .await
        .context("the file is damaged or not a database")?;
    ensure!(problems == ["ok"], "the file is damaged: {}", problems.join("; "));
    db::applied(conn)
        .await?
        .last()
        .map(|(version, _)| *version)
        .context("this is not a ferrofolio database")
}

/// Deletes the oldest backups of a kind beyond the configured number, but
/// never `latest`.
fn prune(config: &Config, latest: &Backup) -> anyhow::Result<()> {
    let keep = match latest.kind {
        // An update that got stuck halfway has two, and going back takes the
        // first of them.
        Kind::Migration => config.backup.keep.max(2),
        _ => config.backup.keep,
    };
    let mut others: Vec<Backup> = list(config)?
        .into_iter()
        .filter(|b| b.kind == latest.kind && b.path != latest.path)
        .collect();
    // Made while the clock was wrong: nobody knows how old these are, and
    // they must not push out the others.
    others.sort_by_key(|b| b.created > latest.created);
    for backup in others.into_iter().skip(keep.saturating_sub(1) as usize) {
        fs::remove_file(&backup.path).with_context(|| format!("cannot delete {}", backup.path.display()))?;
    }
    Ok(())
}

fn prune_or_warn(config: &Config, latest: &Backup) {
    if let Err(e) = prune(config, latest) {
        warn!(error = format!("{e:#}"), "deleting old backups failed");
    }
}

/// Backs the database up before migrations change it. The result goes to
/// [`after_migration`] once they went through.
pub async fn before_migration(pool: &SqlitePool, config: &Config) -> anyhow::Result<Backup> {
    let earlier = list(config)?;
    let backup = create(pool, config, Kind::Migration).await?;
    // A server that restarts over and over because a migration fails must not
    // fill the disk with the same backup.
    for earlier in earlier.into_iter().filter(|b| b.kind == Kind::Migration) {
        if same_content(&earlier, &backup)? {
            fs::remove_file(&backup.path)?;
            return Ok(earlier);
        }
    }
    info!(backup = backup.name(), "database backed up before its migration");
    Ok(backup)
}

pub fn after_migration(config: &Config, backup: &Backup) {
    prune_or_warn(config, backup);
}

fn same_content(a: &Backup, b: &Backup) -> std::io::Result<bool> {
    use std::io::{BufRead, BufReader};
    if a.size != b.size {
        return Ok(false);
    }
    let mut a = BufReader::with_capacity(1 << 16, File::open(&a.path)?);
    let mut b = BufReader::with_capacity(1 << 16, File::open(&b.path)?);
    loop {
        let (left, right) = (a.fill_buf()?, b.fill_buf()?);
        let n = left.len().min(right.len());
        if n == 0 {
            return Ok(left.len() == right.len());
        }
        if left[..n] != right[..n] {
            return Ok(false);
        }
        a.consume(n);
        b.consume(n);
    }
}

/// Time until the next scheduled backup. Counts from the last one on disk, so
/// restarts neither skip nor repeat it.
fn until_due(backups: &[Backup], now: DateTime<Utc>, every: Duration) -> Duration {
    backups
        .iter()
        .filter(|b| b.kind == Kind::Scheduled)
        .filter_map(|b| (now - b.created).to_std().ok())
        .min()
        .map_or(Duration::ZERO, |age| every.saturating_sub(age))
}

/// Makes the scheduled backup if it is due and returns how long to wait.
pub async fn run_due(pool: &SqlitePool, config: &Config, every: Duration) -> anyhow::Result<Duration> {
    let wait = || anyhow::Ok(until_due(&list(config)?, Utc::now(), every));
    if !wait()?.is_zero() {
        return wait();
    }
    let _lock = lock_directory(config).await?;
    // Another server on the same data may have been faster.
    if !wait()?.is_zero() {
        return wait();
    }
    let backup = create_locked(pool, config, Kind::Scheduled).await?;
    info!(backup = backup.name(), bytes = backup.size, "database backed up");
    prune_or_warn(config, &backup);
    Ok(every)
}

pub fn spawn_scheduler(state: AppState) {
    let Some(every) = state.config.backup.interval else {
        info!("scheduled backups are off");
        return;
    };
    match db::file(&state.config) {
        Ok(Some(_)) => {}
        _ => return,
    }
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(45)).await;
        loop {
            let wait = match run_due(&state.db, &state.config, every).await {
                Ok(wait) => wait.min(CHECK_EVERY),
                Err(e) => {
                    error!(
                        error = format!("{e:#}"),
                        "the scheduled backup failed, trying again in an hour"
                    );
                    CHECK_EVERY
                }
            };
            tokio::time::sleep(wait).await;
        }
    });
}

/// A backup by its name in the list, or any file by its path.
pub fn find(config: &Config, name: &str) -> PathBuf {
    let listed = dir(config).join(name);
    if parse_name(name).is_some() && listed.exists() {
        listed
    } else {
        PathBuf::from(name)
    }
}

/// Puts a backup in place of the database, which must not be in use. Returns
/// where the replaced database went.
pub async fn restore(config: &Config, backup: &Path) -> anyhow::Result<Option<PathBuf>> {
    let database = db::file(config)?.context("an in-memory database cannot be restored")?;
    let mut conn = open_checked(backup).await?;
    let checked = async {
        check(&mut conn).await?;
        db::ensure_known_schema(&mut conn).await
    }
    .await;
    let _ = conn.close().await;
    checked.with_context(|| format!("cannot restore {}", backup.display()))?;

    let _lock = db::lock_for_restore(&database)?;
    // Behind a symbolic link, replace the file and not the link.
    let database = fs::canonicalize(&database).unwrap_or(database);
    let incoming = with_suffix(&database, RESTORING);
    let restored = swap(backup, &incoming, &database).await;
    if restored.is_err() {
        let _ = fs::remove_file(&incoming);
    }
    restored.with_context(|| format!("cannot replace {}", database.display()))
}

async fn swap(backup: &Path, incoming: &Path, database: &Path) -> anyhow::Result<Option<PathBuf>> {
    if incoming.exists() {
        fs::remove_file(incoming)?;
    }
    let mut to = create_private_file(incoming)?;
    if database.exists() {
        share_owner(&to, database);
    }
    std::io::copy(&mut File::open(backup)?, &mut to)?;
    to.sync_all()?;
    verify(incoming).await?;
    if database.exists() {
        db::fold_wal(database).await?;
    }

    // The old database keeps its name until the rename below, so a crash
    // never leaves the server without one.
    let replaced = with_suffix(database, &format!(".replaced-{}", Utc::now().format(STAMP)));
    let had_database = database.exists();
    if had_database && fs::hard_link(database, &replaced).is_err() {
        let mut copy = create_private_file(&replaced)?;
        std::io::copy(&mut File::open(database)?, &mut copy)?;
        copy.sync_all()?;
    }
    // SQLite would apply what is left of the old database to the new one.
    for sidecar in SIDECARS {
        let old = with_suffix(database, sidecar);
        if old.exists() {
            fs::rename(&old, with_suffix(&replaced, sidecar))?;
        }
    }
    fs::rename(incoming, database)?;
    sync_parent(database)?;
    Ok(had_database.then_some(replaced))
}

pub(crate) fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut path = path.as_os_str().to_owned();
    path.push(suffix);
    path.into()
}

/// Lets one backup run at a time, so that every unfinished file found is one
/// that a killed process left behind.
async fn lock_directory(config: &Config) -> anyhow::Result<Option<File>> {
    let dir = dir(config);
    create_private_dir(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let lock = db::open_lock(&dir.join(".lock"))?;
    let lock = tokio::task::spawn_blocking(move || lock.lock().map(|()| lock)).await?;
    match lock {
        Ok(lock) => {
            remove_partials(&dir);
            Ok(Some(lock))
        }
        Err(e) => {
            warn!(error = %e, "cannot lock the backup directory; unfinished backups stay there");
            Ok(None)
        }
    }
}

fn remove_partials(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let unfinished = entry
            .file_name()
            .to_str()
            .and_then(|n| n.strip_suffix("-journal").unwrap_or(n).strip_suffix(PARTIAL))
            .is_some_and(|n| parse_name(n).is_some());
        if unfinished {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Whoever owns `path`, for files that a command run as root creates: they
/// must not lock the server out.
#[cfg(unix)]
fn owner(path: &Path) -> Option<(u32, u32)> {
    use std::os::unix::fs::MetadataExt;
    let path = if path.as_os_str().is_empty() {
        Path::new(".")
    } else {
        path
    };
    fs::metadata(path).ok().map(|m| (m.uid(), m.gid()))
}

/// Gives a new file to the owner of `like`. Takes the open file, since its
/// path may lead elsewhere by now.
pub(crate) fn share_owner(file: &File, like: &Path) {
    #[cfg(unix)]
    if let Some((uid, gid)) = owner(like) {
        use std::os::unix::fs::MetadataExt;
        if file.metadata().is_ok_and(|m| m.uid() != uid) {
            let _ = std::os::unix::fs::fchown(file, Some(uid), Some(gid));
        }
    }
}

pub(crate) fn parent(path: &Path) -> &Path {
    path.parent().unwrap_or(path)
}

fn create_private_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    if let Ok(link) = fs::symlink_metadata(path)
        && link.is_symlink()
    {
        use std::os::unix::fs::MetadataExt;
        // Its target's owner gets the files that a command run as root writes.
        let trusted = link.uid() == 0 || owner(parent(path)).is_some_and(|(uid, _)| uid == link.uid());
        if !trusted {
            return Err(std::io::Error::other(
                "it is a symbolic link of someone who does not own the data directory",
            ));
        }
    }
    if path.is_dir() {
        return Ok(());
    }
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)?;
    #[cfg(unix)]
    if let Some((uid, gid)) = owner(parent(path))
        && owner(path).is_some_and(|(own, _)| own != uid)
    {
        let _ = std::os::unix::fs::lchown(path, Some(uid), Some(gid));
    }
    Ok(())
}

fn create_private_file(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(path)?;
    share_owner(&file, parent(path));
    Ok(file)
}

fn sync_parent(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        File::open(parent)?.sync_all()?;
    }
    Ok(())
}

/// Opens the database for a backup, without creating or migrating it. No
/// restore can replace it while the lock is held.
pub async fn open_source(config: &Config) -> anyhow::Result<(SqlitePool, Option<File>)> {
    let Some(file) = db::file(config)? else {
        bail!("an in-memory database cannot be backed up");
    };
    ensure!(file.is_file(), "there is no database at {}", file.display());
    let lock = db::lock_for_use(config)?;
    let pool = SqlitePool::connect_with(SqliteConnectOptions::new().filename(&file))
        .await
        .with_context(|| format!("cannot open {}", file.display()))?;
    Ok((pool, lock))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(stamp: &str, kind: Kind) -> Backup {
        let created = DateTime::parse_from_rfc3339(stamp).unwrap().to_utc();
        Backup {
            path: file_name(created, kind).into(),
            created,
            kind,
            size: 0,
        }
    }

    #[test]
    fn only_names_of_backups_are_recognised() {
        let backup = at("2026-12-30T03:03:46.120Z", Kind::Scheduled);
        assert_eq!(backup.name(), "ferrofolio-20261230T030346.120Z-scheduled.db");
        assert_eq!(parse_name(&backup.name()), Some((backup.created, backup.kind)));
        for other in [
            "ferrofolio.db",
            "ferrofolio-mine.db",
            "ferrofolio-20261230T030346.120Z-other.db",
            "ferrofolio-20261230T030346.120Z-scheduled.db.partial",
            "../ferrofolio-20261230T030346.120Z-scheduled.db",
        ] {
            assert_eq!(parse_name(other), None, "{other}");
        }
    }

    #[test]
    fn the_schedule_counts_from_the_last_scheduled_backup() {
        let day = Duration::from_secs(86_400);
        let now = DateTime::parse_from_rfc3339("2026-12-30T12:00:00Z")
            .unwrap()
            .to_utc();
        let scheduled = |stamp| at(stamp, Kind::Scheduled);
        assert_eq!(until_due(&[], now, day), Duration::ZERO);
        assert_eq!(
            until_due(&[at("2026-12-30T11:00:00Z", Kind::Manual)], now, day),
            Duration::ZERO
        );
        assert_eq!(
            until_due(
                &[
                    scheduled("2026-12-30T06:00:00Z"),
                    scheduled("2026-12-29T06:00:00Z")
                ],
                now,
                day
            ),
            Duration::from_secs(18 * 3600)
        );
        assert_eq!(
            until_due(&[scheduled("2026-12-28T06:00:00Z")], now, day),
            Duration::ZERO
        );
        // Made while the clock was wrong.
        assert_eq!(
            until_due(&[scheduled("2027-06-01T00:00:00Z")], now, day),
            Duration::ZERO
        );
    }
}
