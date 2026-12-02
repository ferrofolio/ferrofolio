// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/domain/exchange_rate.py`.

use indexmap::IndexMap;

use crate::Dezimal;
use crate::commodity::WeightUnit;
use crate::dates::Date;

/// `ExchangeRates`: `rates[base][quote]`, how many units of `quote` one unit of
/// `base` buys; a dict of dicts in Python, whose insertion order `IndexMap` keeps.
pub type ExchangeRates = IndexMap<String, IndexMap<String, Dezimal>>;

/// `CommodityExchangeRate`: the price of one unit of a metal.
#[derive(Debug, Clone, PartialEq)]
pub struct CommodityExchangeRate {
    pub unit: WeightUnit,
    pub currency: String,
    pub price: Dezimal,
}

/// `HistoricMetalRates`: a sparse daily series of metal prices per troy ounce.
/// `days` is ascending and each currency series in `prices` is aligned to it.
#[derive(Debug, Clone, PartialEq)]
pub struct HistoricMetalRates {
    pub unit: WeightUnit,
    pub days: Vec<Date>,
    pub prices: IndexMap<String, Vec<Dezimal>>,
}

impl HistoricMetalRates {
    /// `price_at(day, currency)`: the price of the closest previous known day, or
    /// of the first day before the series starts; `None` without a series.
    pub fn price_at(&self, day: Date, currency: &str) -> Option<Dezimal> {
        let series = self
            .prices
            .get(currency)
            .filter(|series| !series.is_empty())?;
        let index = self
            .days
            .partition_point(|known| *known <= day)
            .saturating_sub(1);
        series.get(index).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_a_missing_day_to_the_previous_known_one() {
        let rates = HistoricMetalRates {
            unit: WeightUnit::TroyOunce,
            days: vec![jiff::civil::date(2025, 1, 2), jiff::civil::date(2025, 1, 4)],
            prices: IndexMap::from([("EUR".to_owned(), vec![Dezimal::ONE, Dezimal::TWO])]),
        };
        let price = |day| rates.price_at(day, "EUR");
        assert_eq!(price(jiff::civil::date(2025, 1, 1)), Some(Dezimal::ONE));
        assert_eq!(price(jiff::civil::date(2025, 1, 3)), Some(Dezimal::ONE));
        assert_eq!(price(jiff::civil::date(2025, 1, 4)), Some(Dezimal::TWO));
        assert_eq!(rates.price_at(jiff::civil::date(2025, 1, 4), "USD"), None);
    }
}
