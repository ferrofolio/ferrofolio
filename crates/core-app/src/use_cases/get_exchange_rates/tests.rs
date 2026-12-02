// SPDX-License-Identifier: AGPL-3.0-only

use std::future::Future;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::task::{Context, Poll, Waker};

use core_domain::commodity::WeightUnit;

use super::*;
use crate::ports::market::BoxFuture;
use crate::ports::market::LastSaved;

/// Drives a future whose ports answer at once.
fn run<T>(future: impl Future<Output = T>) -> T {
    let mut future = std::pin::pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
    }
}

fn d(text: &str) -> Dezimal {
    Dezimal::from_python_str(text).unwrap()
}

fn rates(pairs: &[(&str, &[(&str, &str)])]) -> ExchangeRates {
    pairs
        .iter()
        .map(|(base, quotes)| {
            (
                (*base).to_owned(),
                quotes
                    .iter()
                    .map(|(q, r)| ((*q).to_owned(), d(r)))
                    .collect(),
            )
        })
        .collect()
}

#[derive(Debug, Default)]
struct Provider {
    calls: AtomicUsize,
    timeouts: Mutex<Vec<Duration>>,
}

impl ExchangeRateProvider for Provider {
    fn get_matrix(&self, timeout: Duration) -> BoxFuture<'_, Result<ExchangeRates, ProviderError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.timeouts.lock().unwrap().push(timeout);
        Box::pin(async {
            Ok(rates(&[
                ("EUR", &[("USD", "1.25"), ("GBP", "0.8"), ("BAD", "0")]),
                ("USD", &[("EUR", "0.8"), ("GBP", "0.64")]),
            ]))
        })
    }
}

#[derive(Debug, Default)]
struct Metals;

impl MetalPriceProvider for Metals {
    fn get_price(
        &self,
        commodity: CommodityType,
        _timeout: Option<Duration>,
    ) -> BoxFuture<'_, Result<Option<CommodityExchangeRate>, ProviderError>> {
        Box::pin(async move {
            Ok(match commodity {
                CommodityType::Gold => Some(CommodityExchangeRate {
                    unit: WeightUnit::TroyOunce,
                    currency: "EUR".to_owned(),
                    price: d("2000"),
                }),
                CommodityType::Silver => None,
                _ => return Err(ProviderError("down".to_owned())),
            })
        })
    }
}

#[derive(Debug, Default)]
struct Crypto {
    symbol_calls: Mutex<Vec<Vec<String>>>,
    address_calls: Mutex<Vec<Vec<String>>>,
    base: Mutex<Option<ExchangeRates>>,
}

impl CryptoPriceProvider for Crypto {
    fn set_base_fiat_rates(&self, rates: &ExchangeRates) {
        *self.base.lock().unwrap() = Some(rates.clone());
    }

    fn get_multiple_prices_by_symbol(
        &self,
        symbols: Vec<String>,
        fiat_isos: Vec<String>,
        _timeout: Option<Duration>,
    ) -> BoxFuture<'_, Result<PriceMap, ProviderError>> {
        self.symbol_calls.lock().unwrap().push(symbols.clone());
        Box::pin(async move {
            Ok(symbols
                .iter()
                .filter(|symbol| symbol.as_str() != "UNKNOWN")
                .map(|symbol| {
                    (
                        symbol.to_lowercase(),
                        fiat_isos
                            .iter()
                            .map(|fiat| {
                                (
                                    fiat.clone(),
                                    d(if fiat == "EUR" { "40000" } else { "50000" }),
                                )
                            })
                            .collect(),
                    )
                })
                .collect())
        })
    }

    fn get_prices_by_addresses(
        &self,
        addresses: Vec<String>,
        fiat_isos: Vec<String>,
        _timeout: Option<Duration>,
    ) -> BoxFuture<'_, Result<PriceMap, ProviderError>> {
        self.address_calls.lock().unwrap().push(addresses.clone());
        Box::pin(async move {
            Ok(addresses
                .iter()
                .map(|address| {
                    (
                        address.clone(),
                        fiat_isos
                            .iter()
                            .map(|fiat| (fiat.clone(), d("1")))
                            .collect(),
                    )
                })
                .collect())
        })
    }
}

