// SPDX-License-Identifier: AGPL-3.0-only

//! The transaction repository, the reading half of
//! `ferrofolio/infrastructure/repository/transaction/transaction_repository.py`
//! that `get_by_filters` needs, with the labels of
//! `ferrofolio/infrastructure/repository/labeling/common.py`.
//!
//! The query is Python's, word for word, with the conditions in Python's order and
//! the same bound values, so that SQLite returns the same rows in the same order.
//! Each row is mapped as Python maps it; anything Python's constructors would read
//! differently or fail on is left to Python (see `columns`).

use std::collections::HashMap;

use core_app::ports::{
    InvestmentTxStore, ReadError, TransactionLookup, TransactionPort, TransactionStore,
};
use core_domain::Uuid;
use core_domain::dates::{Date, add_days};
use core_domain::fetch_record::DataSource;
use core_domain::global_position::ProductType;
use core_domain::transactions::{
    AccountTx, AccountTxSelection, BaseTx, CryptoCurrencyTx, FundPortfolioTx, FundTx, InvestmentTx,
    LendingTx, StockTx, TransactionQueryRequest, TransactionSortBy, TransactionSortOrder,
    TransferPair, Tx, TxLabel,
};
use rusqlite::types::Value;

use crate::Database;
use crate::columns::{Columns, sqlite, unreadable};
use crate::entity::map_entity_columns;
use crate::glob::{glob_pattern, like_pattern};

/// `TransactionQueries.GET_BY_FILTERS_BASE`.
const GET_BY_FILTERS_BASE: &str = "
        SELECT tx.*,
               e.name       AS entity_name,
               e.type       as entity_type,
               e.origin     as entity_origin,
               e.natural_id as entity_natural_id,
               e.icon_url   AS icon_url
        FROM (
            SELECT id,
                   ref,
                   name,
                   amount,
                   currency,
                   type,
                   date,
                   entity_id,
                   is_real,
                   source,
                   product_type,
                   fees,
                   retentions,
                   NULL AS interest_rate,
                   NULL AS avg_balance,
                   isin,
                   ticker,
                   asset_contract_address,
                   market,
                   shares,
                   price,
                   net_amount,
                   order_date,
                   linked_tx,
                   interests,
                   iban,
                   portfolio_name,
                   product_subtype,
                   entity_account_id,
                   split_ratio,
                   NULL      AS counterparty,
                   FALSE     AS labels_locked
            FROM investment_transactions
            UNION ALL
            SELECT id,
                   ref,
                   name,
                   amount,
                   currency,
                   type,
                   date,
                   entity_id,
                   is_real,
                   source,
                   'ACCOUNT' AS product_type,
                   fees,
                   retentions,
                   interest_rate,
                   avg_balance,
                   NULL      AS isin,
                   NULL      AS ticker,
                   NULL      AS asset_contract_address,
                   NULL      AS market,
                   NULL      AS shares,
                   NULL      AS price,
                   net_amount,
                   NULL      AS order_date,
                   linked_tx,
                   NULL      AS interests,
                   iban,
                   NULL      AS portfolio_name,
                   NULL      AS product_subtype,
                   entity_account_id,
                   NULL      AS split_ratio,
                   counterparty,
                   labels_locked
            FROM account_transactions
        ) tx
            JOIN entities e ON tx.entity_id = e.id
            LEFT JOIN entity_accounts ea ON tx.entity_account_id = ea.id
        WHERE (tx.entity_account_id IS NULL OR ea.deleted_at IS NULL)
    ";

/// `TransactionQueries.ACCOUNT_SELECT_BASE`.
const ACCOUNT_SELECT_BASE: &str = "
        SELECT at.*,
               e.id         AS entity_id,
               e.name       AS entity_name,
               e.natural_id AS entity_natural_id,
               e.type       as entity_type,
               e.origin     as entity_origin,
               e.icon_url   AS icon_url
        FROM account_transactions at
            JOIN entities e ON at.entity_id = e.id
            LEFT JOIN entity_accounts ea ON at.entity_account_id = ea.id
        WHERE (at.entity_account_id IS NULL OR ea.deleted_at IS NULL)
    ";

/// `TransactionQueries.INVESTMENT_SELECT_BASE`.
const INVESTMENT_SELECT_BASE: &str = "
        SELECT it.*,
               e.id         AS entity_id,
               e.name       AS entity_name,
               e.type       as entity_type,
               e.origin     as entity_origin,
               e.natural_id AS entity_natural_id,
               e.icon_url   AS icon_url
        FROM investment_transactions it
            JOIN entities e ON it.entity_id = e.id
            LEFT JOIN entity_accounts ea ON it.entity_account_id = ea.id
        WHERE (it.entity_account_id IS NULL OR ea.deleted_at IS NULL)
    ";

/// `_day_after(value)`: the day after, as `date.isoformat()` writes it; `None`
/// where Python's `date` overflows.
fn day_after(value: Date) -> Option<String> {
    add_days(value, 1).map(|day| day.to_string())
}

/// `TransactionQueries.ACCOUNT_COUNT_BASE`.
const ACCOUNT_COUNT_BASE: &str = "
        SELECT COUNT(*)
        FROM account_transactions at
            LEFT JOIN entity_accounts ea ON at.entity_account_id = ea.id
        WHERE (at.entity_account_id IS NULL OR ea.deleted_at IS NULL)
    ";

