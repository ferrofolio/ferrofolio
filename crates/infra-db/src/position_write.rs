// SPDX-License-Identifier: AGPL-3.0-only

//! The writing half of `PositionSQLRepository`
//! (`ferrofolio/infrastructure/repository/position/position_repository.py`):
//! `save` with every product, `get_by_id`, `delete_by_id`,
//! `delete_position_for_date` and the existence checks the manual positions make.
//!
//! Each value is bound as Python binds it: `str(Dezimal)` for amounts (the text
//! Python's `Decimal` keeps, which `Dezimal`'s `Display` writes), `isoformat()`
//! for dates and times, `1` or `0` for flags, and the value of a `(str, Enum)`
//! member. `Dezimal` has no `__bool__` in Python, so `str(x) if x else None` keeps
//! every amount that is not `None`, a zero too; `str(x)` of a `None` Python would
//! write as the text `None`, which is written here as well.

use std::collections::BTreeSet;

use core_app::ports::{PositionStore, ReadError};
use core_domain::crypto_chain::normalize_crypto_chain;
use core_domain::dates::Date;
use core_domain::fetch_record::DataSource;
use core_domain::global_position::{
    Accounts, CardEnding, Cards, Commodities, Credits, Crowdlending, CryptoCurrencies, Deposits,
    DerivativePositions, FactoringInvestments, FundInvestments, FundPortfolios, GlobalPosition,
    Loans, ProductPosition, ProductType, RealEstateCFInvestments, StockInvestments,
};
use core_domain::{Dezimal, Uuid};
use rusqlite::types::Value;

use crate::columns::{Columns, sqlite, unreadable};
use crate::entity::map_entity_columns;
use crate::position::{Loaded, PositionRepository};
use crate::write::failed;

const INSERT_GLOBAL_POSITION: &str = "INSERT INTO global_positions (id, date, entity_id, source, entity_account_id) VALUES (?, ?, ?, ?, ?)";

const INSERT_LOAN_POSITION: &str = "
        INSERT INTO loan_positions (id, global_position_id, type, currency, name, current_installment,
                                    installment_frequency, interest_rate, interest_type, installment_interests,
                                    loan_amount, next_payment_date,
                                    principal_outstanding, euribor_rate, fixed_years,
                                    fixed_interest_rate, creation, maturity, unpaid, hash)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
    ";

const INSERT_CARD_POSITION: &str = "
        INSERT INTO card_positions (id, global_position_id, type, name, currency,
                                    ending, card_limit, used, active, related_account)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
    ";

const INSERT_ACCOUNT_POSITION: &str = "
        INSERT INTO account_positions (id, global_position_id, type, currency, name, iban, total,
                                       interest, retained, pending_transfers)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
    ";

const INSERT_CROWDLENDING_POSITION: &str = "
        INSERT INTO crowdlending_positions (id, global_position_id, total, weighted_interest_rate, currency,
                                            distribution)
        VALUES (?, ?, ?, ?, ?, ?)
    ";

const INSERT_COMMODITY_POSITION: &str = "
        INSERT INTO commodity_positions (id, global_position_id, name, type, amount, unit,
                                         market_value, currency, initial_investment, average_buy_price)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
    ";

const INSERT_CRYPTO_CURRENCY_POSITION: &str = "
        INSERT INTO crypto_currency_positions (id, global_position_id, wallet_id, name, symbol, type, amount,
                                               market_value, currency, contract_address, crypto_asset_id,
                                               chain, protocol, position_type, icon_url)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
    ";

const INSERT_CRYPTO_CURRENCY_INITIAL_INVESTMENT: &str = "
        INSERT INTO crypto_currency_initial_investments (id, crypto_currency_position, currency,
                                                         initial_investment, average_buy_price)
        VALUES (?, ?, ?, ?, ?)
    ";

const INSERT_DEPOSIT_POSITION: &str = "
        INSERT INTO deposit_positions (id, global_position_id, name, amount, currency,
                                       expected_interests, interest_rate, creation, maturity)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
    ";

const INSERT_REAL_ESTATE_CF_POSITION: &str = "
        INSERT INTO real_estate_cf_positions (id, global_position_id, name, amount, pending_amount, currency,
                                              interest_rate, profitability, last_invest_date, start, maturity, type,
                                              business_type, state, extended_maturity, extended_interest_rate)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
    ";