#[derive(Debug, Default)]
struct Storage {
    rates: Mutex<Arc<ExchangeRates>>,
    last_saved: Mutex<Option<LastSaved>>,
    saves: AtomicUsize,
    clock: Arc<Clock>,
}

impl ExchangeRateStorage for Storage {
    fn get(&self) -> Arc<ExchangeRates> {
        self.rates.lock().unwrap().clone()
    }

    fn last_saved(&self) -> Option<LastSaved> {
        *self.last_saved.lock().unwrap()
    }

    fn save(&self, rates: &ExchangeRates) -> bool {
        self.saves.fetch_add(1, Ordering::SeqCst);
        *self.last_saved.lock().unwrap() = Some(LastSaved {
            micros: self.clock.now_micros(),
            aware: true,
        });
        *self.rates.lock().unwrap() = Arc::new(rates.clone());
        true
    }

    fn publish(&self, rates: &ExchangeRates) {
        *self.rates.lock().unwrap() = Arc::new(rates.clone());
    }
}

/// Runs the jobs one after the other.
#[derive(Debug, Default)]
struct InOrder;

impl JobScheduler for InOrder {
    fn run(&self, jobs: Vec<Job>, _timeout: Duration) -> BoxFuture<'static, Vec<JobResult>> {
        Box::pin(async move {
            let mut results = Vec::new();
            for job in jobs {
                results.push(job.await);
            }
            results
        })
    }
}

#[derive(Debug)]
struct Clock(AtomicI64);

impl Default for Clock {
    fn default() -> Self {
        Clock(AtomicI64::new(1_800_000_000 * MICROS))
    }
}

impl Clock {
    fn advance(&self, seconds: i64) {
        self.0.fetch_add(seconds * MICROS, Ordering::SeqCst);
    }
}

