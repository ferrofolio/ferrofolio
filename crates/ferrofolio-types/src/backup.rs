//! Backups of the database, managed by admins.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[cfg(feature = "openapi")]
use utoipa::ToSchema;

/// Why a backup was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum BackupKind {
    Scheduled,
    /// Before an update changed the database.
    Migration,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct Backup {
    pub name: String,
    pub kind: BackupKind,
    pub created_at: DateTime<Utc>,
    pub size_bytes: u64,
}

/// The last attempt since the server started, if it failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct BackupFailure {
    pub at: DateTime<Utc>,
    pub cause: String,
}

/// Response of `GET /api/v1/admin/backups`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct Backups {
    /// Newest first.
    pub backups: Vec<Backup>,
    /// Time between scheduled backups; `null` if the schedule is off.
    pub interval_seconds: Option<u64>,
    /// How many scheduled backups are kept.
    pub keep: u32,
    pub last_failure: Option<BackupFailure>,
}