/// `TransactionQueries.GET_INVESTMENT_BY_ID`.
const GET_INVESTMENT_BY_ID: &str = "
        SELECT it.*,
               e.id         AS entity_id,
               e.name       AS entity_name,
               e.type       AS entity_type,
               e.origin     AS entity_origin,
               e.natural_id AS entity_natural_id,
               e.icon_url   AS icon_url
        FROM investment_transactions it
            JOIN entities e ON it.entity_id = e.id
        WHERE it.id = ?
    ";

/// `TransactionQueries.GET_ACCOUNT_BY_ID`.
const GET_ACCOUNT_BY_ID: &str = "
        SELECT at.*,
               e.id         AS entity_id,
               e.name       AS entity_name,
               e.type       AS entity_type,
               e.origin     AS entity_origin,
               e.natural_id AS entity_natural_id,
               e.icon_url   AS icon_url
        FROM account_transactions at
            JOIN entities e ON at.entity_id = e.id
        WHERE at.id = ?
    ";

/// `_selection_conditions(selection)`: the conditions the selection sets, in
/// Python's order, with their values; `None` where Python's `date` overflows.
fn selection_conditions(selection: &AccountTxSelection) -> Option<(Vec<String>, Vec<Value>)> {
    let mut conditions: Vec<String> = Vec::new();
    let mut values: Vec<Value> = Vec::new();
    if let Some(ids) = &selection.ids {
        if ids.is_empty() {
            conditions.push("1 = 0".to_owned());
        } else {
            conditions.push(format!("at.id IN ({})", placeholders(ids.len())));
            values.extend(texts(ids));
        }
    }
    if let Some(from_date) = selection.from_date {
        conditions.push("at.date >= ?".to_owned());
        values.push(Value::Text(from_date.to_string()));
    }
    if let Some(to_date) = selection.to_date {
        conditions.push("at.date < ?".to_owned());
        values.push(Value::Text(day_after(to_date)?));
    }
    if let Some(entities) = selection
        .entities
        .as_ref()
        .filter(|items| !items.is_empty())
    {
        conditions.push(format!(
            "at.entity_id IN ({})",
            placeholders(entities.len())
        ));
        values.extend(texts(entities));
    }
    if let Some(types) = selection.types.as_ref().filter(|items| !items.is_empty()) {
        conditions.push(format!("at.type IN ({})", placeholders(types.len())));
        values.extend(
            types
                .iter()
                .map(|tx_type| Value::Text(tx_type.as_str().to_owned())),
        );
    }
    if let Some(labels) = selection
        .with_labels
        .as_ref()
        .filter(|items| !items.is_empty())
    {
        conditions.push(format!(
            "EXISTS (SELECT 1 FROM account_transaction_labels l WHERE l.tx_id = at.id AND l.label_id IN ({}))",
            placeholders(labels.len())
        ));
        values.extend(texts(labels));
    }
    if let Some(labels) = selection
        .without_labels
        .as_ref()
        .filter(|items| !items.is_empty())
    {
        conditions.push(format!(
            "NOT EXISTS (SELECT 1 FROM account_transaction_labels l WHERE l.tx_id = at.id AND l.label_id IN ({}))",
            placeholders(labels.len())
        ));
        values.extend(texts(labels));
    }
    if selection.unlabeled_only {
        conditions.push(
            "NOT EXISTS (SELECT 1 FROM account_transaction_labels l WHERE l.tx_id = at.id)"
                .to_owned(),
        );
    }
    if !selection.include_locked {
        conditions.push("at.labels_locked = FALSE".to_owned());
    }
    if !selection.include_linked {
        conditions.push("at.linked_tx IS NULL".to_owned());
    }
    if selection.exclude_external_unmatched {
        conditions.push("at.external_unmatched_at IS NULL".to_owned());
    }
    Some((conditions, values))
}

/// `base` with the conditions joined by `AND`, as Python appends them.
fn with_conditions(base: &str, conditions: &[String]) -> String {
    let mut sql = base.to_owned();
    if !conditions.is_empty() {
        sql.push_str(" AND ");
        sql.push_str(&conditions.join(" AND "));
    }
    sql
}

/// The statement and values of `get_account_txs(selection)`.
fn account_selection_statement(selection: &AccountTxSelection) -> Option<(String, Vec<Value>)> {
    let (conditions, values) = selection_conditions(selection)?;
    let mut sql = with_conditions(ACCOUNT_SELECT_BASE, &conditions);
    sql.push_str(" ORDER BY at.date DESC, at.id");
    Some((sql, values))
}

/// `SQL_CHUNK_SIZE` of `labeling/common.py`.
const SQL_CHUNK_SIZE: usize = 500;

/// `TransactionSQLRepository`, for one request on the database a login opened.
#[derive(Debug)]
pub struct TransactionRepository<'a> {
    database: &'a Database,
    /// `datetime.now(tzlocal()).isoformat()` for the rows it writes.
    now: String,
}

impl<'a> TransactionRepository<'a> {
    pub fn new(database: &'a Database) -> Self {
        TransactionRepository {
            database,
            now: String::new(),
        }
    }

