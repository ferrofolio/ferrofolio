// SPDX-License-Identifier: AGPL-3.0-only

//! Ports of `ferrofolio/application/use_cases/create_labeling_rule.py`,
//! `update_labeling_rule.py`, `delete_labeling_rule.py` and
//! `preview_labeling_rule.py`.

use core_domain::Uuid;
use core_domain::labeling::{
    LabelingRule, LabelingRuleConditions, candidate_selection, groups_match,
    validate_condition_groups, validate_rule,
};
use core_domain::text;
use core_domain::transactions::AccountTx;

use crate::ports::{LabelStore, LabelingRuleStore, TransactionLabelPort, TransactionPort};
use crate::services::transaction_labeler::TransactionLabeler;
use crate::use_cases::Refusal;

/// `MAX_PREVIEW_SAMPLES`.
pub const MAX_PREVIEW_SAMPLES: i64 = 50;

/// `SavedLabelingRule`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedLabelingRule {
    pub rule: LabelingRule,
    pub applied: i64,
}

/// The ports the rules write through.
#[derive(Debug, Clone, Copy)]
pub struct RulePorts<'a> {
    pub rules: &'a dyn LabelingRuleStore,
    pub labels: &'a dyn LabelStore,
    pub tx_labels: &'a dyn TransactionLabelPort,
    pub labeler: TransactionLabeler<'a>,
}

/// The name stripped, `None` when nothing is left, and the labels without
/// repetitions.
fn tidy(rule: &mut LabelingRule) {
    rule.name = rule
        .name
        .as_deref()
        .map(text::strip)
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    let mut unique: Vec<String> = Vec::new();
    for label_id in rule.label_ids.drain(..) {
        if !unique.contains(&label_id) {
            unique.push(label_id);
        }
    }
    rule.label_ids = unique;
}

/// `LabelNotFound` unless every label of the rule exists.
fn require_labels(ports: &RulePorts<'_>, rule: &LabelingRule) -> Result<(), Refusal> {
    let known: Vec<String> = ports
        .labels
        .get_all()?
        .into_iter()
        .map(|label| label.id)
        .collect();
    if rule
        .label_ids
        .iter()
        .any(|label_id| !known.contains(label_id))
    {
        return Err(Refusal::LabelNotFound);
    }
    Ok(())
}

fn uuid(id: &str) -> Result<Uuid, Refusal> {
    Uuid::parse_str(id).map_err(|_| Refusal::PassOn("a rule id".to_owned()))
}

/// `CreateLabelingRule`.
#[derive(Debug, Clone, Copy)]
pub struct CreateLabelingRule<'a> {
    ports: RulePorts<'a>,
}

impl<'a> CreateLabelingRule<'a> {
    pub fn new(ports: RulePorts<'a>) -> Self {
        CreateLabelingRule { ports }
    }

    /// Stores the rule under `id`, the `uuid4()` of the repository, and applies it
    /// to the existing transactions if asked.
    pub fn execute(
        &self,
        mut rule: LabelingRule,
        apply_to_existing: bool,
        id: Uuid,
    ) -> Result<SavedLabelingRule, Refusal> {
        tidy(&mut rule);
        validate_rule(rule.kind, &rule.conditions, &rule.label_ids)?;
        require_labels(&self.ports, &rule)?;
        rule.id = id.to_string();
        self.ports.rules.save(&rule)?;
        let applied = if apply_to_existing {
            self.ports.labeler.apply_rule(&rule)?
        } else {
            0
        };
        Ok(SavedLabelingRule { rule, applied })
    }
}

/// `UpdateLabelingRule`.
#[derive(Debug, Clone, Copy)]
pub struct UpdateLabelingRule<'a> {
    ports: RulePorts<'a>,
}

impl<'a> UpdateLabelingRule<'a> {
    pub fn new(ports: RulePorts<'a>) -> Self {
        UpdateLabelingRule { ports }
    }

    /// Changes the rule with `id`; its kind stays as stored.
    pub fn execute(
        &self,
        id: Uuid,
        mut rule: LabelingRule,
        apply_to_existing: bool,
    ) -> Result<SavedLabelingRule, Refusal> {
        let existing = self
            .ports
            .rules
            .get_by_id(id)?
            .ok_or(Refusal::LabelingRuleNotFound)?;
        rule.id = id.to_string();
        tidy(&mut rule);
        rule.kind = existing.kind;
        validate_rule(rule.kind, &rule.conditions, &rule.label_ids)?;
        require_labels(&self.ports, &rule)?;
        self.ports.rules.update(&rule)?;
        let applied = if apply_to_existing {
            self.ports.tx_labels.delete_by_rule(id)?;
            self.ports.labeler.apply_rule(&rule)?
        } else {
            0
        };
        Ok(SavedLabelingRule { rule, applied })
    }
}

/// `DeleteLabelingRule`.
#[derive(Debug, Clone, Copy)]
pub struct DeleteLabelingRule<'a> {
    rules: &'a dyn LabelingRuleStore,
    tx_labels: &'a dyn TransactionLabelPort,
}

impl<'a> DeleteLabelingRule<'a> {
    pub fn new(rules: &'a dyn LabelingRuleStore, tx_labels: &'a dyn TransactionLabelPort) -> Self {
        DeleteLabelingRule { rules, tx_labels }
    }

    /// Deletes the rule with `id` and the labels it gave.
    pub fn execute(&self, id: Uuid) -> Result<(), Refusal> {
        let existing = self
            .rules
            .get_by_id(id)?
            .ok_or(Refusal::LabelingRuleNotFound)?;
        let id = uuid(&existing.id)?;
        self.tx_labels.delete_by_rule(id)?;
        self.rules.delete(id)?;
        Ok(())
    }
}

/// `LabelingRulePreview`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelingRulePreview {
    pub count: i64,
    pub samples: Vec<AccountTx>,
}

/// `PreviewLabelingRule`.
#[derive(Debug, Clone, Copy)]
pub struct PreviewLabelingRule<'a> {
    transactions: &'a dyn TransactionPort,
}

impl<'a> PreviewLabelingRule<'a> {
    pub fn new(transactions: &'a dyn TransactionPort) -> Self {
        PreviewLabelingRule { transactions }
    }

    /// How many transactions the conditions match, with the first `limit` of
    /// them, at most `MAX_PREVIEW_SAMPLES`.
    pub fn execute(
        &self,
        groups: &[LabelingRuleConditions],
        limit: i64,
    ) -> Result<LabelingRulePreview, Refusal> {
        validate_condition_groups(groups)?;
        let txs = self
            .transactions
            .get_account_txs(&candidate_selection(groups))?;
        let mut matches = Vec::new();
        for tx in txs {
            if groups_match(groups, &tx)? {
                matches.push(tx);
            }
        }
        let count = i64::try_from(matches.len()).unwrap_or(i64::MAX);
        let limit = usize::try_from(limit.clamp(0, MAX_PREVIEW_SAMPLES)).unwrap_or(0);
        matches.truncate(limit);
        Ok(LabelingRulePreview {
            count,
            samples: matches,
        })
    }
}
