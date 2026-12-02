// SPDX-License-Identifier: AGPL-3.0-only

//! `ferrofolio/domain/forecast.py`: the request and the result of the forecast of
//! the net worth at a future date.

use indexmap::IndexMap;

use crate::dates::Date;
use crate::dezimal::Dezimal;
use crate::global_position::GlobalPosition;

/// `ForecastRequest`. The rates of crypto and commodities default to zero.
#[derive(Debug, Clone, PartialEq)]
pub struct ForecastRequest {
    pub target_date: Date,
    pub avg_annual_market_increase: Option<Dezimal>,
    pub avg_annual_crypto_increase: Dezimal,
    pub avg_annual_commodity_increase: Dezimal,
    pub include_real_estate_taxes: bool,
}

/// `CashDelta`: the change of the cash in one currency.
#[derive(Debug, Clone, PartialEq)]
pub struct CashDelta {
    pub currency: String,
    pub amount: Dezimal,
}

/// `RealEstateEquityForecast`: the equity of a property now and at the target.
#[derive(Debug, Clone, PartialEq)]
pub struct RealEstateEquityForecast {
    /// `str(UUID)` of the property.
    pub id: String,
    pub equity_now: Dezimal,
    pub equity_at_target: Dezimal,
    pub principal_outstanding_now: Dezimal,
    pub principal_outstanding_at_target: Dezimal,
    pub currency: String,
}

/// `ForecastResult`. The positions are by entity id, one each, as the route
/// writes `{entity_id: [position]}`.
#[derive(Debug, Clone, PartialEq)]
pub struct ForecastResult {
    pub target_date: Date,
    pub positions: IndexMap<String, GlobalPosition>,
    pub cash_delta: Vec<CashDelta>,
    pub real_estate: Vec<RealEstateEquityForecast>,
    pub crypto_appreciation: Dezimal,
    pub commodity_appreciation: Dezimal,
}