    /// A repository that stamps the transactions it saves with `now`.
    pub fn at(database: &'a Database, now: &str) -> Self {
        TransactionRepository {
            database,
            now: now.to_owned(),
        }
    }
}

/// `", ".join("?" for _ in items)`.
fn placeholders(count: usize) -> String {
    vec!["?"; count].join(", ")
}

fn texts<T: ToString>(items: &[T]) -> impl Iterator<Item = Value> + '_ {
    items.iter().map(|item| Value::Text(item.to_string()))
}

/// The statement and values of `get_by_filters`, or `None` where Python's
/// `sqlite3` cannot bind the offset, an integer beyond 64 bits, and fails.
fn filters_statement(query: &TransactionQueryRequest) -> Option<(String, Vec<Value>)> {
    let mut values: Vec<Value> = Vec::new();
    let mut conditions: Vec<String> = Vec::new();
    if let Some(entities) = query.entities.as_ref().filter(|items| !items.is_empty()) {
        conditions.push(format!(
            "tx.entity_id IN ({})",
            placeholders(entities.len())
        ));
        values.extend(texts(entities));
    }
    if let Some(excluded) = query
        .excluded_entities
        .as_ref()
        .filter(|items| !items.is_empty())
    {
        conditions.push(format!(
            "(tx.entity_id NOT IN ({}) OR tx.is_real = FALSE)",
            placeholders(excluded.len())
        ));
        values.extend(texts(excluded));
    }
    if let Some(product_types) = query
        .product_types
        .as_ref()
        .filter(|items| !items.is_empty())
    {
        conditions.push(format!(
            "tx.product_type IN ({})",
            placeholders(product_types.len())
        ));
        values.extend(
            product_types
                .iter()
                .map(|product| Value::Text(product.as_str().to_owned())),
        );
    }
    if let Some(types) = query.types.as_ref().filter(|items| !items.is_empty()) {
        conditions.push(format!("tx.type IN ({})", placeholders(types.len())));
        values.extend(
            types
                .iter()
                .map(|tx_type| Value::Text(tx_type.as_str().to_owned())),
        );
    }
    if let Some(from_date) = &query.from_date {
        conditions.push("tx.date >= ?".to_owned());
        values.push(Value::Text(from_date.clone()));
    }
    if let Some(to_date) = &query.to_date {
        conditions.push("tx.date <= ?".to_owned());
        values.push(Value::Text(to_date.clone()));
    }
    if let Some(entry) = query.historic_entry_id {
        conditions.push(
            "EXISTS (SELECT 1 FROM investment_historic_txs ht WHERE ht.tx_id = tx.id AND ht.historic_entry_id = ?)"
                .to_owned(),
        );
        values.push(Value::Text(entry.to_string()));
    }
    if let Some(labels) = query.labels.as_ref().filter(|items| !items.is_empty()) {
        conditions.push(format!(
            "EXISTS (SELECT 1 FROM account_transaction_labels l WHERE l.tx_id = tx.id AND l.label_id IN ({}))",
            placeholders(labels.len())
        ));
        values.extend(texts(labels));
    }
    if let Some(excluded) = query
        .excluded_labels
        .as_ref()
        .filter(|items| !items.is_empty())
    {
        conditions.push(format!(
            "NOT EXISTS (SELECT 1 FROM account_transaction_labels l WHERE l.tx_id = tx.id AND l.label_id IN ({}))",
            placeholders(excluded.len())
        ));
        values.extend(texts(excluded));
    }
    if query.unlabeled {
        conditions.push(
            "tx.product_type = 'ACCOUNT' AND tx.linked_tx IS NULL AND NOT EXISTS (SELECT 1 FROM account_transaction_labels l WHERE l.tx_id = tx.id)"
                .to_owned(),
        );
    }
    if let Some(search) = query
        .search
        .as_deref()
        .map(core_domain::text::strip)
        .filter(|search| !search.is_empty())
    {
        let glob = glob_pattern(search);
        let mut search_conditions = vec![
            "tx.name GLOB ?".to_owned(),
            "tx.counterparty GLOB ?".to_owned(),
        ];
        values.push(Value::Text(glob.clone()));
        values.push(Value::Text(glob));
        let product_types = query.product_types.as_deref().unwrap_or_default();
        if !query.unlabeled
            && (product_types.is_empty()
                || product_types.contains(&ProductType::StockEtf)
                || product_types.contains(&ProductType::Fund))
        {
            search_conditions.push(
                "(tx.product_type IN ('STOCK_ETF', 'FUND') AND tx.isin LIKE ? ESCAPE '\\')"
                    .to_owned(),
            );
            values.push(Value::Text(like_pattern(search)));
        }
        conditions.push(format!("({})", search_conditions.join(" OR ")));
    }

    let where_clause = if conditions.is_empty() {
        String::new()
    } else {
        format!("AND {}", conditions.join(" AND "))
    };
    let sort_column = match query.sort_by {
        TransactionSortBy::Date => "tx.date",
        TransactionSortBy::Amount => "CAST(tx.amount AS NUMERIC)",
    };
    let sort_direction = match query.sort_order {
        TransactionSortOrder::Asc => "ASC",
        TransactionSortOrder::Desc => "DESC",
    };
    let order_pagination =
        format!("ORDER BY {sort_column} {sort_direction}, tx.id ASC LIMIT ? OFFSET ?");
    let offset = query.page.checked_sub(1)?.checked_mul(query.limit)?;
    values.push(Value::Integer(query.limit));
    values.push(Value::Integer(offset));
    let sql = format!("{GET_BY_FILTERS_BASE} {where_clause} {order_pagination}");
    Some((sql, values))
}