const INSERT_FACTORING_POSITION: &str = "
        INSERT INTO factoring_positions (id, global_position_id, name, amount, currency,
                                         interest_rate, profitability, gross_interest_rate, late_interest_rate,
                                         gross_late_interest_rate, last_invest_date, start, maturity, type, state)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
    ";

const INSERT_FUND_PORTFOLIO: &str = "
        INSERT INTO fund_portfolios (id, global_position_id, name, currency, initial_investment, market_value,
                                     account_id)
        VALUES (?, ?, ?, ?, ?, ?, ?)
    ";

const INSERT_FUND_POSITION: &str = "
        INSERT INTO fund_positions (id, global_position_id, name, isin, market,
                                    shares, initial_investment, average_buy_price,
                                    market_value, type, asset_type, currency, portfolio_id, info_sheet_url, issuer)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
    ";

const INSERT_STOCK_POSITION: &str = "
        INSERT INTO stock_positions (id, global_position_id, name, ticker, isin, market,
                                     shares, initial_investment, average_buy_price,
                                     market_value, currency, type, subtype, info_sheet_url, issuer)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
    ";

const INSERT_DERIVATIVE_POSITION: &str = "
        INSERT INTO derivative_positions (id, global_position_id, symbol, underlying_asset,
                                          contract_type, direction, size, entry_price, currency,
                                          mark_price, market_value, unrealized_pnl, leverage,
                                          margin, margin_type, liquidation_price, isin,
                                          strike_price, knock_out_price, ratio, issuer,
                                          underlying_symbol, underlying_isin, expiry, name,
                                          initial_investment)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
    ";

const INSERT_CREDIT_POSITION: &str = "
        INSERT INTO credit_positions (id, global_position_id, currency, credit_limit, drawn_amount,
                                      interest_rate, name, pledged_amount, creation)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
    ";

const GET_GLOBAL_POSITION_BY_ID: &str = "
        SELECT gp.*,
               e.id         AS entity_id,
               e.name       AS entity_name,
               e.natural_id AS entity_natural_id,
               e.type       AS entity_type,
               e.origin     AS entity_origin,
               e.icon_url   AS icon_url
        FROM global_positions gp
            JOIN entities e ON gp.entity_id = e.id
        WHERE gp.id = ?
    ";

const DELETE_POSITION_FOR_DATE: &str = "
        DELETE
        FROM global_positions
        WHERE entity_id = ?
          AND DATE(date) = ?
          AND source = ?
    ";

const GET_MANUAL_CRYPTO_GLOBAL_POSITION_IDS: &str = "
        SELECT DISTINCT global_position_id
        FROM crypto_currency_positions
        WHERE wallet_id IS NULL AND global_position_id IN ({placeholders})
    ";

/// A bound value: text, or `NULL`.
fn text(value: impl Into<String>) -> Value {
    Value::Text(value.into())
}

fn optional(value: Option<impl Into<String>>) -> Value {
    value.map_or(Value::Null, |value| Value::Text(value.into()))
}

/// `str(value) if value is not None else None` of an amount, and the same of
/// `str(value) if value else None`, since a `Dezimal` is always true.
fn amount(value: Option<Dezimal>) -> Value {
    optional(value.map(|value| value.to_string()))
}

/// `str(value)` of an amount that Python writes as `None` when it is missing.
fn amount_or_none(value: Option<Dezimal>) -> Value {
    text(value.map_or_else(|| "None".to_owned(), |value| value.to_string()))
}

/// `str(id) if id else None`.
fn id(value: Option<Uuid>) -> Value {
    optional(value.map(|id| id.to_string()))
}

/// `str(entry.id)` of an entry's own id, `None` where it has none.
fn own_id(value: Option<Uuid>) -> Value {
    text(value.map_or_else(|| "None".to_owned(), |id| id.to_string()))
}

fn flag(value: bool) -> Value {
    Value::Integer(i64::from(value))
}

fn day(value: Date) -> Value {
    text(value.to_string())
}

