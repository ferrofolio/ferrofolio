// SPDX-License-Identifier: AGPL-3.0-only

//! The rule-based half of `TransactionLabelerAdapter`
//! (`ferrofolio/infrastructure/labeling/transaction_labeler_adapter.py`):
//! `classify` links settlements, pairs transfers and applies the rules;
//! `apply_rule` applies one rule to the existing transactions. The external
//! labeling, which asks an AI provider, stays in Python.
//!
//! Every call runs inside the transaction of the request, as Python's run in
//! nested transactions; a step Rust leaves to Python ([`Refusal::PassOn`]) rolls
//! all of it back.

use std::collections::HashSet;

use core_domain::Uuid;
use core_domain::dates::{Date, add_days};
use core_domain::datetime::TimeZone;
use core_domain::labeling::{
    LabelingResult, LabelingRule, LabelingRuleKind, candidate_selection, groups_match,
    matching_rules, rule_labels, transfer_conditions,
};
use core_domain::settlement::{SETTLEMENT_MAX_DAYS, match_settlements};
use core_domain::transactions::{
    ACCOUNT_MOVEMENT_TYPES, AccountTx, AccountTxSelection, LabelOrigin, TransferPair, TxLabel,
};
use core_domain::transfer_pairing::{
    TRANSFER_TX_TYPES, is_pairable, match_transfers, transfer_max_days,
};

use crate::ports::{LabelingRuleStore, TransactionLabelPort, TransactionPort};
use crate::use_cases::Refusal;

const RULE_AND_EXTERNAL: [LabelOrigin; 2] = [LabelOrigin::Rule, LabelOrigin::External];

/// `TransactionLabelerAdapter`, the part that needs no AI provider.
#[derive(Debug, Clone, Copy)]
pub struct TransactionLabeler<'a> {
    transactions: &'a dyn TransactionPort,
    tx_labels: &'a dyn TransactionLabelPort,
    rules: &'a dyn LabelingRuleStore,
    /// The server's local time zone, in which Python reads naive times.
    time_zone: &'a TimeZone,
}

/// The id of a stored transaction; a row without one is not Python's.
fn id_of(tx: &AccountTx) -> Result<Uuid, Refusal> {
    tx.base
        .id
        .ok_or_else(|| Refusal::PassOn("a transaction without an id".to_owned()))
}

fn rule_id(rule: &LabelingRule) -> Result<Uuid, Refusal> {
    Uuid::parse_str(&rule.id).map_err(|_| Refusal::PassOn("a rule id".to_owned()))
}

/// `date ± timedelta(days)`, which Python fails on beyond the calendar.
fn shift(date: Date, days: i64) -> Result<Date, Refusal> {
    add_days(date, days).ok_or_else(|| Refusal::PassOn("a date beyond the calendar".to_owned()))
}

/// The calendar day of a transaction, `tx.date.date()`.
fn day(tx: &AccountTx) -> Result<Date, Refusal> {
    tx.base
        .date
        .date()
        .ok_or_else(|| Refusal::PassOn("a date beyond the calendar".to_owned()))
}

/// The earliest and the latest day of the transactions.
fn day_range(txs: &[&AccountTx]) -> Result<Option<(Date, Date)>, Refusal> {
    let mut range: Option<(Date, Date)> = None;
    for tx in txs {
        let day = day(tx)?;
        range = Some(match range {
            None => (day, day),
            Some((first, last)) => (first.min(day), last.max(day)),
        });
    }
    Ok(range)
}

impl<'a> TransactionLabeler<'a> {
    pub fn new(
        transactions: &'a dyn TransactionPort,
        tx_labels: &'a dyn TransactionLabelPort,
        rules: &'a dyn LabelingRuleStore,
        time_zone: &'a TimeZone,
    ) -> Self {
        TransactionLabeler {
            transactions,
            tx_labels,
            rules,
            time_zone,
        }
    }