/// The entity of a transaction row: `Entity(id=UUID(row["entity_id"]), ...)`.
/// `_map_investment_row` falls back to no entity for a falsy id, which pydantic
/// then rejects, so such a row is left to Python.
fn entity_of(columns: Columns<'_, '_>) -> Result<core_domain::entity::Entity, ReadError> {
    if !columns.truthy("entity_id")? {
        return Err(unreadable("entity_id"));
    }
    let id = columns.uuid("entity_id")?;
    map_entity_columns(columns, id)
}

/// The fields every transaction has, for a row of the given product type.
fn base_tx(columns: Columns<'_, '_>, product_type: ProductType) -> Result<BaseTx, ReadError> {
    Ok(BaseTx {
        id: Some(columns.uuid("id")?),
        r#ref: columns.required_string("ref")?,
        name: columns.required_string("name")?,
        amount: columns.amount("amount")?,
        currency: columns.required_string("currency")?,
        r#type: columns.enumeration("type")?,
        date: columns.datetime("date")?,
        entity: entity_of(columns)?,
        source: columns.enumeration("source")?,
        product_type,
        entity_account_id: columns.truthy_uuid("entity_account_id")?,
    })
}

/// `map_account_row`, without the labels, which `_hydrate_labels` adds.
pub(crate) fn map_account_row(columns: Columns<'_, '_>) -> Result<AccountTx, ReadError> {
    Ok(AccountTx {
        base: base_tx(columns, ProductType::Account)?,
        fees: columns.amount("fees")?,
        retentions: columns.amount("retentions")?,
        interest_rate: columns.truthy_amount("interest_rate")?,
        avg_balance: columns.truthy_amount("avg_balance")?,
        net_amount: columns.truthy_amount("net_amount")?,
        counterparty: columns.string("counterparty")?,
        iban: columns.string("iban")?,
        linked_tx: columns.string("linked_tx")?,
        labels: None,
        labels_locked: columns.truthy("labels_locked")?,
        transfer_pair: None,
    })
}

/// `row[name] if row[name] else None` for a string field of a pydantic dataclass.
fn truthy_string(columns: Columns<'_, '_>, name: &str) -> Result<Option<String>, ReadError> {
    Ok(columns.truthy_text(name)?.map(str::to_owned))
}

/// `_map_investment_row`: a transaction of one of the investment products the
/// repository writes; any other product type fails in Python and is left to it.
pub(crate) fn map_investment_row(columns: Columns<'_, '_>) -> Result<InvestmentTx, ReadError> {
    let product_type: ProductType = columns.enumeration("product_type")?;
    let base = base_tx(columns, product_type)?;
    let lending = |base: BaseTx| -> Result<LendingTx, ReadError> {
        Ok(LendingTx {
            base,
            net_amount: Some(columns.amount("net_amount")?),
            fees: columns.amount("fees")?,
            retentions: columns.amount("retentions")?,
        })
    };
    Ok(match product_type {
        ProductType::StockEtf => InvestmentTx::Stock(StockTx {
            base,
            isin: truthy_string(columns, "isin")?,
            ticker: columns.string("ticker")?,
            market: truthy_string(columns, "market")?,
            shares: columns.optional_amount("shares")?,
            price: columns.amount("price")?,
            net_amount: columns.truthy_amount("net_amount")?,
            fees: columns.amount("fees")?,
            retentions: columns.truthy_amount("retentions")?,
            order_date: columns.truthy_datetime("order_date")?,
            linked_tx: columns.string("linked_tx")?,
            equity_type: columns.truthy_enumeration("product_subtype")?,
            split_ratio: columns.optional_amount("split_ratio")?,
        }),
        ProductType::Crypto => InvestmentTx::Crypto(CryptoCurrencyTx {
            base,
            symbol: columns.required_string("ticker")?,
            currency_amount: columns.amount("shares")?,
            price: columns.amount("price")?,
            net_amount: columns.truthy_amount("net_amount")?,
            fees: columns.amount("fees")?,
            retentions: columns.truthy_amount("retentions")?,
            order_date: columns.truthy_datetime("order_date")?,
            contract_address: columns.string("asset_contract_address")?,
        }),
        ProductType::Fund => InvestmentTx::Fund(FundTx {
            base,
            isin: truthy_string(columns, "isin")?,
            market: truthy_string(columns, "market")?,
            shares: columns.optional_amount("shares")?,
            price: columns.amount("price")?,
            net_amount: Some(columns.amount("net_amount")?),
            fees: columns.amount("fees")?,
            retentions: columns.truthy_amount("retentions")?,
            order_date: columns.truthy_datetime("order_date")?,
            fund_type: columns.truthy_enumeration("product_subtype")?,
            split_ratio: columns.optional_amount("split_ratio")?,
        }),
        ProductType::FundPortfolio => InvestmentTx::FundPortfolio(FundPortfolioTx {
            base,
            fees: columns.amount("fees")?,
            // `portfolio_name: str`: pydantic rejects the `None` of an empty name.
            portfolio_name: truthy_string(columns, "portfolio_name")?
                .ok_or_else(|| unreadable("portfolio_name"))?,
            iban: truthy_string(columns, "iban")?,
        }),
        ProductType::Factoring => InvestmentTx::Factoring(lending(base)?),
        ProductType::RealEstateCf => InvestmentTx::RealEstateCf(lending(base)?),
        ProductType::Deposit => InvestmentTx::Deposit(lending(base)?),
        _ => return Err(unreadable("product_type")),
    })
}

