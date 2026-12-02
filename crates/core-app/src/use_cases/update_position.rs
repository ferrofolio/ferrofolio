// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/application/use_cases/update_position.py`: saving the
//! positions the user entered for an entity, which may be created with them.
//!
//! The products of the request replace those of the entity's latest manual
//! snapshot; the others are carried over. Before the snapshot is written, the
//! links between the request's entries are checked and moved to new ids
//! (`_prepare_relationship_mappings`), an account the request removes is
//! unlinked from the cards and portfolios it does not replace, and the crypto
//! assets are looked up in the registry, or fetched from their provider and
//! registered. The history of the manual investments follows the snapshot.

use std::collections::{HashMap, HashSet};

use core_domain::Uuid;
use core_domain::datetime::DateTime;
use core_domain::entity::{Entity, EntityOrigin, EntityType, Feature};
use core_domain::external_integration::ExternalIntegrationId;
use core_domain::fetch_record::DataSource;
use core_domain::global_position::{
    AccountType, GlobalPosition, PositionQueryRequest, ProductPosition, ProductType,
    UpdatePositionRequest,
};

use crate::ports::market::PositionMarket;
use crate::ports::{CryptoAssetRegistry, EntityStore};
use crate::services::manual_historic::ManualHistoricWriter;
use crate::services::manual_imports::new_id;
use crate::services::position_snapshot::ManualPositionSnapshotWriter;
use crate::use_cases::Refusal;

/// The ids of a container's entries that have one, in order.
fn account_ids(product: Option<&ProductPosition>) -> Vec<Uuid> {
    match product {
        Some(ProductPosition::Accounts(accounts)) => accounts
            .entries
            .iter()
            .filter_map(|account| account.id)
            .collect(),
        _ => Vec::new(),
    }
}

fn portfolio_ids(product: Option<&ProductPosition>) -> Vec<Uuid> {
    match product {
        Some(ProductPosition::FundPortfolios(portfolios)) => portfolios
            .entries
            .iter()
            .filter_map(|portfolio| portfolio.id)
            .collect(),
        _ => Vec::new(),
    }
}

/// `UpdatePositionImpl`.
#[derive(Debug, Clone, Copy)]
pub struct UpdatePosition<'a> {
    pub entities: &'a dyn EntityStore,
    pub crypto_assets: &'a dyn CryptoAssetRegistry,
    pub market: &'a dyn PositionMarket,
    pub snapshots: ManualPositionSnapshotWriter<'a>,
    pub historic: ManualHistoricWriter<'a>,
}

/// The accounts and portfolios the links are checked against.
struct Relations {
    real_account_ids: HashSet<Uuid>,
    real_portfolio_ids: HashSet<Uuid>,
    /// The real position's accounts, with their types.
    real_accounts: HashMap<Uuid, AccountType>,
    req_accounts: HashSet<Uuid>,
    req_portfolios: HashSet<Uuid>,
    /// `{**base_accounts_by_id, **req_accounts_by_id}`: the account types.
    validation_accounts: HashMap<Uuid, AccountType>,
    validation_portfolios: HashSet<Uuid>,
}

