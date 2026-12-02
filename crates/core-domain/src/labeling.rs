// SPDX-License-Identifier: AGPL-3.0-only

//! Labels of transactions and the rules that assign them, the part of
//! `ferrofolio/domain/labeling.py` the ported routes read and write: the types,
//! the validation of labels and rules, and how a rule's conditions match a
//! transaction.
//!
//! Python compiles a `REGEX` text condition with its `re` module, whose syntax and
//! errors Rust does not reproduce; where Python would compile or match one, the
//! functions report [`NeedsPython`] and the route passes the request on.

use crate::Dezimal;
use crate::dates::Date;
use crate::pyrepr::repr_str;
use crate::python_text::normalize_text;
use crate::transactions::{
    AccountTx, AccountTxSelection, LabelOrigin, TxLabel, TxType, is_valid_iban_format,
};
use crate::{Uuid, text};

/// `LABELABLE_TX_TYPES`.
pub const LABELABLE_TX_TYPES: [TxType; 4] = [
    TxType::Inflow,
    TxType::Outflow,
    TxType::Interest,
    TxType::Fee,
];
/// `MAX_REGEX_LENGTH`.
pub const MAX_REGEX_LENGTH: usize = 200;
/// `MAX_LABEL_NAME_LENGTH`.
pub const MAX_LABEL_NAME_LENGTH: usize = 64;
/// `MAX_LABEL_DESCRIPTION_LENGTH`.
pub const MAX_LABEL_DESCRIPTION_LENGTH: usize = 300;
/// `DEFAULT_TRANSFER_MAX_DAYS`.
pub const DEFAULT_TRANSFER_MAX_DAYS: i64 = 3;
/// `MAX_TRANSFER_MAX_DAYS`.
pub const MAX_TRANSFER_MAX_DAYS: i64 = 31;
/// `MAX_CONDITION_GROUPS`.
pub const MAX_CONDITION_GROUPS: usize = 5;
/// `MAX_TEXT_VALUES`.
pub const MAX_TEXT_VALUES: usize = 20;

/// The keys of the labels that cannot be changed or deleted
/// (`PROTECTED_LABEL_KEYS`).
pub const PROTECTED_LABEL_KEYS: [&str; 1] = ["internal_transfer"];

/// `LabelCategory`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelCategory {
    Income,
    Expense,
    Excluded,
}

impl LabelCategory {
    pub fn value(self) -> &'static str {
        match self {
            LabelCategory::Income => "INCOME",
            LabelCategory::Expense => "EXPENSE",
            LabelCategory::Excluded => "EXCLUDED",
        }
    }

    /// `LabelCategory(value)`, with Python's message for any other value.
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "INCOME" => Ok(LabelCategory::Income),
            "EXPENSE" => Ok(LabelCategory::Expense),
            "EXCLUDED" => Ok(LabelCategory::Excluded),
            other => Err(format!("{} is not a valid LabelCategory", repr_str(other))),
        }
    }
}

impl LabelCategory {
    /// The subcategory `Label.__post_init__` gives a label of this category without
    /// one.
    pub fn default_subcategory(self) -> LabelSubcategory {
        if self == LabelCategory::Expense {
            LabelSubcategory::Need
        } else {
            LabelSubcategory::None
        }
    }

    /// `LABEL_SUBCATEGORIES[category]`: whether a label of this category may have
    /// the subcategory.
    pub fn allows(self, subcategory: LabelSubcategory) -> bool {
        matches!(
            (self, subcategory),
            (LabelCategory::Income, LabelSubcategory::None)
                | (
                    LabelCategory::Expense,
                    LabelSubcategory::Need | LabelSubcategory::Wants
                )
                | (
                    LabelCategory::Excluded,
                    LabelSubcategory::Savings | LabelSubcategory::None
                )
        )
    }
}

/// `LabelSubcategory`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelSubcategory {
    Need,
    Wants,
    Savings,
    None,
}

impl LabelSubcategory {
    pub fn value(self) -> &'static str {
        match self {
            LabelSubcategory::Need => "NEED",
            LabelSubcategory::Wants => "WANTS",
            LabelSubcategory::Savings => "SAVINGS",
            LabelSubcategory::None => "NONE",
        }
    }

    /// `LabelSubcategory(value)`, with Python's message for any other value.
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "NEED" => Ok(LabelSubcategory::Need),
            "WANTS" => Ok(LabelSubcategory::Wants),
            "SAVINGS" => Ok(LabelSubcategory::Savings),
            "NONE" => Ok(LabelSubcategory::None),
            other => Err(format!(
                "{} is not a valid LabelSubcategory",
                repr_str(other)
            )),
        }
    }
}

