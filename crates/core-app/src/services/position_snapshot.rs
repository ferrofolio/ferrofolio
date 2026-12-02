// SPDX-License-Identifier: AGPL-3.0-only

//! The writes of whole manual position snapshots: the ports of
//! `ferrofolio/application/use_cases/manual_position_snapshot.py`
//! (`ManualPositionSnapshotWriter`) and `position_snapshot_ids.py`
//! (`regenerate_snapshot_ids`).
//!
//! Every write keeps at most one manual snapshot per entity and local day: a
//! write on the day of the latest manual import replaces the entity's snapshot in
//! it, a write on a later day keeps the earlier snapshot and starts a new import
//! that carries the other entities' records forward. Each snapshot gets new ids
//! for all its entries, with the links between them (cards to accounts,
//! portfolios to accounts, funds to portfolios) moved along.

use std::collections::{HashMap, HashSet};

use core_domain::Uuid;
use core_domain::dates::Date;
use core_domain::datetime::DateTime;
use core_domain::entity::{Entity, Feature};
use core_domain::global_position::{
    GlobalPosition, ManualEntryData, ManualPositionData, ProductPosition, ProductType,
};
use core_domain::virtual_data::{VirtualDataImport, VirtualDataSource};

use crate::ports::{
    IdGenerator, LinkedLoanFlows, LoanCalculatorPort, ManualPositionDataStore, PositionStore,
    SharedPositions, VirtualImportStore,
};
use crate::services::manual_imports::{insert, latest_is_same_day, new_id};
use crate::use_cases::Refusal;

/// `regenerate_snapshot_ids(position)`: new ids for every entry, the links of
/// cards and portfolios to accounts and of funds to portfolios moved along.
pub fn regenerate_snapshot_ids(
    position: &mut GlobalPosition,
    ids: &dyn IdGenerator,
) -> Result<(), Refusal> {
    let mut account_map: HashMap<Uuid, Uuid> = HashMap::new();
    let mut portfolio_map: HashMap<Uuid, Uuid> = HashMap::new();
    if let Some(ProductPosition::Accounts(accounts)) =
        position.products.get_mut(&ProductType::Account)
    {
        for account in &mut accounts.entries {
            let new = new_id(ids)?;
            if let Some(old) = account.id.replace(new) {
                account_map.insert(old, new);
            }
        }
    }
    if let Some(ProductPosition::FundPortfolios(portfolios)) =
        position.products.get_mut(&ProductType::FundPortfolio)
    {
        for portfolio in &mut portfolios.entries {
            let new = new_id(ids)?;
            if let Some(old) = portfolio.id.replace(new) {
                portfolio_map.insert(old, new);
            }
        }
    }
    if let Some(ProductPosition::Cards(cards)) = position.products.get_mut(&ProductType::Card) {
        for card in &mut cards.entries {
            if let Some(new) = card.related_account.and_then(|old| account_map.get(&old)) {
                card.related_account = Some(*new);
            }
        }
    }
    if let Some(ProductPosition::FundPortfolios(portfolios)) =
        position.products.get_mut(&ProductType::FundPortfolio)
    {
        for portfolio in &mut portfolios.entries {
            if let Some(new) = portfolio.account_id.and_then(|old| account_map.get(&old)) {
                portfolio.account_id = Some(*new);
            }
        }
    }
    if let Some(ProductPosition::FundInvestments(funds)) =
        position.products.get_mut(&ProductType::Fund)
    {
        for fund in &mut funds.entries {
            if let Some(portfolio) = &mut fund.portfolio
                && let Some(new) = portfolio.id.and_then(|old| portfolio_map.get(&old))
            {
                portfolio.id = Some(*new);
            }
        }
    }
    for (product_type, product) in &mut position.products {
        if matches!(
            product_type,
            ProductType::Account | ProductType::FundPortfolio
        ) {
            continue;
        }
        regenerate_entry_ids(product, ids)?;
    }
    Ok(())
}

