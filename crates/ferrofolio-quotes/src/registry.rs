//! Tries providers in order, with fallback, a circuit breaker and pacing.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::NaiveDate;
use tracing::{debug, warn};

use crate::{Error, Fetched, Lookup, Provider, SearchHit, validate};

/// Failures in a row before a provider is skipped.
const BREAKER_THRESHOLD: u32 = 5;
/// How long a tripped provider is skipped before one trial request.
const BREAKER_COOLDOWN: Duration = Duration::from_secs(15 * 60);

#[derive(Default)]
struct Breaker {
    failures: u32,
    open_until: Option<Instant>,
}

/// What one provider answered, for diagnostics and error messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attempt {
    pub provider: &'static str,
    pub error: Error,
}

/// No provider delivered.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("no provider delivered a price: {}", summary(.attempts))]
pub struct Failure {
    pub attempts: Vec<Attempt>,
}

fn summary(attempts: &[Attempt]) -> String {
    if attempts.is_empty() {
        return "no provider supports this instrument".into();
    }
    attempts
        .iter()
        .map(|a| format!("{}: {}", a.provider, a.error))
        .collect::<Vec<_>>()
        .join("; ")
}

impl Failure {
    /// Whether every provider said it does not know the instrument.
    pub fn not_found(&self) -> bool {
        !self.attempts.is_empty() && self.attempts.iter().all(|a| a.error == Error::NotFound)
    }
}

pub struct Registry {
    providers: Vec<Arc<dyn Provider>>,
    breakers: Mutex<HashMap<&'static str, Breaker>>,
    pacing: HashMap<&'static str, tokio::sync::Mutex<Option<Instant>>>,
}

impl Registry {
    /// Providers in priority order, first is tried first.
    pub fn new(providers: Vec<Arc<dyn Provider>>) -> Self {
        let pacing = providers
            .iter()
            .map(|p| (p.id(), tokio::sync::Mutex::new(None)))
            .collect();
        Self {
            providers,
            breakers: Mutex::new(HashMap::new()),
            pacing,
        }
    }

    pub fn providers(&self) -> &[Arc<dyn Provider>] {
        &self.providers
    }

    pub fn is_empty(&self) -> bool {
        self.providers.is_empty()
    }

    /// Latest price from the first provider that has a plausible one.
    pub async fn latest(&self, lookup: &Lookup) -> Result<Fetched, Failure> {
        self.first(lookup, |p, l| Box::pin(async move { p.latest(l).await }))
            .await
    }

    /// Daily history from the first provider that has any.
    pub async fn history(&self, lookup: &Lookup, from: NaiveDate, to: NaiveDate) -> Result<Fetched, Failure> {
        self.first(lookup, move |p, l| {
            Box::pin(async move { p.history(l, from, to).await })
        })
        .await
    }

    /// Search across all providers; results are merged, first provider first,
    /// and duplicates (same ISIN and symbol) dropped.
    pub async fn search(&self, query: &str) -> Vec<SearchHit> {
        let mut hits: Vec<SearchHit> = Vec::new();
        for p in &self.providers {
            if !self.allowed(p.id()) {
                continue;
            }
            self.pace(p.as_ref()).await;
            match p.search(query).await {
                Ok(found) => {
                    self.record(p.id(), None);
                    for h in found {
                        let dup = hits
                            .iter()
                            .any(|e| e.isin.is_some() && e.isin == h.isin && e.symbol == h.symbol);
                        if !dup {
                            hits.push(h);
                        }
                    }
                }
                Err(Error::NotSupported | Error::NotFound) => {}
                Err(e) => {
                    debug!(provider = p.id(), error = %e, "search failed");
                    self.record(p.id(), Some(&e));
                }
            }
        }
        hits
    }