/// `map_tx_label_row`.
fn map_label_row(columns: Columns<'_, '_>) -> Result<TxLabel, ReadError> {
    Ok(TxLabel {
        label_id: columns.uuid("label_id")?,
        origin: columns.enumeration("origin")?,
        rule_id: columns.truthy_uuid("rule_id")?,
        provider: columns.string("provider")?,
        confidence: columns.truthy_amount("confidence")?,
    })
}

impl TransactionRepository<'_> {
    /// Runs `sql` in chunks of the ids, as `chunked` does, and maps every row.
    fn chunked_rows<T>(
        &self,
        ids: &[String],
        sql: impl Fn(&str) -> String,
        mut map: impl FnMut(Columns<'_, '_>) -> Result<T, ReadError>,
    ) -> Result<Vec<T>, ReadError> {
        let mut mapped = Vec::new();
        for chunk in ids.chunks(SQL_CHUNK_SIZE) {
            let mut statement = self
                .database
                .connection
                .prepare(&sql(&placeholders(chunk.len())))
                .map_err(sqlite)?;
            let mut rows = statement
                .query(rusqlite::params_from_iter(chunk.iter()))
                .map_err(sqlite)?;
            while let Some(row) = rows.next().map_err(sqlite)? {
                mapped.push(map(Columns::new(row))?);
            }
        }
        Ok(mapped)
    }

    /// `_hydrate_labels`: the labels and transfer pair of each account transaction,
    /// looked up by `str(tx.id)` and keyed by `UUID(row["tx_id"])`.
    fn hydrate_labels(&self, txs: &mut [&mut AccountTx]) -> Result<(), ReadError> {
        if txs.is_empty() {
            return Ok(());
        }
        let ids: Vec<String> = txs
            .iter()
            .map(|tx| tx.base.id.map(|id| id.to_string()).unwrap_or_default())
            .collect();
        // `load_tx_labels`.
        let mut labels: HashMap<Uuid, Vec<TxLabel>> = HashMap::new();
        for (tx_id, label) in self.chunked_rows(
            &ids,
            |marks| {
                format!(
                    "
            SELECT tx_id, label_id, origin, rule_id, provider, confidence
            FROM account_transaction_labels
            WHERE tx_id IN ({marks})
            ORDER BY created_at, label_id
            "
                )
            },
            |columns| Ok((columns.uuid("tx_id")?, map_label_row(columns)?)),
        )? {
            labels.entry(tx_id).or_default().push(label);
        }
        // `load_transfer_pairs`: a later row of the same transaction replaces the
        // earlier one, as in a `dict`.
        let mut pairs: HashMap<Uuid, TransferPair> = HashMap::new();
        for (tx_id, pair) in self.chunked_rows(
            &ids,
            |marks| {
                format!(
                    "
            SELECT p.tx_id, p.paired_tx_id, p.rule_id, at.entity_id
            FROM account_transfer_pairs p
                JOIN account_transactions at ON at.id = p.paired_tx_id
            WHERE p.tx_id IN ({marks})
            "
                )
            },
            |columns| {
                Ok((
                    columns.uuid("tx_id")?,
                    TransferPair {
                        tx_id: columns.uuid("paired_tx_id")?,
                        entity_id: Some(columns.uuid("entity_id")?),
                        rule_id: columns.truthy_uuid("rule_id")?,
                    },
                ))
            },
        )? {
            pairs.insert(tx_id, pair);
        }
        for tx in txs.iter_mut() {
            let id = tx.base.id.unwrap_or_default();
            tx.labels = Some(labels.get(&id).cloned().unwrap_or_default());
            tx.transfer_pair = pairs.get(&id).cloned();
        }
        Ok(())
    }
}