/// `entry.id = uuid4()` for every entry of a container; the assets of every
/// wallet for crypto. Crowdlending has no entries of its own.
fn regenerate_entry_ids(
    product: &mut ProductPosition,
    ids: &dyn IdGenerator,
) -> Result<(), Refusal> {
    macro_rules! renew {
        ($entries:expr) => {
            for entry in $entries {
                entry.id = Some(new_id(ids)?);
            }
        };
    }
    match product {
        ProductPosition::Accounts(container) => renew!(&mut container.entries),
        ProductPosition::Cards(container) => renew!(&mut container.entries),
        ProductPosition::Loans(container) => renew!(&mut container.entries),
        ProductPosition::StockInvestments(container) => renew!(&mut container.entries),
        ProductPosition::FundInvestments(container) => renew!(&mut container.entries),
        ProductPosition::FundPortfolios(container) => renew!(&mut container.entries),
        ProductPosition::FactoringInvestments(container) => renew!(&mut container.entries),
        ProductPosition::RealEstateCFInvestments(container) => renew!(&mut container.entries),
        ProductPosition::Deposits(container) => renew!(&mut container.entries),
        ProductPosition::Credits(container) => renew!(&mut container.entries),
        ProductPosition::DerivativePositions(container) => renew!(&mut container.entries),
        ProductPosition::CryptoCurrencies(container) => {
            for wallet in &mut container.entries {
                renew!(&mut wallet.assets);
            }
        }
        ProductPosition::Commodities(container) => {
            for entry in &mut container.entries {
                entry.id = new_id(ids)?;
            }
        }
        ProductPosition::Crowdlending(_) => {}
    }
    Ok(())
}

/// The ids of a container's entries, `None` where an entry has none; the assets
/// of every wallet for crypto.
fn entry_ids(product: &ProductPosition) -> Vec<Option<Uuid>> {
    fn of<T>(entries: &[T], id: impl Fn(&T) -> Option<Uuid>) -> Vec<Option<Uuid>> {
        entries.iter().map(id).collect()
    }
    match product {
        ProductPosition::Accounts(c) => of(&c.entries, |e| e.id),
        ProductPosition::Cards(c) => of(&c.entries, |e| e.id),
        ProductPosition::Loans(c) => of(&c.entries, |e| e.id),
        ProductPosition::StockInvestments(c) => of(&c.entries, |e| e.id),
        ProductPosition::FundInvestments(c) => of(&c.entries, |e| e.id),
        ProductPosition::FundPortfolios(c) => of(&c.entries, |e| e.id),
        ProductPosition::FactoringInvestments(c) => of(&c.entries, |e| e.id),
        ProductPosition::RealEstateCFInvestments(c) => of(&c.entries, |e| e.id),
        ProductPosition::Deposits(c) => of(&c.entries, |e| e.id),
        ProductPosition::Credits(c) => of(&c.entries, |e| e.id),
        ProductPosition::DerivativePositions(c) => of(&c.entries, |e| e.id),
        ProductPosition::Commodities(c) => of(&c.entries, |e| Some(e.id)),
        ProductPosition::CryptoCurrencies(c) => c
            .entries
            .iter()
            .flat_map(|wallet| wallet.assets.iter().map(|asset| asset.id))
            .collect(),
        ProductPosition::Crowdlending(_) => Vec::new(),
    }
}

/// `_ensure_all_unique`: an id twice in one container is Python's `ValueError`.
fn ensure_all_unique(position: &GlobalPosition) -> Result<(), Refusal> {
    for product in position.products.values() {
        let mut seen = HashSet::new();
        for id in entry_ids(product).into_iter().flatten() {
            if !seen.insert(id) {
                return Err(Refusal::InvalidValue(
                    "Duplicate ID detected inside single product container before regeneration"
                        .to_owned(),
                ));
            }
        }
    }
    Ok(())
}

/// `_assign_nested_component_ids`: a fund's portfolio without an id gets one.
fn assign_nested_component_ids(
    position: &mut GlobalPosition,
    ids: &dyn IdGenerator,
) -> Result<(), Refusal> {
    if let Some(ProductPosition::FundInvestments(funds)) =
        position.products.get_mut(&ProductType::Fund)
    {
        for fund in &mut funds.entries {
            if let Some(portfolio) = &mut fund.portfolio
                && portfolio.id.is_none()
            {
                portfolio.id = Some(new_id(ids)?);
            }
        }
    }
    Ok(())
}

/// `_adjust_investment_costs`: a fund or stock without a market value is worth
/// its initial investment.
fn adjust_investment_costs(position: &mut GlobalPosition) {
    if let Some(ProductPosition::FundInvestments(funds)) =
        position.products.get_mut(&ProductType::Fund)
    {
        for fund in &mut funds.entries {
            if let (true, Some(initial)) = (fund.market_value.is_zero(), fund.initial_investment) {
                fund.market_value = initial;
            }
        }
    }
    if let Some(ProductPosition::StockInvestments(stocks)) =
        position.products.get_mut(&ProductType::StockEtf)
    {
        for stock in &mut stocks.entries {
            if let (true, Some(initial)) = (stock.market_value.is_zero(), stock.initial_investment)
            {
                stock.market_value = initial;
            }
        }
    }
}