    async fn first<F>(&self, lookup: &Lookup, call: F) -> Result<Fetched, Failure>
    where
        F: for<'a> Fn(
            &'a dyn Provider,
            &'a Lookup,
        ) -> std::pin::Pin<Box<dyn Future<Output = Result<Fetched, Error>> + Send + 'a>>,
    {
        let mut attempts = Vec::new();
        for p in &self.providers {
            if !p.supports(lookup) {
                continue;
            }
            if !self.allowed(p.id()) {
                debug!(provider = p.id(), "skipped: circuit open");
                continue;
            }
            self.pace(p.as_ref()).await;
            let result = call(p.as_ref(), lookup).await.and_then(|mut f| {
                f.quotes.retain(|q| match validate(q) {
                    Ok(()) => true,
                    Err(e) => {
                        warn!(provider = p.id(), error = %e, "dropped quote");
                        false
                    }
                });
                if f.quotes.is_empty() {
                    Err(Error::NotFound)
                } else {
                    Ok(f)
                }
            });
            match result {
                Ok(f) => {
                    self.record(p.id(), None);
                    return Ok(f);
                }
                Err(e) => {
                    debug!(provider = p.id(), error = %e, "provider failed, trying next");
                    self.record(p.id(), Some(&e));
                    attempts.push(Attempt {
                        provider: p.id(),
                        error: e,
                    });
                }
            }
        }
        Err(Failure { attempts })
    }

    fn allowed(&self, id: &'static str) -> bool {
        let mut breakers = self.breakers.lock().expect("breaker lock");
        let b = breakers.entry(id).or_default();
        match b.open_until {
            Some(until) if Instant::now() < until => false,
            Some(_) => {
                // Half open: let one request through; a failure re-opens.
                b.open_until = None;
                b.failures = BREAKER_THRESHOLD - 1;
                true
            }
            None => true,
        }
    }

    fn record(&self, id: &'static str, error: Option<&Error>) {
        let mut breakers = self.breakers.lock().expect("breaker lock");
        let b = breakers.entry(id).or_default();
        match error {
            None => *b = Breaker::default(),
            Some(e) if e.penalizes() => {
                b.failures += 1;
                if b.failures >= BREAKER_THRESHOLD {
                    warn!(provider = id, "too many failures, pausing provider");
                    b.open_until = Some(Instant::now() + BREAKER_COOLDOWN);
                }
            }
            Some(_) => {}
        }
    }

    async fn pace(&self, p: &dyn Provider) {
        let Some(slot) = self.pacing.get(p.id()) else {
            return;
        };
        let mut last = slot.lock().await;
        if let Some(prev) = *last {
            let wait = p.min_delay().saturating_sub(prev.elapsed());
            if !wait.is_zero() {
                tokio::time::sleep(wait).await;
            }
        }
        *last = Some(Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Kind, Quote};
    use async_trait::async_trait;
    use chrono::Utc;
    use rust_decimal::Decimal;
    use std::sync::atomic::{AtomicU32, Ordering};

    struct Fake {
        id: &'static str,
        answer: Result<Decimal, Error>,
        calls: AtomicU32,
    }

    #[async_trait]
    impl Provider for Fake {
        fn id(&self) -> &'static str {
            self.id
        }
        fn name(&self) -> &'static str {
            self.id
        }
        fn supports(&self, l: &Lookup) -> bool {
            l.kind == Kind::Security
        }
        fn min_delay(&self) -> Duration {
            Duration::ZERO
        }
        async fn latest(&self, _: &Lookup) -> Result<Fetched, Error> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let close = self.answer.clone()?;
            Ok(Fetched {
                source: self.id,
                symbol: None,
                quotes: vec![Quote {
                    day: Utc::now().date_naive(),
                    close,
                    currency: "EUR".into(),
                    time: Utc::now(),
                    open: None,
                    high: None,
                    low: None,
                    volume: None,
                }],
            })
        }
        async fn history(&self, l: &Lookup, _: NaiveDate, _: NaiveDate) -> Result<Fetched, Error> {
            self.latest(l).await
        }
    }

    fn fake(id: &'static str, answer: Result<Decimal, Error>) -> Arc<Fake> {
        Arc::new(Fake {
            id,
            answer,
            calls: AtomicU32::new(0),
        })
    }

    #[tokio::test]
    async fn falls_back_in_order_and_skips_implausible_prices() {
        let broken = fake("a", Err(Error::Http("boom".into())));
        let zero = fake("b", Ok(Decimal::ZERO));
        let good = fake("c", Ok(Decimal::from(42)));
        let r = Registry::new(vec![broken.clone(), zero.clone(), good.clone()]);
        let f = r.latest(&Lookup::default()).await.unwrap();
        assert_eq!(f.source, "c");
        assert_eq!(f.quotes[0].close, Decimal::from(42));

        let crypto = Lookup {
            kind: Kind::Crypto,
            ..Default::default()
        };
        let err = r.latest(&crypto).await.unwrap_err();
        assert!(err.attempts.is_empty());
    }

    #[tokio::test]
    async fn circuit_opens_after_repeated_failures() {
        let broken = fake("a", Err(Error::Http("down".into())));
        let good = fake("b", Ok(Decimal::ONE));
        let r = Registry::new(vec![broken.clone(), good.clone()]);
        for _ in 0..BREAKER_THRESHOLD + 3 {
            r.latest(&Lookup::default()).await.unwrap();
        }
        assert_eq!(broken.calls.load(Ordering::SeqCst), BREAKER_THRESHOLD);
    }

    #[tokio::test]
    async fn not_found_does_not_trip_the_breaker() {
        let missing = fake("a", Err(Error::NotFound));
        let r = Registry::new(vec![missing.clone()]);
        for _ in 0..BREAKER_THRESHOLD + 2 {
            let e = r.latest(&Lookup::default()).await.unwrap_err();
            assert!(e.not_found());
        }
        assert_eq!(missing.calls.load(Ordering::SeqCst), BREAKER_THRESHOLD + 2);
    }
}