    /// `classify(selection)`.
    pub fn classify(&self, selection: &AccountTxSelection) -> Result<LabelingResult, Refusal> {
        let mut txs = self.transactions.get_account_txs(selection)?;
        let mut result = LabelingResult {
            processed: i64::try_from(txs.len()).unwrap_or(i64::MAX),
            ..LabelingResult::default()
        };
        if txs.is_empty() {
            return Ok(result);
        }
        result.linked = self.link(&mut txs)?;

        let rules = self.rules.get_enabled()?;
        let transfer_rules: Vec<&LabelingRule> = rules
            .iter()
            .filter(|rule| rule.kind == LabelingRuleKind::Transfer && !rule.label_ids.is_empty())
            .collect();
        result.paired = self.pair_transfers(&mut txs, &transfer_rules)?;

        for tx in &txs {
            if tx.labels_locked {
                result.skipped_locked += 1;
                continue;
            }
            if tx
                .linked_tx
                .as_ref()
                .is_some_and(|linked| !linked.is_empty())
            {
                result.skipped_linked += 1;
                continue;
            }
            // `transfer_labels.get(tx.transfer_pair.rule_id)`.
            let pair_labels = tx
                .transfer_pair
                .as_ref()
                .and_then(|pair| pair.rule_id)
                .and_then(|pair_rule| {
                    transfer_rules
                        .iter()
                        .find(|rule| Uuid::parse_str(&rule.id).ok() == Some(pair_rule))
                })
                .map(|rule| rule_labels(rule));
            if self.apply_rules(tx, &rules, pair_labels)? {
                result.rule_labeled += 1;
            }
        }
        Ok(result)
    }

    /// `apply_rule(rule)`: how many transactions the rule labeled.
    pub fn apply_rule(&self, rule: &LabelingRule) -> Result<i64, Refusal> {
        if rule.kind == LabelingRuleKind::Transfer {
            return self.apply_transfer_rule(rule);
        }
        if !rule.enabled || rule.label_ids.is_empty() {
            return Ok(0);
        }
        let groups = &rule.conditions;
        let txs = self
            .transactions
            .get_account_txs(&candidate_selection(groups))?;
        let labels = rule_labels(rule);
        let mut applied = 0;
        for tx in &txs {
            if !groups_match(groups, tx)? {
                continue;
            }
            let id = id_of(tx)?;
            let has_external = tx
                .labels
                .iter()
                .flatten()
                .any(|label| label.origin == LabelOrigin::External);
            if has_external {
                self.tx_labels
                    .delete(&[id], Some(&[LabelOrigin::External]))?;
            }
            self.tx_labels.add(id, &labels)?;
            applied += 1;
        }
        Ok(applied)
    }

    /// `_apply_rules(tx, rules, pair_labels)`: whether rules label the transaction.
    fn apply_rules(
        &self,
        tx: &AccountTx,
        rules: &[LabelingRule],
        pair_labels: Option<Vec<TxLabel>>,
    ) -> Result<bool, Refusal> {
        if !core_domain::labeling::LABELABLE_TX_TYPES.contains(&tx.base.r#type) {
            return Ok(false);
        }
        // `new_labels`, a dict by label id in insertion order.
        let mut new_labels: Vec<TxLabel> = Vec::new();
        match pair_labels.filter(|labels| !labels.is_empty()) {
            Some(labels) => {
                for label in labels {
                    match new_labels
                        .iter_mut()
                        .find(|known| known.label_id == label.label_id)
                    {
                        Some(known) => *known = label,
                        None => new_labels.push(label),
                    }
                }
            }
            None => {
                for rule in matching_rules(rules, tx)? {
                    for label in rule_labels(rule) {
                        if !new_labels
                            .iter()
                            .any(|known| known.label_id == label.label_id)
                        {
                            new_labels.push(label);
                        }
                    }
                }
            }
        }
        let current = tx.labels.as_deref().unwrap_or_default();
        let current_rule: HashSet<(Uuid, Option<Uuid>)> = current
            .iter()
            .filter(|label| label.origin == LabelOrigin::Rule)
            .map(|label| (label.label_id, label.rule_id))
            .collect();
        let has_external = current
            .iter()
            .any(|label| label.origin == LabelOrigin::External);
        let target: HashSet<(Uuid, Option<Uuid>)> = new_labels
            .iter()
            .map(|label| (label.label_id, label.rule_id))
            .collect();
        let id = id_of(tx)?;
        if !new_labels.is_empty() {
            if current_rule == target && !has_external {
                return Ok(true);
            }
            self.tx_labels.delete(&[id], Some(&RULE_AND_EXTERNAL))?;
            self.tx_labels.add(id, &new_labels)?;
            return Ok(true);
        }
        if !current_rule.is_empty() {
            self.tx_labels.delete(&[id], Some(&[LabelOrigin::Rule]))?;
        }
        Ok(false)
    }