/// The loans' hashes, which Python's `save` computes on the loans themselves
/// (`loan.compute_hash(str(position.entity.id))`) before the linked flows read
/// them.
pub fn assign_loan_hashes(position: &mut GlobalPosition) -> Result<(), Refusal> {
    let entity_id = position
        .entity
        .id
        .map(|id| id.to_string())
        .ok_or_else(|| Refusal::PassOn("an entity without an id".to_owned()))?;
    if let Some(ProductPosition::Loans(loans)) = position.products.get_mut(&ProductType::Loan) {
        for loan in &mut loans.entries {
            loan.compute_hash(&entity_id)
                .map_err(|_| Refusal::PassOn("the hash of a loan".to_owned()))?;
        }
    }
    Ok(())
}

/// The manual tracking data of an entry: the entry's id and its `manual_data`.
fn manual_data_of(
    product: &mut ProductPosition,
) -> Vec<(Option<Uuid>, &mut Option<ManualEntryData>)> {
    match product {
        ProductPosition::Loans(c) => c
            .entries
            .iter_mut()
            .map(|e| (e.id, &mut e.manual_data))
            .collect(),
        ProductPosition::StockInvestments(c) => c
            .entries
            .iter_mut()
            .map(|e| (e.id, &mut e.manual_data))
            .collect(),
        ProductPosition::FundInvestments(c) => c
            .entries
            .iter_mut()
            .map(|e| (e.id, &mut e.manual_data))
            .collect(),
        ProductPosition::FactoringInvestments(c) => c
            .entries
            .iter_mut()
            .map(|e| (e.id, &mut e.manual_data))
            .collect(),
        ProductPosition::RealEstateCFInvestments(c) => c
            .entries
            .iter_mut()
            .map(|e| (e.id, &mut e.manual_data))
            .collect(),
        _ => Vec::new(),
    }
}

/// The ports the snapshot writer uses.
#[derive(Debug, Clone, Copy)]
pub struct SnapshotPorts<'a> {
    pub positions: &'a dyn PositionStore,
    pub manual_data: &'a dyn ManualPositionDataStore,
    pub imports: &'a dyn VirtualImportStore,
    pub shared: &'a dyn SharedPositions,
    pub linked_loans: &'a dyn LinkedLoanFlows,
    pub loan_calculator: &'a dyn LoanCalculatorPort,
    pub ids: &'a dyn IdGenerator,
}

/// `ManualPositionSnapshotWriter`.
#[derive(Debug, Clone, Copy)]
pub struct ManualPositionSnapshotWriter<'a> {
    ports: SnapshotPorts<'a>,
    /// `date.today()`, for the tracking reference of loans.
    today: Date,
}

impl<'a> ManualPositionSnapshotWriter<'a> {
    pub fn new(ports: SnapshotPorts<'a>, today: Date) -> Self {
        ManualPositionSnapshotWriter { ports, today }
    }

