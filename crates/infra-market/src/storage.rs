// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/infrastructure/file_storage/exchange_rate_file_storage.py`:
//! `rates.json` in the data directory, read once when the server starts and kept
//! in memory, written by the exchange rates use case at most once an hour.
//!
//! The file is written to a temporary file next to it and renamed, so that the
//! Python backend, which reads the file when it changes, never reads half of it.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use core_app::ports::market::{ExchangeRateStorage, LastSaved, UnixClock};
use core_domain::datetime::DateTime;
use core_domain::exchange_rate::ExchangeRates;
use jiff::tz::TimeZone;
use serde_json::Value;

use core_domain::pyjson;

/// `FILENAME`.
pub const FILENAME: &str = "rates.json";

#[derive(Debug, Default)]
struct State {
    rates: Arc<ExchangeRates>,
    last_saved: Option<DateTime>,
}

/// `ExchangeRateFileStorage`.
#[derive(Debug)]
pub struct ExchangeRateFileStorage {
    /// `rates.json`; without a data directory the rates stay in memory.
    path: Option<PathBuf>,
    time_zone: TimeZone,
    clock: Arc<dyn UnixClock>,
    state: Mutex<State>,
}

impl ExchangeRateFileStorage {
    /// The storage of `rates.json` in `directory`, loaded now as Python loads it
    /// when the server starts.
    pub fn open(directory: Option<&Path>, time_zone: TimeZone, clock: Arc<dyn UnixClock>) -> Self {
        let path = directory.map(|directory| directory.join(FILENAME));
        let state = path.as_deref().map(load).unwrap_or_default();
        ExchangeRateFileStorage {
            path,
            time_zone,
            clock,
            state: Mutex::new(state),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `datetime.now(tzlocal())`.
    fn now(&self) -> Option<DateTime> {
        let timestamp = jiff::Timestamp::from_microsecond(self.clock.now_micros()).ok()?;
        DateTime::from_zoned(&timestamp.to_zoned_datetime(self.time_zone.clone()))
    }
}

/// `_load`: the stored rates and the time of the save; nothing where the file is
/// missing, empty or not JSON, and only the readable rates.
fn load(path: &Path) -> State {
    let mut state = State::default();
    let Ok(text) = std::fs::read(path) else {
        return state;
    };
    if text.is_empty() {
        return state;
    }
    let data: Value = match serde_json::from_slice(&text) {
        Ok(data) => data,
        Err(error) => {
            tracing::warn!(%error, "failed to load exchange rates from storage");
            return state;
        }
    };
    let Some(data) = data.as_object() else {
        return state;
    };
    if let Some(Value::String(raw)) = data.get("last_saved") {
        match DateTime::from_isoformat(raw) {
            Ok(saved) => state.last_saved = Some(saved),
            Err(_) => tracing::warn!("malformed last_saved timestamp in rates.json"),
        }
    }
    let empty = serde_json::Map::new();
    let Some(raw_rates) = data.get("rates").map_or(Some(&empty), Value::as_object) else {
        return state;
    };
    let mut parsed = ExchangeRates::new();
    for (base, quotes) in raw_rates {
        let Some(quotes) = quotes.as_object() else {
            continue;
        };
        let entry = parsed.entry(base.clone()).or_default();
        for (quote, value) in quotes {
            // `Dezimal(str(val))`.
            match pyjson::dezimal_of_str(value) {
                Some(rate) => {
                    entry.insert(quote.clone(), rate);
                }
                None => tracing::warn!(base, quote, "skipping an invalid stored rate"),
            }
        }
    }
    state.rates = Arc::new(parsed);
    state
}

/// `json.dumps(text)`.
fn json_string(text: &str) -> String {
    Value::String(text.to_owned()).to_string()
}

/// The file as `json.dump(data, f, indent=2)` writes it, each rate as `str()`.
fn render(last_saved: &str, rates: &ExchangeRates) -> String {
    let mut out = String::from("{\n");
    let _ = writeln!(out, "  \"last_saved\": {},", json_string(last_saved));
    out.push_str("  \"rates\": {");
    for (index, (base, quotes)) in rates.iter().enumerate() {
        out.push_str(if index == 0 { "\n" } else { ",\n" });
        let _ = write!(out, "    {}: {{", json_string(base));
        for (position, (quote, rate)) in quotes.iter().enumerate() {
            out.push_str(if position == 0 { "\n" } else { ",\n" });
            let _ = write!(
                out,
                "      {}: {}",
                json_string(quote),
                json_string(&rate.to_string())
            );
        }
        out.push_str(if quotes.is_empty() { "}" } else { "\n    }" });
    }
    out.push_str(if rates.is_empty() { "}\n}" } else { "\n  }\n}" });
    out
}

impl ExchangeRateStorage for ExchangeRateFileStorage {
    fn get(&self) -> Arc<ExchangeRates> {
        Arc::clone(&self.state().rates)
    }

    fn last_saved(&self) -> Option<LastSaved> {
        let saved = self.state().last_saved?;
        let micros = match saved.timestamp_micros() {
            Some(micros) => micros,
            // `timestamp()` of a time without an offset reads it as local time.
            None => saved.localize(&self.time_zone).ok()?.timestamp_micros()?,
        };
        Some(LastSaved {
            micros: i64::try_from(micros).ok()?,
            aware: saved.is_aware(),
        })
    }

    fn save(&self, rates: &ExchangeRates) -> bool {
        let Some(now) = self.now() else {
            return false;
        };
        // Python sets the time of the save before it writes, also when the write fails.
        self.state().last_saved = Some(now);
        let Some(path) = &self.path else {
            self.state().rates = Arc::new(rates.clone());
            return true;
        };
        let text = render(&now.isoformat(), rates);
        let temporary = path.with_extension("json.tmp");
        let written =
            std::fs::write(&temporary, text).and_then(|()| std::fs::rename(&temporary, path));
        match written {
            Ok(()) => {
                self.state().rates = Arc::new(rates.clone());
                true
            }
            Err(error) => {
                tracing::error!(%error, "failed to persist exchange rates");
                let _ = std::fs::remove_file(&temporary);
                false
            }
        }
    }

    fn publish(&self, rates: &ExchangeRates) {
        self.state().rates = Arc::new(rates.clone());
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use core_domain::Dezimal;
    use indexmap::IndexMap;

    #[derive(Debug)]
    struct Fixed;

    impl UnixClock for Fixed {
        fn now_micros(&self) -> i64 {
            1_800_000_000_123_456
        }
    }

    fn directory(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("ferrofolio-rates-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn saves_and_loads_the_rates() {
        let directory = directory("roundtrip");
        let storage =
            ExchangeRateFileStorage::open(Some(&directory), TimeZone::UTC, Arc::new(Fixed));
        assert!(storage.get().is_empty());
        assert_eq!(storage.last_saved(), None);
        let mut rates = ExchangeRates::new();
        rates.insert(
            "EUR".to_owned(),
            IndexMap::from([("USD".to_owned(), Dezimal::from_python_str("1.05").unwrap())]),
        );
        rates.insert("USD".to_owned(), IndexMap::new());
        assert!(storage.save(&rates));
        let text = std::fs::read_to_string(directory.join(FILENAME)).unwrap();
        assert_eq!(
            text,
            "{\n  \"last_saved\": \"2027-01-15T08:00:00.123456+00:00\",\n  \"rates\": {\n    \"EUR\": {\n      \"USD\": \"1.05\"\n    },\n    \"USD\": {}\n  }\n}"
        );
        let reloaded =
            ExchangeRateFileStorage::open(Some(&directory), TimeZone::UTC, Arc::new(Fixed));
        assert_eq!(*reloaded.get(), rates);
        assert_eq!(
            reloaded.last_saved(),
            Some(LastSaved {
                micros: 1_800_000_000_123_456,
                aware: true
            })
        );
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn reads_what_python_reads() {
        let directory = directory("python");
        std::fs::write(
            directory.join(FILENAME),
            r#"{"last_saved": "2026-01-01T00:00:00", "rates": {"EUR": {"USD": "1.1", "X": "bad", "N": 2.5}, "Y": 3}}"#,
        )
        .unwrap();
        let storage =
            ExchangeRateFileStorage::open(Some(&directory), TimeZone::UTC, Arc::new(Fixed));
        let rates = storage.get();
        assert_eq!(rates.len(), 1);
        assert_eq!(rates["EUR"].len(), 2);
        let saved = storage.last_saved().unwrap();
        assert!(!saved.aware);
        assert_eq!(saved.micros, 1_767_225_600_000_000);
        let _ = std::fs::remove_dir_all(&directory);
    }
}
