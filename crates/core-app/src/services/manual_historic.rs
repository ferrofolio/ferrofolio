// SPDX-License-Identifier: AGPL-3.0-only

//! The history of manual factoring and real estate crowdfunding investments: the
//! port of `ferrofolio/application/use_cases/manual_historic_common.py`.
//!
//! Each manual investment has one row in the history, keyed by a hash of its
//! entity, amount, start and name (`manual_key`). While the investment runs,
//! every save of its snapshot upserts the row; a settled row (`COMPLETED`,
//! `DEFAULTED`) belongs to the settlement and stays as it is.

use std::collections::HashSet;

use core_domain::Uuid;
use core_domain::datetime::DateTime;
use core_domain::dezimal::Dezimal;
use core_domain::entity::{Entity, Feature};
use core_domain::fetch_record::DataSource;
use core_domain::global_position::{
    FactoringDetail, GlobalPosition, ProductPosition, ProductType, RealEstateCFDetail,
    compute_investment_hash,
};
use core_domain::historic::{
    BaseHistoricEntry, FactoringEntry, HistoricEntry, RealEstateCFEntry, is_final_state,
};
use core_domain::investment_returns::compute_return_values;
use core_domain::transactions::{BaseTx, InvestmentTx, LendingTx, TxType, compute_net_amount};

use crate::ports::{IdGenerator, InvestmentTxStore, ManualHistoricStore, VirtualImportStore};
use crate::services::manual_imports::{new_id, refresh_transactions};
use crate::use_cases::Refusal;

/// `SETTLEMENT_TX_REF_PREFIX`.
pub const SETTLEMENT_TX_REF_PREFIX: &str = "manual-settlement-";

/// A factoring or real estate crowdfunding investment of a manual position.
#[derive(Debug, Clone, PartialEq)]
pub enum ManualInvestment {
    Factoring(FactoringDetail),
    RealEstateCf(RealEstateCFDetail),
}

impl ManualInvestment {
    pub fn product_type(&self) -> ProductType {
        match self {
            ManualInvestment::Factoring(_) => ProductType::Factoring,
            ManualInvestment::RealEstateCf(_) => ProductType::RealEstateCf,
        }
    }

    pub fn id(&self) -> Option<Uuid> {
        match self {
            ManualInvestment::Factoring(entry) => entry.id,
            ManualInvestment::RealEstateCf(entry) => entry.id,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            ManualInvestment::Factoring(entry) => &entry.name,
            ManualInvestment::RealEstateCf(entry) => &entry.name,
        }
    }

    pub fn amount(&self) -> Dezimal {
        match self {
            ManualInvestment::Factoring(entry) => entry.amount,
            ManualInvestment::RealEstateCf(entry) => entry.amount,
        }
    }

    pub fn currency(&self) -> &str {
        match self {
            ManualInvestment::Factoring(entry) => &entry.currency,
            ManualInvestment::RealEstateCf(entry) => &entry.currency,
        }
    }

    pub fn start(&self) -> DateTime {
        match self {
            ManualInvestment::Factoring(entry) => entry.start,
            ManualInvestment::RealEstateCf(entry) => entry.start,
        }
    }

    pub fn state(&self) -> &str {
        match self {
            ManualInvestment::Factoring(entry) => &entry.state,
            ManualInvestment::RealEstateCf(entry) => &entry.state,
        }
    }

    /// `entry.last_invest_date or entry.start`.
    pub fn last_invest_date(&self) -> DateTime {
        match self {
            ManualInvestment::Factoring(entry) => entry.last_invest_date.unwrap_or(entry.start),
            ManualInvestment::RealEstateCf(entry) => entry.last_invest_date.unwrap_or(entry.start),
        }
    }

    /// `getattr(entry, "pending_amount", None)`.
    pub fn pending_amount(&self) -> Option<Dezimal> {
        match self {
            ManualInvestment::Factoring(_) => None,
            ManualInvestment::RealEstateCf(entry) => Some(entry.pending_amount),
        }
    }

    pub fn profitability(&self) -> Option<Dezimal> {
        match self {
            ManualInvestment::Factoring(entry) => entry.profitability,
            ManualInvestment::RealEstateCf(entry) => entry.profitability,
        }
    }
}