impl TransactionPort for TransactionRepository<'_> {
    fn get_account_txs(&self, selection: &AccountTxSelection) -> Result<Vec<AccountTx>, ReadError> {
        let (sql, values) = account_selection_statement(selection)
            .ok_or_else(|| unreadable("a day beyond the calendar"))?;
        let mut statement = self.database.connection.prepare(&sql).map_err(sqlite)?;
        let mut rows = statement
            .query(rusqlite::params_from_iter(values.iter()))
            .map_err(sqlite)?;
        let mut txs = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            txs.push(map_account_row(Columns::new(row))?);
        }
        let mut accounts: Vec<&mut AccountTx> = txs.iter_mut().collect();
        self.hydrate_labels(&mut accounts)?;
        Ok(txs)
    }

    fn get_investment_txs_in_range(
        &self,
        entity_ids: Option<&[Uuid]>,
        from_date: Date,
        to_date: Date,
    ) -> Result<Vec<InvestmentTx>, ReadError> {
        if entity_ids.is_some_and(<[Uuid]>::is_empty) {
            return Ok(Vec::new());
        }
        let mut sql = INVESTMENT_SELECT_BASE.to_owned();
        let mut values: Vec<Value> = Vec::new();
        if let Some(ids) = entity_ids {
            sql.push_str(&format!(
                " AND it.entity_id IN ({})",
                placeholders(ids.len())
            ));
            values.extend(texts(ids));
        }
        sql.push_str(" AND it.date >= ? AND it.date < ? ORDER BY it.date ASC");
        values.push(Value::Text(from_date.to_string()));
        values.push(Value::Text(
            day_after(to_date).ok_or_else(|| unreadable("a day beyond the calendar"))?,
        ));
        let mut statement = self.database.connection.prepare(&sql).map_err(sqlite)?;
        let mut rows = statement
            .query(rusqlite::params_from_iter(values.iter()))
            .map_err(sqlite)?;
        let mut txs = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            txs.push(map_investment_row(Columns::new(row))?);
        }
        Ok(txs)
    }

    fn get_by_filters(&self, query: &TransactionQueryRequest) -> Result<Vec<Tx>, ReadError> {
        let (sql, values) =
            filters_statement(query).ok_or_else(|| unreadable("an offset beyond 64 bits"))?;
        let mut statement = self.database.connection.prepare(&sql).map_err(sqlite)?;
        let mut rows = statement
            .query(rusqlite::params_from_iter(values.iter()))
            .map_err(sqlite)?;
        let mut txs = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            let columns = Columns::new(row);
            txs.push(if columns.text("product_type")? == Some("ACCOUNT") {
                Tx::Account(map_account_row(columns)?)
            } else {
                Tx::Investment(map_investment_row(columns)?)
            });
        }
        let mut accounts: Vec<&mut AccountTx> = txs
            .iter_mut()
            .filter_map(|tx| match tx {
                Tx::Account(account) => Some(account),
                Tx::Investment(_) => None,
            })
            .collect();
        self.hydrate_labels(&mut accounts)?;
        Ok(txs)
    }
}

impl TransactionLookup for TransactionRepository<'_> {
    fn count_account_txs(&self, selection: &AccountTxSelection) -> Result<i64, ReadError> {
        let (conditions, values) = selection_conditions(selection)
            .ok_or_else(|| unreadable("a day beyond the calendar"))?;
        let sql = with_conditions(ACCOUNT_COUNT_BASE, &conditions);
        self.database
            .connection
            .query_row(&sql, rusqlite::params_from_iter(values.iter()), |row| {
                row.get(0)
            })
            .map_err(sqlite)
    }

    fn get_by_id(&self, tx_id: Uuid) -> Result<Option<Tx>, ReadError> {
        let id = tx_id.to_string();
        let mut statement = self
            .database
            .connection
            .prepare(GET_INVESTMENT_BY_ID)
            .map_err(sqlite)?;
        let mut rows = statement.query([&id]).map_err(sqlite)?;
        if let Some(row) = rows.next().map_err(sqlite)? {
            return Ok(Some(Tx::Investment(map_investment_row(Columns::new(row))?)));
        }
        let mut statement = self
            .database
            .connection
            .prepare(GET_ACCOUNT_BY_ID)
            .map_err(sqlite)?;
        let mut rows = statement.query([&id]).map_err(sqlite)?;
        let Some(row) = rows.next().map_err(sqlite)? else {
            return Ok(None);
        };
        let mut tx = map_account_row(Columns::new(row))?;
        drop(rows);
        self.hydrate_labels(&mut [&mut tx])?;
        Ok(Some(Tx::Account(tx)))
    }
}

/// `TransactionQueries.INVESTMENT_AND_ACCOUNT_BY_ENTITY_AND_SOURCE`.
const INVESTMENT_BY_ENTITY_AND_SOURCE: &str = "
        SELECT it.*,
               e.name       AS entity_name,
               e.id         AS entity_id,
               e.type       as entity_type,
               e.origin     AS entity_origin,
               e.natural_id AS entity_natural_id,
               e.icon_url   AS icon_url
        FROM investment_transactions it
            JOIN entities e ON it.entity_id = e.id
        WHERE it.entity_id = ? AND it.source = ?
    ";

/// `TransactionQueries.ACCOUNT_BY_ENTITY_AND_SOURCE`.
const ACCOUNT_BY_ENTITY_AND_SOURCE: &str = "
        SELECT at.*,
               e.id         AS entity_id,
               e.name       AS entity_name,
               e.natural_id AS entity_natural_id,
               e.type       AS entity_type,
               e.origin     AS entity_origin,
               e.icon_url   AS icon_url
        FROM account_transactions at
            JOIN entities e ON at.entity_id = e.id
        WHERE at.entity_id = ? AND at.source = ?
    ";

