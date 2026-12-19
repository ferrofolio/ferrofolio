//! Market data: instrument search, price refresh and provider settings.

use serde::{Deserialize, Serialize};

#[cfg(feature = "openapi")]
use utoipa::ToSchema;

/// One search result for the "add position" form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct InstrumentHit {
    pub name: String,
    pub isin: Option<String>,
    pub symbol: Option<String>,
    /// `etf`, `stock`, `fund`, `bond` or `crypto` when the provider says.
    pub asset_class: Option<String>,
    pub exchange: Option<String>,
    pub source: String,
}

/// Result of `POST /portfolios/{id}/quotes/refresh`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct RefreshReport {
    /// Instruments with a new price.
    pub updated: u32,
    /// Instruments skipped because they were refreshed a moment ago.
    pub skipped: u32,
    pub failed: Vec<RefreshFailure>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct RefreshFailure {
    pub name: String,
    pub isin: Option<String>,
    pub error: String,
}

/// How this server gets prices (`GET /api/v1/market-data`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct MarketDataInfo {
    /// In the order they are tried.
    pub providers: Vec<ProviderInfo>,
    /// Background refresh interval; none when it is off.
    pub interval_minutes: Option<u32>,
    /// Whether ECB rates convert foreign-currency prices.
    pub fx_rates: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct ProviderInfo {
    pub id: String,
    pub name: String,
}
