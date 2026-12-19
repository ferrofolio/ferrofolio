//! Short-lived server-side state of multi-step logins (WebAuthn challenges,
//! OIDC flows). Kept in memory: a restart only cancels logins in progress.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use uuid::Uuid;

/// At most this many flows may be in progress at once.
const CAPACITY: usize = 10_000;

/// Result of [`Pending::take_if`].
#[derive(Debug, PartialEq)]
pub enum Taken<T> {
    /// The value existed, matched and is now removed.
    Value(T),
    /// The value exists but did not match; it is kept for the right caller.
    Kept,
    /// No such (unexpired) value.
    Missing,
}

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

    /// Like [`take`](Self::take), but only removes the value if `check`
    /// accepts it, so a mismatched request cannot use up someone's flow.
    pub fn take_if(&self, id: Uuid, check: impl FnOnce(&T) -> bool) -> Taken<T> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        match entries.get(&id) {
            None => Taken::Missing,
            Some((created, _)) if created.elapsed() >= self.ttl => {
                entries.remove(&id);
                Taken::Missing
            }
            Some((_, value)) if !check(value) => Taken::Kept,
            Some(_) => match entries.remove(&id) {
                Some((_, value)) => Taken::Value(value),
                None => Taken::Missing,
            },
        }
    }
}

/// Usernames are compared on at most this many characters, so the limiter
/// table cannot be inflated with huge keys.
const MAX_KEY_CHARS: usize = 64;

fn limiter_key(username: &str) -> String {
    username
        .chars()
        .take(MAX_KEY_CHARS)
        .collect::<String>()
        .to_lowercase()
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
            .get(&limiter_key(username))
            .is_some_and(|(start, n)| start.elapsed() < WINDOW && *n >= MAX_FAILURES)
    }

    pub fn failed(&self, username: &str) {
        let mut failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        let key = limiter_key(username);
        if failures.len() >= CAPACITY && !failures.contains_key(&key) {
            failures.retain(|_, (start, _)| start.elapsed() < WINDOW);
            // Still full: forget names that are not blocked yet, which keeps
            // blocked accounts blocked and frees room for many more failures
            // before the next scan.
            if failures.len() >= CAPACITY {
                failures.retain(|_, (_, n)| *n >= MAX_FAILURES);
            }
            // Only blocked names left: drop the oldest block.
            if failures.len() >= CAPACITY
                && let Some(oldest) = failures
                    .iter()
                    .min_by_key(|(_, (start, _))| *start)
                    .map(|(k, _)| k.clone())
            {
                failures.remove(&oldest);
            }
        }
        let entry = failures.entry(key).or_insert((Instant::now(), 0));
        if entry.0.elapsed() >= WINDOW {
            *entry = (Instant::now(), 0);
        }
        entry.1 += 1;
    }

    pub fn succeeded(&self, username: &str) {
        let mut failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        failures.remove(&limiter_key(username));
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
    fn mismatched_take_keeps_the_value() {
        let p = Pending::new(Duration::from_secs(60));
        let id = p.insert("state").unwrap();
        assert_eq!(p.take_if(id, |v| *v == "other"), Taken::Kept);
        assert_eq!(p.take_if(id, |v| *v == "state"), Taken::Value("state"));
        assert_eq!(p.take_if(id, |_| true), Taken::Missing);
    }

    #[test]
    fn limiter_table_stays_bounded() {
        let l = LoginLimiter::new();
        for i in 0..CAPACITY + 5 {
            l.failed(&format!("user{i}"));
        }
        let long = "x".repeat(10_000);
        l.failed(&long);
        let failures = l.failures.lock().unwrap();
        assert!(failures.len() <= CAPACITY);
        assert!(failures.keys().all(|k| k.chars().count() <= MAX_KEY_CHARS));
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
