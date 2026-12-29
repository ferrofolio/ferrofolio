//! Tries providers in order, with fallback and a circuit breaker. Pacing
//! is per request, inside each provider (see [`crate::Pacer`]).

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
#[error("no provider delivered a price: {}", summary(.attempts, .paused))]
pub struct Failure {
    pub attempts: Vec<Attempt>,
    /// Providers that were not asked, as they failed too often before.
    pub paused: Vec<&'static str>,
}

fn summary(attempts: &[Attempt], paused: &[&str]) -> String {
    if attempts.is_empty() && paused.is_empty() {
        return "no provider supports this instrument".into();
    }
    let asked = attempts.iter().map(|a| format!("{}: {}", a.provider, a.error));
    let not_asked = paused
        .iter()
        .map(|p| format!("{p}: paused after too many failures"));
    asked.chain(not_asked).collect::<Vec<_>>().join("; ")
}

impl Failure {
    /// Whether every provider said it does not know the instrument.
    pub fn not_found(&self) -> bool {
        !self.attempts.is_empty()
            && self.paused.is_empty()
            && self.attempts.iter().all(|a| a.error == Error::NotFound)
    }
}

pub struct Registry {
    providers: Vec<Arc<dyn Provider>>,
    breakers: Mutex<HashMap<&'static str, Breaker>>,
}

impl Registry {
    /// Providers in priority order, first is tried first.
    pub fn new(providers: Vec<Arc<dyn Provider>>) -> Self {
        Self {
            providers,
            breakers: Mutex::new(HashMap::new()),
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
        self.first(lookup, None, |p, l| Box::pin(async move { p.latest(l).await }))
            .await
    }

    /// Daily history from the first provider that has any; `preferred` (a
    /// provider id) is asked first.
    pub async fn history(
        &self,
        lookup: &Lookup,
        from: NaiveDate,
        to: NaiveDate,
        preferred: Option<&str>,
    ) -> Result<Fetched, Failure> {
        self.first(lookup, preferred, move |p, l| {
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

    async fn first<F>(&self, lookup: &Lookup, preferred: Option<&str>, call: F) -> Result<Fetched, Failure>
    where
        F: for<'a> Fn(
            &'a dyn Provider,
            &'a Lookup,
        ) -> std::pin::Pin<Box<dyn Future<Output = Result<Fetched, Error>> + Send + 'a>>,
    {
        let mut attempts = Vec::new();
        let mut paused = Vec::new();
        let mut order: Vec<&Arc<dyn Provider>> = self.providers.iter().collect();
        if let Some(id) = preferred {
            // Stable: the others keep their priority order.
            order.sort_by_key(|p| p.id() != id);
        }
        for p in order {
            if !p.supports(lookup) {
                continue;
            }
            if !self.allowed(p.id()) {
                debug!(provider = p.id(), "skipped: circuit open");
                paused.push(p.id());
                continue;
            }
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
        Err(Failure { attempts, paused })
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
    async fn preferred_provider_is_asked_first() {
        let a = fake("a", Ok(Decimal::ONE));
        let b = fake("b", Ok(Decimal::TWO));
        let r = Registry::new(vec![a.clone(), b.clone()]);
        let day = Utc::now().date_naive();
        let f = r.history(&Lookup::default(), day, day, Some("b")).await.unwrap();
        assert_eq!(f.source, "b");
        assert_eq!(a.calls.load(Ordering::SeqCst), 0);
        let f = r.history(&Lookup::default(), day, day, None).await.unwrap();
        assert_eq!(f.source, "a");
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
    async fn a_failure_names_the_providers_that_were_not_asked() {
        let broken = fake("a", Err(Error::Http("down".into())));
        let missing = fake("b", Err(Error::NotFound));
        let r = Registry::new(vec![broken, missing]);
        for _ in 0..BREAKER_THRESHOLD {
            let e = r.latest(&Lookup::default()).await.unwrap_err();
            assert!(e.paused.is_empty());
        }
        let e = r.latest(&Lookup::default()).await.unwrap_err();
        assert_eq!(e.paused, ["a"]);
        assert!(!e.not_found(), "a might know it");
        assert_eq!(
            e.to_string(),
            "no provider delivered a price: b: not found; a: paused after too many failures"
        );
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