/// The manual investments of a position's factoring and real estate
/// crowdfunding containers.
pub fn manual_investments(position: &GlobalPosition) -> Vec<ManualInvestment> {
    let mut investments = Vec::new();
    if let Some(ProductPosition::FactoringInvestments(factoring)) =
        position.products.get(&ProductType::Factoring)
    {
        investments.extend(
            factoring
                .entries
                .iter()
                .cloned()
                .map(ManualInvestment::Factoring),
        );
    }
    if let Some(ProductPosition::RealEstateCFInvestments(investments_cf)) =
        position.products.get(&ProductType::RealEstateCf)
    {
        investments.extend(
            investments_cf
                .entries
                .iter()
                .cloned()
                .map(ManualInvestment::RealEstateCf),
        );
    }
    investments
}

/// `find_investment_entry(position, product_type, entry_id)`.
pub fn find_investment_entry(
    position: &GlobalPosition,
    product_type: ProductType,
    entry_id: Uuid,
) -> Option<ManualInvestment> {
    manual_investments(position)
        .into_iter()
        .find(|entry| entry.product_type() == product_type && entry.id() == Some(entry_id))
}

/// `ManualHistoricWriter.manual_key_for(entity_id, entry)`.
pub fn manual_key_for(entity_id: Uuid, entry: &ManualInvestment) -> Result<String, Refusal> {
    let start = entry
        .start()
        .date()
        .ok_or_else(|| Refusal::PassOn("a start beyond the calendar".to_owned()))?;
    compute_investment_hash(
        &entity_id.to_string(),
        &entry.amount().to_string(),
        &start.to_string(),
        entry.name(),
    )
    .map_err(|_| Refusal::PassOn("an amount the hash does not read".to_owned()))
}

/// `uuid4().hex`.
fn hex(id: Uuid) -> String {
    id.simple().to_string()
}

/// `settlement_tx_ref()`.
pub fn settlement_tx_ref(ids: &dyn IdGenerator) -> Result<String, Refusal> {
    Ok(format!("{SETTLEMENT_TX_REF_PREFIX}{}", hex(new_id(ids)?)))
}

/// `is_settlement_tx(tx)`.
pub fn is_settlement_tx(tx: &InvestmentTx) -> bool {
    tx.base().r#ref.starts_with(SETTLEMENT_TX_REF_PREFIX)
}

/// What `make_investment_tx` takes beyond the entry.
#[derive(Debug, Clone)]
pub struct NewTx {
    pub r#type: TxType,
    pub amount: Dezimal,
    pub fees: Dezimal,
    pub retentions: Dezimal,
    pub date: DateTime,
    pub r#ref: Option<String>,
}