/// `Label`, as the repository reads it: every field but `usage` comes from the
/// `labels` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label {
    /// `str(UUID(...))` of the stored id.
    pub id: String,
    pub key: Option<String>,
    pub name: Option<String>,
    pub description: Option<String>,
    pub color: Option<String>,
    pub icon: Option<String>,
    pub category: LabelCategory,
    pub subcategory: LabelSubcategory,
    /// How many transactions carry the label.
    pub usage: Option<u64>,
}

impl Label {
    /// `protected`, set in `__post_init__`: the key is one of
    /// `PROTECTED_LABEL_KEYS`.
    pub fn protected(&self) -> bool {
        self.key
            .as_deref()
            .is_some_and(|key| PROTECTED_LABEL_KEYS.contains(&key))
    }
}

/// `LabelingRuleKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelingRuleKind {
    Match,
    Transfer,
}

impl LabelingRuleKind {
    pub fn value(self) -> &'static str {
        match self {
            LabelingRuleKind::Match => "MATCH",
            LabelingRuleKind::Transfer => "TRANSFER",
        }
    }

    /// `LabelingRuleKind(value)`: the member with exactly this value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "MATCH" => Some(LabelingRuleKind::Match),
            "TRANSFER" => Some(LabelingRuleKind::Transfer),
            _ => None,
        }
    }
}

/// `TextMatchOperator`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextMatchOperator {
    Contains,
    StartsWith,
    Equals,
    Regex,
}

impl TextMatchOperator {
    pub fn value(self) -> &'static str {
        match self {
            TextMatchOperator::Contains => "CONTAINS",
            TextMatchOperator::StartsWith => "STARTS_WITH",
            TextMatchOperator::Equals => "EQUALS",
            TextMatchOperator::Regex => "REGEX",
        }
    }

    /// `TextMatchOperator(value)`: the member with exactly this value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "CONTAINS" => Some(TextMatchOperator::Contains),
            "STARTS_WITH" => Some(TextMatchOperator::StartsWith),
            "EQUALS" => Some(TextMatchOperator::Equals),
            "REGEX" => Some(TextMatchOperator::Regex),
            _ => None,
        }
    }
}

/// `TextMatchField`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextMatchField {
    Any,
    Name,
    Counterparty,
}

impl TextMatchField {
    pub fn value(self) -> &'static str {
        match self {
            TextMatchField::Any => "ANY",
            TextMatchField::Name => "NAME",
            TextMatchField::Counterparty => "COUNTERPARTY",
        }
    }

    /// `TextMatchField(value)`: the member with exactly this value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "ANY" => Some(TextMatchField::Any),
            "NAME" => Some(TextMatchField::Name),
            "COUNTERPARTY" => Some(TextMatchField::Counterparty),
            _ => None,
        }
    }
}

/// `TextCondition`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextCondition {
    pub values: Vec<String>,
    pub operator: TextMatchOperator,
    pub field: TextMatchField,
}

/// `LabelingRuleConditions`: one group of conditions, all of which a transaction
/// must meet.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LabelingRuleConditions {
    pub types: Option<Vec<TxType>>,
    pub min_amount: Option<Dezimal>,
    pub max_amount: Option<Dezimal>,
    pub currency: Option<String>,
    pub from_date: Option<Date>,
    pub to_date: Option<Date>,
    pub day_from: Option<i64>,
    pub day_to: Option<i64>,
    /// `str(UUID(...))` of each entity.
    pub entities: Option<Vec<String>>,
    pub text: Option<TextCondition>,
    pub max_days: Option<i64>,
    pub ibans: Option<Vec<String>>,
}

/// `LabelingRule`, as the repository reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelingRule {
    /// `str(UUID(...))` of the stored id.
    pub id: String,
    pub conditions: Vec<LabelingRuleConditions>,
    /// `str(UUID(...))` of each label, in the order the query returns them.
    pub label_ids: Vec<String>,
    pub name: Option<String>,
    pub enabled: bool,
    pub kind: LabelingRuleKind,
}

/// `InvalidLabelingRule`, with its details, which the API answers with `400`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidLabelingRule(pub String);

/// A check or a match Python makes with its `re` module, which Rust leaves to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NeedsPython;

