// SPDX-License-Identifier: AGPL-3.0-only

//! `GET /api/v1/positions`, ported from
//! `ferrofolio/infrastructure/controller/routes/positions.py`.
//!
//! The latest positions of every enabled entity, read from the database on every
//! request as in Python, with the profitability of factoring and real estate
//! crowdfunding and the next payment date of loans computed with the server's
//! clock. A stored value in a form Python reads differently, or fails on, goes to
//! Python.

use axum::extract::{Request, State};
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use core_app::ports::ReadError;
use core_app::use_cases::get_position::GetPosition;
use core_domain::crypto::{CryptoAsset, HDWallet};
use core_domain::global_position::{
    Account, Card, CardEnding, Commodity, CreditDetail, Crowdlending, CryptoCurrencyPosition,
    CryptoCurrencyWallet, Deposit, DerivativeDetail, EntitiesPosition, FactoringDetail, FundDetail,
    FundPortfolio, GlobalPosition, Loan, ManualEntryData, PositionQueryRequest, ProductPosition,
    RealEstateCFDetail, StockDetail, UntypedJson,
};
use core_domain::pyuuid;
use infra_db::Database;
use infra_db::entity::EntityRepository;
use infra_db::position::PositionRepository;
use serde_json::{Map, Value, json};

use crate::app::AppState;
use crate::error::ApiError;
use crate::pycompat;
use crate::routes::database::{self, Reply};
use crate::routes::pyjson::{amount, date, datetime, entity, optional_amount, respond, uuid};

pub const PATH: &str = "/api/v1/positions";

/// `GET /api/v1/positions`: the latest positions by entity id.
pub async fn get_positions(State(state): State<AppState>, request: Request) -> Response {
    database::serve(&state, request, prepare).await
}

fn prepare(
    state: &AppState,
    parts: &Parts,
) -> Result<impl FnOnce(&Database) -> Reply + Send + use<>, ApiError> {
    let query = parse_query(parts.uri.query().unwrap_or_default());
    let clock = state.clock.clone();
    Ok(move |database: &Database| {
        let Some(query) = query else {
            return Reply::PassOn("an entity id pydantic rejects".to_owned());
        };
        let positions = PositionRepository::new(database, clock.today());
        let entities = EntityRepository::new(database);
        match GetPosition::new(&positions, &entities, clock.as_ref()).execute(&query) {
            Ok(result) => match entities_position_json(&result) {
                Some(body) => Reply::Answer(respond(&body)),
                None => Reply::PassOn("an amount a float cannot hold".to_owned()),
            },
            Err(ReadError::Unreadable(reason)) => Reply::PassOn(reason),
            Err(ReadError::Failed(error)) => {
                tracing::error!(%error, "reading the positions failed");
                Reply::Answer(ApiError::Unexpected(error.0).into_response())
            }
        }
    })
}

/// The query as the Python route reads it: `PositionQueryRequest(entities=
/// request.args.getlist("entity") or None)`, whose pydantic validation reads each
/// id (`pyuuid::parse_pydantic`). `None` means an id it
/// rejects, which Python answers with `500` before it reads the database and which
/// is left to Python. Other parameters are ignored, as in Python.
fn parse_query(query: &str) -> Option<PositionQueryRequest> {
    let entities = pycompat::query_values(query, "entity")
        .iter()
        .map(|value| pyuuid::parse_pydantic(value))
        .collect::<Option<Vec<_>>>()?;
    Some(PositionQueryRequest {
        entities: (!entities.is_empty()).then_some(entities),
        ..PositionQueryRequest::default()
    })
}

/// A value Python keeps untyped, as `json.loads` read it.
fn untyped(value: &UntypedJson) -> Option<Value> {
    serde_json::from_str(&value.0).ok()
}

fn manual_data(data: Option<&ManualEntryData>) -> Option<Value> {
    let Some(data) = data else {
        return Some(Value::Null);
    };
    Some(json!({
        "tracker_key": data.tracker_key,
        "track": data.track,
        "tracking_ref_outstanding": optional_amount(data.tracking_ref_outstanding)?,
        "tracking_ref_date": date(data.tracking_ref_date),
    }))
}

