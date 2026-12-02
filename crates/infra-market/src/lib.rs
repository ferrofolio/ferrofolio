// SPDX-License-Identifier: AGPL-3.0-only

//! The market data adapters, the counterpart of
//! `ferrofolio/infrastructure/client/rates`, `client/interests` and the exchange
//! rate file storage: the providers of fiat rates, metal and crypto prices and the
//! Euribor, with Python's in-memory caches, on the shared HTTP client of
//! `infra-http`. [`Market`] wires them into the use cases the server keeps for its
//! whole life.

pub mod cache;
pub mod crypto;
pub mod ecb;
pub mod fiat;
pub mod instrument;
pub mod metal;
pub mod pyjson;
pub mod sources;
pub mod storage;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use core_app::ports::market::{
    BoxFuture, ExchangeRateStorage, Job, JobResult, JobScheduler, UnixClock,
};
use core_app::use_cases::get_euribor_rates::GetEuriborRates;
use core_app::use_cases::get_exchange_rates::{ExchangeRatePorts, GetExchangeRates, MatrixCell};
use jiff::tz::TimeZone;
use tokio::task::JoinSet;

use crate::crypto::CryptoAssetInfoClient;
use crate::crypto::coingecko::{CoinGeckoClient, DiaClient};
use crate::crypto::dataset::CryptoDatasetClient;
use crate::ecb::EcbClient;
use crate::fiat::ExchangeRateClient;
use crate::instrument::InstrumentProviderAdapter;
use crate::metal::{
    GoldApiPriceClient, HistoricMetalPriceClient, MetalPriceClient, RoyalMintPriceClient,
};
pub use crate::sources::MarketSources;
use crate::storage::ExchangeRateFileStorage;

/// `time.time()` of the system clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemUnixClock;

impl UnixClock for SystemUnixClock {
    fn now_micros(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| {
                i64::try_from(since.as_micros()).unwrap_or(i64::MAX)
            })
    }
}

/// `_default_job_scheduler` on tokio: every job on its own task, the results of
/// those finished by the deadline, the others aborted. Failures are logged here,
/// where Python's use case logs them.
#[derive(Debug, Clone, Copy, Default)]
pub struct TokioJobScheduler;

impl JobScheduler for TokioJobScheduler {
    fn run(&self, jobs: Vec<Job>, timeout: Duration) -> BoxFuture<'static, Vec<JobResult>> {
        Box::pin(async move {
            let deadline = tokio::time::Instant::now() + timeout;
            let mut running = JoinSet::new();
            for job in jobs {
                running.spawn(job);
            }
            let mut results = Vec::new();
            loop {
                match tokio::time::timeout_at(deadline, running.join_next()).await {
                    Ok(Some(Ok(result))) => {
                        log_failure(&result);
                        results.push(result);
                    }
                    Ok(Some(Err(error))) => {
                        tracing::error!(%error, "a rate fetch did not complete")
                    }
                    Ok(None) => break,
                    Err(_) => {
                        tracing::warn!(
                            pending = running.len(),
                            "rate fetches cancelled at the deadline"
                        );
                        running.abort_all();
                        break;
                    }
                }
            }
            results
        })
    }
}

fn log_failure(result: &JobResult) {
    match result {
        JobResult::Commodity(commodity, Err(error)) => {
            tracing::error!(commodity = commodity.as_str(), %error, "failed commodity price");
        }
        JobResult::CryptoBatch(Err(error)) => {
            tracing::error!(%error, "failed batched crypto prices fetch");
        }
        _ => {}
    }
}

/// The market data of the server: the exchange rates use case and its storage,
/// the Euribor and the historic metal prices.
#[derive(Debug)]
pub struct Market {
    /// One refresh at a time, as Python's lock allows.
    pub exchange_rates: tokio::sync::Mutex<GetExchangeRates>,
    /// The matrix of the use case, which a `cached` request reads without waiting.
    pub cached_rates: Arc<MatrixCell>,
    /// The stored rates, with which the other use cases convert.
    pub storage: Arc<dyn ExchangeRateStorage>,
    pub euribor: GetEuriborRates,
    pub historic_metals: Arc<HistoricMetalPriceClient>,
    /// The instrument providers: search, details, daily prices and splits.
    pub instruments: Arc<InstrumentProviderAdapter>,
    /// The crypto assets' search and details, sharing the coin list and caches
    /// with the prices of the exchange rates.
    pub crypto_assets: Arc<CryptoAssetInfoClient>,
    /// The fiat rates and the metal prices, the same clients (and caches) the
    /// refresh uses, for the writes of positions, as Python shares them.
    pub fiat: Arc<ExchangeRateClient>,
    pub metals: Arc<MetalPriceClient>,
}