    pub fn ports(&self) -> SnapshotPorts<'a> {
        self.ports
    }

    /// `_create_manual_position_data_entries`: the tracking data of every entry
    /// that has some, a tracked loan's reference taken from its outstanding and
    /// next installment when `compute_loan_refs`. Of crypto, only the first
    /// wallet's assets count, as in Python, and they have no tracking data.
    fn manual_data_entries(
        &self,
        position: &mut GlobalPosition,
        compute_loan_refs: bool,
    ) -> Result<Vec<ManualPositionData>, Refusal> {
        let position_id = position.id;
        let mut entries = Vec::new();
        // The loans' fields the reference needs, by id, before `manual_data` is
        // borrowed mutably.
        let loans: HashMap<Uuid, (core_domain::Dezimal, Date, Date, _)> =
            match position.products.get(&ProductType::Loan) {
                Some(ProductPosition::Loans(loans)) => loans
                    .entries
                    .iter()
                    .filter_map(|loan| {
                        loan.id.map(|id| {
                            (
                                id,
                                (
                                    loan.principal_outstanding,
                                    loan.creation,
                                    loan.maturity,
                                    loan.installment_frequency,
                                ),
                            )
                        })
                    })
                    .collect(),
                _ => HashMap::new(),
            };
        for (product_type, product) in &mut position.products {
            for (entry_id, manual_data) in manual_data_of(product) {
                let Some(data) = manual_data.as_mut() else {
                    continue;
                };
                let entry_id =
                    entry_id.ok_or_else(|| Refusal::PassOn("an entry without an id".to_owned()))?;
                if compute_loan_refs
                    && *product_type == ProductType::Loan
                    && data.track
                    && let Some((outstanding, creation, maturity, frequency)) = loans.get(&entry_id)
                {
                    data.tracking_ref_outstanding = Some(*outstanding);
                    data.tracking_ref_date = Some(
                        self.ports
                            .loan_calculator
                            .next_installment_date(*creation, *maturity, *frequency, self.today)
                            .map_err(|error| {
                                Refusal::PassOn(format!(
                                    "a loan schedule Python fails on ({error})"
                                ))
                            })?,
                    );
                }
                entries.push(ManualPositionData {
                    entry_id,
                    global_position_id: position_id,
                    product_type: *product_type,
                    data: data.clone(),
                });
            }
        }
        Ok(entries)
    }

    /// `_sync_linked_loan_flows`.
    fn sync_linked_loan_flows(&self, position: &GlobalPosition) -> Result<(), Refusal> {
        if let Some(ProductPosition::Loans(loans)) = position.products.get(&ProductType::Loan) {
            for loan in &loans.entries {
                self.ports.linked_loans.sync_linked_loan_flows(loan)?;
            }
        }
        Ok(())
    }

    /// `write(entity, base_position, compute_loan_refs)`: `base_position` holds the
    /// whole product set, a new id and its date, the time of the write.
    ///
    /// Returns the position as written, with its new entry ids, which Python's
    /// callers go on reading.
    pub fn write(
        &self,
        entity: &Entity,
        mut position: GlobalPosition,
        compute_loan_refs: bool,
    ) -> Result<GlobalPosition, Refusal> {
        let ports = self.ports;
        let now: DateTime = position
            .date
            .ok_or_else(|| Refusal::PassOn("a position without a date".to_owned()))?;
        let entity_id = entity
            .id
            .ok_or_else(|| Refusal::PassOn("an entity without an id".to_owned()))?;
        let last = ports.imports.get_last_manual_import_records()?;
        let prior = last
            .iter()
            .find(|entry| {
                entry.feature == Some(Feature::Position) && entry.entity_id == Some(entity_id)
            })
            .cloned();
        if let Some(prior_id) = prior.as_ref().and_then(|entry| entry.global_position_id) {
            ports.manual_data.delete_by_position_id(prior_id)?;
        }

        assign_nested_component_ids(&mut position, ports.ids)?;
        adjust_investment_costs(&mut position);
        ensure_all_unique(&position)?;
        regenerate_snapshot_ids(&mut position, ports.ids)?;
        let manual_data = self.manual_data_entries(&mut position, compute_loan_refs)?;
        assign_loan_hashes(&mut position)?;

        let snapshot_record = |import_id: Uuid| VirtualDataImport {
            import_id,
            global_position_id: Some(position.id),
            source: VirtualDataSource::Manual,
            date: now,
            feature: Some(Feature::Position),
            entity_id: Some(entity_id),
        };

        if let Some(first) = last.first().filter(|_| latest_is_same_day(&last, &now)) {
            let import_id = first.import_id;
            ports.imports.delete_by_import_feature_and_entity(
                import_id,
                Feature::Position,
                entity_id,
            )?;
            if let Some(prior_id) = prior.as_ref().and_then(|entry| entry.global_position_id)
                && !ports.shared.is_position_shared(prior_id, import_id)?
            {
                ports.positions.delete_by_id(prior_id)?;
            }
            ports.positions.save(&position)?;
            ports.manual_data.save(&manual_data)?;
            self.sync_linked_loan_flows(&position)?;
            insert(ports.imports, ports.ids, vec![snapshot_record(import_id)])?;
            return Ok(position);
        }

        let import_id = new_id(ports.ids)?;
        ports.positions.save(&position)?;
        ports.manual_data.save(&manual_data)?;
        self.sync_linked_loan_flows(&position)?;
        let mut cloned: Vec<VirtualDataImport> = last
            .iter()
            .filter(|entry| {
                !(entry.feature == Some(Feature::Position) && entry.entity_id == Some(entity_id))
            })
            .map(|entry| VirtualDataImport {
                import_id,
                date: now,
                ..entry.clone()
            })
            .collect();
        cloned.push(snapshot_record(import_id));
        insert(ports.imports, ports.ids, cloned)?;
        Ok(position)
    }
}
