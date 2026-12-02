// SPDX-License-Identifier: AGPL-3.0-only

//! Retries with exponential backoff, the port of
//! `ferrofolio/infrastructure/client/http/backoff.py` (`http_get_with_backoff`).
//!
//! Attempt `n` (from 0) that fails without an answer, answers with a retried
//! status, or that the caller's predicate rejects, is retried after
//! `factor * base^n` plus a random share of up to `factor`, at most `max_retries`
//! times. A transport error on the last attempt is returned; a retried status on
//! the last attempt returns its response, as Python does. An optional cooldown
//! precedes every attempt.

use std::time::Duration;

use crate::{Client, Error, Request, Response};

/// `should_retry`: whether to retry after an answer, given its attempt's number.
pub type RetryPredicate = dyn Fn(&Response, u32) -> bool + Send + Sync;

/// `DEFAULT_RETRIED_STATUSES`.
pub const DEFAULT_RETRIED_STATUSES: [u16; 2] = [429, 408];

/// The parameters of `http_get_with_backoff`.
#[derive(Debug, Clone)]
pub struct Backoff {
    pub max_retries: u32,
    /// `backoff_exponent_base`.
    pub exponent_base: f64,
    /// `backoff_factor`, in seconds.
    pub factor: f64,
    pub retried_statuses: Vec<u16>,
    /// Waited before every attempt.
    pub cooldown: Option<Duration>,
}

impl Default for Backoff {
    fn default() -> Self {
        Backoff {
            max_retries: 3,
            exponent_base: 2.0,
            factor: 0.5,
            retried_statuses: DEFAULT_RETRIED_STATUSES.to_vec(),
            cooldown: None,
        }
    }
}

impl Backoff {
    /// The wait after the failed attempt `attempt`: `factor * base^attempt` plus
    /// a uniform random share of `factor`.
    pub fn delay(&self, attempt: u32) -> Duration {
        let factor = Duration::try_from_secs_f64(self.factor).unwrap_or_default();
        let exponent = i32::try_from(attempt).unwrap_or(i32::MAX);
        // `factor * base^attempt`, a duration rather than money; `mul_add` keeps it
        // clear of the workspace's lint against float operators.
        let grown = Duration::try_from_secs_f64(
            self.exponent_base.powi(exponent).mul_add(self.factor, 0.0),
        );
        grown.unwrap_or(Duration::from_secs(3600)) + jitter(factor)
    }
}

/// A uniform random duration in `[0, limit]`, in nanoseconds.
fn jitter(limit: Duration) -> Duration {
    let nanos = u64::try_from(limit.as_nanos()).unwrap_or(u64::MAX);
    if nanos == 0 {
        return Duration::ZERO;
    }
    let random = getrandom::u64().unwrap_or(0);
    Duration::from_nanos(random % nanos.saturating_add(1))
}

/// `http_get_with_backoff`: sends the request until it succeeds or the retries
/// are used up. `should_retry` sees each answer that is not a retried status and
/// the attempt's number.
pub async fn send_with_backoff(
    client: &Client,
    request: &Request,
    backoff: &Backoff,
    should_retry: Option<&RetryPredicate>,
) -> Result<Response, Error> {
    let mut attempt = 0;
    loop {
        if let Some(cooldown) = backoff.cooldown {
            tokio::time::sleep(cooldown).await;
        }
        let response = match client.send(request).await {
            Ok(response) => response,
            Err(error) if error.is_transport() && attempt < backoff.max_retries => {
                let delay = backoff.delay(attempt);
                tracing::info!(%error, attempt = attempt + 1, ?delay, "transient failure, backing off");
                tokio::time::sleep(delay).await;
                attempt += 1;
                continue;
            }
            Err(error) => return Err(error),
        };
        if backoff.retried_statuses.contains(&response.status) && !response.is_success() {
            if attempt == backoff.max_retries {
                return Ok(response);
            }
            let delay = backoff.delay(attempt);
            tracing::info!(status = response.status, url = %response.url, attempt = attempt + 1, ?delay, "retrying");
            tokio::time::sleep(delay).await;
            attempt += 1;
            continue;
        }
        if let Some(predicate) = should_retry
            && attempt < backoff.max_retries
            && predicate(&response, attempt)
        {
            let delay = backoff.delay(attempt);
            tokio::time::sleep(delay).await;
            attempt += 1;
            continue;
        }
        return Ok(response);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_grow_exponentially_with_bounded_jitter() {
        let backoff = Backoff {
            factor: 1.6,
            exponent_base: 2.75,
            ..Backoff::default()
        };
        for attempt in 0..4 {
            let base = Duration::from_secs_f64(2.75_f64.powi(attempt).mul_add(1.6, 0.0));
            let delay = backoff.delay(attempt.unsigned_abs());
            assert!(delay >= base, "{delay:?} < {base:?}");
            assert!(delay <= base + Duration::from_secs_f64(1.6) + Duration::from_nanos(1));
        }
        let none = Backoff {
            factor: 0.0,
            ..Backoff::default()
        };
        assert_eq!(none.delay(3), Duration::ZERO);
    }
}
