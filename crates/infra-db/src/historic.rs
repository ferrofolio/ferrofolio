// SPDX-License-Identifier: AGPL-3.0-only

//! The historic repository, the reading half of
//! `ferrofolio/infrastructure/repository/historic/historic_repository.py` that
//! `get_by_filters` needs.
//!
//! The queries are Python's, word for word, with the same bound values: the limit
//! and the offset are bound as text, as Python binds `str(limit)` and
//! `str(offset)`. Each row is mapped as Python maps it; anything Python's
//! constructors would read differently or fail on is left to Python.

use std::collections::HashMap;

use core_app::ports::{HistoricPort, HistoricStore, ManualHistoricStore, ReadError};
use core_domain::Uuid;
use core_domain::fetch_record::DataSource;
use core_domain::global_position::ProductType;
use core_domain::historic::{
    BaseHistoricEntry, FactoringEntry, HistoricEntry, HistoricQueryRequest, HistoricSortBy,
    RealEstateCFEntry, SortOrder,
};
use core_domain::transactions::InvestmentTx;
use rusqlite::types::Value;

use crate::Database;
use crate::columns::{Columns, sqlite, unreadable};
use crate::entity::map_entity_columns;
use crate::transactions::map_investment_row;
use crate::write::failed;

/// `HistoricQueries.GET_BY_FILTERS_BASE`.
const GET_BY_FILTERS_BASE: &str = "
        SELECT h.*,
               e.id         AS entity_id,
               e.name       AS entity_name,
               e.natural_id AS entity_natural_id,
               e.type       as entity_type,
               e.origin     as entity_origin,
               e.icon_url   AS icon_url
        FROM investment_historic h
            JOIN entities e ON h.entity_id = e.id
            LEFT JOIN entity_accounts ea ON h.entity_account_id = ea.id
        WHERE (h.entity_account_id IS NULL OR ea.deleted_at IS NULL)
    ";

/// `HistoricQueries.SELECT_RELATED_TXS_BASE`, with its placeholders.
fn select_related_txs(placeholders: &str) -> String {
    format!(
        "
        SELECT t.*,
               e.id         AS entity_id,
               e.name       AS entity_name,
               e.natural_id AS entity_natural_id,
               e.type       as entity_type,
               e.origin     as entity_origin,
               e.icon_url   AS icon_url,
               h_txs.historic_entry_id
        FROM investment_historic_txs h_txs
            JOIN investment_transactions t ON h_txs.tx_id = t.id
            JOIN entities e ON t.entity_id = e.id
        WHERE h_txs.historic_entry_id IN ({placeholders})
    "
    )
}

/// `HistoricSQLRepository`, for one request on the database a login opened.
#[derive(Debug)]
pub struct HistoricRepository<'a> {
    database: &'a Database,
    /// `datetime.now(tzlocal()).isoformat()` for the rows it writes.
    now: String,
}

impl<'a> HistoricRepository<'a> {
    pub fn new(database: &'a Database) -> Self {
        HistoricRepository {
            database,
            now: String::new(),
        }
    }

    /// A repository that stamps the entries it writes with `now`.
    pub fn at(database: &'a Database, now: &str) -> Self {
        HistoricRepository {
            database,
            now: now.to_owned(),
        }
    }
}

/// The statement and values of `get_by_filters`, or `None` where the offset is
/// beyond 64 bits; Python binds it as text, which SQLite cannot read as a limit.
fn filters_statement(query: &HistoricQueryRequest) -> Option<(String, Vec<Value>)> {
    let mut conditions = Vec::new();
    let mut values = Vec::new();
    let marks = |count: usize| vec!["?"; count].join(",");
    if let Some(entities) = query.entities.as_ref().filter(|items| !items.is_empty()) {
        conditions.push(format!("h.entity_id IN ({})", marks(entities.len())));
        values.extend(entities.iter().map(|id| Value::Text(id.to_string())));
    }
    if let Some(excluded) = query
        .excluded_entities
        .as_ref()
        .filter(|items| !items.is_empty())
    {
        conditions.push(format!("h.entity_id NOT IN ({})", marks(excluded.len())));
        values.extend(excluded.iter().map(|id| Value::Text(id.to_string())));
    }
    if let Some(product_types) = query
        .product_types
        .as_ref()
        .filter(|items| !items.is_empty())
    {
        conditions.push(format!(
            "h.product_type IN ({})",
            marks(product_types.len())
        ));
        values.extend(
            product_types
                .iter()
                .map(|product| Value::Text(product.as_str().to_owned())),
        );
    }
    let mut sql = GET_BY_FILTERS_BASE.to_owned();
    if !conditions.is_empty() {
        sql.push_str("\nAND ");
        sql.push_str(&conditions.join(" AND "));
    }
    let sort_column = match query.sort_by {
        HistoricSortBy::Maturity => "h.effective_maturity",
        HistoricSortBy::LastInvestDate => "h.last_invest_date",
        HistoricSortBy::Invested => "CAST(h.invested AS REAL)",
    };
    let sort_direction = match query.sort_order {
        SortOrder::Asc => "ASC",
        SortOrder::Desc => "DESC",
    };
    sql.push_str(&format!("\nORDER BY {sort_column} {sort_direction}"));
    sql.push_str(" LIMIT ? OFFSET ?");
    let offset = query.page.checked_sub(1)?.checked_mul(query.limit)?;
    values.push(Value::Text(query.limit.to_string()));
    values.push(Value::Text(offset.to_string()));
    Some((sql, values))
}

