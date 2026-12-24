//! Market data for ferrofolio.
//!
//! The design follows the pattern Wealthfolio uses (one module per data
//! source behind a common trait, a registry that tries sources by priority
//! with fallback), but is smaller and centred on ISINs:
//!
//! ```text
//! Lookup (ISIN, symbol, kind) ─► Registry ─► Provider (Börse Frankfurt, Yahoo, …) ─► Quote
//!                                  │
//!                                  ├─ order from FERROFOLIO_QUOTES_PROVIDERS
//!                                  ├─ circuit breaker per provider
//!                                  ├─ minimum delay between requests per provider
//!                                  └─ plausibility check, else next provider
//! ```
//!
//! FX rates come separately from the ECB ([`fx::Ecb`]). Nothing here touches
//! the database; the server stores quotes and runs the schedule.

use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

pub mod fx;
pub mod providers;
mod registry;

pub use registry::{Attempt, Failure, Registry};

/// What to price.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lookup {
    pub isin: Option<String>,
    /// Ticker or crypto code as the user entered it.
    pub symbol: Option<String>,
    pub kind: Kind,
    /// Preferred quote currency, e.g. the account's currency.
    pub currency: Option<String>,
    /// Symbols remembered per provider id, e.g. `yahoo` → `VWCE.DE`.
    pub provider_symbols: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Kind {
    /// Shares, ETFs, funds, bonds: anything traded on an exchange.
    #[default]
    Security,
    Crypto,
}

/// One price point.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quote {
    pub day: NaiveDate,
    pub close: Decimal,
    pub currency: String,
    /// When the price was set at the venue (or the end of `day`).
    pub time: DateTime<Utc>,
    pub open: Option<Decimal>,
    pub high: Option<Decimal>,
    pub low: Option<Decimal>,
    pub volume: Option<Decimal>,
}

/// A provider's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetched {
    pub source: &'static str,
    /// The provider's own symbol, worth remembering for next time.
    pub symbol: Option<String>,
    pub quotes: Vec<Quote>,
}

/// One search result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    pub source: String,
    pub name: String,
    pub isin: Option<String>,
    pub symbol: Option<String>,
    /// Provider's type, mapped to `etf`, `stock`, `fund`, `bond`, `crypto` where known.
    pub asset_class: Option<String>,
    pub exchange: Option<String>,
    pub currency: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("not found")]
    NotFound,
    #[error("not supported by this provider")]
    NotSupported,
    #[error("rate limited")]
    RateLimited,
    #[error("HTTP error: {0}")]
    Http(String),
    #[error("unexpected response: {0}")]
    Parse(String),
    #[error("implausible quote: {0}")]
    Implausible(&'static str),
}

impl Error {
    /// Whether this failure counts against the provider's circuit breaker.
    /// "Not found" is about the instrument, not the provider's health.
    pub fn penalizes(&self) -> bool {
        matches!(self, Self::RateLimited | Self::Http(_) | Self::Parse(_))
    }
}

impl From<reqwest::Error> for Error {
    fn from(e: reqwest::Error) -> Self {
        if e.status() == Some(reqwest::StatusCode::TOO_MANY_REQUESTS) {
            Self::RateLimited
        } else if e.status() == Some(reqwest::StatusCode::NOT_FOUND) {
            Self::NotFound
        } else if e.is_decode() {
            Self::Parse(reason(e))
        } else {
            Self::Http(reason(e))
        }
    }
}

impl From<serde_json::Error> for Error {
    /// serde quotes the offending value, which may be the instrument.
    fn from(e: serde_json::Error) -> Self {
        Self::Parse(format!("line {}, column {}", e.line(), e.column()))
    }
}

/// The error and its causes, without the address: it names the instrument.
fn reason(e: reqwest::Error) -> String {
    let e = e.without_url();
    let mut text = e.to_string();
    let mut source = std::error::Error::source(&e);
    while let Some(cause) = source {
        text.push_str(&format!(": {cause}"));
        source = cause.source();
    }
    text
}

#[async_trait]
pub trait Provider: Send + Sync {
    /// Stable id used in configuration and stored with each quote.
    fn id(&self) -> &'static str;
    /// Name shown to people.
    fn name(&self) -> &'static str;
    fn supports(&self, lookup: &Lookup) -> bool;
    /// Latest price, as a single quote.
    async fn latest(&self, lookup: &Lookup) -> Result<Fetched, Error>;
    /// Daily closes between `from` and `to`, inclusive.
    async fn history(&self, lookup: &Lookup, from: NaiveDate, to: NaiveDate) -> Result<Fetched, Error>;
    /// Instruments matching an ISIN, ticker or name.
    async fn search(&self, query: &str) -> Result<Vec<SearchHit>, Error> {
        let _ = query;
        Err(Error::NotSupported)
    }
}

