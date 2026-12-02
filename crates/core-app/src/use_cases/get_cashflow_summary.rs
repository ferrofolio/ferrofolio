// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/application/use_cases/get_cashflow_summary.py`.

use core_domain::Uuid;
use core_domain::auto_contributions::{ContributionQueryRequest, PeriodicContribution};
use core_domain::budget::{BudgetInputs, compare_budget};
use core_domain::cashflow::{
    CASHFLOW_TX_TYPES, CashflowError, CashflowQuery, CashflowSummary, RateConverter,
    aggregate_cashflow, previous_period,
};
use core_domain::dates::Date;
use core_domain::labeling::{Label, LabelCategory, LabelSubcategory};
use core_domain::transactions::{AccountTx, AccountTxSelection, InvestmentTx};
use indexmap::IndexMap;

use core_domain::exchange_rate::ExchangeRates;

use crate::ports::{
    AutoContributionsPort, EntityPort, LabelPort, PeriodicFlowPort, ReadError, TransactionPort,
};

/// A computation Rust leaves to Python, such as one that needs an exchange rate.
pub(crate) fn unsupported(error: CashflowError) -> ReadError {
    ReadError::Unreadable(error.to_string())
}

/// The ids of the labels that match, parsed from their `str(UUID)`.
pub(crate) fn label_ids(labels: &[Label], keep: impl Fn(&Label) -> bool) -> Vec<Uuid> {
    labels
        .iter()
        .filter(|label| keep(label))
        .filter_map(|label| Uuid::parse_str(&label.id).ok())
        .collect()
}

/// `GetCashflowSummary`: the income and expenses of a range of days, with the
/// budget when no entity is filtered.
#[derive(Debug, Clone, Copy)]
pub struct GetCashflowSummary<'a> {
    transactions: &'a dyn TransactionPort,
    labels: &'a dyn LabelPort,
    entities: &'a dyn EntityPort,
    flows: &'a dyn PeriodicFlowPort,
    contributions: &'a dyn AutoContributionsPort,
    /// The stored exchange rates, `exchange_rate_storage.get()`.
    rates: &'a ExchangeRates,
}

impl<'a> GetCashflowSummary<'a> {
    pub fn new(
        transactions: &'a dyn TransactionPort,
        labels: &'a dyn LabelPort,
        entities: &'a dyn EntityPort,
        flows: &'a dyn PeriodicFlowPort,
        contributions: &'a dyn AutoContributionsPort,
        rates: &'a ExchangeRates,
    ) -> Self {
        GetCashflowSummary {
            transactions,
            labels,
            entities,
            flows,
            contributions,
            rates,
        }
    }

    /// The summary of the query, every amount converted into the query's currency
    /// with the rates; an amount without a rate is left out, as in Python.
    pub fn execute(&self, query: &CashflowQuery) -> Result<CashflowSummary, ReadError> {
        let disabled = self.entities.get_disabled_entities()?;
        let labels = self.labels.get_all()?;
        let excluded = label_ids(&labels, |label| label.category == LabelCategory::Excluded);
        let convert = RateConverter::new(self.rates, &query.currency).map_err(unsupported)?;

        let (previous_from, previous_to) =
            previous_period(query.from_date, query.to_date).map_err(unsupported)?;
        let txs = self.account_txs(
            query.entities.clone(),
            query.from_date,
            query.to_date,
            &disabled,
        )?;
        let previous_txs = self.account_txs(
            query.entities.clone(),
            previous_from,
            previous_to,
            &disabled,
        )?;
        let mut summary = aggregate_cashflow(&txs, &previous_txs, &excluded, &convert, query)
            .map_err(unsupported)?;
        if query.entities.as_ref().is_none_or(Vec::is_empty) {
            let contributions =
                self.contributions
                    .get_all_grouped_by_entity(&ContributionQueryRequest {
                        entities: None,
                        excluded_entities: Some(disabled.clone()),
                        real: None,
                    })?;
            let periodic: Vec<&PeriodicContribution> = contributions
                .values()
                .flat_map(|group| group.periodic.iter())
                .filter(|contribution| {
                    contribution
                        .entity
                        .id
                        .is_none_or(|id| !disabled.contains(&id))
                })
                .collect();
            let investment_txs = self.transactions.get_investment_txs_in_range(
                None,
                query.from_date,
                query.to_date,
            )?;
            let investments: Vec<&InvestmentTx> = investment_txs
                .iter()
                .filter(|tx| tx.base().entity.id.is_none_or(|id| !disabled.contains(&id)))
                .collect();
            let actual_by_label: IndexMap<Option<Uuid>, _> = summary
                .by_label
                .iter()
                .map(|row| (row.label_id, (row.income, row.expenses)))
                .collect();
            let income_by_period: IndexMap<Date, _> = summary
                .series
                .iter()
                .map(|point| (point.period, point.income))
                .collect();
            let savings = label_ids(&labels, |label| {
                label.category == LabelCategory::Excluded
                    && label.subcategory == LabelSubcategory::Savings
            });
            let wants = label_ids(&labels, |label| {
                label.category == LabelCategory::Expense
                    && label.subcategory == LabelSubcategory::Wants
            });
            let flows = self.flows.get_all()?;
            let budget = compare_budget(
                &flows,
                &convert,
                &BudgetInputs {
                    from_date: query.from_date,
                    to_date: query.to_date,
                    actual_income: summary.totals.income,
                    actual_expenses: summary.totals.expenses,
                    actual_by_label: &actual_by_label,
                    excluded_label_ids: &excluded,
                    actual_saved: summary.totals.net,
                    contributions: &periodic,
                    investment_txs: &investments,
                    account_txs: &txs,
                    savings_label_ids: &savings,
                    wants_label_ids: &wants,
                    granularity: query.granularity,
                    income_by_period: &income_by_period,
                },
            )
            .map_err(unsupported)?;
            summary.budget = Some(budget);
        }
        Ok(summary)
    }

    /// `_get_txs`: the transactions of the range that count for the cash flow,
    /// without those of disabled entities.
    fn account_txs(
        &self,
        entities: Option<Vec<Uuid>>,
        from_date: Date,
        to_date: Date,
        disabled: &[Uuid],
    ) -> Result<Vec<AccountTx>, ReadError> {
        let txs = self.transactions.get_account_txs(&AccountTxSelection {
            from_date: Some(from_date),
            to_date: Some(to_date),
            entities,
            types: Some(CASHFLOW_TX_TYPES.to_vec()),
            include_linked: true,
            ..AccountTxSelection::default()
        })?;
        Ok(txs
            .into_iter()
            .filter(|tx| tx.base.entity.id.is_none_or(|id| !disabled.contains(&id)))
            .collect())
    }
}