impl TransactionStore for TransactionRepository<'_> {
    fn delete_by_id(&self, tx_id: Uuid) -> Result<(), ReadError> {
        let id = tx_id.to_string();
        for sql in [
            "DELETE FROM investment_transactions WHERE id = ?",
            "DELETE FROM account_transactions WHERE id = ?",
        ] {
            self.database
                .execute(sql, [&id])
                .map_err(crate::write::failed)?;
        }
        Ok(())
    }

    fn has_by_entity_and_source(
        &self,
        entity_id: Uuid,
        source: DataSource,
    ) -> Result<bool, ReadError> {
        // Python maps every row, and fails on one it cannot read.
        let values = [entity_id.to_string(), source.as_str().to_owned()];
        let mut found = false;
        let mut statement = self
            .database
            .connection
            .prepare(INVESTMENT_BY_ENTITY_AND_SOURCE)
            .map_err(sqlite)?;
        let mut rows = statement
            .query(rusqlite::params_from_iter(values.iter()))
            .map_err(sqlite)?;
        while let Some(row) = rows.next().map_err(sqlite)? {
            map_investment_row(Columns::new(row))?;
            found = true;
        }
        drop(rows);
        let mut statement = self
            .database
            .connection
            .prepare(ACCOUNT_BY_ENTITY_AND_SOURCE)
            .map_err(sqlite)?;
        let mut rows = statement
            .query(rusqlite::params_from_iter(values.iter()))
            .map_err(sqlite)?;
        while let Some(row) = rows.next().map_err(sqlite)? {
            map_account_row(Columns::new(row))?;
            found = true;
        }
        Ok(found)
    }
}

impl core_app::ports::open_banking::FetchedTransactions for TransactionRepository<'_> {
    /// `TransactionQueries.GET_LATEST_REAL_ACCOUNT_TX_DATE`, read with
    /// `datetime.fromisoformat`.
    fn get_latest_account_tx_date(
        &self,
        entity_id: Uuid,
    ) -> Result<Option<core_domain::datetime::DateTime>, ReadError> {
        let latest: Option<String> = self
            .database
            .connection
            .query_row(
                "
        SELECT MAX(date)
        FROM account_transactions
        WHERE entity_id = ? AND source = 'REAL'
    ",
                [entity_id.to_string()],
                |row| row.get(0),
            )
            .map_err(sqlite)?;
        match latest.filter(|latest| !latest.is_empty()) {
            None => Ok(None),
            Some(text) => core_domain::datetime::DateTime::from_isoformat(&text)
                .map(Some)
                .map_err(|_| unreadable("the date of a transaction")),
        }
    }

    /// `TransactionQueries.GET_REFS_BY_ENTITY`.
    fn get_refs_by_entity(
        &self,
        entity_id: Uuid,
    ) -> Result<std::collections::HashSet<String>, ReadError> {
        let id = entity_id.to_string();
        let mut statement = self
            .database
            .connection
            .prepare(
                "
        SELECT ref
        FROM investment_transactions
        WHERE entity_id = ?
        UNION
        SELECT ref
        FROM account_transactions
        WHERE entity_id = ?
    ",
            )
            .map_err(sqlite)?;
        let rows = statement
            .query_map([&id, &id], |row| row.get::<_, Option<String>>(0))
            .map_err(sqlite)?;
        let mut refs = std::collections::HashSet::new();
        for row in rows {
            if let Some(reference) = row.map_err(sqlite)? {
                refs.insert(reference);
            }
        }
        Ok(refs)
    }

    /// `_save_account(txs)`, `TransactionQueries.INSERT_ACCOUNT`.
    fn save_account(&self, txs: &[AccountTx]) -> Result<(), ReadError> {
        for tx in txs {
            let base = &tx.base;
            let id = base
                .id
                .ok_or_else(|| unreadable("a transaction without an id"))?;
            let entity_id = base
                .entity
                .id
                .ok_or_else(|| unreadable("a transaction without an entity"))?;
            // `str(x) if x else None`: a `Dezimal` is always true.
            let amount = |value: Option<core_domain::Dezimal>| value.map(|value| value.to_string());
            self.database
                .execute(
                    "
        INSERT INTO account_transactions (id, ref, name, amount, currency, type, date,
                                          entity_id, is_real, source, created_at,
                                          fees, retentions, interest_rate, avg_balance, net_amount,
                                          entity_account_id, counterparty, iban, linked_tx, labels_locked)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
    ",
                    rusqlite::params![
                        id.to_string(),
                        base.r#ref,
                        base.name,
                        base.amount.to_string(),
                        base.currency,
                        base.r#type.as_str(),
                        base.date.isoformat(),
                        entity_id.to_string(),
                        base.source == DataSource::Real,
                        base.source.as_str(),
                        self.now,
                        tx.fees.to_string(),
                        tx.retentions.to_string(),
                        amount(tx.interest_rate),
                        amount(tx.avg_balance),
                        amount(tx.net_amount),
                        base.entity_account_id.map(|id| id.to_string()),
                        tx.counterparty,
                        tx.iban,
                        tx.linked_tx,
                        tx.labels_locked,
                    ],
                )
                .map_err(crate::write::failed)?;
        }
        Ok(())
    }

    /// `delete_by_entity_and_source(entity_id, source)`.
    fn delete_by_entity_and_source(
        &self,
        entity_id: Uuid,
        source: DataSource,
    ) -> Result<(), ReadError> {
        let values = [entity_id.to_string(), source.as_str().to_owned()];
        for sql in [
            "DELETE FROM investment_transactions WHERE entity_id = ? AND source = ?",
            "DELETE FROM account_transactions WHERE entity_id = ? AND source = ?",
        ] {
            self.database
                .execute(sql, rusqlite::params_from_iter(values.iter()))
                .map_err(crate::write::failed)?;
        }
        Ok(())
    }

    fn has_by_entity_and_source(
        &self,
        entity_id: Uuid,
        source: DataSource,
    ) -> Result<bool, ReadError> {
        core_app::ports::TransactionStore::has_by_entity_and_source(self, entity_id, source)
    }
}