impl PositionRepository<'_> {
    fn insert(&self, sql: &str, values: Vec<Value>) -> Result<(), ReadError> {
        self.database
            .execute(sql, rusqlite::params_from_iter(values))
            .map_err(failed)?;
        Ok(())
    }

    fn save_accounts(&self, gp: &str, accounts: &Accounts) -> Result<(), ReadError> {
        for account in &accounts.entries {
            self.insert(
                INSERT_ACCOUNT_POSITION,
                vec![
                    own_id(account.id),
                    text(gp),
                    text(account.r#type.as_str()),
                    text(account.currency.clone()),
                    optional(account.name.clone()),
                    optional(account.iban.clone()),
                    text(account.total.to_string()),
                    amount(account.interest),
                    amount(account.retained),
                    amount(account.pending_transfers),
                ],
            )?;
        }
        Ok(())
    }

    fn save_cards(&self, gp: &str, cards: &Cards) -> Result<(), ReadError> {
        for card in &cards.entries {
            let ending = card.ending.as_ref().map(|ending| match ending {
                CardEnding::Text(text) => text.clone(),
                CardEnding::Number(number) => number.to_string(),
            });
            self.insert(
                INSERT_CARD_POSITION,
                vec![
                    own_id(card.id),
                    text(gp),
                    text(card.r#type.as_str()),
                    optional(card.name.clone()),
                    text(card.currency.clone()),
                    optional(ending),
                    amount(card.limit),
                    text(card.used.to_string()),
                    flag(card.active),
                    id(card.related_account),
                ],
            )?;
        }
        Ok(())
    }

    fn save_loans(&self, gp: &str, entity_id: &str, loans: &Loans) -> Result<(), ReadError> {
        for loan in &loans.entries {
            // `loan.compute_hash(str(position.entity.id))`, which keeps a hash it has.
            let mut loan = loan.clone();
            let hash = loan
                .compute_hash(entity_id)
                .map_err(|_| unreadable("the hash of a loan"))?
                .to_owned();
            self.insert(
                INSERT_LOAN_POSITION,
                vec![
                    own_id(loan.id),
                    text(gp),
                    text(loan.r#type.as_str()),
                    text(loan.currency.clone()),
                    optional(loan.name.clone()),
                    text(loan.current_installment.to_string()),
                    text(loan.installment_frequency.as_str()),
                    text(loan.interest_rate.to_string()),
                    text(loan.interest_type.as_str()),
                    amount(loan.installment_interests),
                    text(loan.loan_amount.to_string()),
                    optional(loan.next_payment_date.map(|date| date.to_string())),
                    text(loan.principal_outstanding.to_string()),
                    amount(loan.euribor_rate),
                    // `str(fixed_years) if fixed_years else None`: zero is false.
                    optional(
                        loan.fixed_years
                            .filter(|years| *years != 0)
                            .map(|years| years.to_string()),
                    ),
                    amount(loan.fixed_interest_rate),
                    day(loan.creation),
                    day(loan.maturity),
                    amount(loan.unpaid),
                    text(hash),
                ],
            )?;
        }
        Ok(())
    }

    fn save_stocks(&self, gp: &str, stocks: &StockInvestments) -> Result<(), ReadError> {
        for stock in &stocks.entries {
            self.insert(
                INSERT_STOCK_POSITION,
                vec![
                    own_id(stock.id),
                    text(gp),
                    text(stock.name.clone()),
                    text(stock.ticker.clone()),
                    text(stock.isin.clone()),
                    text(stock.market.clone()),
                    text(stock.shares.to_string()),
                    amount_or_none(stock.initial_investment),
                    amount_or_none(stock.average_buy_price),
                    text(stock.market_value.to_string()),
                    text(stock.currency.clone()),
                    text(stock.r#type.as_str()),
                    optional(stock.subtype.clone()),
                    optional(stock.info_sheet_url.clone()),
                    optional(stock.issuer.clone()),
                ],
            )?;
        }
        Ok(())
    }

    fn save_fund_portfolios(&self, gp: &str, portfolios: &FundPortfolios) -> Result<(), ReadError> {
        for portfolio in &portfolios.entries {
            self.insert(
                INSERT_FUND_PORTFOLIO,
                vec![
                    own_id(portfolio.id),
                    text(gp),
                    optional(portfolio.name.clone()),
                    optional(portfolio.currency.clone()),
                    amount(portfolio.initial_investment),
                    amount(portfolio.market_value),
                    id(portfolio.account_id),
                ],
            )?;
        }
        Ok(())
    }

    fn save_funds(&self, gp: &str, funds: &FundInvestments) -> Result<(), ReadError> {
        for fund in &funds.entries {
            // `str(detail.portfolio.id) if detail.portfolio else None`.
            let portfolio = match &fund.portfolio {
                Some(portfolio) => own_id(portfolio.id),
                None => Value::Null,
            };
            self.insert(
                INSERT_FUND_POSITION,
                vec![
                    own_id(fund.id),
                    text(gp),
                    text(fund.name.clone()),
                    text(fund.isin.clone()),
                    optional(fund.market.clone().filter(|market| !market.is_empty())),
                    text(fund.shares.to_string()),
                    amount_or_none(fund.initial_investment),
                    amount_or_none(fund.average_buy_price),
                    text(fund.market_value.to_string()),
                    text(fund.r#type.as_str()),
                    optional(fund.asset_type.map(|asset| asset.as_str())),
                    text(fund.currency.clone()),
                    portfolio,
                    optional(fund.info_sheet_url.clone()),
                    optional(fund.issuer.clone()),
                ],
            )?;
        }
        Ok(())
    }

    fn save_factoring(&self, gp: &str, factoring: &FactoringInvestments) -> Result<(), ReadError> {
        for detail in &factoring.entries {
            self.insert(
                INSERT_FACTORING_POSITION,
                vec![
                    own_id(detail.id),
                    text(gp),
                    text(detail.name.clone()),
                    text(detail.amount.to_string()),
                    text(detail.currency.clone()),
                    text(detail.interest_rate.to_string()),
                    amount_or_none(detail.profitability),
                    amount_or_none(detail.gross_interest_rate),
                    amount(detail.late_interest_rate),
                    amount(detail.gross_late_interest_rate),
                    optional(detail.last_invest_date.map(|date| date.isoformat())),
                    text(detail.start.isoformat()),
                    day(detail.maturity),
                    text(detail.r#type.clone()),
                    text(detail.state.clone()),
                ],
            )?;
        }
        Ok(())
    }

    fn save_real_estate_cf(
        &self,
        gp: &str,
        investments: &RealEstateCFInvestments,
    ) -> Result<(), ReadError> {
        for detail in &investments.entries {
            // `detail.last_invest_date.isoformat()`: `__post_init__` set it.
            let last_invest_date = detail
                .last_invest_date
                .ok_or_else(|| unreadable("a last investment date"))?;
            self.insert(
                INSERT_REAL_ESTATE_CF_POSITION,
                vec![
                    own_id(detail.id),
                    text(gp),
                    text(detail.name.clone()),
                    text(detail.amount.to_string()),
                    text(detail.pending_amount.to_string()),
                    text(detail.currency.clone()),
                    text(detail.interest_rate.to_string()),
                    amount_or_none(detail.profitability),
                    text(last_invest_date.isoformat()),
                    text(detail.start.isoformat()),
                    day(detail.maturity),
                    text(detail.r#type.clone()),
                    text(detail.business_type.clone()),
                    text(detail.state.clone()),
                    optional(detail.extended_maturity.map(|date| date.to_string())),
                    amount(detail.extended_interest_rate),
                ],
            )?;
        }
        Ok(())
    }

    fn save_deposits(&self, gp: &str, deposits: &Deposits) -> Result<(), ReadError> {
        for deposit in &deposits.entries {
            self.insert(
                INSERT_DEPOSIT_POSITION,
                vec![
                    own_id(deposit.id),
                    text(gp),
                    text(deposit.name.clone()),
                    text(deposit.amount.to_string()),
                    text(deposit.currency.clone()),
                    amount_or_none(deposit.expected_interests),
                    text(deposit.interest_rate.to_string()),
                    text(deposit.creation.isoformat()),
                    day(deposit.maturity),
                ],
            )?;
        }
        Ok(())
    }

    fn save_crowdlending(&self, gp: &str, crowdlending: &Crowdlending) -> Result<(), ReadError> {
        // `json.dumps(distribution) if distribution else "{}"`. A distribution with
        // entries is written by Python with the order and number forms of its dict,
        // which Rust does not keep; Python saves such a position.
        let distribution = match &crowdlending.distribution {
            None => "{}".to_owned(),
            Some(json) => match serde_json::from_str::<serde_json::Value>(&json.0) {
                Ok(serde_json::Value::Object(fields)) if fields.is_empty() => "{}".to_owned(),
                _ => return Err(unreadable("a crowdlending distribution")),
            },
        };
        self.insert(
            INSERT_CROWDLENDING_POSITION,
            vec![
                text(crowdlending.id.to_string()),
                text(gp),
                amount(crowdlending.total),
                amount(crowdlending.weighted_interest_rate),
                text(crowdlending.currency.clone()),
                text(distribution),
            ],
        )
    }

    fn save_crypto(&self, gp: &str, crypto: &CryptoCurrencies) -> Result<(), ReadError> {
        for wallet in &crypto.entries {
            for position in &wallet.assets {
                let crypto_asset = match &position.crypto_asset {
                    Some(asset) => own_id(asset.id),
                    None => Value::Null,
                };
                self.insert(
                    INSERT_CRYPTO_CURRENCY_POSITION,
                    vec![
                        own_id(position.id),
                        text(gp),
                        id(wallet.id),
                        optional(position.name.clone()),
                        text(position.symbol.clone()),
                        text(position.r#type.as_str()),
                        text(position.amount.to_string()),
                        amount(position.market_value),
                        optional(position.currency.clone()),
                        optional(position.contract_address.clone()),
                        crypto_asset,
                        optional(normalize_crypto_chain(position.chain.as_deref())),
                        optional(position.protocol.clone()),
                        text(position.position_type.as_str()),
                        optional(position.icon_url.clone()),
                    ],
                )?;
                if let (Some(initial_investment), Some(average_buy_price), Some(currency)) = (
                    position.initial_investment,
                    position.average_buy_price,
                    position.investment_currency.clone(),
                ) {
                    let ids = self
                        .ids
                        .ok_or_else(|| unreadable("a repository that writes"))?;
                    let row_id = ids.uuid4()?;
                    self.insert(
                        INSERT_CRYPTO_CURRENCY_INITIAL_INVESTMENT,
                        vec![
                            text(row_id.to_string()),
                            own_id(position.id),
                            text(currency),
                            text(initial_investment.to_string()),
                            text(average_buy_price.to_string()),
                        ],
                    )?;
                }
            }
        }
        Ok(())
    }

    fn save_commodities(&self, gp: &str, commodities: &Commodities) -> Result<(), ReadError> {
        for commodity in &commodities.entries {
            self.insert(
                INSERT_COMMODITY_POSITION,
                vec![
                    text(commodity.id.to_string()),
                    text(gp),
                    text(commodity.name.clone()),
                    text(commodity.r#type.as_str()),
                    text(commodity.amount.to_string()),
                    text(commodity.unit.as_str()),
                    amount(commodity.market_value),
                    optional(commodity.currency.clone()),
                    amount(commodity.initial_investment),
                    amount(commodity.average_buy_price),
                ],
            )?;
        }
        Ok(())
    }

    fn save_derivatives(
        &self,
        gp: &str,
        derivatives: &DerivativePositions,
    ) -> Result<(), ReadError> {
        for detail in &derivatives.entries {
            self.insert(
                INSERT_DERIVATIVE_POSITION,
                vec![
                    own_id(detail.id),
                    text(gp),
                    text(detail.symbol.clone()),
                    text(detail.underlying_asset.as_str()),
                    text(detail.contract_type.as_str()),
                    text(detail.direction.as_str()),
                    text(detail.size.to_string()),
                    text(detail.entry_price.to_string()),
                    text(detail.currency.clone()),
                    amount(detail.mark_price),
                    amount(detail.market_value),
                    amount(detail.unrealized_pnl),
                    amount(detail.leverage),
                    amount(detail.margin),
                    optional(detail.margin_type.map(|margin| margin.as_str())),
                    amount(detail.liquidation_price),
                    optional(detail.isin.clone()),
                    amount(detail.strike_price),
                    amount(detail.knock_out_price),
                    amount(detail.ratio),
                    optional(detail.issuer.clone()),
                    optional(detail.underlying_symbol.clone()),
                    optional(detail.underlying_isin.clone()),
                    optional(detail.expiry.map(|date| date.to_string())),
                    optional(detail.name.clone()),
                    amount(detail.initial_investment),
                ],
            )?;
        }
        Ok(())
    }

    fn save_credits(&self, gp: &str, credits: &Credits) -> Result<(), ReadError> {
        for credit in &credits.entries {
            self.insert(
                INSERT_CREDIT_POSITION,
                vec![
                    own_id(credit.id),
                    text(gp),
                    text(credit.currency.clone()),
                    text(credit.credit_limit.to_string()),
                    text(credit.drawn_amount.to_string()),
                    text(credit.interest_rate.to_string()),
                    optional(credit.name.clone()),
                    amount(credit.pledged_amount),
                    optional(credit.creation.map(|date| date.to_string())),
                ],
            )?;
        }
        Ok(())
    }

    /// `_save_product_positions`: the products in Python's order.
    fn save_products(&self, position: &GlobalPosition) -> Result<(), ReadError> {
        let gp = position.id.to_string();
        let entity_id = position
            .entity
            .id
            .map(|id| id.to_string())
            .ok_or_else(|| unreadable("an entity without an id"))?;
        let order = [
            ProductType::Account,
            ProductType::Card,
            ProductType::Loan,
            ProductType::StockEtf,
            ProductType::FundPortfolio,
            ProductType::Fund,
            ProductType::Factoring,
            ProductType::RealEstateCf,
            ProductType::Deposit,
            ProductType::Crowdlending,
            ProductType::Crypto,
            ProductType::Commodity,
            ProductType::Derivative,
            ProductType::Credit,
        ];
        for product_type in order {
            let Some(product) = position.products.get(&product_type) else {
                continue;
            };
            // The container must be the one of its key, as Python's `save_fn` reads it.
            match (product_type, product) {
                (ProductType::Account, ProductPosition::Accounts(accounts)) => {
                    self.save_accounts(&gp, accounts)?;
                }
                (ProductType::Card, ProductPosition::Cards(cards)) => {
                    self.save_cards(&gp, cards)?
                }
                (ProductType::Loan, ProductPosition::Loans(loans)) => {
                    self.save_loans(&gp, &entity_id, loans)?;
                }
                (ProductType::StockEtf, ProductPosition::StockInvestments(stocks)) => {
                    self.save_stocks(&gp, stocks)?;
                }
                (ProductType::FundPortfolio, ProductPosition::FundPortfolios(portfolios)) => {
                    self.save_fund_portfolios(&gp, portfolios)?;
                }
                (ProductType::Fund, ProductPosition::FundInvestments(funds)) => {
                    self.save_funds(&gp, funds)?;
                }
                (ProductType::Factoring, ProductPosition::FactoringInvestments(factoring)) => {
                    self.save_factoring(&gp, factoring)?;
                }
                (
                    ProductType::RealEstateCf,
                    ProductPosition::RealEstateCFInvestments(investments),
                ) => self.save_real_estate_cf(&gp, investments)?,
                (ProductType::Deposit, ProductPosition::Deposits(deposits)) => {
                    self.save_deposits(&gp, deposits)?;
                }
                (ProductType::Crowdlending, ProductPosition::Crowdlending(crowdlending)) => {
                    self.save_crowdlending(&gp, crowdlending)?;
                }
                (ProductType::Crypto, ProductPosition::CryptoCurrencies(crypto)) => {
                    self.save_crypto(&gp, crypto)?;
                }
                (ProductType::Commodity, ProductPosition::Commodities(commodities)) => {
                    self.save_commodities(&gp, commodities)?;
                }
                (ProductType::Derivative, ProductPosition::DerivativePositions(derivatives)) => {
                    self.save_derivatives(&gp, derivatives)?;
                }
                (ProductType::Credit, ProductPosition::Credits(credits)) => {
                    self.save_credits(&gp, credits)?;
                }
                _ => return Err(unreadable("a product under another type")),
            }
        }
        Ok(())
    }

    fn exists(&self, sql: &str, entry_id: Uuid) -> Result<bool, ReadError> {
        let mut statement = self.database.connection.prepare(sql).map_err(sqlite)?;
        let mut rows = statement.query([entry_id.to_string()]).map_err(sqlite)?;
        Ok(rows.next().map_err(sqlite)?.is_some())
    }
}

impl PositionStore for PositionRepository<'_> {
    fn get_by_id(&self, position_id: Uuid) -> Result<Option<GlobalPosition>, ReadError> {
        let mut statement = self
            .database
            .connection
            .prepare(GET_GLOBAL_POSITION_BY_ID)
            .map_err(sqlite)?;
        let mut rows = statement.query([position_id.to_string()]).map_err(sqlite)?;
        let Some(row) = rows.next().map_err(sqlite)? else {
            return Ok(None);
        };
        let columns = Columns::new(row);
        let entity_id = columns.uuid("entity_id")?;
        let entity = map_entity_columns(columns, entity_id)?;
        let position = GlobalPosition {
            id: columns.uuid("id")?,
            entity: entity.clone(),
            date: Some(columns.datetime("date")?),
            products: Default::default(),
            source: columns.enumeration("source")?,
            entity_account_id: columns.truthy_uuid("entity_account_id")?,
        };
        drop(rows);
        let mut loaded = [Loaded { entity, position }];
        self.load_products(&mut loaded, None)?;
        let [Loaded { position, .. }] = loaded;
        Ok(Some(position))
    }

    fn save(&self, position: &GlobalPosition) -> Result<(), ReadError> {
        let date = position
            .date
            .ok_or_else(|| unreadable("a position without a date"))?;
        let entity_id = position
            .entity
            .id
            .ok_or_else(|| unreadable("an entity without an id"))?;
        self.insert(
            INSERT_GLOBAL_POSITION,
            vec![
                text(position.id.to_string()),
                text(date.isoformat()),
                text(entity_id.to_string()),
                text(position.source.as_str()),
                id(position.entity_account_id),
            ],
        )?;
        self.save_products(position)
    }

    fn delete_by_id(&self, position_id: Uuid) -> Result<(), ReadError> {
        self.database
            .execute(
                "DELETE FROM global_positions WHERE id = ?",
                [position_id.to_string()],
            )
            .map_err(failed)?;
        Ok(())
    }

    fn delete_position_for_date(
        &self,
        entity_id: Uuid,
        day: Date,
        source: DataSource,
    ) -> Result<(), ReadError> {
        self.database
            .execute(
                DELETE_POSITION_FOR_DATE,
                [
                    entity_id.to_string(),
                    day.to_string(),
                    source.as_str().to_owned(),
                ],
            )
            .map_err(failed)?;
        Ok(())
    }

    fn get_manual_crypto_position_ids(
        &self,
        position_ids: &[Uuid],
    ) -> Result<BTreeSet<Uuid>, ReadError> {
        let mut result = BTreeSet::new();
        if position_ids.is_empty() {
            return Ok(result);
        }
        let sql = GET_MANUAL_CRYPTO_GLOBAL_POSITION_IDS
            .replace("{placeholders}", &vec!["?"; position_ids.len()].join(","));
        let values: Vec<String> = position_ids.iter().map(Uuid::to_string).collect();
        let mut statement = self.database.connection.prepare(&sql).map_err(sqlite)?;
        let mut rows = statement
            .query(rusqlite::params_from_iter(values.iter()))
            .map_err(sqlite)?;
        while let Some(row) = rows.next().map_err(sqlite)? {
            result.insert(Columns::new(row).uuid("global_position_id")?);
        }
        Ok(result)
    }

    fn account_exists(&self, entry_id: Uuid) -> Result<bool, ReadError> {
        self.exists(
            "SELECT 1 FROM account_positions WHERE id = ? LIMIT 1",
            entry_id,
        )
    }

    fn fund_portfolio_exists(&self, entry_id: Uuid) -> Result<bool, ReadError> {
        self.exists(
            "SELECT 1 FROM fund_portfolios WHERE id = ? LIMIT 1",
            entry_id,
        )
    }
}
