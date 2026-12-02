// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/application/use_cases/settle_pending_flow.py`: a pending
//! flow is booked on a manual account, converted with the fiat rates where the
//! currencies differ, and marked completed.

use core_domain::Uuid;
use core_domain::datetime::DateTime;
use core_domain::dezimal::Dezimal;
use core_domain::earnings_expenses::{FlowStatus, FlowType};
use core_domain::fetch_record::DataSource;
use core_domain::global_position::{PositionQueryRequest, ProductPosition, ProductType};

use crate::ports::PendingFlowStore;
use crate::ports::market::PositionMarket;
use crate::services::manual_imports::new_id;
use crate::services::position_snapshot::ManualPositionSnapshotWriter;
use crate::use_cases::Refusal;

/// Why settling a flow failed in a way the route answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettleError {
    /// `ValueError(message)`: `400 INVALID_REQUEST`.
    InvalidValue(String),
    Refused(Refusal),
}

impl<E: Into<Refusal>> From<E> for SettleError {
    fn from(error: E) -> Self {
        SettleError::Refused(error.into())
    }
}

/// `SettlePendingFlowImpl`.
#[derive(Debug, Clone, Copy)]
pub struct SettlePendingFlow<'a> {
    pub flows: &'a dyn PendingFlowStore,
    pub market: &'a dyn PositionMarket,
    pub snapshots: ManualPositionSnapshotWriter<'a>,
}

impl SettlePendingFlow<'_> {
    pub fn execute(
        &self,
        flow_id: Uuid,
        account_id: Uuid,
        now: &DateTime,
    ) -> Result<(), SettleError> {
        let ports = self.snapshots.ports();
        let mut flow = self
            .flows
            .get_by_id(flow_id)?
            .ok_or(Refusal::FlowNotFound)?;
        // `_locate_account`: the manual account among the virtual positions.
        let positions = ports
            .positions
            .get_last_grouped_by_entity(&PositionQueryRequest {
                real: Some(false),
                ..PositionQueryRequest::default()
            })?;
        let mut located = None;
        'search: for (entity, position) in positions {
            if let Some(ProductPosition::Accounts(accounts)) =
                position.products.get(&ProductType::Account)
            {
                for (index, account) in accounts.entries.iter().enumerate() {
                    if account.id == Some(account_id) && account.source == DataSource::Manual {
                        located = Some((entity, position, index));
                        break 'search;
                    }
                }
            }
        }
        let (entity, mut position, index) =
            located.ok_or(Refusal::ManualAccountNotFound(account_id))?;
        let signed = match flow.flow_type {
            FlowType::Earning => flow.amount,
            FlowType::Expense => (-flow.amount).value()?,
        };
        let Some(ProductPosition::Accounts(accounts)) =
            position.products.get_mut(&ProductType::Account)
        else {
            return Err(Refusal::PassOn("an account container".to_owned()).into());
        };
        let Some(account) = accounts.entries.get_mut(index) else {
            return Err(Refusal::PassOn("an account".to_owned()).into());
        };
        let converted = self.convert(signed, &flow.currency, &account.currency)?;
        account.total = (account.total + converted).value()?;

        position.id = new_id(ports.ids)?;
        position.date = Some(*now);
        position.source = DataSource::Manual;
        self.snapshots.write(&entity, position, true)?;

        flow.status = FlowStatus::Completed;
        flow.status_changed_at = Some(*now);
        self.flows.update(&flow)?;
        Ok(())
    }

    /// `_convert`.
    fn convert(&self, amount: Dezimal, source: &str, target: &str) -> Result<Dezimal, SettleError> {
        if source == target {
            return Ok(amount);
        }
        let matrix = self.market.fiat_matrix().map_err(|error| {
            Refusal::PassOn(format!("exchange rates Python fetches itself ({error})"))
        })?;
        let Some(rate) = matrix.get(target).and_then(|rates| rates.get(source)) else {
            return Err(SettleError::InvalidValue(format!(
                "Missing exchange rate {source}->{target}"
            )));
        };
        if rate.is_zero() {
            return Err(SettleError::InvalidValue(format!(
                "Invalid exchange rate {source}->{target}"
            )));
        }
        Ok((amount / *rate).value()?)
    }
}