impl UpdatePosition<'_> {
    /// `execute(request)`: the entity's id.
    pub fn execute(&self, request: UpdatePositionRequest, now: &DateTime) -> Result<Uuid, Refusal> {
        let ports = self.snapshots.ports();
        let entity = self.entity(&request)?;
        let entity_id = entity
            .id
            .ok_or_else(|| Refusal::PassOn("an entity without an id".to_owned()))?;

        let last = ports.imports.get_last_manual_import_records()?;
        let prior = match last.iter().find(|entry| {
            entry.feature == Some(Feature::Position) && entry.entity_id == Some(entity_id)
        }) {
            Some(entry) => match entry.global_position_id {
                Some(id) => ports.positions.get_by_id(id)?,
                None => None,
            },
            None => None,
        };

        // `_build_base_position`.
        let mut base = GlobalPosition {
            id: new_id(ports.ids)?,
            entity: prior
                .as_ref()
                .map_or_else(|| entity.clone(), |prior| prior.entity.clone()),
            date: Some(*now),
            products: prior
                .as_ref()
                .map(|prior| prior.products.clone())
                .unwrap_or_default(),
            source: DataSource::Manual,
            entity_account_id: None,
        };
        for (product_type, product) in &request.products {
            base.products.insert(*product_type, product.clone());
        }
        unlink_removed_accounts(prior.as_ref(), &mut base, &request);
        self.prepare_relationship_mappings(&entity, &mut base, &request)?;
        self.process_crypto_assets(&mut base)?;

        let written = self.snapshots.write(&entity, base, true)?;
        self.historic
            .sync_position(&entity, &written, request.create_investment_txs)?;
        Ok(entity_id)
    }

    /// The entity of the request: an existing one, or a new manual entity.
    fn entity(&self, request: &UpdatePositionRequest) -> Result<Entity, Refusal> {
        if let Some(entity_id) = request.entity_id {
            return self
                .entities
                .get_by_id(entity_id)?
                .ok_or(Refusal::EntityNotFound(entity_id));
        }
        let Some(raw_name) = request
            .new_entity_name
            .as_deref()
            .filter(|name| !name.is_empty())
        else {
            return Err(Refusal::MissingFields(vec![
                "entity_id".to_owned(),
                "new_entity_name".to_owned(),
            ]));
        };
        let name = core_domain::text::strip(raw_name).to_owned();
        if name.is_empty() {
            return Err(Refusal::MissingFields(vec!["new_entity_name".to_owned()]));
        }
        if self.entities.get_by_name(&name)?.is_some() {
            return Err(Refusal::EntityNameAlreadyExists(name));
        }
        let mut natural_id = None;
        let mut icon_url = None;
        let mut entity_type = EntityType::FinancialInstitution;
        if request.products.contains_key(&ProductType::Crypto)
            && let Some(details) = &request.net_crypto_entity_details
        {
            entity_type = EntityType::CryptoWallet;
            icon_url = request.new_entity_icon_url.clone();
            // `provider.value.lower()` and `provider_asset_id.lower()`.
            natural_id = Some(format!(
                "{}:{}",
                details.provider.as_str().to_lowercase(),
                details.provider_asset_id.to_lowercase()
            ));
        }
        let entity = Entity {
            id: Some(new_id(self.snapshots.ports().ids)?),
            name,
            natural_id,
            r#type: entity_type,
            origin: EntityOrigin::Manual,
            icon_url,
        };
        self.entities.insert(&entity)?;
        Ok(entity)
    }

    /// `_build_relationship_context`.
    fn relations(
        &self,
        entity: &Entity,
        base: &GlobalPosition,
        request: &UpdatePositionRequest,
    ) -> Result<Relations, Refusal> {
        let ports = self.snapshots.ports();
        let entity_id = entity
            .id
            .ok_or_else(|| Refusal::PassOn("an entity without an id".to_owned()))?;
        let real = ports
            .positions
            .get_last_grouped_by_entity(&PositionQueryRequest {
                entities: Some(vec![entity_id]),
                real: Some(true),
                ..PositionQueryRequest::default()
            })?
            .shift_remove(entity);
        let mut real_accounts = HashMap::new();
        if let Some(ProductPosition::Accounts(accounts)) = real
            .as_ref()
            .and_then(|real| real.products.get(&ProductType::Account))
        {
            for account in &accounts.entries {
                if let Some(id) = account.id {
                    real_accounts.entry(id).or_insert(account.r#type);
                }
            }
        }
        let real_account_ids: HashSet<Uuid> = real_accounts.keys().copied().collect();
        let real_portfolio_ids: HashSet<Uuid> = portfolio_ids(
            real.as_ref()
                .and_then(|real| real.products.get(&ProductType::FundPortfolio)),
        )
        .into_iter()
        .collect();
        let types = |product: Option<&ProductPosition>| -> HashMap<Uuid, AccountType> {
            match product {
                Some(ProductPosition::Accounts(accounts)) => accounts
                    .entries
                    .iter()
                    .filter_map(|account| account.id.map(|id| (id, account.r#type)))
                    .collect(),
                _ => HashMap::new(),
            }
        };
        let request_accounts = request.products.get(&ProductType::Account);
        let request_portfolios = request.products.get(&ProductType::FundPortfolio);
        let mut validation_accounts = types(base.products.get(&ProductType::Account));
        validation_accounts.extend(types(request_accounts));
        let mut validation_portfolios: HashSet<Uuid> =
            portfolio_ids(base.products.get(&ProductType::FundPortfolio))
                .into_iter()
                .collect();
        validation_portfolios.extend(portfolio_ids(request_portfolios));
        Ok(Relations {
            real_account_ids,
            real_portfolio_ids,
            real_accounts,
            req_accounts: account_ids(request_accounts).into_iter().collect(),
            req_portfolios: portfolio_ids(request_portfolios).into_iter().collect(),
            validation_accounts,
            validation_portfolios,
        })
    }

    /// `_prepare_relationship_mappings`: the links of the request's cards,
    /// portfolios and funds are checked, and the entries they link to within the
    /// request get new ids, with the links moved along.
    fn prepare_relationship_mappings(
        &self,
        entity: &Entity,
        base: &mut GlobalPosition,
        request: &UpdatePositionRequest,
    ) -> Result<(), Refusal> {
        let ports = self.snapshots.ports();
        let ctx = self.relations(entity, base, request)?;
        let mut account_map: indexmap::IndexMap<Uuid, Uuid> = indexmap::IndexMap::new();
        let mut portfolio_map: indexmap::IndexMap<Uuid, Uuid> = indexmap::IndexMap::new();
        let mut unresolved_accounts = Vec::new();
        let mut unresolved_portfolios = Vec::new();

        // `_process_card_account_links`, over the request's cards.
        if let Some(ProductPosition::Cards(cards)) = request.products.get(&ProductType::Card) {
            for card in &cards.entries {
                let Some(account_id) = card.related_account else {
                    continue;
                };
                if ctx.real_account_ids.contains(&account_id) {
                    continue;
                }
                if ctx.validation_accounts.contains_key(&account_id) {
                    if ctx.req_accounts.contains(&account_id)
                        && !account_map.contains_key(&account_id)
                    {
                        account_map.insert(account_id, new_id(ports.ids)?);
                    }
                } else {
                    unresolved_accounts.push(account_id);
                }
            }
        }

        // `_process_portfolio_account_links`, over the request's portfolios.
        if let Some(ProductPosition::FundPortfolios(portfolios)) =
            request.products.get(&ProductType::FundPortfolio)
        {
            for portfolio in &portfolios.entries {
                let Some(account_id) = portfolio.account_id else {
                    continue;
                };
                let account_type = ctx
                    .validation_accounts
                    .get(&account_id)
                    .or_else(|| {
                        ctx.real_account_ids
                            .contains(&account_id)
                            .then(|| ctx.real_accounts.get(&account_id))
                            .flatten()
                    })
                    .copied();
                if account_type.is_none()
                    && !ctx.validation_accounts.contains_key(&account_id)
                    && !ctx.real_account_ids.contains(&account_id)
                {
                    unresolved_accounts.push(account_id);
                    continue;
                }
                if let Some(account_type) = account_type
                    && account_type != AccountType::FundPortfolio
                {
                    // A `ValueError` Python's handler answers with `500`.
                    return Err(Refusal::PassOn(
                        "a portfolio linked to an account of another type".to_owned(),
                    ));
                }
                if ctx.real_account_ids.contains(&account_id) {
                    continue;
                }
                if ctx.validation_accounts.contains_key(&account_id)
                    && ctx.req_accounts.contains(&account_id)
                    && !account_map.contains_key(&account_id)
                {
                    account_map.insert(account_id, new_id(ports.ids)?);
                }
            }
        }

        // `_process_fund_portfolio_links`, over the request's funds when it has
        // portfolios.
        if let (Some(ProductPosition::FundInvestments(funds)), Some(_)) = (
            request.products.get(&ProductType::Fund),
            request.products.get(&ProductType::FundPortfolio),
        ) {
            for fund in &funds.entries {
                let Some(portfolio_id) = fund.portfolio.as_ref().and_then(|portfolio| portfolio.id)
                else {
                    continue;
                };
                if ctx.real_portfolio_ids.contains(&portfolio_id) {
                    continue;
                }
                if ctx.validation_portfolios.contains(&portfolio_id)
                    && ctx.req_portfolios.contains(&portfolio_id)
                    && !portfolio_map.contains_key(&portfolio_id)
                {
                    portfolio_map.insert(portfolio_id, new_id(ports.ids)?);
                } else if !ctx.validation_portfolios.contains(&portfolio_id) {
                    unresolved_portfolios.push(portfolio_id);
                }
            }
        }

        for account_id in unresolved_accounts {
            if !ports.positions.account_exists(account_id)? {
                return Err(Refusal::RelatedAccountNotFound(account_id));
            }
        }
        for portfolio_id in unresolved_portfolios {
            if !ports.positions.fund_portfolio_exists(portfolio_id)? {
                return Err(Refusal::RelatedFundPortfolioNotFound(portfolio_id));
            }
        }

        if !account_map.is_empty() {
            apply_new_account_ids(base, request, &account_map);
        }
        if !portfolio_map.is_empty() {
            apply_new_portfolio_ids(base, &portfolio_map);
        }
        Ok(())
    }

    /// `_process_crypto_assets_in_position`: each asset takes the registered asset
    /// of its symbol, or one fetched from the first provider of its ids and
    /// registered.
    fn process_crypto_assets(&self, position: &mut GlobalPosition) -> Result<(), Refusal> {
        let ids = self.snapshots.ports().ids;
        let Some(ProductPosition::CryptoCurrencies(crypto)) =
            position.products.get_mut(&ProductType::Crypto)
        else {
            return Ok(());
        };
        for wallet in &mut crypto.entries {
            for asset in &mut wallet.assets {
                if let Some(id) = self.crypto_assets.get_by_symbol(&asset.symbol)? {
                    // Only the id of the registered asset reaches the database.
                    let mut registered =
                        asset
                            .crypto_asset
                            .clone()
                            .unwrap_or(core_domain::crypto::CryptoAsset {
                                name: String::new(),
                                symbol: None,
                                icon_urls: None,
                                external_ids: indexmap::IndexMap::new(),
                                id: None,
                            });
                    registered.id = Some(id);
                    asset.crypto_asset = Some(registered);
                    continue;
                }
                // `asset.crypto_asset.external_ids` of an asset without one is
                // Python's `AttributeError`.
                let Some(crypto_asset) = asset.crypto_asset.as_ref() else {
                    return Err(Refusal::PassOn("an asset without its details".to_owned()));
                };
                let Some((provider, provider_id)) = crypto_asset.external_ids.first() else {
                    // Logged and skipped.
                    continue;
                };
                let Some(provider) = ExternalIntegrationId::from_value(provider) else {
                    continue;
                };
                let details = self
                    .market
                    .crypto_asset_details(provider_id, provider)
                    .map_err(|error| {
                        Refusal::PassOn(format!("asset details Python fetches itself ({error})"))
                    })?;
                let Some(icon_url) = details.icon_url.clone() else {
                    // `icon_urls=[None]`, which Python stores as `[null]`.
                    return Err(Refusal::PassOn("an asset without an icon".to_owned()));
                };
                let registered = core_domain::crypto::CryptoAsset {
                    id: Some(new_id(ids)?),
                    name: details.name,
                    symbol: Some(details.symbol),
                    icon_urls: Some(vec![icon_url]),
                    external_ids: crypto_asset.external_ids.clone(),
                };
                self.crypto_assets.save(&registered)?;
                asset.crypto_asset = Some(registered);
            }
        }
        Ok(())
    }
}

/// `_unlink_removed_accounts`: the accounts of the prior snapshot the request
/// leaves out are unlinked from the cards and portfolios it does not replace.
fn unlink_removed_accounts(
    prior: Option<&GlobalPosition>,
    base: &mut GlobalPosition,
    request: &UpdatePositionRequest,
) {
    let Some(prior) = prior else { return };
    let Some(request_accounts) = request.products.get(&ProductType::Account) else {
        return;
    };
    let kept: HashSet<Uuid> = account_ids(Some(request_accounts)).into_iter().collect();
    let removed: HashSet<Uuid> = account_ids(prior.products.get(&ProductType::Account))
        .into_iter()
        .filter(|id| !kept.contains(id))
        .collect();
    if removed.is_empty() {
        return;
    }
    if !request.products.contains_key(&ProductType::Card)
        && let Some(ProductPosition::Cards(cards)) = base.products.get_mut(&ProductType::Card)
    {
        for card in &mut cards.entries {
            if card.related_account.is_some_and(|id| removed.contains(&id)) {
                card.related_account = None;
            }
        }
    }
    if !request.products.contains_key(&ProductType::FundPortfolio)
        && let Some(ProductPosition::FundPortfolios(portfolios)) =
            base.products.get_mut(&ProductType::FundPortfolio)
    {
        for portfolio in &mut portfolios.entries {
            if portfolio.account_id.is_some_and(|id| removed.contains(&id)) {
                portfolio.account_id = None;
                portfolio.account = None;
            }
        }
    }
}

/// `_apply_new_account_ids`: the request's accounts take their new ids, which the
/// snapshot's cards and portfolios follow. The request's containers are those of
/// the snapshot.
fn apply_new_account_ids(
    base: &mut GlobalPosition,
    request: &UpdatePositionRequest,
    map: &indexmap::IndexMap<Uuid, Uuid>,
) {
    if request.products.contains_key(&ProductType::Account)
        && let Some(ProductPosition::Accounts(accounts)) =
            base.products.get_mut(&ProductType::Account)
    {
        // `req_accounts_by_id.get(old)`: the last account with that id.
        for (old, new) in map {
            if let Some(account) = accounts
                .entries
                .iter_mut()
                .rev()
                .find(|account| account.id == Some(*old))
            {
                account.id = Some(*new);
            }
        }
    }
    if let Some(ProductPosition::Cards(cards)) = base.products.get_mut(&ProductType::Card) {
        for card in &mut cards.entries {
            if let Some(new) = card.related_account.and_then(|id| map.get(&id)) {
                card.related_account = Some(*new);
            }
        }
    }
    if let Some(ProductPosition::FundPortfolios(portfolios)) =
        base.products.get_mut(&ProductType::FundPortfolio)
    {
        for portfolio in &mut portfolios.entries {
            if let Some(new) = portfolio.account_id.and_then(|id| map.get(&id)) {
                portfolio.account_id = Some(*new);
            }
        }
    }
}

/// `_apply_new_portfolio_ids`: the request's portfolios take their new ids,
/// which its funds follow.
fn apply_new_portfolio_ids(base: &mut GlobalPosition, map: &indexmap::IndexMap<Uuid, Uuid>) {
    if let Some(ProductPosition::FundPortfolios(portfolios)) =
        base.products.get_mut(&ProductType::FundPortfolio)
    {
        for (old, new) in map {
            if let Some(portfolio) = portfolios
                .entries
                .iter_mut()
                .rev()
                .find(|portfolio| portfolio.id == Some(*old))
            {
                portfolio.id = Some(*new);
            }
        }
    }
    if let Some(ProductPosition::FundInvestments(funds)) = base.products.get_mut(&ProductType::Fund)
    {
        for fund in &mut funds.entries {
            if let Some(portfolio) = &mut fund.portfolio
                && let Some(new) = portfolio.id.and_then(|id| map.get(&id))
            {
                portfolio.id = Some(*new);
            }
        }
    }
}