/// `_map_historic_row`, without the related transactions.
fn map_historic_row(columns: Columns<'_, '_>) -> Result<HistoricEntry, ReadError> {
    let entity_id = columns.uuid("entity_id")?;
    let product_type: ProductType = columns.enumeration("product_type")?;
    let base = BaseHistoricEntry {
        id: columns.uuid("id")?,
        name: columns.required_string("name")?,
        invested: columns.amount("invested")?,
        repaid: columns.truthy_amount("repaid")?,
        returned: columns.truthy_amount("returned")?,
        currency: columns.required_string("currency")?,
        last_invest_date: columns.datetime("last_invest_date")?,
        last_tx_date: columns.datetime("last_tx_date")?,
        effective_maturity: columns.truthy_datetime("effective_maturity")?,
        net_return: columns.truthy_amount("net_return")?,
        fees: columns.truthy_amount("fees")?,
        retentions: columns.truthy_amount("retentions")?,
        interests: columns.truthy_amount("interests")?,
        state: columns.string("state")?,
        entity: map_entity_columns(columns, entity_id)?,
        product_type,
        related_txs: Vec::new(),
        entity_account_id: columns.truthy_uuid("entity_account_id")?,
        source: columns
            .truthy_enumeration("source")?
            .unwrap_or(DataSource::Real),
        manual_key: columns.string("manual_key")?,
    };
    match product_type {
        ProductType::Factoring => Ok(HistoricEntry::Factoring(FactoringEntry {
            base,
            interest_rate: columns.amount("interest_rate")?,
            gross_interest_rate: columns.amount("gross_interest_rate")?,
            maturity: columns.date_of_datetime("maturity")?,
            r#type: columns.required_string("type")?,
        })),
        ProductType::RealEstateCf => Ok(HistoricEntry::RealEstateCf(RealEstateCFEntry {
            base,
            interest_rate: columns.amount("interest_rate")?,
            maturity: columns.date_of_datetime("maturity")?,
            // The stored text goes to pydantic's `date`, which reads other forms
            // than `date.fromisoformat`; those are left to Python.
            extended_maturity: columns.truthy_iso_date("extended_maturity")?,
            r#type: columns.required_string("type")?,
            business_type: columns.required_string("business_type")?,
        })),
        _ => Err(unreadable("product_type")),
    }
}

/// The text Python keys an entry by: `str(row["id"])` of a text column.
fn key_text(columns: Columns<'_, '_>, name: &str) -> Result<String, ReadError> {
    Ok(columns.required_text(name)?.to_owned())
}

impl HistoricRepository<'_> {
    /// `_build_historic_entries`.
    fn build_entries(
        &self,
        rows: Vec<(String, HistoricEntry)>,
        fetch_related_txs: bool,
    ) -> Result<Vec<HistoricEntry>, ReadError> {
        let mut related: HashMap<String, Vec<InvestmentTx>> = HashMap::new();
        if fetch_related_txs && !rows.is_empty() {
            let ids: Vec<&str> = rows.iter().map(|(id, _)| id.as_str()).collect();
            let sql = select_related_txs(&vec!["?"; ids.len()].join(","));
            let mut statement = self.database.connection.prepare(&sql).map_err(sqlite)?;
            let mut tx_rows = statement
                .query(rusqlite::params_from_iter(ids.iter()))
                .map_err(sqlite)?;
            while let Some(row) = tx_rows.next().map_err(sqlite)? {
                let columns = Columns::new(row);
                let entry_id = key_text(columns, "historic_entry_id")?;
                let tx = map_investment_row(columns)?;
                related.entry(entry_id).or_default().push(tx);
            }
        }
        Ok(rows
            .into_iter()
            .map(|(id, mut entry)| {
                entry.base_mut().related_txs = related.get(&id).cloned().unwrap_or_default();
                entry
            })
            .collect())
    }
}