/// `make_investment_tx(entity, entry, product_type, ...)` followed by
/// `update_derived_fields`, which sets the net amount.
pub fn make_investment_tx(
    entity: &Entity,
    entry: &ManualInvestment,
    new: NewTx,
    ids: &dyn IdGenerator,
) -> Result<InvestmentTx, Refusal> {
    let id = new_id(ids)?;
    let r#ref = match new.r#ref {
        Some(r#ref) => r#ref,
        None => format!("manual-{}", hex(new_id(ids)?)),
    };
    let net_amount =
        compute_net_amount(new.r#type, new.amount, Some(new.fees), Some(new.retentions))?;
    let tx = LendingTx {
        base: BaseTx {
            id: Some(id),
            r#ref,
            name: entry.name().to_owned(),
            amount: new.amount,
            currency: entry.currency().to_owned(),
            r#type: new.r#type,
            date: new.date,
            entity: entity.clone(),
            source: DataSource::Manual,
            product_type: entry.product_type(),
            entity_account_id: None,
        },
        fees: new.fees,
        retentions: new.retentions,
        net_amount: Some(net_amount),
    };
    Ok(match entry {
        ManualInvestment::Factoring(_) => InvestmentTx::Factoring(tx),
        ManualInvestment::RealEstateCf(_) => InvestmentTx::RealEstateCf(tx),
    })
}

/// What `build_entry` takes beyond the entry.
#[derive(Debug, Clone)]
pub struct EntryFields {
    pub entry_id: Uuid,
    pub state: Option<String>,
    pub effective_maturity: Option<DateTime>,
    pub related_txs: Vec<InvestmentTx>,
    pub manual_key: Option<String>,
    pub last_tx_date: Option<DateTime>,
}

/// `ManualHistoricWriter.build_entry`: the history row of the investment, its
/// returns computed from the related transactions; `now` is
/// `datetime.now(tzlocal())`.
pub fn build_entry(
    entity: &Entity,
    entry: &ManualInvestment,
    fields: EntryFields,
    now: &DateTime,
) -> Result<HistoricEntry, Refusal> {
    let returns = if fields.related_txs.is_empty() {
        None
    } else {
        Some(
            compute_return_values(&fields.related_txs)
                .map_err(|_| Refusal::PassOn("returns Python computes otherwise".to_owned()))?,
        )
    };
    let last_tx_date = match fields.last_tx_date {
        Some(date) => date,
        // `max((tx.date for tx in related_txs), default=now)`: the first of the
        // latest.
        None => {
            let mut latest: Option<DateTime> = None;
            for tx in &fields.related_txs {
                let date = tx.base().date;
                match latest {
                    Some(current) => {
                        let order = date.python_cmp(&current).ok_or_else(|| {
                            Refusal::PassOn("times Python cannot compare".to_owned())
                        })?;
                        if order == std::cmp::Ordering::Greater {
                            latest = Some(date);
                        }
                    }
                    None => latest = Some(date),
                }
            }
            latest.unwrap_or(*now)
        }
    };
    let base = BaseHistoricEntry {
        id: fields.entry_id,
        name: entry.name().to_owned(),
        invested: entry.amount(),
        repaid: returns.as_ref().map(|values| values.repaid),
        returned: returns.as_ref().map(|values| values.returned),
        currency: entry.currency().to_owned(),
        last_invest_date: entry.last_invest_date(),
        last_tx_date,
        effective_maturity: fields.effective_maturity,
        net_return: returns.as_ref().map(|values| values.net_return),
        fees: returns.as_ref().map(|values| values.fees),
        retentions: returns.as_ref().map(|values| values.retentions),
        interests: returns.as_ref().map(|values| values.interests),
        state: fields.state,
        entity: entity.clone(),
        product_type: entry.product_type(),
        related_txs: fields.related_txs,
        entity_account_id: None,
        source: DataSource::Manual,
        manual_key: fields.manual_key,
    };
    Ok(match entry {
        ManualInvestment::Factoring(detail) => HistoricEntry::Factoring(FactoringEntry {
            base,
            interest_rate: detail.interest_rate,
            gross_interest_rate: detail.gross_interest_rate.unwrap_or(detail.interest_rate),
            maturity: detail.maturity,
            r#type: detail.r#type.clone(),
        }),
        ManualInvestment::RealEstateCf(detail) => HistoricEntry::RealEstateCf(RealEstateCFEntry {
            base,
            interest_rate: detail.interest_rate,
            maturity: detail.maturity,
            extended_maturity: detail.extended_maturity,
            r#type: detail.r#type.clone(),
            business_type: detail.business_type.clone(),
        }),
    })
}

/// The ports the history writer uses.
#[derive(Debug, Clone, Copy)]
pub struct HistoricPorts<'a> {
    pub historic: &'a dyn ManualHistoricStore,
    pub transactions: &'a dyn InvestmentTxStore,
    pub imports: &'a dyn VirtualImportStore,
    pub ids: &'a dyn IdGenerator,
}

/// `ManualHistoricWriter`.
#[derive(Debug, Clone, Copy)]
pub struct ManualHistoricWriter<'a> {
    ports: HistoricPorts<'a>,
    /// `datetime.now(tzlocal())`, which Python reads several times in one request
    /// within the same second; the fixtures fix the clock.
    now: DateTime,
}

impl<'a> ManualHistoricWriter<'a> {
    pub fn new(ports: HistoricPorts<'a>, now: DateTime) -> Self {
        ManualHistoricWriter { ports, now }
    }