fn account_json(account: &Account) -> Option<Value> {
    Some(json!({
        "id": uuid(account.id),
        "total": amount(account.total)?,
        "currency": account.currency,
        "type": account.r#type.as_str(),
        "name": account.name,
        "iban": account.iban,
        "interest": optional_amount(account.interest)?,
        "retained": optional_amount(account.retained)?,
        "pending_transfers": optional_amount(account.pending_transfers)?,
        "source": account.source.as_str(),
    }))
}

fn card_json(card: &Card) -> Option<Value> {
    Some(json!({
        "id": uuid(card.id),
        "currency": card.currency,
        "type": card.r#type.as_str(),
        "used": amount(card.used)?,
        "active": card.active,
        "limit": optional_amount(card.limit)?,
        "name": card.name,
        "ending": match &card.ending {
            None => Value::Null,
            Some(CardEnding::Text(text)) => json!(text),
            Some(CardEnding::Number(number)) => json!(number),
        },
        "related_account": uuid(card.related_account),
        "source": card.source.as_str(),
    }))
}

fn loan_json(loan: &Loan) -> Option<Value> {
    Some(json!({
        "id": uuid(loan.id),
        "type": loan.r#type.as_str(),
        "currency": loan.currency,
        "current_installment": amount(loan.current_installment)?,
        "interest_rate": amount(loan.interest_rate)?,
        "loan_amount": amount(loan.loan_amount)?,
        "creation": date(Some(loan.creation)),
        "maturity": date(Some(loan.maturity)),
        "principal_outstanding": amount(loan.principal_outstanding)?,
        "principal_paid": optional_amount(loan.principal_paid)?,
        "interest_type": loan.interest_type.as_str(),
        "installment_frequency": loan.installment_frequency.as_str(),
        "installment_interests": optional_amount(loan.installment_interests)?,
        "fixed_interest_rate": optional_amount(loan.fixed_interest_rate)?,
        "next_payment_date": date(loan.next_payment_date),
        "euribor_rate": optional_amount(loan.euribor_rate)?,
        "fixed_years": loan.fixed_years,
        "name": loan.name,
        "unpaid": optional_amount(loan.unpaid)?,
        "hash": loan.hash,
        "manual_data": manual_data(loan.manual_data.as_ref())?,
        "source": loan.source.as_str(),
    }))
}

fn stock_json(stock: &StockDetail) -> Option<Value> {
    Some(json!({
        "id": uuid(stock.id),
        "name": stock.name,
        "ticker": stock.ticker,
        "isin": stock.isin,
        "shares": amount(stock.shares)?,
        "market_value": amount(stock.market_value)?,
        "currency": stock.currency,
        "type": stock.r#type.as_str(),
        "initial_investment": optional_amount(stock.initial_investment)?,
        "average_buy_price": optional_amount(stock.average_buy_price)?,
        "market": stock.market,
        "subtype": stock.subtype,
        "info_sheet_url": stock.info_sheet_url,
        "manual_data": manual_data(stock.manual_data.as_ref())?,
        "issuer": stock.issuer,
        "source": stock.source.as_str(),
    }))
}

fn fund_portfolio_json(portfolio: &FundPortfolio) -> Option<Value> {
    Some(json!({
        "id": uuid(portfolio.id),
        "name": portfolio.name,
        "currency": portfolio.currency,
        "initial_investment": optional_amount(portfolio.initial_investment)?,
        "market_value": optional_amount(portfolio.market_value)?,
        "account_id": uuid(portfolio.account_id),
        "account": match &portfolio.account {
            None => Value::Null,
            Some(account) => account_json(account)?,
        },
        "source": portfolio.source.as_str(),
    }))
}

fn fund_json(fund: &FundDetail) -> Option<Value> {
    Some(json!({
        "id": uuid(fund.id),
        "name": fund.name,
        "isin": fund.isin,
        "market": fund.market,
        "shares": amount(fund.shares)?,
        "market_value": amount(fund.market_value)?,
        "currency": fund.currency,
        "type": fund.r#type.as_str(),
        "initial_investment": optional_amount(fund.initial_investment)?,
        "average_buy_price": optional_amount(fund.average_buy_price)?,
        "asset_type": fund.asset_type.map(|asset_type| asset_type.as_str()),
        "portfolio": match &fund.portfolio {
            None => Value::Null,
            Some(portfolio) => fund_portfolio_json(portfolio)?,
        },
        "info_sheet_url": fund.info_sheet_url,
        "manual_data": manual_data(fund.manual_data.as_ref())?,
        "issuer": fund.issuer,
        "source": fund.source.as_str(),
    }))
}