impl HistoricPort for HistoricRepository<'_> {
    fn get_by_filters(
        &self,
        query: &HistoricQueryRequest,
        fetch_related_txs: bool,
    ) -> Result<Vec<HistoricEntry>, ReadError> {
        let (sql, values) =
            filters_statement(query).ok_or_else(|| unreadable("an offset beyond 64 bits"))?;
        let mut statement = self.database.connection.prepare(&sql).map_err(sqlite)?;
        let mut rows = statement
            .query(rusqlite::params_from_iter(values.iter()))
            .map_err(sqlite)?;
        // The related transactions are mapped before the entries in Python; both
        // leave a row Python fails on to Python, whichever comes first.
        let mut raw = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            let columns = Columns::new(row);
            raw.push((key_text(columns, "id")?, map_historic_row(columns)?));
        }
        self.build_entries(raw, fetch_related_txs)
    }
}

/// `HistoricQueries.SELECT_ENTRY_BASE`.
const SELECT_ENTRY_BASE: &str = "
        SELECT h.*,
               e.id         AS entity_id,
               e.name       AS entity_name,
               e.natural_id AS entity_natural_id,
               e.type       as entity_type,
               e.origin     as entity_origin,
               e.icon_url   AS icon_url
        FROM investment_historic h
            JOIN entities e ON h.entity_id = e.id
    ";

const INSERT_HISTORIC_ENTRY: &str = "
        INSERT INTO investment_historic (id, name, invested, repaid, returned, currency,
                                         last_invest_date,
                                         last_tx_date, effective_maturity, net_return, fees,
                                         retentions, interests, state, entity_id, product_type,
                                         interest_rate, gross_interest_rate, maturity,
                                         extended_maturity, type, business_type, created_at,
                                         entity_account_id, source, manual_key)
        VALUES (:id, :name, :invested, :repaid, :returned, :currency, :last_invest_date,
                :last_tx_date, :effective_maturity, :net_return, :fees,
                :retentions, :interests, :state, :entity_id, :product_type,
                :interest_rate, :gross_interest_rate, :maturity,
                :extended_maturity, :type, :business_type, :created_at,
                :entity_account_id, :source, :manual_key)
    ";

/// `HistoricQueries.GET_BY_ID`: `SELECT_ENTRY_BASE` with the condition.
const GET_BY_ID: &str = "
        SELECT h.*,
               e.id         AS entity_id,
               e.name       AS entity_name,
               e.natural_id AS entity_natural_id,
               e.type       as entity_type,
               e.origin     as entity_origin,
               e.icon_url   AS icon_url
        FROM investment_historic h
            JOIN entities e ON h.entity_id = e.id
    
WHERE h.id = ?";

impl HistoricStore for HistoricRepository<'_> {
    fn get_by_id(
        &self,
        entry_id: Uuid,
        fetch_related_txs: bool,
    ) -> Result<Option<HistoricEntry>, ReadError> {
        let mut statement = self
            .database
            .connection
            .prepare(GET_BY_ID)
            .map_err(sqlite)?;
        let mut rows = statement.query([entry_id.to_string()]).map_err(sqlite)?;
        let mut raw = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            let columns = Columns::new(row);
            raw.push((key_text(columns, "id")?, map_historic_row(columns)?));
        }
        drop(rows);
        Ok(self
            .build_entries(raw, fetch_related_txs)?
            .into_iter()
            .next())
    }

    fn delete_by_id(&self, entry_id: Uuid) -> Result<(), ReadError> {
        self.database
            .execute(
                "DELETE FROM investment_historic WHERE id = ?",
                [entry_id.to_string()],
            )
            .map_err(failed)?;
        Ok(())
    }
}

impl HistoricRepository<'_> {
    /// The entries of `SELECT_ENTRY_BASE` with a condition on one value.
    fn entries_where(
        &self,
        condition: &str,
        value: &str,
        fetch_related_txs: bool,
    ) -> Result<Vec<HistoricEntry>, ReadError> {
        let sql = format!("{SELECT_ENTRY_BASE}\n{condition}");
        let mut statement = self.database.connection.prepare(&sql).map_err(sqlite)?;
        let mut rows = statement.query([value]).map_err(sqlite)?;
        let mut raw = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            let columns = Columns::new(row);
            raw.push((key_text(columns, "id")?, map_historic_row(columns)?));
        }
        drop(rows);
        self.build_entries(raw, fetch_related_txs)
    }
}

/// `str(value) if value else None` of an amount: a `Dezimal` is always true.
fn optional_amount(value: Option<core_domain::Dezimal>) -> Value {
    value.map_or(Value::Null, |value| Value::Text(value.to_string()))
}

fn optional_text(value: Option<String>) -> Value {
    value.map_or(Value::Null, Value::Text)
}