const INSERT_INVESTMENT: &str = "
        INSERT INTO investment_transactions (id, ref, name, amount, currency, type, date,
                                             entity_id, is_real, source, product_type, created_at,
                                             isin, ticker, market, shares, price, net_amount,
                                             fees, retentions, order_date, linked_tx, interests,
                                             iban, portfolio_name, product_subtype, asset_contract_address,
                                             entity_account_id, split_ratio)
        VALUES (:id, :ref, :name, :amount, :currency, :type, :date,
                :entity_id, :is_real, :source, :product_type, :created_at,
                :isin, :ticker, :market, :shares, :price, :net_amount,
                :fees, :retentions, :order_date, :linked_tx, :interests,
                :iban, :portfolio_name, :product_subtype, :asset_contract_address,
                :entity_account_id, :split_ratio)
    ";

impl InvestmentTxStore for TransactionRepository<'_> {
    /// `_save_investment` of factoring, real estate crowdfunding and deposit
    /// transactions, the ones the manual investments write; other kinds are
    /// left to Python.
    fn save_investment(&self, txs: &[InvestmentTx]) -> Result<(), ReadError> {
        for tx in txs {
            let lending = match tx {
                InvestmentTx::Factoring(tx)
                | InvestmentTx::RealEstateCf(tx)
                | InvestmentTx::Deposit(tx) => tx,
                _ => return Err(unreadable("an investment transaction of another kind")),
            };
            let base = &lending.base;
            let id = base
                .id
                .ok_or_else(|| unreadable("a transaction without an id"))?;
            let entity_id = base
                .entity
                .id
                .ok_or_else(|| unreadable("a transaction without an entity"))?;
            let text = |value: String| Value::Text(value);
            let named: [(&str, Value); 29] = [
                (":id", text(id.to_string())),
                (":ref", text(base.r#ref.clone())),
                (":name", text(base.name.clone())),
                (":amount", text(base.amount.to_string())),
                (":currency", text(base.currency.clone())),
                (":type", text(base.r#type.as_str().to_owned())),
                (":date", text(base.date.isoformat())),
                (":entity_id", text(entity_id.to_string())),
                (
                    ":is_real",
                    Value::Integer(i64::from(base.source == DataSource::Real)),
                ),
                (":source", text(base.source.as_str().to_owned())),
                (":product_type", text(base.product_type.as_str().to_owned())),
                (":created_at", text(self.now.clone())),
                (":isin", Value::Null),
                (":ticker", Value::Null),
                (":market", Value::Null),
                (":shares", Value::Null),
                (":price", Value::Null),
                (
                    ":net_amount",
                    lending
                        .net_amount
                        .map_or(Value::Null, |amount| text(amount.to_string())),
                ),
                (":fees", text(lending.fees.to_string())),
                (":retentions", text(lending.retentions.to_string())),
                (":order_date", Value::Null),
                (":linked_tx", Value::Null),
                (":interests", Value::Null),
                (":iban", Value::Null),
                (":portfolio_name", Value::Null),
                (":product_subtype", Value::Null),
                (":asset_contract_address", Value::Null),
                (
                    ":entity_account_id",
                    base.entity_account_id
                        .map_or(Value::Null, |id| text(id.to_string())),
                ),
                (":split_ratio", Value::Null),
            ];
            let params: Vec<(&str, &dyn rusqlite::ToSql)> = named
                .iter()
                .map(|(name, value)| (*name, value as &dyn rusqlite::ToSql))
                .collect();
            self.database
                .execute(INSERT_INVESTMENT, params.as_slice())
                .map_err(crate::write::failed)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binds_python_values_in_python_order() {
        let id = Uuid::parse_str("a0000000-0000-4000-8000-000000000001").unwrap_or_default();
        let query = TransactionQueryRequest {
            page: 3,
            limit: 7,
            entities: Some(vec![id]),
            search: Some(" é ".to_owned()),
            ..TransactionQueryRequest::default()
        };
        let (sql, values) = filters_statement(&query).unwrap_or_default();
        assert!(sql.ends_with(
            "AND tx.entity_id IN (?) AND (tx.name GLOB ? OR tx.counterparty GLOB ? OR (tx.product_type IN ('STOCK_ETF', 'FUND') AND tx.isin LIKE ? ESCAPE '\\')) ORDER BY tx.date DESC, tx.id ASC LIMIT ? OFFSET ?"
        ));
        assert_eq!(values.len(), 6);
        assert_eq!(values.get(3), Some(&Value::Text("%é%".to_owned())));
        assert_eq!(values.get(4), Some(&Value::Integer(7)));
        assert_eq!(values.get(5), Some(&Value::Integer(14)));
    }

    #[test]
    fn leaves_an_offset_beyond_64_bits_to_python() {
        let query = TransactionQueryRequest {
            page: i64::MAX,
            limit: 2,
            ..TransactionQueryRequest::default()
        };
        assert!(filters_statement(&query).is_none());
    }
}