fn factoring_json(factoring: &FactoringDetail) -> Option<Value> {
    Some(json!({
        "id": uuid(factoring.id),
        "name": factoring.name,
        "amount": amount(factoring.amount)?,
        "currency": factoring.currency,
        "interest_rate": amount(factoring.interest_rate)?,
        "start": datetime(Some(&factoring.start)),
        "maturity": date(Some(factoring.maturity)),
        "type": factoring.r#type,
        "state": factoring.state,
        "last_invest_date": datetime(factoring.last_invest_date.as_ref()),
        "profitability": optional_amount(factoring.profitability)?,
        "late_interest_rate": optional_amount(factoring.late_interest_rate)?,
        "gross_interest_rate": optional_amount(factoring.gross_interest_rate)?,
        "gross_late_interest_rate": optional_amount(factoring.gross_late_interest_rate)?,
        "manual_data": manual_data(factoring.manual_data.as_ref())?,
        "source": factoring.source.as_str(),
    }))
}

fn real_estate_cf_json(real_estate: &RealEstateCFDetail) -> Option<Value> {
    Some(json!({
        "id": uuid(real_estate.id),
        "name": real_estate.name,
        "amount": amount(real_estate.amount)?,
        "pending_amount": amount(real_estate.pending_amount)?,
        "currency": real_estate.currency,
        "interest_rate": amount(real_estate.interest_rate)?,
        "start": datetime(Some(&real_estate.start)),
        "maturity": date(Some(real_estate.maturity)),
        "type": real_estate.r#type,
        "state": real_estate.state,
        "business_type": real_estate.business_type,
        "last_invest_date": datetime(real_estate.last_invest_date.as_ref()),
        "profitability": optional_amount(real_estate.profitability)?,
        "extended_maturity": date(real_estate.extended_maturity),
        "extended_interest_rate": optional_amount(real_estate.extended_interest_rate)?,
        "manual_data": manual_data(real_estate.manual_data.as_ref())?,
        "source": real_estate.source.as_str(),
    }))
}

fn deposit_json(deposit: &Deposit) -> Option<Value> {
    Some(json!({
        "id": uuid(deposit.id),
        "name": deposit.name,
        "amount": amount(deposit.amount)?,
        "currency": deposit.currency,
        "interest_rate": amount(deposit.interest_rate)?,
        "creation": datetime(Some(&deposit.creation)),
        "maturity": date(Some(deposit.maturity)),
        "expected_interests": optional_amount(deposit.expected_interests)?,
        "source": deposit.source.as_str(),
    }))
}

fn crowdlending_json(crowdlending: &Crowdlending) -> Option<Value> {
    Some(json!({
        "id": crowdlending.id.to_string(),
        "total": optional_amount(crowdlending.total)?,
        "weighted_interest_rate": optional_amount(crowdlending.weighted_interest_rate)?,
        "currency": crowdlending.currency,
        "distribution": match &crowdlending.distribution {
            None => Value::Null,
            Some(distribution) => untyped(distribution)?,
        },
        "entries": match &crowdlending.entries {
            None => Value::Null,
            Some(entries) => Value::Array(entries.iter().map(untyped).collect::<Option<_>>()?),
        },
    }))
}

fn crypto_asset_json(asset: &CryptoAsset) -> Value {
    json!({
        "name": asset.name,
        "symbol": asset.symbol,
        "icon_urls": asset.icon_urls,
        "external_ids": asset
            .external_ids
            .iter()
            .map(|(provider, id)| (provider.clone(), Value::String(id.clone())))
            .collect::<Map<_, _>>(),
        "id": uuid(asset.id),
    })
}