/// Why a rule or a group of conditions is not accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleCheck {
    Invalid(InvalidLabelingRule),
    /// Python would compile a regular expression next.
    Regex,
}

fn invalid(details: impl Into<String>) -> RuleCheck {
    RuleCheck::Invalid(InvalidLabelingRule(details.into()))
}

/// `len(text)` in characters, as Python counts a `str`.
fn chars(text: &str) -> usize {
    text.chars().count()
}

/// `validate_label(label)`.
pub fn validate_label(
    key: Option<&str>,
    name: Option<&str>,
    description: Option<&str>,
    category: LabelCategory,
    subcategory: LabelSubcategory,
) -> Result<(), InvalidLabelingRule> {
    let has_key = key.is_some_and(|key| !key.is_empty());
    let has_name = name.is_some_and(|name| !text::strip(name).is_empty());
    if !has_key && !has_name {
        return Err(InvalidLabelingRule("Label name is required".to_owned()));
    }
    if name.is_some_and(|name| chars(name) > MAX_LABEL_NAME_LENGTH) {
        return Err(InvalidLabelingRule("Label name is too long".to_owned()));
    }
    if description.is_some_and(|description| chars(description) > MAX_LABEL_DESCRIPTION_LENGTH) {
        return Err(InvalidLabelingRule(
            "Label description is too long".to_owned(),
        ));
    }
    if !category.allows(subcategory) {
        return Err(InvalidLabelingRule(
            "Subcategory is not allowed for this label category".to_owned(),
        ));
    }
    Ok(())
}

/// `_has_conditions`.
fn has_conditions(conditions: &LabelingRuleConditions) -> bool {
    conditions
        .types
        .as_ref()
        .is_some_and(|types| !types.is_empty())
        || conditions.min_amount.is_some()
        || conditions.max_amount.is_some()
        || conditions
            .currency
            .as_ref()
            .is_some_and(|currency| !currency.is_empty())
        || conditions.from_date.is_some()
        || conditions.to_date.is_some()
        || conditions.day_from.is_some()
        || conditions.day_to.is_some()
        || conditions
            .entities
            .as_ref()
            .is_some_and(|entities| !entities.is_empty())
        || conditions.text.is_some()
        || conditions
            .ibans
            .as_ref()
            .is_some_and(|ibans| !ibans.is_empty())
}

/// `validate_conditions(conditions)`.
pub fn validate_conditions(conditions: &LabelingRuleConditions) -> Result<(), RuleCheck> {
    if !has_conditions(conditions) {
        return Err(invalid("At least one condition is required"));
    }
    if conditions.max_days.is_some() {
        return Err(invalid("Maximum days only applies to transfer rules"));
    }
    if conditions
        .types
        .as_ref()
        .is_some_and(|types| types.iter().any(|t| !LABELABLE_TX_TYPES.contains(t)))
    {
        return Err(invalid("Unsupported transaction type"));
    }
    validate_amounts(conditions)?;
    validate_ibans(conditions)?;
    if let (Some(from_date), Some(to_date)) = (conditions.from_date, conditions.to_date)
        && from_date > to_date
    {
        return Err(invalid("Start date is after end date"));
    }
    for day in [conditions.day_from, conditions.day_to]
        .into_iter()
        .flatten()
    {
        if !(1..=31).contains(&day) {
            return Err(invalid("Day of month must be between 1 and 31"));
        }
    }
    if let Some(text) = &conditions.text {
        validate_text(text)?;
    }
    Ok(())
}

/// `_validate_text(text)`.
fn validate_text(condition: &TextCondition) -> Result<(), RuleCheck> {
    if condition.values.is_empty()
        || condition
            .values
            .iter()
            .any(|value| text::strip(value).is_empty())
    {
        return Err(invalid("Text condition value is required"));
    }
    if condition.values.len() > MAX_TEXT_VALUES {
        return Err(invalid(format!(
            "Text condition supports at most {MAX_TEXT_VALUES} values"
        )));
    }
    if condition.operator != TextMatchOperator::Regex {
        return Ok(());
    }
    // Python checks the length of each value and compiles it, one value after the
    // other; the first compilation is Python's.
    match condition.values.first() {
        Some(value) if chars(value) > MAX_REGEX_LENGTH => {
            Err(invalid(format!("Regular expression is too long: {value}")))
        }
        _ => Err(RuleCheck::Regex),
    }
}

