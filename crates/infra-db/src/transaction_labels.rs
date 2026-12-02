// SPDX-License-Identifier: AGPL-3.0-only

//! The labels, transfer pairs and settlement links of account transactions,
//! `ferrofolio/infrastructure/repository/labeling/transaction_label_repository.py`:
//! the statements the rule-based labeling runs, with Python's queries and chunks.

use std::collections::HashSet;

use core_app::ports::{PortError, ReadError, TransactionLabelPort};
use core_domain::Uuid;
use core_domain::transactions::{LabelOrigin, TxLabel};
use rusqlite::types::Value;

use crate::Database;
use crate::columns::{Columns, sqlite};

/// `TransactionLabelQueries.INSERT`.
const INSERT: &str = "
        INSERT OR IGNORE INTO account_transaction_labels
            (tx_id, label_id, origin, rule_id, provider, confidence, created_at)
        VALUES (?, ?, ?, ?, ?, ?, ?)
    ";

/// `TransactionLabelQueries.DELETE_BY_RULE`.
const DELETE_BY_RULE: &str = "
        DELETE FROM account_transaction_labels
        WHERE rule_id = ?
          AND origin = 'RULE'
          AND tx_id IN (SELECT id FROM account_transactions WHERE labels_locked = FALSE)
    ";

/// `TransactionLabelQueries.SET_LINKED_TX`.
const SET_LINKED_TX: &str = "UPDATE account_transactions SET linked_tx = ? WHERE id = ?";

/// `TransactionLabelQueries.INSERT_TRANSFER_PAIR`.
const INSERT_TRANSFER_PAIR: &str = "
        INSERT INTO account_transfer_pairs (tx_id, paired_tx_id, rule_id, created_at)
        VALUES (?, ?, ?, ?)
    ";

/// `TransactionLabelQueries.DELETE_TRANSFER_PAIR`.
const DELETE_TRANSFER_PAIR: &str = "
        DELETE FROM account_transfer_pairs WHERE tx_id = ? OR paired_tx_id = ?
    ";

/// `TransactionLabelQueries.DELETE_TRANSFER_PAIRS_BY_RULE`.
const DELETE_TRANSFER_PAIRS_BY_RULE: &str = "
        DELETE FROM account_transfer_pairs
        WHERE rule_id = ?
          AND tx_id IN (SELECT id FROM account_transactions WHERE labels_locked = FALSE)
          AND paired_tx_id IN (SELECT id FROM account_transactions WHERE labels_locked = FALSE)
    ";

/// `SQL_CHUNK_SIZE` of `labeling/common.py`.
const SQL_CHUNK_SIZE: usize = 500;

/// `TransactionLabelRepository`, for one write on the database a login opened.
#[derive(Debug)]
pub struct TransactionLabelRepository<'a> {
    database: &'a Database,
    /// The time the rows it writes are stamped with.
    now: String,
}

impl<'a> TransactionLabelRepository<'a> {
    /// The repository for a write at `now`, `datetime.now(tzlocal()).isoformat()`.
    pub fn at(database: &'a Database, now: &str) -> Self {
        TransactionLabelRepository {
            database,
            now: now.to_owned(),
        }
    }

    fn execute(&self, sql: &str, params: impl rusqlite::Params) -> Result<(), ReadError> {
        self.database.execute(sql, params).map_err(failed)?;
        Ok(())
    }
}

fn failed(error: rusqlite::Error) -> ReadError {
    ReadError::Failed(PortError(error.to_string()))
}

/// `", ".join("?" for _ in items)`.
fn placeholders(count: usize) -> String {
    vec!["?"; count].join(", ")
}

fn texts(ids: &[Uuid]) -> Vec<String> {
    ids.iter().map(Uuid::to_string).collect()
}

