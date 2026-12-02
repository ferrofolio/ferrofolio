// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/application/use_cases/relabel_transactions.py`, without the
//! external labeling, which asks an AI provider and stays in Python.

use core_domain::Uuid;
use core_domain::dates::Date;
use core_domain::labeling::{LABELABLE_TX_TYPES, RelabelResult};
use core_domain::transactions::{AccountTxSelection, LabelOrigin};

use crate::ports::{TransactionLabelPort, TransactionLookup};
use crate::services::transaction_labeler::TransactionLabeler;
use crate::use_cases::Refusal;

/// `DEFAULT_RELABEL_ORIGINS`.
const DEFAULT_RELABEL_ORIGINS: [LabelOrigin; 2] = [LabelOrigin::Rule, LabelOrigin::External];

/// `RelabelRequest`, without `include_external` and `retry_external_unmatched`,
/// which the route leaves to Python.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RelabelRequest {
    pub from_date: Option<Date>,
    pub to_date: Option<Date>,
    pub entities: Option<Vec<Uuid>>,
    pub with_labels: Option<Vec<Uuid>>,
    pub without_labels: Option<Vec<Uuid>>,
    pub unlabeled_only: bool,
    pub origins: Option<Vec<LabelOrigin>>,
    pub dry_run: bool,
}

/// `RelabelTransactions`.
#[derive(Debug, Clone, Copy)]
pub struct RelabelTransactions<'a> {
    transactions: &'a dyn TransactionLookup,
    tx_labels: &'a dyn TransactionLabelPort,
    labeler: TransactionLabeler<'a>,
}

impl<'a> RelabelTransactions<'a> {
    pub fn new(
        transactions: &'a dyn TransactionLookup,
        tx_labels: &'a dyn TransactionLabelPort,
        labeler: TransactionLabeler<'a>,
    ) -> Self {
        RelabelTransactions {
            transactions,
            tx_labels,
            labeler,
        }
    }

    /// The result, and whether Python committed a transaction for it: not for a
    /// dry run nor when nothing matches.
    pub fn execute(&self, request: &RelabelRequest) -> Result<(RelabelResult, bool), Refusal> {
        if let (Some(from_date), Some(to_date)) = (request.from_date, request.to_date)
            && from_date > to_date
        {
            return Err(Refusal::InvalidValue(
                "Start date is after end date".to_owned(),
            ));
        }
        let selection = AccountTxSelection {
            from_date: request.from_date,
            to_date: request.to_date,
            entities: request.entities.clone(),
            types: Some(LABELABLE_TX_TYPES.to_vec()),
            with_labels: request.with_labels.clone(),
            without_labels: request.without_labels.clone(),
            unlabeled_only: request.unlabeled_only,
            include_locked: false,
            include_linked: false,
            ..AccountTxSelection::default()
        };
        if request.dry_run {
            let matched = self.transactions.count_account_txs(&selection)?;
            return Ok((
                RelabelResult {
                    matched,
                    result: None,
                },
                false,
            ));
        }
        let ids = self
            .transactions
            .get_account_txs(&selection)?
            .iter()
            .map(|tx| {
                tx.base
                    .id
                    .ok_or_else(|| Refusal::PassOn("a transaction without an id".to_owned()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if ids.is_empty() {
            return Ok((
                RelabelResult {
                    matched: 0,
                    result: None,
                },
                false,
            ));
        }
        let origins = match request
            .origins
            .as_ref()
            .filter(|origins| !origins.is_empty())
        {
            Some(origins) => origins.clone(),
            None => DEFAULT_RELABEL_ORIGINS.to_vec(),
        };
        self.tx_labels.delete(&ids, Some(&origins))?;
        let result = self.labeler.classify(&AccountTxSelection {
            ids: Some(ids.clone()),
            ..AccountTxSelection::default()
        })?;
        Ok((
            RelabelResult {
                matched: i64::try_from(ids.len()).unwrap_or(i64::MAX),
                result: Some(result),
            },
            true,
        ))
    }
}