/// `validate_condition_groups(groups)`.
pub fn validate_condition_groups(groups: &[LabelingRuleConditions]) -> Result<(), RuleCheck> {
    if groups.is_empty() {
        return Err(invalid("At least one condition group is required"));
    }
    if groups.len() > MAX_CONDITION_GROUPS {
        return Err(invalid(format!(
            "A rule supports at most {MAX_CONDITION_GROUPS} condition groups"
        )));
    }
    groups.iter().try_for_each(validate_conditions)
}

/// `_validate_amounts(conditions)`.
fn validate_amounts(conditions: &LabelingRuleConditions) -> Result<(), RuleCheck> {
    if conditions
        .min_amount
        .is_some_and(|amount| amount < Dezimal::ZERO)
    {
        return Err(invalid("Minimum amount must be positive"));
    }
    if conditions
        .max_amount
        .is_some_and(|amount| amount < Dezimal::ZERO)
    {
        return Err(invalid("Maximum amount must be positive"));
    }
    if let (Some(min), Some(max)) = (conditions.min_amount, conditions.max_amount)
        && min > max
    {
        return Err(invalid("Minimum amount is greater than maximum amount"));
    }
    Ok(())
}

/// `_validate_ibans(conditions)`.
fn validate_ibans(conditions: &LabelingRuleConditions) -> Result<(), RuleCheck> {
    if conditions
        .ibans
        .as_ref()
        .is_some_and(|ibans| !ibans.iter().all(|iban| is_valid_iban_format(iban)))
    {
        return Err(invalid("Invalid IBAN"));
    }
    Ok(())
}

/// `validate_transfer_conditions(conditions)`.
pub fn validate_transfer_conditions(conditions: &LabelingRuleConditions) -> Result<(), RuleCheck> {
    let unsupported = conditions
        .types
        .as_ref()
        .is_some_and(|types| !types.is_empty())
        || conditions.from_date.is_some()
        || conditions.to_date.is_some()
        || conditions.day_from.is_some()
        || conditions.day_to.is_some()
        || conditions.text.is_some();
    if unsupported {
        return Err(invalid("Unsupported condition for transfer rules"));
    }
    if conditions
        .max_days
        .is_some_and(|days| !(0..=MAX_TRANSFER_MAX_DAYS).contains(&days))
    {
        return Err(invalid(format!(
            "Maximum days must be between 0 and {MAX_TRANSFER_MAX_DAYS}"
        )));
    }
    validate_amounts(conditions)?;
    validate_ibans(conditions)
}

/// `validate_rule(rule)`.
pub fn validate_rule(
    kind: LabelingRuleKind,
    conditions: &[LabelingRuleConditions],
    label_ids: &[String],
) -> Result<(), RuleCheck> {
    if label_ids.is_empty() {
        return Err(invalid("At least one label is required"));
    }
    match kind {
        LabelingRuleKind::Transfer => match conditions {
            [group] => validate_transfer_conditions(group),
            _ => Err(invalid("Transfer rules support a single condition group")),
        },
        LabelingRuleKind::Match => validate_condition_groups(conditions),
    }
}

/// `transfer_conditions(rule)`: the rule's first group, or no conditions.
pub fn transfer_conditions(rule: &LabelingRule) -> LabelingRuleConditions {
    rule.conditions.first().cloned().unwrap_or_default()
}

/// `normalize_text_values(values)`: each value stripped, the first of those that
/// normalize to the same text, without those that normalize to nothing.
pub fn normalize_text_values(values: &[String]) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    let mut unique = Vec::new();
    for value in values {
        let stripped = text::strip(value);
        let key = normalize_text(Some(stripped));
        if !key.is_empty() && !keys.contains(&key) {
            keys.push(key);
            unique.push(stripped.to_owned());
        }
    }
    unique
}

/// `_day_matches(day, day_from, day_to)`.
fn day_matches(day: i64, day_from: Option<i64>, day_to: Option<i64>) -> bool {
    if let (Some(from), Some(to)) = (day_from, day_to)
        && from > to
    {
        return day >= from || day <= to;
    }
    if day_from.is_some_and(|from| day < from) {
        return false;
    }
    !day_to.is_some_and(|to| day > to)
}