/// Rejects prices no market produces. Returns the reason.
pub fn validate(q: &Quote) -> Result<(), Error> {
    let max = Decimal::from(1_000_000_000u64);
    if q.close <= Decimal::ZERO {
        return Err(Error::Implausible("close is not positive"));
    }
    if q.close > max {
        return Err(Error::Implausible("close is too large"));
    }
    if let (Some(h), Some(l)) = (q.high, q.low)
        && h < l
    {
        return Err(Error::Implausible("high is below low"));
    }
    if q.currency.len() != 3 || !q.currency.chars().all(|c| c.is_ascii_uppercase()) {
        return Err(Error::Implausible("no currency code"));
    }
    Ok(())
}

/// Converts a float from a JSON payload. Rounds away the float noise by
/// significant digits, so tiny prices (e.g. crypto) do not become zero.
pub(crate) fn decimal(v: f64) -> Option<Decimal> {
    if !v.is_finite() {
        return None;
    }
    Decimal::try_from(v)
        .ok()
        .and_then(|d| d.round_sf(12))
        .map(|d| d.normalize())
}

/// Keeps a minimum gap between the HTTP requests of one provider. Providers
/// call [`Pacer::wait`] before every request, so an operation that needs
/// several requests (lookup, then chart) is paced too, and every registry
/// that shares the provider shares its pace.
pub struct Pacer {
    gap: Duration,
    last: tokio::sync::Mutex<Option<std::time::Instant>>,
}

impl Pacer {
    pub fn new(gap: Duration) -> Self {
        Self {
            gap,
            last: tokio::sync::Mutex::new(None),
        }
    }

    /// Waits until the gap since the previous request has passed.
    pub async fn wait(&self) {
        let mut last = self.last.lock().await;
        if let Some(prev) = *last {
            let wait = self.gap.saturating_sub(prev.elapsed());
            if !wait.is_zero() {
                tokio::time::sleep(wait).await;
            }
        }
        *last = Some(std::time::Instant::now());
    }
}

/// Builds an HTTP client with a browser-like user agent and timeouts.
pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!(
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) ",
            "Chrome/131.0 Safari/537.36 ferrofolio/",
            env!("CARGO_PKG_VERSION")
        ))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .build()
        .expect("HTTP client")
}

/// A plain ISIN check without the checksum: 2 letters, 9 alphanumerics, 1 digit.
pub fn looks_like_isin(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 12
        && b[..2].iter().all(u8::is_ascii_uppercase)
        && b[2..11].iter().all(u8::is_ascii_alphanumeric)
        && b[11].is_ascii_digit()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::dec;

    fn quote(close: Decimal) -> Quote {
        Quote {
            day: NaiveDate::from_ymd_opt(2026, 12, 18).unwrap(),
            close,
            currency: "EUR".into(),
            time: Utc::now(),
            open: None,
            high: Some(dec!(10)),
            low: Some(dec!(9)),
            volume: None,
        }
    }

    #[test]
    fn validation() {
        assert!(validate(&quote(dec!(9.5))).is_ok());
        assert!(validate(&quote(dec!(0))).is_err());
        let mut q = quote(dec!(9.5));
        q.high = Some(dec!(8));
        assert_eq!(
            validate(&q).unwrap_err().to_string(),
            "implausible quote: high is below low"
        );
        q = quote(dec!(9.5));
        q.currency = "eur".into();
        assert!(validate(&q).is_err());
    }

    #[tokio::test]
    async fn errors_name_the_reason_but_not_the_instrument() {
        let refused = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get("http://127.0.0.1:1/chart/AAPL?isin=US0378331005")
            .send()
            .await
            .unwrap_err();
        let text = Error::from(refused).to_string();
        assert!(text.contains("refused"), "{text}");
        assert!(!text.contains("AAPL") && !text.contains("US0378331005"), "{text}");

        let quoting = serde_json::from_str::<Vec<f64>>(r#"["US0378331005"]"#).unwrap_err();
        assert_eq!(
            Error::from(quoting).to_string(),
            "unexpected response: line 1, column 15"
        );
    }

    #[test]
    fn isin_shape() {
        assert!(looks_like_isin("IE00BK5BQT80"));
        assert!(!looks_like_isin("AAPL"));
        assert!(!looks_like_isin("ie00bk5bqt80"));
    }

    #[test]
    fn floats() {
        assert_eq!(decimal(125.4), Some(dec!(125.4)));
        assert_eq!(decimal(f64::NAN), None);
        assert_eq!(decimal(0.0000004), Some(dec!(0.0000004)));
        assert_eq!(decimal(0.1 + 0.2), Some(dec!(0.3)));
    }
}
