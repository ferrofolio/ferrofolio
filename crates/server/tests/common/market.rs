// SPDX-License-Identifier: AGPL-3.0-only

//! The market data of a slice: a fake upstream serving the answers the slice
//! recorded (`context.upstream`, `tests/parity/db_routes/upstream.py`), and the
//! server's market data pointed at it, with the stored rates of `context.stored`
//! or after the refresh at startup where `context.rates` is `warm_up`.

use std::sync::Arc;

use core_app::use_cases::get_exchange_rates::CryptoHoldings;
use infra_http::fake::{FakeUpstream, routes_from_json};
use infra_market::{Market, MarketSources};
use serde_json::{Value, json};
use server::app::AppState;

use super::database::TempDirectory;

/// The market data of one replay; the upstream and the data directory live as
/// long as it.
pub struct SliceMarket {
    pub market: Arc<Market>,
    pub upstream: FakeUpstream,
    _directory: TempDirectory,
}

impl SliceMarket {
    /// Market data for the slice's context, warmed up where the context asks for it.
    pub async fn start(fixtures: &Value) -> SliceMarket {
        let context = &fixtures["context"];
        let upstream = FakeUpstream::start(routes_from_json(&context["upstream"])).await;
        let directory = TempDirectory::create("ferrofolio-market-parity");
        if let Some(stored) = context.get("stored") {
            write_stored(&directory.0, stored);
        }
        let metal_history = context.get("metal_history") == Some(&Value::Bool(true));
        let market = Arc::new(Market::new(
            &infra_http::Client::new(infra_http::ClientConfig::default()),
            &MarketSources::local(&upstream.url(), metal_history, false),
            Some(&directory.0),
            jiff::tz::TimeZone::system(),
        ));
        if context.get("rates") == Some(&json!("warm_up")) {
            let mut use_case = market.exchange_rates.lock().await;
            use_case
                .execute(true, CryptoHoldings::Locked)
                .await
                .expect("the warm-up without stored rates never fails");
        }
        SliceMarket {
            market,
            upstream,
            _directory: directory,
        }
    }

    /// Gives a server state these market data.
    pub fn configure(&self) -> impl Fn(&mut AppState) + use<> {
        let market = Arc::clone(&self.market);
        move |state: &mut AppState| state.market = Arc::clone(&market)
    }
}

/// `rates.json` as the recording writes it, saved `age_seconds` ago.
fn write_stored(directory: &std::path::Path, stored: &Value) {
    let age = stored["age_seconds"].as_i64().unwrap();
    let saved = jiff::Timestamp::now()
        .checked_sub(jiff::SignedDuration::from_secs(age))
        .unwrap()
        .to_zoned_datetime(jiff::tz::TimeZone::UTC);
    let saved = core_domain::datetime::DateTime::from_zoned(&saved)
        .unwrap()
        .isoformat();
    let data = json!({"last_saved": saved, "rates": stored["rates"]});
    std::fs::write(directory.join("rates.json"), data.to_string()).unwrap();
}
