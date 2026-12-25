//! One change to a user's application at a time, so it cannot be added again
//! while it is still being removed.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use crate::error::{ApiResult, AppError};

/// Users whose application is being saved or removed. Kept in memory: a
/// restart interrupts the change and frees the application as well.
#[derive(Default)]
pub struct Changes(Mutex<HashSet<String>>);

impl Changes {
    /// Refuses while another change is running.
    pub fn begin(self: &Arc<Self>, user_id: &str) -> ApiResult<Change> {
        let mut running = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if !running.insert(user_id.to_owned()) {
            return Err(AppError::Conflict(
                "the application is still being saved or removed; try again in a moment".into(),
            ));
        }
        Ok(Change {
            changes: self.clone(),
            user_id: user_id.to_owned(),
        })
    }
}

/// A running change. It ends when dropped, so also when the request fails,
/// panics or is given up by the browser.
#[must_use]
pub struct Change {
    changes: Arc<Changes>,
    user_id: String,
}

impl Drop for Change {
    fn drop(&mut self) {
        let mut running = self.changes.0.lock().unwrap_or_else(|e| e.into_inner());
        running.remove(&self.user_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_blocks_only_its_own_user_and_only_while_it_runs() {
        let changes = Arc::new(Changes::default());
        let alice = changes.begin("alice").unwrap();
        assert!(matches!(changes.begin("alice"), Err(AppError::Conflict(_))));
        assert!(changes.begin("bob").is_ok());
        drop(alice);
        assert!(changes.begin("alice").is_ok());
    }
}
