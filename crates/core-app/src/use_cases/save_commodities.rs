// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/application/use_cases/save_commodities.py`: the user's
//! precious metals replace the commodity position of the day, valued with the
//! current metal prices and the fiat rates.

use core_domain::commodity::{CommodityRegister, weight_conversion};
use core_domain::datetime::DateTime;
use core_domain::dezimal::Dezimal;
use core_domain::entity::Feature;
use core_domain::exchange_rate::ExchangeRates;
use core_domain::fetch_record::{DataSource, FetchRecord};
use core_domain::global_position::{
    Commodities, Commodity, GlobalPosition, ProductPosition, ProductPositions, ProductType,
};
use core_domain::native_entities::COMMODITIES;

use crate::ports::market::PositionMarket;
use crate::ports::{IdGenerator, LastFetchesStore, PositionStore};
use crate::services::manual_imports::new_id;
use crate::use_cases::Refusal;

/// `SaveCommoditiesImpl`.
#[derive(Debug, Clone, Copy)]
pub struct SaveCommodities<'a> {
    pub positions: &'a dyn PositionStore,
    pub last_fetches: &'a dyn LastFetchesStore,
    pub market: &'a dyn PositionMarket,
    pub ids: &'a dyn IdGenerator,
}

impl SaveCommodities<'_> {
    pub fn execute(&self, registers: &[CommodityRegister], now: &DateTime) -> Result<(), Refusal> {
        let entity = COMMODITIES.entity();
        let today = now
            .date()
            .ok_or_else(|| Refusal::PassOn("a time beyond the calendar".to_owned()))?;
        self.positions
            .delete_position_for_date(COMMODITIES.id, today, DataSource::Real)?;
        let matrix = self.market.fiat_matrix().map_err(|error| {
            Refusal::PassOn(format!("exchange rates Python fetches itself ({error})"))
        })?;
        let mut entries = Vec::new();
        for register in registers {
            entries.push(self.map_commodity(register, &matrix)?);
        }
        let mut products = ProductPositions::new();
        products.insert(
            ProductType::Commodity,
            ProductPosition::Commodities(Commodities { entries }),
        );
        let position = GlobalPosition {
            id: new_id(self.ids)?,
            entity,
            date: Some(*now),
            products,
            source: DataSource::Real,
            entity_account_id: None,
        };
        self.positions.save(&position)?;
        self.last_fetches.save(&[(
            new_id(self.ids)?,
            FetchRecord {
                entity_id: COMMODITIES.id,
                feature: Feature::Position,
                date: *now,
                entity_account_id: None,
            },
        )])?;
        Ok(())
    }

    /// `_map_commodity`.
    fn map_commodity(
        &self,
        register: &CommodityRegister,
        matrix: &ExchangeRates,
    ) -> Result<Commodity, Refusal> {
        let currency = register
            .currency
            .clone()
            .unwrap_or_else(|| "EUR".to_owned());
        let mut initial_investment = register.initial_investment;
        let mut average_buy_price = register.average_buy_price;
        if let Some(investment) = register.initial_investment {
            average_buy_price = Some((investment / register.amount).value()?.round(4)?);
            initial_investment = Some(investment.round(2)?);
        } else if let Some(price) = register.average_buy_price {
            initial_investment = Some((register.amount * price).value()?.round(2)?);
            average_buy_price = Some(price.round(4)?);
        }
        let commodity = |market_value| Commodity {
            name: register.name.clone(),
            r#type: register.r#type,
            amount: register.amount,
            unit: register.unit,
            market_value: Some(market_value),
            initial_investment,
            average_buy_price,
            currency: Some(currency.clone()),
            id: core_domain::Uuid::nil(),
        };
        let rate = self.market.metal_price(register.r#type).map_err(|error| {
            Refusal::PassOn(format!("a metal price Python fetches itself ({error})"))
        })?;
        let Some(rate) = rate else {
            let value = register
                .initial_investment
                .unwrap_or_else(|| Dezimal::from(0));
            return Ok(Commodity {
                id: new_id(self.ids)?,
                ..commodity(value)
            });
        };
        let mut amount = register.amount;
        if rate.unit != register.unit {
            let factor = weight_conversion(rate.unit, register.unit)
                .ok_or_else(|| Refusal::PassOn("a unit conversion".to_owned()))?;
            amount = (amount / factor).value()?;
        }
        let mut price = rate.price;
        if rate.currency != currency {
            // `fiat_matrix[rate.currency][currency]`: a `KeyError` is Python's `500`.
            let fiat = matrix
                .get(&rate.currency)
                .and_then(|rates| rates.get(&currency))
                .ok_or_else(|| Refusal::PassOn("a missing fiat rate".to_owned()))?;
            price = (price * *fiat).value()?;
        }
        let value = (amount * price).value()?.round(2)?;
        Ok(Commodity {
            id: new_id(self.ids)?,
            ..commodity(value)
        })
    }
}