    /// `sync_position(entity, position, create_investment_txs)`.
    pub fn sync_position(
        &self,
        entity: &Entity,
        position: &GlobalPosition,
        create_investment_txs: bool,
    ) -> Result<(), Refusal> {
        let entity_id = entity
            .id
            .ok_or_else(|| Refusal::PassOn("an entity without an id".to_owned()))?;
        let mut current_keys = HashSet::new();
        let mut created = false;
        for entry in manual_investments(position) {
            current_keys.insert(manual_key_for(entity_id, &entry)?);
            created |= self.upsert_ongoing(entity, &entry, create_investment_txs)?;
        }
        // `_reconcile_orphans`.
        for row in self.ports.historic.get_manual_by_entity(entity_id)? {
            let base = row.base();
            if is_final_state(base.state.as_deref()) {
                continue;
            }
            let orphan = base
                .manual_key
                .as_ref()
                .is_none_or(|key| !current_keys.contains(key));
            if orphan {
                self.ports.historic.delete_by_id(base.id)?;
            }
        }
        if created {
            let has_transactions = self
                .ports
                .transactions
                .has_by_entity_and_source(entity_id, DataSource::Manual)?;
            refresh_transactions(
                self.ports.imports,
                self.ports.ids,
                entity_id,
                has_transactions,
                &self.now,
            )?;
        }
        Ok(())
    }

    /// `upsert_ongoing`: whether it created transactions.
    fn upsert_ongoing(
        &self,
        entity: &Entity,
        entry: &ManualInvestment,
        create_investment_txs: bool,
    ) -> Result<bool, Refusal> {
        let entity_id = entity
            .id
            .ok_or_else(|| Refusal::PassOn("an entity without an id".to_owned()))?;
        let manual_key = manual_key_for(entity_id, entry)?;
        let existing = self.ports.historic.get_by_manual_key(&manual_key)?;
        if let Some(existing) = &existing
            && is_final_state(existing.base().state.as_deref())
        {
            return Ok(false);
        }
        let entry_id = match &existing {
            Some(existing) => existing.base().id,
            None => new_id(self.ports.ids)?,
        };
        let mut related = existing
            .as_ref()
            .map(|existing| existing.base().related_txs.clone())
            .unwrap_or_default();
        let initial = if existing.is_none() && create_investment_txs {
            self.initial_txs(entity, entry)?
        } else {
            Vec::new()
        };
        related.extend(initial.iter().cloned());
        let historic_entry = build_entry(
            entity,
            entry,
            EntryFields {
                entry_id,
                state: Some(entry.state().to_owned()),
                effective_maturity: None,
                related_txs: related,
                manual_key: Some(manual_key),
                last_tx_date: None,
            },
            &self.now,
        )?;
        if !initial.is_empty() {
            self.ports.transactions.save_investment(&initial)?;
        }
        self.ports.historic.upsert(&historic_entry)?;
        Ok(!initial.is_empty())
    }

    /// `_build_initial_txs` of a new entry: its investment and, for real estate
    /// crowdfunding, what has been repaid of it.
    fn initial_txs(
        &self,
        entity: &Entity,
        entry: &ManualInvestment,
    ) -> Result<Vec<InvestmentTx>, Refusal> {
        let ids = self.ports.ids;
        let mut txs = vec![make_investment_tx(
            entity,
            entry,
            NewTx {
                r#type: TxType::Investment,
                amount: entry.amount(),
                fees: Dezimal::ZERO,
                retentions: Dezimal::ZERO,
                date: entry.last_invest_date(),
                r#ref: None,
            },
            ids,
        )?];
        if let Some(pending) = entry.pending_amount() {
            let repaid = (entry.amount() - pending).value()?;
            if repaid > Dezimal::ZERO {
                txs.push(make_investment_tx(
                    entity,
                    entry,
                    NewTx {
                        r#type: TxType::Repayment,
                        amount: repaid,
                        fees: Dezimal::ZERO,
                        retentions: Dezimal::ZERO,
                        date: self.now,
                        r#ref: None,
                    },
                    ids,
                )?);
            }
        }
        Ok(txs)
    }
}

/// `load_manual_position(virtual_import_registry, position_port, entity_id)`.
pub fn load_manual_position(
    imports: &dyn VirtualImportStore,
    positions: &dyn crate::ports::PositionStore,
    entity_id: Uuid,
) -> Result<Option<GlobalPosition>, Refusal> {
    let last = imports.get_last_manual_import_records()?;
    let Some(entry) = last.iter().find(|entry| {
        entry.feature == Some(Feature::Position) && entry.entity_id == Some(entity_id)
    }) else {
        return Ok(None);
    };
    match entry.global_position_id {
        Some(id) => Ok(positions.get_by_id(id)?),
        None => Ok(None),
    }
}