    /// `_set_rule_labels(tx, labels)`.
    fn set_rule_labels(&self, tx_id: Uuid, labels: &[TxLabel]) -> Result<(), Refusal> {
        self.tx_labels.delete(&[tx_id], Some(&RULE_AND_EXTERNAL))?;
        self.tx_labels.add(tx_id, labels)?;
        Ok(())
    }

    /// `_pair_transfers(txs, rules)`: how many pairs the transfer rules found. The
    /// transfer pairs of the selected transactions are set on them.
    fn pair_transfers(
        &self,
        txs: &mut [AccountTx],
        rules: &[&LabelingRule],
    ) -> Result<i64, Refusal> {
        if rules.is_empty() {
            return Ok(0);
        }
        let mut paired = 0;
        // `selected`: every transaction of the run, by id.
        let selected: HashSet<Option<Uuid>> = txs.iter().map(|tx| tx.base.id).collect();
        // The pairs found for the selected transactions, set on them once the
        // candidates no longer borrow them.
        let mut selected_pairs: Vec<(Option<Uuid>, TransferPair)> = Vec::new();
        let mut candidates: Vec<&AccountTx> = txs.iter().filter(|tx| is_pairable(tx)).collect();
        if let Some((first, last)) = day_range(&candidates)? {
            let gap = rules
                .iter()
                .map(|rule| transfer_max_days(&transfer_conditions(rule)))
                .max()
                .unwrap_or_default();
            let pool_txs = self.transactions.get_account_txs(&AccountTxSelection {
                from_date: Some(shift(first, -gap)?),
                to_date: Some(shift(last, gap)?),
                types: Some(TRANSFER_TX_TYPES.to_vec()),
                include_locked: false,
                include_linked: false,
                ..AccountTxSelection::default()
            })?;
            let mut pool: Vec<&AccountTx> = pool_txs.iter().filter(|tx| is_pairable(tx)).collect();
            let mut taken: HashSet<Option<Uuid>> = HashSet::new();
            for rule in rules {
                let pairs = match_transfers(&candidates, &pool, &transfer_conditions(rule))?;
                if pairs.is_empty() {
                    continue;
                }
                let labels = rule_labels(rule);
                let rule_uuid = rule_id(rule)?;
                for (outflow, inflow) in &pairs {
                    self.tx_labels.add_transfer_pair(
                        id_of(outflow)?,
                        id_of(inflow)?,
                        Some(rule_uuid),
                    )?;
                    for (tx, partner) in [(*outflow, *inflow), (*inflow, *outflow)] {
                        taken.insert(tx.base.id);
                        let pair = TransferPair {
                            tx_id: id_of(partner)?,
                            entity_id: partner.base.entity.id,
                            rule_id: Some(rule_uuid),
                        };
                        if selected.contains(&tx.base.id) {
                            selected_pairs.push((tx.base.id, pair));
                        } else {
                            self.set_rule_labels(id_of(tx)?, &labels)?;
                        }
                    }
                }
                paired += i64::try_from(pairs.len()).unwrap_or(i64::MAX);
                candidates.retain(|tx| !taken.contains(&tx.base.id));
                pool.retain(|tx| !taken.contains(&tx.base.id));
            }
        }
        drop(candidates);
        for (id, pair) in selected_pairs {
            if let Some(tx) = txs.iter_mut().find(|tx| tx.base.id == id) {
                tx.transfer_pair = Some(pair);
            }
        }
        let rule_ids = rules
            .iter()
            .map(|rule| rule_id(rule))
            .collect::<Result<Vec<_>, _>>()?;
        self.tx_labels.delete_unpaired_rule_labels(&rule_ids)?;
        Ok(paired)
    }