fn crypto_position_json(position: &CryptoCurrencyPosition) -> Option<Value> {
    Some(json!({
        "id": uuid(position.id),
        "symbol": position.symbol,
        "amount": amount(position.amount)?,
        "type": position.r#type.as_str(),
        "name": position.name,
        "crypto_asset": position.crypto_asset.as_ref().map(crypto_asset_json),
        "market_value": optional_amount(position.market_value)?,
        "currency": position.currency,
        "contract_address": position.contract_address,
        "initial_investment": optional_amount(position.initial_investment)?,
        "average_buy_price": optional_amount(position.average_buy_price)?,
        "investment_currency": position.investment_currency,
        "chain": position.chain,
        "protocol": position.protocol,
        "position_type": position.position_type.as_str(),
        "icon_url": position.icon_url,
        "source": position.source.as_str(),
    }))
}

/// An `HDWallet`, also of the list of entities.
pub(crate) fn hd_wallet_json(wallet: &HDWallet) -> Option<Value> {
    Some(json!({
        "xpub": wallet.xpub,
        "addresses": wallet
            .addresses
            .iter()
            .map(|address| {
                Some(json!({
                    "address": address.address,
                    "index": address.index,
                    "change": address.change,
                    "path": address.path,
                    "pubkey": address.pubkey,
                    "balance": amount(address.balance)?,
                }))
            })
            .collect::<Option<Vec<_>>>()?,
        "script_type": wallet.script_type.as_str(),
        "coin_type": wallet.coin_type.as_str(),
    }))
}

fn crypto_wallet_json(wallet: &CryptoCurrencyWallet) -> Option<Value> {
    Some(json!({
        "id": uuid(wallet.id),
        "addresses": wallet.addresses,
        "name": wallet.name,
        "assets": wallet.assets.iter().map(crypto_position_json).collect::<Option<Vec<_>>>()?,
        "address_source": wallet.address_source.map(|source| source.as_str()),
        "hd_wallet": match &wallet.hd_wallet {
            None => Value::Null,
            Some(hd_wallet) => hd_wallet_json(hd_wallet)?,
        },
    }))
}

fn commodity_json(commodity: &Commodity) -> Option<Value> {
    Some(json!({
        "name": commodity.name,
        "type": commodity.r#type.as_str(),
        "amount": amount(commodity.amount)?,
        "unit": commodity.unit.as_str(),
        "market_value": optional_amount(commodity.market_value)?,
        "initial_investment": optional_amount(commodity.initial_investment)?,
        "average_buy_price": optional_amount(commodity.average_buy_price)?,
        "currency": commodity.currency,
        "id": commodity.id.to_string(),
    }))
}

fn derivative_json(derivative: &DerivativeDetail) -> Option<Value> {
    Some(json!({
        "id": uuid(derivative.id),
        "symbol": derivative.symbol,
        "underlying_asset": derivative.underlying_asset.as_str(),
        "contract_type": derivative.contract_type.as_str(),
        "direction": derivative.direction.as_str(),
        "size": amount(derivative.size)?,
        "entry_price": amount(derivative.entry_price)?,
        "currency": derivative.currency,
        "mark_price": optional_amount(derivative.mark_price)?,
        "market_value": optional_amount(derivative.market_value)?,
        "unrealized_pnl": optional_amount(derivative.unrealized_pnl)?,
        "leverage": optional_amount(derivative.leverage)?,
        "margin": optional_amount(derivative.margin)?,
        "margin_type": derivative.margin_type.map(|margin_type| margin_type.as_str()),
        "liquidation_price": optional_amount(derivative.liquidation_price)?,
        "isin": derivative.isin,
        "strike_price": optional_amount(derivative.strike_price)?,
        "knock_out_price": optional_amount(derivative.knock_out_price)?,
        "ratio": optional_amount(derivative.ratio)?,
        "issuer": derivative.issuer,
        "underlying_symbol": derivative.underlying_symbol,
        "underlying_isin": derivative.underlying_isin,
        "expiry": date(derivative.expiry),
        "name": derivative.name,
        "initial_investment": optional_amount(derivative.initial_investment)?,
        "source": derivative.source.as_str(),
    }))
}

