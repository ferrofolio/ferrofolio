//! Keeps requests and background jobs away while a restored backup replaces
//! the data. One that started before would write what it read from the old
//! data into the new.

use std::sync::Arc;

use axum::extract::{MatchedPath, Request, State};
use axum::middleware::Next;
use axum::response::Response;
use tokio::sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock};
use tokio::time::Instant;

use crate::app::AppState;
use crate::error::{ApiResult, AppError};

/// The restore itself closes the gate, and Docker must not take a server for
/// broken while it restores.
const EXEMPT: [&str; 2] = [crate::backup::RESTORE_PATH, "/healthz"];

#[derive(Default)]
pub struct Gate(Arc<RwLock<()>>);

impl Gate {
    /// For background jobs: waits for a restore, and a restore waits for the
    /// job until the guard is dropped. A request must not wait for a task
    /// that calls this, or both and a restore wait for each other.
    pub async fn enter(&self) -> OwnedRwLockReadGuard<()> {
        self.0.clone().read_owned().await
    }

    /// Lets nobody else in, and waits until everyone is out.
    pub async fn close(&self, deadline: Instant) -> ApiResult<OwnedRwLockWriteGuard<()>> {
        tokio::time::timeout_at(deadline, self.0.clone().write_owned())
            .await
            .map_err(|_| busy())
    }
}

pub fn busy() -> AppError {
    AppError::Conflict("the server is busy, for example with a bank sync; try again later".into())
}

/// Refuses requests during a restore instead of letting them wait.
pub async fn admit(State(state): State<AppState>, req: Request, next: Next) -> ApiResult<Response> {
    let exempt = req
        .extensions()
        .get::<MatchedPath>()
        .is_some_and(|path| EXEMPT.contains(&path.as_str()));
    if exempt {
        return Ok(next.run(req).await);
    }
    let _inside = state
        .gate
        .0
        .clone()
        .try_read_owned()
        .map_err(|_| AppError::Maintenance)?;
    Ok(next.run(req).await)
}
