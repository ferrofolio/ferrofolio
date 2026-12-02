// SPDX-License-Identifier: AGPL-3.0-only

//! Ports of `ferrofolio/application/use_cases/save_periodic_flow.py`,
//! `update_periodic_flow.py`, `delete_periodic_flow.py`, `save_pending_flow.py`,
//! `update_pending_flow.py` and `delete_pending_flow.py`.

use core_domain::Uuid;
use core_domain::datetime::DateTime;
use core_domain::earnings_expenses::{PendingFlow, PeriodicFlow};
use core_domain::labeling::LabelCategory;

use crate::ports::{LabelStore, PendingFlowStore, PeriodicFlowStore, StoredPeriodicFlow};
use crate::use_cases::Refusal;

/// The subtype of a real estate flow that a loan keeps in step with itself.
const LOAN_SUBTYPE: &str = "LOAN";

/// The label a flow names must exist and may not be excluded from the budget.
fn check_label(labels: &dyn LabelStore, label_id: Option<&str>) -> Result<(), Refusal> {
    let Some(label_id) = label_id else {
        return Ok(());
    };
    let id = Uuid::parse_str(label_id).map_err(|_| Refusal::PassOn("a label id".to_owned()))?;
    let label = labels.get_by_id(id)?.ok_or(Refusal::LabelNotFound)?;
    if label.category == LabelCategory::Excluded {
        return Err(Refusal::InvalidBudgetLabel);
    }
    Ok(())
}

/// `SavePeriodicFlow`.
#[derive(Debug, Clone, Copy)]
pub struct SavePeriodicFlow<'a> {
    flows: &'a dyn PeriodicFlowStore,
    labels: &'a dyn LabelStore,
}

impl<'a> SavePeriodicFlow<'a> {
    pub fn new(flows: &'a dyn PeriodicFlowStore, labels: &'a dyn LabelStore) -> Self {
        SavePeriodicFlow { flows, labels }
    }

    /// Stores the flow, which carries the `uuid4()` of the repository as its id.
    pub fn execute(&self, flow: &PeriodicFlow) -> Result<(), Refusal> {
        check_label(self.labels, flow.label_id.as_deref())?;
        self.flows.save(flow)?;
        Ok(())
    }
}

/// `UpdatePeriodicFlow`.
#[derive(Debug, Clone, Copy)]
pub struct UpdatePeriodicFlow<'a> {
    flows: &'a dyn PeriodicFlowStore,
    labels: &'a dyn LabelStore,
}

impl<'a> UpdatePeriodicFlow<'a> {
    pub fn new(flows: &'a dyn PeriodicFlowStore, labels: &'a dyn LabelStore) -> Self {
        UpdatePeriodicFlow { flows, labels }
    }

    /// Changes the flow with the flow's id; an unknown id changes nothing. Without
    /// a label in the request a flow keeps its label, and a flow a loan of a real
    /// estate keeps in step keeps everything but its name, icon, maximum and label.
    pub fn execute(&self, mut flow: PeriodicFlow, label_id_provided: bool) -> Result<(), Refusal> {
        let id = Uuid::parse_str(&flow.id).map_err(|_| Refusal::PassOn("a flow id".to_owned()))?;
        let existing = self.flows.get_by_id(id)?;
        match &existing {
            Some(existing) if !label_id_provided => {
                flow.label_id = existing.flow.label_id.clone();
            }
            _ => check_label(self.labels, flow.label_id.as_deref())?,
        }
        if let Some(StoredPeriodicFlow {
            flow: existing,
            amount_kept,
        }) = existing
            && existing
                .real_estate_flow
                .as_ref()
                .is_some_and(|info| info.flow_subtype == LOAN_SUBTYPE)
        {
            if !amount_kept {
                return Err(Refusal::PassOn(
                    "an amount whose stored text Python writes back".to_owned(),
                ));
            }
            flow.amount = existing.amount;
            flow.currency = existing.currency;
            flow.flow_type = existing.flow_type;
            flow.frequency = existing.frequency;
            flow.category = existing.category;
            flow.enabled = existing.enabled;
            flow.since = existing.since;
            flow.until = existing.until;
            flow.linked = existing.linked;
            flow.real_estate_flow = existing.real_estate_flow;
        }
        self.flows.update(&flow)?;
        Ok(())
    }
}

/// `DeletePeriodicFlow`.
#[derive(Debug, Clone, Copy)]
pub struct DeletePeriodicFlow<'a> {
    flows: &'a dyn PeriodicFlowStore,
}

impl<'a> DeletePeriodicFlow<'a> {
    pub fn new(flows: &'a dyn PeriodicFlowStore) -> Self {
        DeletePeriodicFlow { flows }
    }

    pub fn execute(&self, flow_id: Uuid) -> Result<(), Refusal> {
        self.flows.delete(flow_id)?;
        Ok(())
    }
}

/// `SavePendingFlow`.
#[derive(Debug, Clone, Copy)]
pub struct SavePendingFlow<'a> {
    flows: &'a dyn PendingFlowStore,
}

impl<'a> SavePendingFlow<'a> {
    pub fn new(flows: &'a dyn PendingFlowStore) -> Self {
        SavePendingFlow { flows }
    }

    /// Stores the flow, which carries its new id, with `now` as the time of its
    /// last status change.
    pub fn execute(&self, mut flow: PendingFlow, now: DateTime) -> Result<(), Refusal> {
        if flow.status_changed_at.is_none() {
            flow.status_changed_at = Some(now);
        }
        self.flows.save(&flow)?;
        Ok(())
    }
}

/// `UpdatePendingFlow`.
#[derive(Debug, Clone, Copy)]
pub struct UpdatePendingFlow<'a> {
    flows: &'a dyn PendingFlowStore,
}

impl<'a> UpdatePendingFlow<'a> {
    pub fn new(flows: &'a dyn PendingFlowStore) -> Self {
        UpdatePendingFlow { flows }
    }

    /// Changes the flow; a change of its status takes `now` as the time of it.
    pub fn execute(&self, mut flow: PendingFlow, now: DateTime) -> Result<(), Refusal> {
        let id = Uuid::parse_str(&flow.id).map_err(|_| Refusal::PassOn("a flow id".to_owned()))?;
        let existing = self.flows.get_by_id(id)?.ok_or(Refusal::FlowNotFound)?;
        flow.status_changed_at = if existing.status == flow.status {
            existing.status_changed_at
        } else {
            Some(now)
        };
        self.flows.update(&flow)?;
        Ok(())
    }
}

/// `DeletePendingFlow`.
#[derive(Debug, Clone, Copy)]
pub struct DeletePendingFlow<'a> {
    flows: &'a dyn PendingFlowStore,
}

impl<'a> DeletePendingFlow<'a> {
    pub fn new(flows: &'a dyn PendingFlowStore) -> Self {
        DeletePendingFlow { flows }
    }

    pub fn execute(&self, flow_id: Uuid) -> Result<(), Refusal> {
        self.flows.delete(flow_id)?;
        Ok(())
    }
}