fn credit_json(credit: &CreditDetail) -> Option<Value> {
    Some(json!({
        "id": uuid(credit.id),
        "currency": credit.currency,
        "credit_limit": amount(credit.credit_limit)?,
        "drawn_amount": amount(credit.drawn_amount)?,
        "interest_rate": amount(credit.interest_rate)?,
        "name": credit.name,
        "pledged_amount": optional_amount(credit.pledged_amount)?,
        "creation": date(credit.creation),
        "source": credit.source.as_str(),
    }))
}

/// `{"entries": [...]}` of a container.
fn entries<T>(items: &[T], item: impl Fn(&T) -> Option<Value>) -> Option<Value> {
    Some(json!({ "entries": items.iter().map(item).collect::<Option<Vec<_>>>()? }))
}

fn product_json(product: &ProductPosition) -> Option<Value> {
    match product {
        ProductPosition::Accounts(accounts) => entries(&accounts.entries, account_json),
        ProductPosition::Cards(cards) => entries(&cards.entries, card_json),
        ProductPosition::Loans(loans) => entries(&loans.entries, loan_json),
        ProductPosition::StockInvestments(stocks) => entries(&stocks.entries, stock_json),
        ProductPosition::FundInvestments(funds) => entries(&funds.entries, fund_json),
        ProductPosition::FundPortfolios(portfolios) => {
            entries(&portfolios.entries, fund_portfolio_json)
        }
        ProductPosition::FactoringInvestments(factoring) => {
            entries(&factoring.entries, factoring_json)
        }
        ProductPosition::RealEstateCFInvestments(real_estate) => {
            entries(&real_estate.entries, real_estate_cf_json)
        }
        ProductPosition::Deposits(deposits) => entries(&deposits.entries, deposit_json),
        ProductPosition::Crowdlending(crowdlending) => crowdlending_json(crowdlending),
        ProductPosition::CryptoCurrencies(wallets) => entries(&wallets.entries, crypto_wallet_json),
        ProductPosition::Commodities(commodities) => entries(&commodities.entries, commodity_json),
        ProductPosition::Credits(credits) => entries(&credits.entries, credit_json),
        ProductPosition::DerivativePositions(derivatives) => {
            entries(&derivatives.entries, derivative_json)
        }
    }
}

pub(crate) fn global_position_json(position: &GlobalPosition) -> Option<Value> {
    let mut products = Map::new();
    for (product_type, product) in &position.products {
        products.insert(product_type.as_str().to_owned(), product_json(product)?);
    }
    Some(json!({
        "id": position.id.to_string(),
        "entity": entity(&position.entity),
        "date": datetime(position.date.as_ref()),
        "products": products,
        "source": position.source.as_str(),
        "entity_account_id": uuid(position.entity_account_id),
    }))
}

/// `jsonify(EntitiesPosition(...))`; `None` where an amount is not finite.
fn entities_position_json(result: &EntitiesPosition) -> Option<Value> {
    let mut positions = Map::new();
    for (entity_id, entity_positions) in &result.positions {
        positions.insert(
            entity_id.clone(),
            Value::Array(
                entity_positions
                    .iter()
                    .map(global_position_json)
                    .collect::<Option<_>>()?,
            ),
        );
    }
    Some(json!({ "positions": positions }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_entity_ids_as_pydantic_does() {
        let id = "a0000000-0000-4000-8000-000000000001";
        for accepted in [
            id.to_owned(),
            id.to_uppercase(),
            format!("{{{id}}}"),
            format!("urn:uuid:{id}"),
            id.replace('-', ""),
        ] {
            let query = parse_query(&format!(
                "entity={}",
                accepted.replace('{', "%7B").replace('}', "%7D")
            ))
            .unwrap_or_else(|| panic!("{accepted}"));
            assert_eq!(query.entities.unwrap()[0].to_string(), id, "{accepted}");
        }
        for rejected in [
            format!("%20{id}"),
            format!("{id}%0A"),
            format!("%7B{}%7D", id.replace('-', "")),
            format!("URN:UUID:{id}"),
            String::new(),
        ] {
            assert!(
                parse_query(&format!("entity={rejected}")).is_none(),
                "{rejected}"
            );
        }
        assert_eq!(
            parse_query("real=true&products=ACCOUNT"),
            Some(PositionQueryRequest::default())
        );
    }
}
