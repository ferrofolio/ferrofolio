// SPDX-License-Identifier: AGPL-3.0-only

//! Ports of `ferrofolio/application/use_cases/settle_manual_investment.py`,
//! `partial_amortize_manual_investment.py` and `unsettle_manual_investment.py`:
//! settling a manual factoring or real estate crowdfunding investment, which
//! moves it from the snapshot into a final row of the history, repaying part of
//! one, and taking a settlement back.

use core_domain::Uuid;
use core_domain::datetime::DateTime;
use core_domain::dezimal::Dezimal;
use core_domain::entity::Entity;
use core_domain::fetch_record::DataSource;
use core_domain::global_position::{
    FactoringDetail, FactoringInvestments, GlobalPosition, ProductPosition, ProductType,
    RealEstateCFDetail, RealEstateCFInvestments,
};
use core_domain::historic::{HistoricEntry, HistoricState, is_final_state};
use core_domain::transactions::{InvestmentTx, TxType};

use crate::ports::{EntityStore, ManualHistoricStore};
use crate::services::manual_historic::{
    EntryFields, HistoricPorts, ManualInvestment, NewTx, build_entry, find_investment_entry,
    is_settlement_tx, load_manual_position, make_investment_tx, manual_key_for, settlement_tx_ref,
};
use crate::services::manual_imports::{new_id, refresh_transactions};
use crate::services::position_snapshot::ManualPositionSnapshotWriter;
use crate::use_cases::Refusal;

/// `SettleManualInvestmentRequest`.
#[derive(Debug, Clone, PartialEq)]
pub struct SettleRequest {
    pub entity_id: Uuid,
    pub entry_id: Uuid,
    pub product_type: ProductType,
    pub maturity: Option<DateTime>,
    pub interests: Option<Dezimal>,
    pub fees: Dezimal,
    pub retentions: Dezimal,
    pub pending_capital: Dezimal,
    pub create_investment_tx: bool,
}

/// `PartialAmortizeManualInvestmentRequest`.
#[derive(Debug, Clone, PartialEq)]
pub struct AmortizeRequest {
    pub entity_id: Uuid,
    pub entry_id: Uuid,
    pub product_type: ProductType,
    pub amount: Option<Dezimal>,
    pub date: Option<DateTime>,
    pub interests: Dezimal,
    pub fees: Dezimal,
    pub retentions: Dezimal,
    pub create_investment_tx: bool,
}

/// The ports of the three use cases.
#[derive(Debug, Clone, Copy)]
pub struct ManualInvestments<'a> {
    pub entities: &'a dyn EntityStore,
    pub historic: HistoricPorts<'a>,
    pub snapshots: ManualPositionSnapshotWriter<'a>,
    /// `date.today()`, which the dataclasses of investments read.
    pub today: core_domain::dates::Date,
}

/// The sum of the amounts of the transactions of a type.
fn amount_of(txs: &[InvestmentTx], kind: TxType) -> Result<Dezimal, Refusal> {
    let mut total = Dezimal::ZERO;
    for tx in txs.iter().filter(|tx| tx.base().r#type == kind) {
        total = (total + tx.base().amount).value()?;
    }
    Ok(total)
}

/// Removes the entry from its container in the position.
fn remove_entry(position: &mut GlobalPosition, product_type: ProductType, entry_id: Uuid) {
    match position.products.get_mut(&product_type) {
        Some(ProductPosition::FactoringInvestments(container)) => {
            container.entries.retain(|entry| entry.id != Some(entry_id));
        }
        Some(ProductPosition::RealEstateCFInvestments(container)) => {
            container.entries.retain(|entry| entry.id != Some(entry_id));
        }
        _ => {}
    }
}

/// `position.id = uuid4()`, `position.date = now`, `position.source = MANUAL`.
fn renew(position: &mut GlobalPosition, id: Uuid, now: &DateTime) {
    position.id = id;
    position.date = Some(*now);
    position.source = DataSource::Manual;
}