    /// `_apply_transfer_rule(rule)`.
    fn apply_transfer_rule(&self, rule: &LabelingRule) -> Result<i64, Refusal> {
        let rule_uuid = rule_id(rule)?;
        self.tx_labels.delete_transfer_pairs_by_rule(rule_uuid)?;
        if !rule.enabled || rule.label_ids.is_empty() {
            self.tx_labels.delete_unpaired_rule_labels(&[rule_uuid])?;
            return Ok(0);
        }
        let conditions = transfer_conditions(rule);
        let entities = match conditions.entities.as_ref().filter(|e| !e.is_empty()) {
            None => None,
            Some(entities) => Some(
                entities
                    .iter()
                    .map(|entity| {
                        Uuid::parse_str(entity)
                            .map_err(|_| Refusal::PassOn("an entity id".to_owned()))
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            ),
        };
        let mut txs = self.transactions.get_account_txs(&AccountTxSelection {
            entities,
            types: Some(TRANSFER_TX_TYPES.to_vec()),
            include_locked: false,
            include_linked: false,
            ..AccountTxSelection::default()
        })?;
        let mut found: Vec<(Option<Uuid>, TransferPair)> = Vec::new();
        {
            let pairable: Vec<&AccountTx> = txs.iter().filter(|tx| is_pairable(tx)).collect();
            for (outflow, inflow) in match_transfers(&pairable, &pairable, &conditions)? {
                self.tx_labels.add_transfer_pair(
                    id_of(outflow)?,
                    id_of(inflow)?,
                    Some(rule_uuid),
                )?;
                for (tx, partner) in [(outflow, inflow), (inflow, outflow)] {
                    found.push((
                        tx.base.id,
                        TransferPair {
                            tx_id: id_of(partner)?,
                            entity_id: partner.base.entity.id,
                            rule_id: Some(rule_uuid),
                        },
                    ));
                }
            }
        }
        for (id, pair) in found {
            if let Some(tx) = txs.iter_mut().find(|tx| tx.base.id == id) {
                tx.transfer_pair = Some(pair);
            }
        }
        let labels = rule_labels(rule);
        let mut applied = 0;
        for tx in &txs {
            if tx
                .transfer_pair
                .as_ref()
                .is_some_and(|pair| pair.rule_id == Some(rule_uuid))
            {
                self.set_rule_labels(id_of(tx)?, &labels)?;
                applied += 1;
            }
        }
        self.tx_labels.delete_unpaired_rule_labels(&[rule_uuid])?;
        Ok(applied)
    }

    /// `_link(txs)`: how many account movements became the cash leg of an
    /// investment; they are marked as linked.
    fn link(&self, txs: &mut [AccountTx]) -> Result<i64, Refusal> {
        let candidates: Vec<&AccountTx> = txs
            .iter()
            .filter(|tx| {
                !tx.labels_locked
                    && tx.linked_tx.as_ref().is_none_or(String::is_empty)
                    && ACCOUNT_MOVEMENT_TYPES.contains(&tx.base.r#type)
            })
            .collect();
        let Some((first, last)) = day_range(&candidates)? else {
            return Ok(0);
        };
        let mut entity_ids: Vec<Uuid> = Vec::new();
        for tx in &candidates {
            let Some(id) = tx.base.entity.id else {
                return Err(Refusal::PassOn(
                    "a transaction without an entity".to_owned(),
                ));
            };
            if !entity_ids.contains(&id) {
                entity_ids.push(id);
            }
        }
        let investment_txs = self.transactions.get_investment_txs_in_range(
            Some(&entity_ids),
            shift(first, -SETTLEMENT_MAX_DAYS)?,
            shift(last, SETTLEMENT_MAX_DAYS)?,
        )?;
        if investment_txs.is_empty() {
            return Ok(0);
        }
        let taken = self.tx_labels.get_linked_refs(&entity_ids)?;
        let owned: Vec<AccountTx> = candidates.into_iter().cloned().collect();
        let links = match_settlements(&owned, &investment_txs, &taken, self.time_zone)?;
        for (tx_id, reference) in &links {
            self.tx_labels.set_linked_tx(*tx_id, Some(reference))?;
            self.tx_labels.delete(&[*tx_id], Some(&RULE_AND_EXTERNAL))?;
            if let Some(tx) = txs.iter_mut().find(|tx| tx.base.id == Some(*tx_id)) {
                tx.linked_tx = Some(reference.clone());
            }
        }
        Ok(i64::try_from(links.len()).unwrap_or(i64::MAX))
    }
}