/// `_text_matches(condition, candidates)`.
fn text_matches(condition: &TextCondition, candidates: &[&str]) -> Result<bool, NeedsPython> {
    let texts: Vec<String> = candidates
        .iter()
        .map(|candidate| normalize_text(Some(candidate)))
        .filter(|text| !text.is_empty())
        .collect();
    if texts.is_empty() {
        return Ok(false);
    }
    for value in &condition.values {
        let expected = normalize_text(Some(value));
        for text in &texts {
            let matched = match condition.operator {
                TextMatchOperator::Contains => text.contains(expected.as_str()),
                TextMatchOperator::StartsWith => text.starts_with(expected.as_str()),
                TextMatchOperator::Equals => *text == expected,
                TextMatchOperator::Regex => return Err(NeedsPython),
            };
            if matched {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// `str.upper()` of a currency code.
fn upper(text: &str) -> String {
    text.to_uppercase()
}

/// `conditions_match(conditions, tx)`.
pub fn conditions_match(
    conditions: &LabelingRuleConditions,
    tx: &AccountTx,
) -> Result<bool, NeedsPython> {
    let tx_type = tx.base.r#type;
    if !LABELABLE_TX_TYPES.contains(&tx_type) {
        return Ok(false);
    }
    if let Some(types) = conditions.types.as_ref().filter(|types| !types.is_empty())
        && !types.contains(&tx_type)
    {
        return Ok(false);
    }
    let amount = tx.base.amount.abs();
    if conditions.min_amount.is_some_and(|min| amount < min) {
        return Ok(false);
    }
    if conditions.max_amount.is_some_and(|max| amount > max) {
        return Ok(false);
    }
    if let Some(currency) = conditions.currency.as_ref().filter(|c| !c.is_empty())
        && upper(&tx.base.currency) != upper(currency)
    {
        return Ok(false);
    }
    let Some(tx_date) = tx.base.date.date() else {
        return Err(NeedsPython);
    };
    if conditions.from_date.is_some_and(|from| tx_date < from) {
        return Ok(false);
    }
    if conditions.to_date.is_some_and(|to| tx_date > to) {
        return Ok(false);
    }
    if !day_matches(
        i64::from(tx_date.day()),
        conditions.day_from,
        conditions.day_to,
    ) {
        return Ok(false);
    }
    if let Some(entities) = conditions.entities.as_ref().filter(|e| !e.is_empty()) {
        let entity = tx.base.entity.id.map(|id| id.to_string());
        if !entity.is_some_and(|entity| entities.contains(&entity)) {
            return Ok(false);
        }
    }
    if let Some(ibans) = conditions.ibans.as_ref().filter(|ibans| !ibans.is_empty())
        && !tx.iban.as_ref().is_some_and(|iban| ibans.contains(iban))
    {
        return Ok(false);
    }
    if let Some(text) = &conditions.text {
        let counterparty = tx.counterparty.as_deref().unwrap_or("");
        let candidates: Vec<&str> = match text.field {
            TextMatchField::Name => vec![tx.base.name.as_str()],
            TextMatchField::Counterparty => vec![counterparty],
            TextMatchField::Any => vec![tx.base.name.as_str(), counterparty],
        };
        if !text_matches(text, &candidates)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// `groups_match(groups, tx)`: any group matches, tried in order.
pub fn groups_match(
    groups: &[LabelingRuleConditions],
    tx: &AccountTx,
) -> Result<bool, NeedsPython> {
    for conditions in groups {
        if conditions_match(conditions, tx)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `candidate_selection(groups)`: the account transactions any group could match.
/// The entities are the canonical text `str(UUID)` the conditions hold.
pub fn candidate_selection(groups: &[LabelingRuleConditions]) -> AccountTxSelection {
    let all_from: Option<Vec<Date>> = groups.iter().map(|group| group.from_date).collect();
    let all_to: Option<Vec<Date>> = groups.iter().map(|group| group.to_date).collect();
    let entities_set = !groups.is_empty()
        && groups
            .iter()
            .all(|group| group.entities.as_ref().is_some_and(|e| !e.is_empty()));
    let types_set = !groups.is_empty()
        && groups
            .iter()
            .all(|group| group.types.as_ref().is_some_and(|t| !t.is_empty()));
    let mut entities: Vec<Uuid> = Vec::new();
    if entities_set {
        for entity in groups
            .iter()
            .flat_map(|group| group.entities.iter().flatten())
        {
            if let Ok(id) = Uuid::parse_str(entity)
                && !entities.contains(&id)
            {
                entities.push(id);
            }
        }
    }
    let mut types: Vec<TxType> = Vec::new();
    if types_set {
        for tx_type in groups.iter().flat_map(|group| group.types.iter().flatten()) {
            if !types.contains(tx_type) {
                types.push(*tx_type);
            }
        }
    } else {
        types = LABELABLE_TX_TYPES.to_vec();
    }
    AccountTxSelection {
        from_date: all_from
            .filter(|_| !groups.is_empty())
            .and_then(|dates| dates.into_iter().min()),
        to_date: all_to
            .filter(|_| !groups.is_empty())
            .and_then(|dates| dates.into_iter().max()),
        entities: entities_set.then_some(entities),
        types: Some(types),
        include_locked: false,
        include_linked: false,
        ..AccountTxSelection::default()
    }
}

/// `matching_rules(rules, tx)`: the enabled match rules that match.
pub fn matching_rules<'r>(
    rules: &'r [LabelingRule],
    tx: &AccountTx,
) -> Result<Vec<&'r LabelingRule>, NeedsPython> {
    let mut matching = Vec::new();
    for rule in rules {
        if rule.enabled
            && rule.kind == LabelingRuleKind::Match
            && groups_match(&rule.conditions, tx)?
        {
            matching.push(rule);
        }
    }
    Ok(matching)
}

/// `_rule_labels(rule)`: the labels a rule gives, with the rule as their origin.
pub fn rule_labels(rule: &LabelingRule) -> Vec<TxLabel> {
    rule.label_ids
        .iter()
        .filter_map(|label_id| Uuid::parse_str(label_id).ok())
        .map(|label_id| TxLabel {
            label_id,
            origin: LabelOrigin::Rule,
            rule_id: Uuid::parse_str(&rule.id).ok(),
            provider: None,
            confidence: None,
        })
        .collect()
}

/// `LabelingResult`: what a labeling run did. The fields of the external
/// labeling stay unset where Rust labels.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LabelingResult {
    pub processed: i64,
    pub linked: i64,
    pub paired: i64,
    pub rule_labeled: i64,
    pub external_labeled: i64,
    pub skipped_locked: i64,
    pub skipped_linked: i64,
}

/// `RelabelResult`, without an external run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelabelResult {
    pub matched: i64,
    pub result: Option<LabelingResult>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_enums_like_python() {
        assert_eq!(LabelCategory::parse("INCOME"), Ok(LabelCategory::Income));
        assert_eq!(
            LabelCategory::parse("income"),
            Err("'income' is not a valid LabelCategory".to_owned())
        );
        assert_eq!(
            LabelSubcategory::parse("it's"),
            Err("\"it's\" is not a valid LabelSubcategory".to_owned())
        );
        for subcategory in [
            LabelSubcategory::Need,
            LabelSubcategory::Wants,
            LabelSubcategory::Savings,
            LabelSubcategory::None,
        ] {
            assert_eq!(
                LabelSubcategory::parse(subcategory.value()),
                Ok(subcategory)
            );
        }
    }

    #[test]
    fn reads_the_rule_enums_exactly() {
        for kind in [LabelingRuleKind::Match, LabelingRuleKind::Transfer] {
            assert_eq!(LabelingRuleKind::parse(kind.value()), Some(kind));
        }
        for operator in [
            TextMatchOperator::Contains,
            TextMatchOperator::StartsWith,
            TextMatchOperator::Equals,
            TextMatchOperator::Regex,
        ] {
            assert_eq!(TextMatchOperator::parse(operator.value()), Some(operator));
        }
        for field in [
            TextMatchField::Any,
            TextMatchField::Name,
            TextMatchField::Counterparty,
        ] {
            assert_eq!(TextMatchField::parse(field.value()), Some(field));
        }
        assert_eq!(LabelingRuleKind::parse("match"), None);
        assert_eq!(TextMatchOperator::parse("CONTAINS "), None);
        assert_eq!(TextMatchField::parse(""), None);
    }

    #[test]
    fn protects_the_internal_transfer_label() {
        let mut label = Label {
            id: "0d3e7c1a-5b2f-4c8e-9a1b-2c3d4e5f6a7b".to_owned(),
            key: Some("internal_transfer".to_owned()),
            name: None,
            description: None,
            color: None,
            icon: None,
            category: LabelCategory::Excluded,
            subcategory: LabelSubcategory::None,
            usage: None,
        };
        assert!(label.protected());
        label.key = Some("groceries".to_owned());
        assert!(!label.protected());
        label.key = None;
        assert!(!label.protected());
    }
}
