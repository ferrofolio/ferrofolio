// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/application/use_cases/update_transaction_labels.py`.

use core_domain::Uuid;
use core_domain::transactions::{AccountTxSelection, LabelOrigin, Tx, TxLabel};

use crate::ports::{LabelStore, TransactionLabelPort, TransactionLookup};
use crate::services::transaction_labeler::TransactionLabeler;
use crate::use_cases::Refusal;

/// `UpdateTransactionLabelsRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateTransactionLabelsRequest {
    pub tx_id: Uuid,
    pub label_ids: Vec<Uuid>,
    pub locked: bool,
    pub unlink: bool,
    pub unpair: bool,
}

/// `UpdateTransactionLabels`.
#[derive(Debug, Clone, Copy)]
pub struct UpdateTransactionLabels<'a> {
    transactions: &'a dyn TransactionLookup,
    tx_labels: &'a dyn TransactionLabelPort,
    labels: &'a dyn LabelStore,
    labeler: TransactionLabeler<'a>,
}

impl<'a> UpdateTransactionLabels<'a> {
    pub fn new(
        transactions: &'a dyn TransactionLookup,
        tx_labels: &'a dyn TransactionLabelPort,
        labels: &'a dyn LabelStore,
        labeler: TransactionLabeler<'a>,
    ) -> Self {
        UpdateTransactionLabels {
            transactions,
            tx_labels,
            labels,
            labeler,
        }
    }

    /// Sets the manual labels of an account transaction, and labels it and the
    /// other side of a transfer it leaves again by the rules where they are not
    /// locked.
    pub fn execute(&self, request: &UpdateTransactionLabelsRequest) -> Result<(), Refusal> {
        let Some(Tx::Account(tx)) = self.transactions.get_by_id(request.tx_id)? else {
            return Err(Refusal::TransactionNotFound);
        };
        let mut label_ids: Vec<Uuid> = Vec::new();
        for label_id in &request.label_ids {
            if !label_ids.contains(label_id) {
                label_ids.push(*label_id);
            }
        }
        let known: Vec<String> = self
            .labels
            .get_all()?
            .into_iter()
            .map(|label| label.id)
            .collect();
        if label_ids
            .iter()
            .any(|label_id| !known.contains(&label_id.to_string()))
        {
            return Err(Refusal::LabelNotFound);
        }
        let id = tx
            .base
            .id
            .ok_or_else(|| Refusal::PassOn("a transaction without an id".to_owned()))?;
        let pair = if request.unpair {
            tx.transfer_pair.clone()
        } else {
            None
        };
        let linked = tx.linked_tx.is_some();
        let locked = request.locked || (request.unlink && linked) || pair.is_some();

        self.tx_labels.delete(&[id], None)?;
        let labels: Vec<TxLabel> = label_ids
            .iter()
            .map(|label_id| TxLabel {
                label_id: *label_id,
                origin: LabelOrigin::Manual,
                rule_id: None,
                provider: None,
                confidence: None,
            })
            .collect();
        if !labels.is_empty() {
            self.tx_labels.add(id, &labels)?;
        }
        if request.unlink
            && tx
                .linked_tx
                .as_ref()
                .is_some_and(|linked| !linked.is_empty())
        {
            self.tx_labels.set_linked_tx(id, None)?;
        }
        if pair.is_some() {
            self.tx_labels.delete_transfer_pair(id)?;
        }
        self.tx_labels.set_locked(&[id], locked)?;
        if !locked {
            self.labeler.classify(&AccountTxSelection {
                ids: Some(vec![id]),
                ..AccountTxSelection::default()
            })?;
        }
        if let Some(pair) = pair {
            self.labeler.classify(&AccountTxSelection {
                ids: Some(vec![pair.tx_id]),
                ..AccountTxSelection::default()
            })?;
        }
        Ok(())
    }
}