impl TransactionLabelPort for TransactionLabelRepository<'_> {
    fn add(&self, tx_id: Uuid, labels: &[TxLabel]) -> Result<(), ReadError> {
        for label in labels {
            self.execute(
                INSERT,
                rusqlite::params![
                    tx_id.to_string(),
                    label.label_id.to_string(),
                    label.origin.as_str(),
                    label.rule_id.map(|id| id.to_string()),
                    label.provider,
                    label.confidence.map(|confidence| confidence.to_string()),
                    self.now,
                ],
            )?;
        }
        Ok(())
    }

    fn delete(&self, tx_ids: &[Uuid], origins: Option<&[LabelOrigin]>) -> Result<(), ReadError> {
        for chunk in texts(tx_ids).chunks(SQL_CHUNK_SIZE) {
            let mut sql = format!(
                "DELETE FROM account_transaction_labels WHERE tx_id IN ({})",
                placeholders(chunk.len())
            );
            let mut params: Vec<Value> = chunk.iter().cloned().map(Value::Text).collect();
            if let Some(origins) = origins.filter(|origins| !origins.is_empty()) {
                sql.push_str(&format!(" AND origin IN ({})", placeholders(origins.len())));
                params.extend(
                    origins
                        .iter()
                        .map(|origin| Value::Text(origin.as_str().to_owned())),
                );
            }
            self.execute(&sql, rusqlite::params_from_iter(params))?;
        }
        Ok(())
    }

    fn delete_by_rule(&self, rule_id: Uuid) -> Result<(), ReadError> {
        self.execute(DELETE_BY_RULE, [rule_id.to_string()])
    }

    fn set_locked(&self, tx_ids: &[Uuid], locked: bool) -> Result<(), ReadError> {
        for chunk in texts(tx_ids).chunks(SQL_CHUNK_SIZE) {
            let sql = format!(
                "UPDATE account_transactions SET labels_locked = ? WHERE id IN ({})",
                placeholders(chunk.len())
            );
            let mut params: Vec<Value> = vec![Value::Integer(i64::from(locked))];
            params.extend(chunk.iter().cloned().map(Value::Text));
            self.execute(&sql, rusqlite::params_from_iter(params))?;
        }
        Ok(())
    }

    fn set_linked_tx(&self, tx_id: Uuid, linked_tx: Option<&str>) -> Result<(), ReadError> {
        self.execute(
            SET_LINKED_TX,
            rusqlite::params![linked_tx, tx_id.to_string()],
        )
    }

    fn get_linked_refs(&self, entity_ids: &[Uuid]) -> Result<HashSet<(Uuid, String)>, ReadError> {
        if entity_ids.is_empty() {
            return Ok(HashSet::new());
        }
        let sql = format!(
            "
                SELECT entity_id, linked_tx
                FROM account_transactions
                WHERE linked_tx IS NOT NULL AND entity_id IN ({})
                ",
            placeholders(entity_ids.len())
        );
        let mut statement = self.database.connection.prepare(&sql).map_err(sqlite)?;
        let mut rows = statement
            .query(rusqlite::params_from_iter(texts(entity_ids)))
            .map_err(sqlite)?;
        let mut refs = HashSet::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            let columns = Columns::new(row);
            refs.insert((
                columns.uuid("entity_id")?,
                columns.required_string("linked_tx")?,
            ));
        }
        Ok(refs)
    }

    fn add_transfer_pair(
        &self,
        tx_id: Uuid,
        paired_tx_id: Uuid,
        rule_id: Option<Uuid>,
    ) -> Result<(), ReadError> {
        let rule = rule_id.map(|id| id.to_string());
        self.execute(
            INSERT_TRANSFER_PAIR,
            rusqlite::params![tx_id.to_string(), paired_tx_id.to_string(), rule, self.now],
        )?;
        self.execute(
            INSERT_TRANSFER_PAIR,
            rusqlite::params![paired_tx_id.to_string(), tx_id.to_string(), rule, self.now],
        )
    }

    fn delete_transfer_pair(&self, tx_id: Uuid) -> Result<(), ReadError> {
        let id = tx_id.to_string();
        self.execute(DELETE_TRANSFER_PAIR, [&id, &id])
    }

    fn delete_transfer_pairs_by_rule(&self, rule_id: Uuid) -> Result<(), ReadError> {
        self.execute(DELETE_TRANSFER_PAIRS_BY_RULE, [rule_id.to_string()])
    }

    fn delete_unpaired_rule_labels(&self, rule_ids: &[Uuid]) -> Result<(), ReadError> {
        if rule_ids.is_empty() {
            return Ok(());
        }
        let sql = format!(
            "
                DELETE FROM account_transaction_labels
                WHERE origin = 'RULE'
                  AND rule_id IN ({})
                  AND tx_id IN (SELECT id FROM account_transactions WHERE labels_locked = FALSE)
                  AND tx_id NOT IN (SELECT tx_id FROM account_transfer_pairs)
                ",
            placeholders(rule_ids.len())
        );
        self.execute(&sql, rusqlite::params_from_iter(texts(rule_ids)))
    }
}
