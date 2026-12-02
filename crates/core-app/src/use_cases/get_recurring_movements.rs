// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/application/use_cases/get_recurring_movements.py`.

use core_domain::cashflow::{
    ACCOUNT_MOVEMENT_TYPES, CashflowError, MAX_RECURRING_LOOKBACK_MONTHS, RateConverter,
    RecurringMovements, RecurringMovementsQuery, detect_recurring,
};
use core_domain::dates::add_months;
use core_domain::labeling::LabelCategory;
use core_domain::transactions::AccountTxSelection;

use core_domain::exchange_rate::ExchangeRates;

use crate::ports::{
    Clock, EntityPort, IgnoredRecurringMovementPort, LabelPort, PeriodicFlowPort, ReadError,
    TransactionPort,
};
use crate::use_cases::get_cashflow_summary::{label_ids, unsupported};

/// `MIN_RECURRING_LOOKBACK_MONTHS`.
const MIN_RECURRING_LOOKBACK_MONTHS: i64 = 3;

/// `GetRecurringMovements`: the movements that repeat in the months up to today.
#[derive(Debug, Clone, Copy)]
pub struct GetRecurringMovements<'a> {
    transactions: &'a dyn TransactionPort,
    labels: &'a dyn LabelPort,
    entities: &'a dyn EntityPort,
    flows: &'a dyn PeriodicFlowPort,
    ignored: &'a dyn IgnoredRecurringMovementPort,
    clock: &'a dyn Clock,
    /// The stored exchange rates, `exchange_rate_storage.get()`.
    rates: &'a ExchangeRates,
}

impl<'a> GetRecurringMovements<'a> {
    pub fn new(
        transactions: &'a dyn TransactionPort,
        labels: &'a dyn LabelPort,
        entities: &'a dyn EntityPort,
        flows: &'a dyn PeriodicFlowPort,
        ignored: &'a dyn IgnoredRecurringMovementPort,
        clock: &'a dyn Clock,
        rates: &'a ExchangeRates,
    ) -> Self {
        GetRecurringMovements {
            transactions,
            labels,
            entities,
            flows,
            ignored,
            clock,
            rates,
        }
    }

    /// The recurring movements of the query, the largest monthly amount first.
    pub fn execute(
        &self,
        query: &RecurringMovementsQuery,
    ) -> Result<RecurringMovements, ReadError> {
        let today = self.clock.today();
        let lookback = query
            .lookback_months
            .clamp(MIN_RECURRING_LOOKBACK_MONTHS, MAX_RECURRING_LOOKBACK_MONTHS);
        let types = match query.r#type {
            Some(tx_type) => vec![tx_type],
            None => ACCOUNT_MOVEMENT_TYPES.to_vec(),
        };
        let disabled = self.entities.get_disabled_entities()?;
        let labels = self.labels.get_all()?;
        let excluded = label_ids(&labels, |label| label.category == LabelCategory::Excluded);
        let from_date = add_months(today, -lookback)
            .ok_or_else(|| unsupported(CashflowError::Unsupported("a date beyond the calendar")))?;
        let txs: Vec<_> = self
            .transactions
            .get_account_txs(&AccountTxSelection {
                from_date: Some(from_date),
                to_date: Some(today),
                entities: query.entities.clone(),
                types: Some(types),
                include_linked: false,
                ..AccountTxSelection::default()
            })?
            .into_iter()
            .filter(|tx| tx.base.entity.id.is_none_or(|id| !disabled.contains(&id)))
            .collect();
        let flows = self.flows.get_all()?;
        let convert = RateConverter::new(self.rates, &query.currency).map_err(unsupported)?;
        let ignored = self.ignored.get_all()?;
        let movements = detect_recurring(&txs, &excluded, today, &flows, &convert, &ignored)
            .map_err(unsupported)?;
        Ok(RecurringMovements {
            currency: query.currency.clone(),
            movements,
        })
    }
}