impl ManualHistoricStore for HistoricRepository<'_> {
    fn get_by_manual_key(&self, manual_key: &str) -> Result<Option<HistoricEntry>, ReadError> {
        Ok(self
            .entries_where("WHERE h.manual_key = ?", manual_key, true)?
            .into_iter()
            .next())
    }

    fn get_manual_by_entity(&self, entity_id: Uuid) -> Result<Vec<HistoricEntry>, ReadError> {
        self.entries_where(
            "WHERE h.source = 'MANUAL' AND h.entity_id = ?",
            &entity_id.to_string(),
            false,
        )
    }

    fn upsert(&self, entry: &HistoricEntry) -> Result<(), ReadError> {
        let base = entry.base();
        if let Some(key) = base.manual_key.as_deref().filter(|key| !key.is_empty()) {
            self.database
                .execute(
                    "DELETE FROM investment_historic WHERE manual_key = ?",
                    [key],
                )
                .map_err(failed)?;
        }
        let entity_id = base
            .entity
            .id
            .ok_or_else(|| unreadable("an entry without an entity"))?;
        let (interest_rate, gross_interest_rate, maturity, extended_maturity, kind, business_type) =
            match entry {
                HistoricEntry::Factoring(entry) => (
                    Value::Text(entry.interest_rate.to_string()),
                    Value::Text(entry.gross_interest_rate.to_string()),
                    Value::Text(entry.maturity.to_string()),
                    Value::Null,
                    Value::Text(entry.r#type.clone()),
                    Value::Null,
                ),
                HistoricEntry::RealEstateCf(entry) => (
                    Value::Text(entry.interest_rate.to_string()),
                    Value::Null,
                    Value::Text(entry.maturity.to_string()),
                    // The `date` itself, which sqlite3's adapter writes as
                    // `isoformat()`.
                    optional_text(entry.extended_maturity.map(|date| date.to_string())),
                    Value::Text(entry.r#type.clone()),
                    Value::Text(entry.business_type.clone()),
                ),
            };
        let named: [(&str, Value); 26] = [
            (":id", Value::Text(base.id.to_string())),
            (":name", Value::Text(base.name.clone())),
            (":invested", Value::Text(base.invested.to_string())),
            (":repaid", optional_amount(base.repaid)),
            (":returned", optional_amount(base.returned)),
            (":currency", Value::Text(base.currency.clone())),
            (
                ":last_invest_date",
                Value::Text(base.last_invest_date.isoformat()),
            ),
            (":last_tx_date", Value::Text(base.last_tx_date.isoformat())),
            (
                ":effective_maturity",
                optional_text(base.effective_maturity.map(|date| date.isoformat())),
            ),
            (":net_return", optional_amount(base.net_return)),
            (":fees", optional_amount(base.fees)),
            (":retentions", optional_amount(base.retentions)),
            (":interests", optional_amount(base.interests)),
            (":state", optional_text(base.state.clone())),
            (":entity_id", Value::Text(entity_id.to_string())),
            (
                ":product_type",
                Value::Text(base.product_type.as_str().to_owned()),
            ),
            (":interest_rate", interest_rate),
            (":gross_interest_rate", gross_interest_rate),
            (":maturity", maturity),
            (":extended_maturity", extended_maturity),
            (":type", kind),
            (":business_type", business_type),
            (":created_at", Value::Text(self.now.clone())),
            (
                ":entity_account_id",
                optional_text(base.entity_account_id.map(|id| id.to_string())),
            ),
            (":source", Value::Text(base.source.as_str().to_owned())),
            (":manual_key", optional_text(base.manual_key.clone())),
        ];
        let params: Vec<(&str, &dyn rusqlite::ToSql)> = named
            .iter()
            .map(|(name, value)| (*name, value as &dyn rusqlite::ToSql))
            .collect();
        self.database
            .execute(INSERT_HISTORIC_ENTRY, params.as_slice())
            .map_err(failed)?;
        for tx in &base.related_txs {
            let tx_id = tx
                .base()
                .id
                .ok_or_else(|| unreadable("a transaction without an id"))?;
            self.database
                .execute(
                    "
        INSERT INTO investment_historic_txs
            (tx_id, historic_entry_id)
        VALUES (?, ?)
    ",
                    [tx_id.to_string(), base.id.to_string()],
                )
                .map_err(failed)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binds_the_limit_and_offset_as_text() {
        let query = HistoricQueryRequest {
            page: 2,
            limit: 5,
            sort_by: HistoricSortBy::Invested,
            sort_order: SortOrder::Asc,
            ..HistoricQueryRequest::default()
        };
        let (sql, values) = filters_statement(&query).unwrap_or_default();
        assert!(sql.ends_with("\nORDER BY CAST(h.invested AS REAL) ASC LIMIT ? OFFSET ?"));
        assert_eq!(
            values,
            vec![Value::Text("5".to_owned()), Value::Text("5".to_owned())]
        );
    }
}
