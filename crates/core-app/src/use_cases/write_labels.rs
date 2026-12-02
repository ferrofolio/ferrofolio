// SPDX-License-Identifier: AGPL-3.0-only

//! Ports of `ferrofolio/application/use_cases/create_label.py`, `update_label.py`
//! and `delete_label.py`.

use core_domain::Uuid;
use core_domain::labeling::{Label, validate_label};
use core_domain::text;

use crate::ports::{LabelStore, LabelingRuleStore};
use crate::use_cases::Refusal;

/// `label.name.strip() if label.name else None`.
fn stripped(name: Option<String>) -> Option<String> {
    name.filter(|name| !name.is_empty())
        .map(|name| text::strip(&name).to_owned())
}

fn validate(label: &Label) -> Result<(), Refusal> {
    validate_label(
        label.key.as_deref(),
        label.name.as_deref(),
        label.description.as_deref(),
        label.category,
        label.subcategory,
    )?;
    Ok(())
}

/// `CreateLabel`.
#[derive(Debug, Clone, Copy)]
pub struct CreateLabel<'a> {
    labels: &'a dyn LabelStore,
}

impl<'a> CreateLabel<'a> {
    pub fn new(labels: &'a dyn LabelStore) -> Self {
        CreateLabel { labels }
    }

    /// Stores the label under `id`, the `uuid4()` of the repository, without a key,
    /// and returns it as stored.
    pub fn execute(&self, mut label: Label, id: Uuid) -> Result<Label, Refusal> {
        label.key = None;
        label.usage = None;
        label.name = stripped(label.name);
        validate(&label)?;
        label.id = id.to_string();
        self.labels.save(&label)?;
        Ok(label)
    }
}

/// `UpdateLabel`.
#[derive(Debug, Clone, Copy)]
pub struct UpdateLabel<'a> {
    labels: &'a dyn LabelStore,
}

impl<'a> UpdateLabel<'a> {
    pub fn new(labels: &'a dyn LabelStore) -> Self {
        UpdateLabel { labels }
    }

    /// Changes the label with `id`. Without a subcategory in the request, a label
    /// that keeps its category keeps its subcategory.
    pub fn execute(
        &self,
        id: Uuid,
        mut label: Label,
        subcategory_provided: bool,
    ) -> Result<(), Refusal> {
        let existing = self.labels.get_by_id(id)?.ok_or(Refusal::LabelNotFound)?;
        if existing.protected() {
            return Err(Refusal::ProtectedLabel);
        }
        label.id = id.to_string();
        label.key = existing.key;
        if !subcategory_provided && label.category == existing.category {
            label.subcategory = existing.subcategory;
        }
        label.name = stripped(label.name);
        validate(&label)?;
        self.labels.update(&label)?;
        Ok(())
    }
}

/// `DeleteLabel`.
#[derive(Debug, Clone, Copy)]
pub struct DeleteLabel<'a> {
    labels: &'a dyn LabelStore,
    rules: &'a dyn LabelingRuleStore,
}

impl<'a> DeleteLabel<'a> {
    pub fn new(labels: &'a dyn LabelStore, rules: &'a dyn LabelingRuleStore) -> Self {
        DeleteLabel { labels, rules }
    }

    /// Deletes the label, and the rules left without a label.
    pub fn execute(&self, id: Uuid) -> Result<(), Refusal> {
        let existing = self.labels.get_by_id(id)?.ok_or(Refusal::LabelNotFound)?;
        if existing.protected() {
            return Err(Refusal::ProtectedLabel);
        }
        self.labels.delete(id)?;
        for rule in self.rules.get_all()? {
            if rule.label_ids.is_empty() {
                let rule_id = Uuid::parse_str(&rule.id)
                    .map_err(|_| Refusal::PassOn("a rule id".to_owned()))?;
                self.rules.delete(rule_id)?;
            }
        }
        Ok(())
    }
}
