// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/application/use_cases/get_transactions.py`.

use core_domain::transactions::{TransactionQueryRequest, Tx};

use crate::ports::{EntityPort, ReadError, TransactionPort};

/// `GetTransactions`: one page of the transactions, without the real transactions
/// of disabled entities.
#[derive(Debug, Clone, Copy)]
pub struct GetTransactions<'a> {
    transactions: &'a dyn TransactionPort,
    entities: &'a dyn EntityPort,
}

impl<'a> GetTransactions<'a> {
    pub fn new(transactions: &'a dyn TransactionPort, entities: &'a dyn EntityPort) -> Self {
        GetTransactions {
            transactions,
            entities,
        }
    }

    /// The transactions of the query, with the disabled entities excluded as
    /// Python sets `query.excluded_entities` before it asks the repository.
    pub fn execute(&self, query: &TransactionQueryRequest) -> Result<Vec<Tx>, ReadError> {
        let mut query = query.clone();
        query.excluded_entities = Some(self.entities.get_disabled_entities()?);
        self.transactions.get_by_filters(&query)
    }
}
