//! Short-lived server-side state of multi-step logins (WebAuthn challenges,
//! OIDC flows). Kept in memory: a restart only cancels logins in progress.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use uuid::Uuid;

/// At most this many flows may be in progress at once.
const CAPACITY: usize = 10_000;

pub struct Pending<T> {
    ttl: Duration,
    entries: Mutex<HashMap<Uuid, (Instant, T)>>,
}

impl<T> Pending<T> {
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            entries: Mutex::new(HashMap::new()),
        }
    }

    /// Stores a value and returns its id; `None` if too many are pending.
    pub fn insert(&self, value: T) -> Option<Uuid> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        entries.retain(|_, (created, _)| now.duration_since(*created) < self.ttl);
        if entries.len() >= CAPACITY {
            return None;
        }
        let id = Uuid::new_v4();
        entries.insert(id, (now, value));
        Some(id)
    }

    /// Removes and returns a value that has not expired. Each id works once.
    pub fn take(&self, id: Uuid) -> Option<T> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let (created, value) = entries.remove(&id)?;
        (created.elapsed() < self.ttl).then_some(value)
    }
}

/// Counts failed password logins per username: after `MAX_FAILURES` within
/// `WINDOW`, further attempts are refused until the window has passed.
pub struct LoginLimiter {
    failures: Mutex<HashMap<String, (Instant, u32)>>,
}

const MAX_FAILURES: u32 = 10;
const WINDOW: Duration = Duration::from_secs(15 * 60);

impl LoginLimiter {
    pub fn new() -> Self {
        Self {
            failures: Mutex::new(HashMap::new()),
        }
    }

    pub fn is_blocked(&self, username: &str) -> bool {
        let failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        failures
            .get(&username.to_lowercase())
            .is_some_and(|(start, n)| start.elapsed() < WINDOW && *n >= MAX_FAILURES)
    }

    pub fn failed(&self, username: &str) {
        let mut failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        if failures.len() >= CAPACITY {
            failures.retain(|_, (start, _)| start.elapsed() < WINDOW);
        }
        let entry = failures
            .entry(username.to_lowercase())
            .or_insert((Instant::now(), 0));
        if entry.0.elapsed() >= WINDOW {
            *entry = (Instant::now(), 0);
        }
        entry.1 += 1;
    }

    pub fn succeeded(&self, username: &str) {
        let mut failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        failures.remove(&username.to_lowercase());
    }
}

impl Default for LoginLimiter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_taken_once_and_expire() {
        let p = Pending::new(Duration::from_secs(60));
        let id = p.insert("state").unwrap();
        assert_eq!(p.take(id), Some("state"));
        assert_eq!(p.take(id), None);
        let expired = Pending::new(Duration::ZERO);
        let id = expired.insert(1).unwrap();
        assert_eq!(expired.take(id), None);
    }

    #[test]
    fn blocks_after_repeated_failures() {
        let l = LoginLimiter::new();
        for _ in 0..MAX_FAILURES {
            assert!(!l.is_blocked("Alice"));
            l.failed("alice");
        }
        assert!(l.is_blocked("ALICE"));
        l.succeeded("alice");
        assert!(!l.is_blocked("alice"));
    }
}