impl Market {
    /// The adapters for these sources; the rates are stored in `data_dir` (kept in
    /// memory only without one).
    pub fn new(
        http: &infra_http::Client,
        sources: &MarketSources,
        data_dir: Option<&Path>,
        time_zone: TimeZone,
    ) -> Self {
        let clock: Arc<dyn UnixClock> = Arc::new(SystemUnixClock);
        Self::with_clock(http, sources, data_dir, time_zone, clock)
    }

    pub fn with_clock(
        http: &infra_http::Client,
        sources: &MarketSources,
        data_dir: Option<&Path>,
        time_zone: TimeZone,
        clock: Arc<dyn UnixClock>,
    ) -> Self {
        let storage: Arc<dyn ExchangeRateStorage> = Arc::new(ExchangeRateFileStorage::open(
            data_dir,
            time_zone,
            Arc::clone(&clock),
        ));
        let dataset = Arc::new(CryptoDatasetClient::new(
            http.clone(),
            sources.crypto_dataset.clone(),
            data_dir.map(Path::to_path_buf),
        ));
        let crypto = Arc::new(CryptoAssetInfoClient::new(
            DiaClient::new(http.clone(), sources.dia.clone()),
            CoinGeckoClient::new(
                http.clone(),
                sources.coingecko.clone(),
                sources.coingecko_cooldown,
                Arc::clone(&dataset),
            ),
            dataset,
        ));
        let metals = MetalPriceClient::new(
            GoldApiPriceClient::new(http.clone(), sources.gold_api.clone()),
            RoyalMintPriceClient::new(http.clone(), sources.royal_mint.clone()),
        );
        let fiat = Arc::new(ExchangeRateClient::new(http.clone(), sources.fiat.clone()));
        let metals = Arc::new(metals);
        let use_case = GetExchangeRates::new(ExchangeRatePorts {
            provider: Arc::clone(&fiat) as Arc<dyn core_app::ports::market::ExchangeRateProvider>,
            crypto: Arc::clone(&crypto) as Arc<dyn core_app::ports::market::CryptoPriceProvider>,
            metals: Arc::clone(&metals) as Arc<dyn core_app::ports::market::MetalPriceProvider>,
            storage: Arc::clone(&storage),
            scheduler: Arc::new(TokioJobScheduler),
            clock,
        });
        Market {
            cached_rates: use_case.cell(),
            exchange_rates: tokio::sync::Mutex::new(use_case),
            storage,
            euribor: GetEuriborRates::new(Arc::new(EcbClient::new(
                http.clone(),
                sources.ecb.clone(),
            ))),
            historic_metals: Arc::new(HistoricMetalPriceClient::new(
                http.clone(),
                sources.metal_history.clone(),
            )),
            instruments: Arc::new(InstrumentProviderAdapter::new(http, &sources.instruments)),
            crypto_assets: crypto,
            fiat,
            metals,
        }
    }
}

#[cfg(test)]
mod tests {
    use core_app::ports::market::ProviderError;
    use core_domain::commodity::CommodityType;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn the_scheduler_drops_what_misses_the_deadline() {
        let quick: Job = Box::pin(async { JobResult::CryptoBatch(Ok(Default::default())) });
        let failing: Job = Box::pin(async {
            JobResult::Commodity(CommodityType::Gold, Err(ProviderError("down".to_owned())))
        });
        let slow: Job = Box::pin(async {
            tokio::time::sleep(Duration::from_secs(10)).await;
            JobResult::Commodity(CommodityType::Silver, Ok(None))
        });
        let results = TokioJobScheduler
            .run(vec![slow, quick, failing], Duration::from_secs(8))
            .await;
        assert_eq!(results.len(), 2);
        assert!(results.contains(&JobResult::CryptoBatch(Ok(Default::default()))));
        assert!(
            !results
                .iter()
                .any(|result| matches!(result, JobResult::Commodity(CommodityType::Silver, _)))
        );
    }
}