impl UnixClock for Clock {
    fn now_micros(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

struct Setup {
    provider: Arc<Provider>,
    crypto: Arc<Crypto>,
    storage: Arc<Storage>,
    clock: Arc<Clock>,
    use_case: GetExchangeRates,
}

fn setup(stored: Option<(ExchangeRates, i64)>) -> Setup {
    let clock = Arc::new(Clock::default());
    let storage = Arc::new(Storage {
        clock: Arc::clone(&clock),
        ..Storage::default()
    });
    if let Some((rates, age)) = stored {
        *storage.rates.lock().unwrap() = Arc::new(rates);
        *storage.last_saved.lock().unwrap() = Some(LastSaved {
            micros: clock.now_micros() - age * MICROS,
            aware: true,
        });
    }
    let provider = Arc::new(Provider::default());
    let crypto = Arc::new(Crypto::default());
    let use_case = GetExchangeRates::new(ExchangeRatePorts {
        provider: provider.clone(),
        crypto: crypto.clone(),
        metals: Arc::new(Metals),
        storage: storage.clone(),
        scheduler: Arc::new(InOrder),
        clock: clock.clone(),
    });
    Setup {
        provider,
        crypto,
        storage,
        clock,
        use_case,
    }
}

fn holdings(native: &[&str], tokens: &[&str]) -> CryptoHoldings {
    CryptoHoldings::Known {
        native: native.iter().map(|s| (*s).to_owned()).collect(),
        tokens: tokens.iter().map(|s| (*s).to_owned()).collect(),
    }
}

#[test]
fn a_first_refresh_fetches_everything_and_saves() {
    let mut s = setup(None);
    assert!(s.use_case.cell().cached().is_empty());
    let matrix = run(s
        .use_case
        .execute(false, holdings(&["BTC", "UNKNOWN"], &["0xabc"])))
    .unwrap();
    let eur = &matrix["EUR"];
    assert_eq!(eur["USD"], d("1.25"));
    assert!(!eur.contains_key("BAD"));
    // Gold at 2000 EUR; silver had no price, platinum and palladium failed.
    assert_eq!(eur["XAU"], d("0.0005"));
    assert!(!eur.contains_key("XAG") && !eur.contains_key("XPT"));
    // In USD through the fiat rate.
    assert_eq!(matrix["USD"]["XAU"], d("0.0004"));
    assert_eq!(eur["BTC"], d("0.000025"));
    assert_eq!(matrix["USD"]["BTC"], d("0.00002"));
    assert_eq!(eur["0xabc"], Dezimal::ONE);
    assert!(!eur.contains_key("UNKNOWN"));
    assert_eq!(s.storage.saves.load(Ordering::SeqCst), 1);
    assert_eq!(*s.storage.get(), matrix);
    assert_eq!(*s.use_case.cell().cached(), matrix);
    assert_eq!(
        s.crypto.base.lock().unwrap().as_ref().unwrap()["USD"]["EUR"],
        d("0.8")
    );
    assert_eq!(*s.provider.timeouts.lock().unwrap(), vec![DEFAULT_TIMEOUT]);
}

#[test]
fn refreshes_after_five_minutes_and_saves_hourly() {
    let mut s = setup(None);
    run(s.use_case.execute(false, holdings(&[], &[]))).unwrap();
    s.clock.advance(CACHE_TTL_SECONDS - 1);
    run(s.use_case.execute(false, holdings(&[], &[]))).unwrap();
    assert_eq!(s.provider.calls.load(Ordering::SeqCst), 1);
    s.clock.advance(1);
    run(s.use_case.execute(false, holdings(&[], &[]))).unwrap();
    assert_eq!(s.provider.calls.load(Ordering::SeqCst), 2);
    // Saved once: the second refresh is within the hour.
    assert_eq!(s.storage.saves.load(Ordering::SeqCst), 1);
    s.clock.advance(STORAGE_REFRESH_SECONDS);
    run(s.use_case.execute(false, holdings(&[], &[]))).unwrap();
    assert_eq!(s.storage.saves.load(Ordering::SeqCst), 2);
}

#[test]
fn locked_data_prices_the_base_coins() {
    let mut s = setup(None);
    run(s.use_case.execute(false, CryptoHoldings::Locked)).unwrap();
    let calls = s.crypto.symbol_calls.lock().unwrap().clone();
    assert_eq!(calls.len(), BASE_CRYPTO_SYMBOLS.len());
    assert!(calls.iter().all(|call| call.len() == 1));
    // Treated as a start before a login: saved only because nothing was stored.
    assert_eq!(s.storage.saves.load(Ordering::SeqCst), 1);
}

#[test]
fn the_start_with_fresh_stored_rates_fetches_nothing() {
    let stored = rates(&[("EUR", &[("USD", "1.1")]), ("USD", &[("EUR", "0.9")])]);
    let mut s = setup(Some((stored.clone(), 10)));
    let matrix = run(s.use_case.execute(true, CryptoHoldings::Locked)).unwrap();
    assert_eq!(matrix, stored);
    assert_eq!(s.provider.calls.load(Ordering::SeqCst), 0);
    // The stored time counts as the last refresh.
    s.clock.advance(CACHE_TTL_SECONDS - 10);
    run(s.use_case.execute(false, holdings(&[], &[]))).unwrap();
    assert_eq!(s.provider.calls.load(Ordering::SeqCst), 1);
}

#[test]
fn the_start_with_stale_stored_rates_merges_fresh_fiat_rates() {
    let stored = rates(&[("EUR", &[("USD", "1.1"), ("JPY", "160")])]);
    let mut s = setup(Some((stored, 600)));
    let matrix = run(s.use_case.execute(true, CryptoHoldings::Locked)).unwrap();
    assert_eq!(matrix["EUR"]["USD"], d("1.25"));
    assert_eq!(matrix["EUR"]["JPY"], d("160"));
    assert_eq!(*s.provider.timeouts.lock().unwrap(), vec![INITIAL_TIMEOUT]);
    // The storage holds the same matrix, as in Python.
    assert_eq!(*s.storage.get(), matrix);
    assert_eq!(s.storage.saves.load(Ordering::SeqCst), 0);
}

#[test]
fn pusd_takes_the_rate_of_usdc() {
    let mut matrix = rates(&[("EUR", &[("USDC", "0.9")])]);
    apply_pusd_fallback(&mut matrix, "EUR");
    assert_eq!(matrix["EUR"][PUSD_SYMBOL], d("0.9"));
    apply_pusd_fallback(&mut matrix, "USD");
    assert!(!matrix.contains_key("USD"));
}
