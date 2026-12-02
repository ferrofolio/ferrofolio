// SPDX-License-Identifier: AGPL-3.0-only

//! Use cases, the counterpart of `ferrofolio/application/use_cases`.

pub mod calculate_loan;
pub mod calculate_savings;
pub mod forecast;
pub mod get_ai_providers;
pub mod get_available_entities;
pub mod get_cashflow_summary;
pub mod get_contributions;
pub mod get_euribor_rates;
pub mod get_exchange_rates;
pub mod get_external_integrations;
pub mod get_gains_timeline;
pub mod get_historic;
pub mod get_instruments;
pub mod get_labeling_rules;
pub mod get_labels;
pub mod get_mcp_config;
pub mod get_money_events;
pub mod get_networth_timeline;
pub mod get_periodic_flows;
pub mod get_position;
pub mod get_recurring_movements;
pub mod get_settings;
pub mod get_telemetry_consent;
pub mod get_templates;
pub mod get_transactions;
pub mod ignored_recurring_movements;
pub mod list_real_estate;
pub mod manual_investments;
pub mod open_banking;
pub mod query_pending_flows;
pub mod relabel_transactions;
pub mod save_commodities;
pub mod search_crypto_assets;
pub mod settle_pending_flow;
pub mod update_position;
pub mod update_settings;
pub mod update_tracked;
pub mod update_transaction_labels;
pub mod write_contributions;
pub mod write_crypto_wallets;
pub mod write_flows;
pub mod write_labeling_rules;
pub mod write_labels;
pub mod write_manual_data;
pub mod write_mcp_config;
pub mod write_real_estate;
pub mod write_templates;

use core_domain::labeling::{InvalidLabelingRule, NeedsPython, RuleCheck};

use crate::ports::{PortError, ReadError};

/// How a use case that writes ends without its result: an error Python's route
/// answers, or work Rust leaves to Python, for which it changes nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// `LabelNotFound`: `404 LABEL_NOT_FOUND`.
    LabelNotFound,
    /// `ProtectedLabel`: `403 PROTECTED_LABEL`.
    ProtectedLabel,
    /// `LabelingRuleNotFound`: `404 LABELING_RULE_NOT_FOUND`.
    LabelingRuleNotFound,
    /// `TransactionNotFound`: `404 TX_NOT_FOUND`.
    TransactionNotFound,
    /// `TransactionNotFound(tx_id)`: `404 TX_NOT_FOUND` with the id as message.
    TransactionIdNotFound(core_domain::Uuid),
    /// `ManualHistoricEntryNotFound(entry_id)`, which the routes answer with
    /// `404 NOT_FOUND`.
    ManualHistoricEntryNotFound(core_domain::Uuid),
    /// `EntityNotFound(entity_id)`: `404 ENTITY_NOT_FOUND` with the id.
    EntityNotFound(core_domain::Uuid),
    /// `RealEstateNotFound(message)`, which the routes answer with
    /// `404 NOT_FOUND` and the message.
    RealEstateNotFound(String),
    /// `InvalidBudgetLabel`: `400 INVALID_BUDGET_LABEL`.
    InvalidBudgetLabel,
    /// `FlowNotFound`, which the routes of the pending flows answer with
    /// `404 NOT_FOUND`.
    FlowNotFound,
    /// `InvalidLabelingRule(details)`: `400 INVALID_LABELING_RULE`.
    InvalidLabelingRule(String),
    /// `TemplateAlreadyExists(name, type)`: `409 TEMPLATE_ALREADY_EXISTS` with
    /// the message.
    TemplateAlreadyExists(String),
    /// `TemplateNotFound`: `404 TEMPLATE_NOT_FOUND`.
    TemplateNotFound,
    /// `InvalidTemplateDefaultValue`: `400 INVALID_TEMPLATE_DEFAULT_VALUE` with
    /// the message.
    InvalidTemplateDefaultValue(String),
    /// A `ValueError` of the use case, which Python answers with
    /// `500 UNEXPECTED_ERROR`.
    InvalidValue(String),
    /// `ManualInvestmentNotFound(entry_id)`.
    ManualInvestmentNotFound(core_domain::Uuid),
    /// `ManualHistoricEntryNotFinal(entry_id)`.
    ManualHistoricEntryNotFinal(core_domain::Uuid),
    /// `ManualAccountNotFound(account_id)`.
    ManualAccountNotFound(core_domain::Uuid),
    /// `EntityNameAlreadyExists(name)`.
    EntityNameAlreadyExists(String),
    /// `RelatedAccountNotFound(account_id)`.
    RelatedAccountNotFound(core_domain::Uuid),
    /// `RelatedFundPortfolioNotFound(portfolio_id)`.
    RelatedFundPortfolioNotFound(core_domain::Uuid),
    /// `MissingFieldsError(fields)`.
    MissingFields(Vec<String>),
    /// `ExecutionConflict`: the use case is running already, `409 ALREADY_EXECUTING`.
    ExecutionConflict,
    /// Python does the work: the stored data or a step needs it. The reason names
    /// no stored value.
    PassOn(String),
}

impl From<ReadError> for Refusal {
    fn from(error: ReadError) -> Self {
        match error {
            ReadError::Unreadable(reason) => Refusal::PassOn(reason),
            // Python fails in the same place and answers with its own message.
            ReadError::Failed(error) => Refusal::PassOn(format!("a failed read or write: {error}")),
        }
    }
}

impl From<core_domain::dezimal::ArithmeticError> for Refusal {
    fn from(error: core_domain::dezimal::ArithmeticError) -> Self {
        Refusal::PassOn(format!("a decimal signal ({error})"))
    }
}

impl From<PortError> for Refusal {
    fn from(error: PortError) -> Self {
        Refusal::PassOn(format!("a failed read: {error}"))
    }
}

impl From<NeedsPython> for Refusal {
    fn from(_: NeedsPython) -> Self {
        Refusal::PassOn("a step Python makes: a regular expression, an ambiguous transfer or a time it cannot compare".to_owned())
    }
}

impl From<InvalidLabelingRule> for Refusal {
    fn from(error: InvalidLabelingRule) -> Self {
        Refusal::InvalidLabelingRule(error.0)
    }
}

impl From<RuleCheck> for Refusal {
    fn from(check: RuleCheck) -> Self {
        match check {
            RuleCheck::Invalid(error) => error.into(),
            RuleCheck::Regex => Refusal::PassOn("a regular expression".to_owned()),
        }
    }
}
