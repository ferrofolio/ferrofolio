// SPDX-License-Identifier: AGPL-3.0-only

//! Ports of `ferrofolio/application/use_cases/delete_manual_transaction.py` and
//! `delete_manual_historic_entry.py`.

use core_domain::Uuid;
use core_domain::datetime::DateTime;
use core_domain::fetch_record::DataSource;
use core_domain::historic::HistoricTxDeletion;
use core_domain::transactions::{InvestmentTx, Tx};

use crate::ports::{HistoricStore, IdGenerator, TransactionStore, VirtualImportStore};
use crate::services::manual_imports::refresh_transactions;
use crate::use_cases::Refusal;

/// The prefix of the ref of a transaction a settlement created
/// (`SETTLEMENT_TX_REF_PREFIX`).
pub const SETTLEMENT_TX_REF_PREFIX: &str = "manual-settlement-";

/// `is_settlement_tx(tx)`.
pub fn is_settlement_tx(tx: &InvestmentTx) -> bool {
    tx.base().r#ref.starts_with(SETTLEMENT_TX_REF_PREFIX)
}

/// The ports the writes of manual transactions use.
#[derive(Debug, Clone, Copy)]
pub struct ManualTransactionPorts<'a> {
    pub transactions: &'a dyn TransactionStore,
    pub imports: &'a dyn VirtualImportStore,
    pub ids: &'a dyn IdGenerator,
}

/// `DeleteManualTransaction`.
#[derive(Debug, Clone, Copy)]
pub struct DeleteManualTransaction<'a> {
    ports: ManualTransactionPorts<'a>,
}

impl<'a> DeleteManualTransaction<'a> {
    pub fn new(ports: ManualTransactionPorts<'a>) -> Self {
        DeleteManualTransaction { ports }
    }

    /// Deletes a manual transaction and records the entity's remaining manual
    /// transactions in the manual import of `now`.
    pub fn execute(&self, tx_id: Uuid, now: &DateTime) -> Result<(), Refusal> {
        let existing = self
            .ports
            .transactions
            .get_by_id(tx_id)?
            .ok_or(Refusal::TransactionIdNotFound(tx_id))?;
        let base = match &existing {
            Tx::Account(tx) => &tx.base,
            Tx::Investment(tx) => tx.base(),
        };
        if base.source != DataSource::Manual {
            return Err(Refusal::TransactionIdNotFound(tx_id));
        }
        let entity_id = base
            .entity
            .id
            .ok_or_else(|| Refusal::PassOn("a transaction without an entity".to_owned()))?;
        self.ports.transactions.delete_by_id(tx_id)?;
        let has_transactions = self
            .ports
            .transactions
            .has_by_entity_and_source(entity_id, DataSource::Manual)?;
        refresh_transactions(
            self.ports.imports,
            self.ports.ids,
            entity_id,
            has_transactions,
            now,
        )
    }
}

/// `DeleteManualHistoricEntry`.
#[derive(Debug, Clone, Copy)]
pub struct DeleteManualHistoricEntry<'a> {
    historic: &'a dyn HistoricStore,
    ports: ManualTransactionPorts<'a>,
}

impl<'a> DeleteManualHistoricEntry<'a> {
    pub fn new(historic: &'a dyn HistoricStore, ports: ManualTransactionPorts<'a>) -> Self {
        DeleteManualHistoricEntry { historic, ports }
    }

    /// Deletes a manual entry of the history and the transactions `tx_deletion`
    /// selects.
    pub fn execute(
        &self,
        entry_id: Uuid,
        tx_deletion: HistoricTxDeletion,
        now: &DateTime,
    ) -> Result<(), Refusal> {
        let entry = self
            .historic
            .get_by_id(entry_id, true)?
            .filter(|entry| entry.base().source == DataSource::Manual)
            .ok_or(Refusal::ManualHistoricEntryNotFound(entry_id))?;
        let base = entry.base();
        let entity_id = base
            .entity
            .id
            .ok_or_else(|| Refusal::PassOn("an entry without an entity".to_owned()))?;
        let to_delete = select_txs(
            &base.related_txs,
            base.effective_maturity.as_ref(),
            tx_deletion,
        );
        for tx in &to_delete {
            let id = tx
                .base()
                .id
                .ok_or_else(|| Refusal::PassOn("a transaction without an id".to_owned()))?;
            self.ports.transactions.delete_by_id(id)?;
        }
        self.historic.delete_by_id(base.id)?;
        if !to_delete.is_empty() {
            let has_transactions = self
                .ports
                .transactions
                .has_by_entity_and_source(entity_id, DataSource::Manual)?;
            refresh_transactions(
                self.ports.imports,
                self.ports.ids,
                entity_id,
                has_transactions,
                now,
            )?;
        }
        Ok(())
    }
}

/// `DeleteManualHistoricEntryImpl._select_txs`.
fn select_txs<'t>(
    related: &'t [InvestmentTx],
    effective_maturity: Option<&DateTime>,
    mode: HistoricTxDeletion,
) -> Vec<&'t InvestmentTx> {
    match mode {
        HistoricTxDeletion::All => related.iter().collect(),
        HistoricTxDeletion::Settlement => {
            let tagged: Vec<&InvestmentTx> =
                related.iter().filter(|tx| is_settlement_tx(tx)).collect();
            if !tagged.is_empty() {
                return tagged;
            }
            match effective_maturity {
                Some(maturity) => {
                    let day = maturity.date();
                    related
                        .iter()
                        .filter(|tx| tx.base().date.date() == day)
                        .collect()
                }
                None => Vec::new(),
            }
        }
        HistoricTxDeletion::None => Vec::new(),
    }
}