impl ManualInvestments<'_> {
    fn entity(&self, entity_id: Uuid) -> Result<Entity, Refusal> {
        self.entities
            .get_by_id(entity_id)?
            .ok_or(Refusal::EntityNotFound(entity_id))
    }

    /// The entity's manual position and the investment in it.
    fn investment(
        &self,
        entity_id: Uuid,
        product_type: ProductType,
        entry_id: Uuid,
    ) -> Result<(GlobalPosition, ManualInvestment), Refusal> {
        let ports = self.snapshots.ports();
        let position = load_manual_position(ports.imports, ports.positions, entity_id)?
            .ok_or(Refusal::ManualInvestmentNotFound(entry_id))?;
        let entry = find_investment_entry(&position, product_type, entry_id)
            .ok_or(Refusal::ManualInvestmentNotFound(entry_id))?;
        Ok((position, entry))
    }

    fn store(&self) -> &dyn ManualHistoricStore {
        self.historic.historic
    }

    /// `SettleManualInvestmentImpl.execute`.
    pub fn settle(&self, request: &SettleRequest, now: &DateTime) -> Result<(), Refusal> {
        let ids = self.historic.ids;
        let entity = self.entity(request.entity_id)?;
        let entity_id = request.entity_id;
        let (mut position, entry) =
            self.investment(entity_id, request.product_type, request.entry_id)?;
        let manual_key = manual_key_for(entity_id, &entry)?;
        let maturity = request.maturity.unwrap_or(*now);
        let existing = self.store().get_by_manual_key(&manual_key)?;
        let existing_id = match &existing {
            Some(existing) => existing.base().id,
            None => new_id(ids)?,
        };
        let prior_txs = existing
            .as_ref()
            .map(|existing| existing.base().related_txs.clone())
            .unwrap_or_default();
        let already_repaid = amount_of(&prior_txs, TxType::Repayment)?;
        let invested = entry.amount();
        let mut outstanding = match entry.pending_amount() {
            Some(pending) => pending,
            None => (invested - already_repaid).value()?,
        };
        if outstanding < Dezimal::ZERO {
            outstanding = Dezimal::ZERO;
        }
        let pending_capital = request.pending_capital;
        let mut repaid = (outstanding - pending_capital).value()?;
        if repaid < Dezimal::ZERO {
            repaid = Dezimal::ZERO;
        }
        let interests = match request.interests {
            Some(interests) => interests,
            None => {
                let profitability = entry.profitability().ok_or_else(|| {
                    Refusal::PassOn("an investment without profitability".to_owned())
                })?;
                (repaid * profitability).value()?.round(2)?
            }
        };
        let state = if pending_capital <= Dezimal::ZERO {
            HistoricState::Completed
        } else {
            HistoricState::Defaulted
        };

        let mut new_txs = Vec::new();
        if repaid > Dezimal::ZERO {
            new_txs.push(make_investment_tx(
                &entity,
                &entry,
                NewTx {
                    r#type: TxType::Repayment,
                    amount: repaid,
                    fees: Dezimal::ZERO,
                    retentions: Dezimal::ZERO,
                    date: maturity,
                    r#ref: Some(settlement_tx_ref(ids)?),
                },
                ids,
            )?);
        }
        if interests > Dezimal::ZERO {
            new_txs.push(make_investment_tx(
                &entity,
                &entry,
                NewTx {
                    r#type: TxType::Interest,
                    amount: interests,
                    fees: request.fees,
                    retentions: request.retentions,
                    date: maturity,
                    r#ref: Some(settlement_tx_ref(ids)?),
                },
                ids,
            )?);
        }
        let has_investment_tx = prior_txs
            .iter()
            .any(|tx| tx.base().r#type == TxType::Investment);
        if request.create_investment_tx && !has_investment_tx {
            new_txs.insert(
                0,
                make_investment_tx(
                    &entity,
                    &entry,
                    NewTx {
                        r#type: TxType::Investment,
                        amount: invested,
                        fees: Dezimal::ZERO,
                        retentions: Dezimal::ZERO,
                        date: entry.last_invest_date(),
                        r#ref: None,
                    },
                    ids,
                )?,
            );
        }
        let mut related = prior_txs;
        related.extend(new_txs.iter().cloned());
        let finalized = build_entry(
            &entity,
            &entry,
            EntryFields {
                entry_id: existing_id,
                state: Some(state.as_str().to_owned()),
                effective_maturity: Some(maturity),
                related_txs: related,
                manual_key: Some(manual_key),
                last_tx_date: Some(maturity),
            },
            now,
        )?;

        remove_entry(&mut position, request.product_type, request.entry_id);
        renew(&mut position, new_id(ids)?, now);
        let has_transactions = !new_txs.is_empty()
            || self
                .historic
                .transactions
                .has_by_entity_and_source(entity_id, DataSource::Manual)?;

        if !new_txs.is_empty() {
            self.historic.transactions.save_investment(&new_txs)?;
        }
        self.snapshots.write(&entity, position, false)?;
        self.store().upsert(&finalized)?;
        refresh_transactions(self.historic.imports, ids, entity_id, has_transactions, now)
    }

    /// `PartialAmortizeManualInvestmentImpl.execute`.
    pub fn amortize(&self, request: &AmortizeRequest, now: &DateTime) -> Result<(), Refusal> {
        let ids = self.historic.ids;
        let entity = self.entity(request.entity_id)?;
        let entity_id = request.entity_id;
        let (mut position, mut entry) =
            self.investment(entity_id, request.product_type, request.entry_id)?;
        let manual_key = manual_key_for(entity_id, &entry)?;
        let tx_date = request.date.unwrap_or(*now);
        let amount = request.amount.unwrap_or(Dezimal::ZERO);
        let existing = self.store().get_by_manual_key(&manual_key)?;
        let existing_id = match &existing {
            Some(existing) => existing.base().id,
            None => new_id(ids)?,
        };
        let prior_txs = existing
            .as_ref()
            .map(|existing| existing.base().related_txs.clone())
            .unwrap_or_default();

        let mut new_txs = Vec::new();
        let has_investment_tx = prior_txs
            .iter()
            .any(|tx| tx.base().r#type == TxType::Investment);
        if request.create_investment_tx && !has_investment_tx {
            new_txs.push(make_investment_tx(
                &entity,
                &entry,
                NewTx {
                    r#type: TxType::Investment,
                    amount: entry.amount(),
                    fees: Dezimal::ZERO,
                    retentions: Dezimal::ZERO,
                    date: entry.last_invest_date(),
                    r#ref: None,
                },
                ids,
            )?);
        }
        if amount > Dezimal::ZERO {
            new_txs.push(make_investment_tx(
                &entity,
                &entry,
                NewTx {
                    r#type: TxType::Repayment,
                    amount,
                    fees: Dezimal::ZERO,
                    retentions: Dezimal::ZERO,
                    date: tx_date,
                    r#ref: None,
                },
                ids,
            )?);
        }
        if request.interests > Dezimal::ZERO {
            new_txs.push(make_investment_tx(
                &entity,
                &entry,
                NewTx {
                    r#type: TxType::Interest,
                    amount: request.interests,
                    fees: request.fees,
                    retentions: request.retentions,
                    date: tx_date,
                    r#ref: None,
                },
                ids,
            )?);
        }

        // `hasattr(entry, "pending_amount") and amount > 0`: real estate
        // crowdfunding only.
        let rewrite_snapshot =
            matches!(entry, ManualInvestment::RealEstateCf(_)) && amount > Dezimal::ZERO;
        if rewrite_snapshot && let ManualInvestment::RealEstateCf(detail) = &mut entry {
            let reduced = (detail.pending_amount - amount).value()?;
            detail.pending_amount = if reduced > Dezimal::ZERO {
                reduced
            } else {
                Dezimal::ZERO
            };
            // The entry is the position's own object in Python.
            if let Some(ProductPosition::RealEstateCFInvestments(container)) =
                position.products.get_mut(&ProductType::RealEstateCf)
                && let Some(stored) = container
                    .entries
                    .iter_mut()
                    .find(|stored| stored.id == Some(request.entry_id))
            {
                stored.pending_amount = detail.pending_amount;
            }
            renew(&mut position, new_id(ids)?, now);
        }

        let mut related = prior_txs;
        related.extend(new_txs.iter().cloned());
        let ongoing = build_entry(
            &entity,
            &entry,
            EntryFields {
                entry_id: existing_id,
                state: Some(entry.state().to_owned()),
                effective_maturity: None,
                related_txs: related,
                manual_key: Some(manual_key),
                last_tx_date: None,
            },
            now,
        )?;
        let has_transactions = !new_txs.is_empty()
            || self
                .historic
                .transactions
                .has_by_entity_and_source(entity_id, DataSource::Manual)?;

        if !new_txs.is_empty() {
            self.historic.transactions.save_investment(&new_txs)?;
        }
        if rewrite_snapshot {
            self.snapshots.write(&entity, position, false)?;
        }
        self.store().upsert(&ongoing)?;
        refresh_transactions(self.historic.imports, ids, entity_id, has_transactions, now)
    }

    /// `UnsettleManualInvestmentImpl.execute`.
    pub fn unsettle(&self, entry_id: Uuid, now: &DateTime) -> Result<(), Refusal> {
        let ids = self.historic.ids;
        let entry = self
            .store()
            .get_by_id(entry_id, true)?
            .filter(|entry| entry.base().source == DataSource::Manual)
            .ok_or(Refusal::ManualHistoricEntryNotFound(entry_id))?;
        if !is_final_state(entry.base().state.as_deref()) {
            return Err(Refusal::ManualHistoricEntryNotFinal(entry_id));
        }
        let base = entry.base();
        let entity = base.entity.clone();
        let entity_id = entity
            .id
            .ok_or_else(|| Refusal::PassOn("an entry without an entity".to_owned()))?;
        let product_type = base.product_type;
        let (settlement_txs, kept): (Vec<InvestmentTx>, Vec<InvestmentTx>) =
            base.related_txs.iter().cloned().partition(is_settlement_tx);
        let repaid = amount_of(&kept, TxType::Repayment)?;
        let detail = post_init(
            reconstruct_detail(&entry, repaid, new_id(ids)?)?,
            self.today,
        )?;

        let ports = self.snapshots.ports();
        let mut position = load_manual_position(ports.imports, ports.positions, entity_id)?
            .ok_or(Refusal::ManualInvestmentNotFound(entry_id))?;
        match (&detail, position.products.get_mut(&product_type)) {
            (
                ManualInvestment::Factoring(detail),
                Some(ProductPosition::FactoringInvestments(c)),
            ) => {
                c.entries.push(detail.clone());
            }
            (
                ManualInvestment::RealEstateCf(detail),
                Some(ProductPosition::RealEstateCFInvestments(c)),
            ) => c.entries.push(detail.clone()),
            (ManualInvestment::Factoring(detail), None) => {
                position.products.insert(
                    product_type,
                    ProductPosition::FactoringInvestments(FactoringInvestments {
                        entries: vec![detail.clone()],
                    }),
                );
            }
            (ManualInvestment::RealEstateCf(detail), None) => {
                position.products.insert(
                    product_type,
                    ProductPosition::RealEstateCFInvestments(RealEstateCFInvestments {
                        entries: vec![detail.clone()],
                    }),
                );
            }
            _ => return Err(Refusal::PassOn("a container of another type".to_owned())),
        }
        renew(&mut position, new_id(ids)?, now);

        let manual_key = manual_key_for(entity_id, &detail)?;
        let ongoing = build_entry(
            &entity,
            &detail,
            EntryFields {
                entry_id: base.id,
                state: Some(detail.state().to_owned()),
                effective_maturity: None,
                related_txs: kept,
                manual_key: Some(manual_key),
                last_tx_date: None,
            },
            now,
        )?;

        for tx in &settlement_txs {
            let id = tx
                .base()
                .id
                .ok_or_else(|| Refusal::PassOn("a transaction without an id".to_owned()))?;
            self.historic.transactions.delete_by_id(id)?;
        }
        self.snapshots.write(&entity, position, false)?;
        self.store().upsert(&ongoing)?;
        let has_transactions = self
            .historic
            .transactions
            .has_by_entity_and_source(entity_id, DataSource::Manual)?;
        refresh_transactions(self.historic.imports, ids, entity_id, has_transactions, now)
    }
}

/// `RESTORED_STATE`.
const RESTORED_STATE: &str = "FUNDED";

/// `_reconstruct_detail`: the investment the settled entry was, funded again.
/// Python builds it through the dataclass, whose `__post_init__` takes the
/// profitability from the clock; the snapshot writer stores it.
fn reconstruct_detail(
    entry: &HistoricEntry,
    repaid: Dezimal,
    id: Uuid,
) -> Result<ManualInvestment, Refusal> {
    let base = entry.base();
    let start = base.last_invest_date;
    match entry {
        HistoricEntry::Factoring(entry) => Ok(ManualInvestment::Factoring(FactoringDetail {
            id: Some(id),
            name: base.name.clone(),
            amount: base.invested,
            currency: base.currency.clone(),
            interest_rate: entry.interest_rate,
            start,
            maturity: entry.maturity,
            r#type: entry.r#type.clone(),
            state: RESTORED_STATE.to_owned(),
            last_invest_date: Some(base.last_invest_date),
            profitability: None,
            late_interest_rate: None,
            gross_interest_rate: Some(entry.gross_interest_rate),
            gross_late_interest_rate: None,
            manual_data: None,
            source: DataSource::Manual,
        })),
        HistoricEntry::RealEstateCf(entry) => {
            let mut pending = (base.invested - repaid).value()?;
            if pending < Dezimal::ZERO {
                pending = Dezimal::ZERO;
            }
            Ok(ManualInvestment::RealEstateCf(RealEstateCFDetail {
                id: Some(id),
                name: base.name.clone(),
                amount: base.invested,
                pending_amount: pending,
                currency: base.currency.clone(),
                interest_rate: entry.interest_rate,
                start,
                maturity: entry.maturity,
                r#type: entry.r#type.clone(),
                state: RESTORED_STATE.to_owned(),
                business_type: entry.business_type.clone(),
                last_invest_date: Some(base.last_invest_date),
                profitability: None,
                extended_maturity: entry.extended_maturity,
                extended_interest_rate: None,
                manual_data: None,
                source: DataSource::Manual,
            }))
        }
    }
}

/// `__post_init__` of a reconstructed investment, with `today` from the clock.
fn post_init(
    detail: ManualInvestment,
    today: core_domain::dates::Date,
) -> Result<ManualInvestment, Refusal> {
    Ok(match detail {
        ManualInvestment::Factoring(detail) => {
            ManualInvestment::Factoring(detail.post_init(today)?)
        }
        ManualInvestment::RealEstateCf(detail) => {
            ManualInvestment::RealEstateCf(detail.post_init(today)?)
        }
    })
}
