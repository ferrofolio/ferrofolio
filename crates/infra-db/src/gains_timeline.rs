// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/infrastructure/repository/gains_timeline`.
//!
//! The queries are Python's, word for word, with the same bound values, so that
//! SQLite returns the rows in the same order. Python makes every stored time
//! aware in the server's local time zone (`_parse_datetime`) with `fold=0`: a wall
//! time skipped by a change of the clocks moves forward by the gap, one that is
//! repeated is the earlier.

use std::collections::HashSet;

use core_app::ports::{GainsTimelinePort, ReadError};
use core_domain::commodity::{CommodityType, WeightUnit, to_troy_ounces};
use core_domain::dates::Date;
use core_domain::datetime::DateTime;
use core_domain::gains_timeline::{
    AssetSnapshot, AssetValuation, GainsAssetFilter, GainsFlow, GainsSettlement, GainsSplit, Moment,
};
use core_domain::global_position::{EquityType, ProductType};
use core_domain::transactions::TxType;
use core_domain::{Dezimal, StrEnum, Uuid};
use indexmap::IndexMap;
use jiff::tz::TimeZone;
use rusqlite::types::{Value, ValueRef};

use crate::Database;
use crate::columns::{Columns, parse_amount, parse_uuid, sqlite, unreadable};

/// `_account_key(alias)`: rows recorded without an account belong to the
/// entity's only account, if it has exactly one.
fn account_key(alias: &str) -> String {
    format!(
        "COALESCE({alias}.entity_account_id, ( SELECT sa.id FROM entity_accounts sa WHERE sa.entity_id = {alias}.entity_id GROUP BY sa.entity_id HAVING COUNT(*) = 1), '')"
    )
}

fn real_snapshots_base() -> String {
    format!(
        "
        SELECT gp.id, gp.entity_id, {} AS ea_key,
               gp.source, gp.date, ea.deleted_at
        FROM global_positions gp
            LEFT JOIN entity_accounts ea ON gp.entity_account_id = ea.id
        WHERE gp.source = 'REAL'
    ",
        account_key("gp")
    )
}

const BATCHED_IMPORTS_BASE: &str = "
        SELECT vdi.source AS source,
               vdi.import_id AS import_id,
               vdi.date AS import_date,
               vdi.global_position_id AS gp_id
        FROM virtual_data_imports vdi
        WHERE vdi.source = 'MANUAL'
          AND (vdi.feature = 'POSITION' OR vdi.feature IS NULL)
    ";

const ASSET_VALUATIONS_BASE: &str = "
        SELECT global_position_id,
               'STOCK_ETF' AS product_type,
               COALESCE(NULLIF(isin, ''), NULLIF(ticker, ''), name) AS asset_key,
               NULL AS portfolio_name,
               type AS equity_type,
               currency,
               market_value,
               shares AS quantity,
               NULL AS quantity_unit,
               NULL AS commodity_type,
               NULL AS weight,
               NULL AS weight_unit,
               initial_investment AS cost_basis,
               NULL AS interest_rate,
               NULL AS start_date,
               NULL AS maturity,
               NULL AS extended_maturity,
               NULL AS extended_interest_rate,
             NULL AS late_interest_rate,
             NULL AS wallet_id
        FROM stock_positions
        UNION ALL
         SELECT f.global_position_id,
               'FUND' AS product_type,
             COALESCE(NULLIF(f.isin, ''), f.name) AS asset_key,
             p.name AS portfolio_name,
             NULL AS equity_type,
             f.currency,
             f.market_value,
             f.shares AS quantity,
               NULL AS quantity_unit,
               NULL AS commodity_type,
               NULL AS weight,
               NULL AS weight_unit,
             f.initial_investment AS cost_basis,
               NULL AS interest_rate,
               NULL AS start_date,
               NULL AS maturity,
               NULL AS extended_maturity,
               NULL AS extended_interest_rate,
               NULL AS late_interest_rate,
               NULL AS wallet_id
         FROM fund_positions f
             LEFT JOIN fund_portfolios p ON p.id = f.portfolio_id
        UNION ALL
        SELECT p.global_position_id,
               'CRYPTO' AS product_type,
               COALESCE(NULLIF(p.contract_address, ''), NULLIF(p.symbol, ''), p.name) AS asset_key,
               NULL AS portfolio_name,
               NULL AS equity_type,
               p.currency,
               p.market_value,
               p.amount AS quantity,
               NULL AS quantity_unit,
               NULL AS commodity_type,
               NULL AS weight,
               NULL AS weight_unit,
               i.initial_investment AS cost_basis,
               NULL AS interest_rate,
               NULL AS start_date,
               NULL AS maturity,
               NULL AS extended_maturity,
               NULL AS extended_interest_rate,
             NULL AS late_interest_rate,
             p.wallet_id
        FROM crypto_currency_positions p
            LEFT JOIN crypto_currency_initial_investments i
                ON p.id = i.crypto_currency_position
        UNION ALL
        SELECT global_position_id,
               'COMMODITY' AS product_type,
                             type || ':' || COALESCE(NULLIF(name, ''), type) AS asset_key,
               NULL AS portfolio_name,
               NULL AS equity_type,
               currency,
               market_value,
               amount AS quantity,
                             unit AS quantity_unit,
                             type AS commodity_type,
                             amount AS weight,
                             unit AS weight_unit,
               initial_investment AS cost_basis,
               NULL AS interest_rate,
               NULL AS start_date,
               NULL AS maturity,
               NULL AS extended_maturity,
               NULL AS extended_interest_rate,
             NULL AS late_interest_rate,
             NULL AS wallet_id
        FROM commodity_positions
        UNION ALL
        SELECT global_position_id,
               'DEPOSIT' AS product_type,
                             'DEPOSIT:' || substr(creation, 1, 10) || ':' || maturity || ':' || amount || ':' || currency AS asset_key,
               NULL AS portfolio_name,
               NULL AS equity_type,
               currency,
               amount AS market_value,
               NULL AS quantity,
               NULL AS quantity_unit,
                             NULL AS commodity_type,
                             NULL AS weight,
                             NULL AS weight_unit,
               amount AS cost_basis,
               interest_rate,
               creation AS start_date,
               maturity,
               NULL AS extended_maturity,
               NULL AS extended_interest_rate,
             NULL AS late_interest_rate,
             NULL AS wallet_id
        FROM deposit_positions
        UNION ALL
        SELECT global_position_id,
               'FACTORING' AS product_type,
               name AS asset_key,
               NULL AS portfolio_name,
               NULL AS equity_type,
               currency,
               amount AS market_value,
               NULL AS quantity,
               NULL AS quantity_unit,
               NULL AS commodity_type,
               NULL AS weight,
               NULL AS weight_unit,
               amount AS cost_basis,
               interest_rate,
               start AS start_date,
               maturity,
               NULL AS extended_maturity,
               NULL AS extended_interest_rate,
             late_interest_rate,
             NULL AS wallet_id
        FROM factoring_positions
        UNION ALL
        SELECT global_position_id,
               'REAL_ESTATE_CF' AS product_type,
               name AS asset_key,
               NULL AS portfolio_name,
               NULL AS equity_type,
               currency,
               pending_amount AS market_value,
               NULL AS quantity,
               NULL AS quantity_unit,
               NULL AS commodity_type,
               NULL AS weight,
               NULL AS weight_unit,
               pending_amount AS cost_basis,
               interest_rate,
               start AS start_date,
               maturity,
               extended_maturity,
               extended_interest_rate,
             NULL AS late_interest_rate,
             NULL AS wallet_id
        FROM real_estate_cf_positions
    ";

/// `GainsTimelineQueries.GET_FLOWS_BASE`.
fn flows_base() -> String {
    let it = account_key("it");
    let dgp = account_key("dgp");
    let gp = account_key("gp");
    format!(
        "
        SELECT it.entity_id,
               {it} AS ea_key,
               it.source,
               it.product_type,
               it.type,
               it.date,
               it.name AS asset_name,
               it.amount,
               it.price,
               it.currency,
               it.shares AS quantity,
               it.split_ratio,
               it.net_amount,
               COALESCE(it.fees, '0') AS fees,
               COALESCE(it.retentions, '0') AS retentions,
               CASE
                   WHEN it.product_type = 'STOCK_ETF' THEN
                       COALESCE(NULLIF(it.isin, ''), NULLIF(it.ticker, ''), it.name)
                   WHEN it.product_type = 'FUND' THEN
                       COALESCE(NULLIF(it.isin, ''), it.name)
                   WHEN it.product_type = 'CRYPTO' THEN
                       COALESCE(NULLIF(it.asset_contract_address, ''), NULLIF(it.ticker, ''), it.name)
                   WHEN it.product_type = 'DEPOSIT' THEN (
                       SELECT 'DEPOSIT:' || substr(d.creation, 1, 10) || ':' || d.maturity || ':' || d.amount || ':' || d.currency
                       FROM deposit_positions d
                           JOIN global_positions dgp ON dgp.id = d.global_position_id
                       WHERE dgp.entity_id = it.entity_id
                                                 AND {dgp} = {it}
                         AND d.currency = it.currency
                         AND (
                             (
                                 it.type = 'INVESTMENT'
                                 AND substr(d.creation, 1, 10) = substr(it.date, 1, 10)
                             )
                             OR (
                                 it.type = 'REPAYMENT'
                                 AND d.maturity = substr(it.date, 1, 10)
                             )
                             OR (
                                 it.type = 'INTEREST'
                                 AND d.maturity = substr(it.date, 1, 10)
                             )
                         )
                                               ORDER BY dgp.date ASC
                       LIMIT 1
                   )
                   ELSE it.name
               END AS asset_key,
               CASE
                   WHEN it.product_type = 'FUND' THEN COALESCE(
                       NULLIF(it.portfolio_name, ''),
                       (
                           SELECT p.name
                           FROM fund_positions f
                               JOIN global_positions gp ON gp.id = f.global_position_id
                               LEFT JOIN fund_portfolios p ON p.id = f.portfolio_id
                           WHERE gp.entity_id = it.entity_id
                                                         AND {gp} = {it}
                             AND gp.source = it.source
                             AND f.currency = it.currency
                             AND COALESCE(NULLIF(f.isin, ''), f.name) = COALESCE(NULLIF(it.isin, ''), it.name)
                             AND gp.date >= it.date
                           GROUP BY gp.date
                           HAVING COUNT(DISTINCT COALESCE(p.name, '')) = 1
                           ORDER BY gp.date ASC
                           LIMIT 1
                       ),
                       (
                           SELECT p.name
                           FROM fund_positions f
                               JOIN global_positions gp ON gp.id = f.global_position_id
                               LEFT JOIN fund_portfolios p ON p.id = f.portfolio_id
                           WHERE gp.entity_id = it.entity_id
                                                         AND {gp} = {it}
                             AND gp.source = it.source
                             AND f.currency = it.currency
                             AND COALESCE(NULLIF(f.isin, ''), f.name) = COALESCE(NULLIF(it.isin, ''), it.name)
                             AND gp.date < it.date
                           GROUP BY gp.date
                           HAVING COUNT(DISTINCT COALESCE(p.name, '')) = 1
                           ORDER BY gp.date DESC
                           LIMIT 1
                       )
                   )
               END AS portfolio_name,
               CASE
                   WHEN it.product_type = 'STOCK_ETF' THEN COALESCE(
                       CASE
                           WHEN it.product_subtype IN ('STOCK', 'ETF') THEN it.product_subtype
                       END,
                       (
                           SELECT CASE
                               WHEN s.type IN ('STOCK', 'ETF') THEN s.type
                           END
                           FROM stock_positions s
                               JOIN global_positions gp ON gp.id = s.global_position_id
                           WHERE gp.entity_id = it.entity_id
                                                         AND {gp} = {it}
                             AND gp.source = it.source
                             AND COALESCE(NULLIF(s.isin, ''), NULLIF(s.ticker, ''), s.name) = COALESCE(NULLIF(it.isin, ''), NULLIF(it.ticker, ''), it.name)
                                                         AND gp.date >= it.date
                                                     ORDER BY gp.date ASC
                                                     LIMIT 1
                                             ),
                                             (
                                                     SELECT CASE
                                                             WHEN s.type IN ('STOCK', 'ETF') THEN s.type
                                                     END
                                                     FROM stock_positions s
                                                             JOIN global_positions gp ON gp.id = s.global_position_id
                                                     WHERE gp.entity_id = it.entity_id
                                                         AND {gp} = {it}
                                                         AND gp.source = it.source
                                                         AND COALESCE(NULLIF(s.isin, ''), NULLIF(s.ticker, ''), s.name) = COALESCE(NULLIF(it.isin, ''), NULLIF(it.ticker, ''), it.name)
                                                     ORDER BY gp.date DESC
                           LIMIT 1
                       )
                   )
               END AS equity_type
        FROM investment_transactions it
    "
    )
}

const SPLIT_RATIOS_BASE: &str = "
        SELECT it.product_type,
               it.date,
               it.split_ratio,
               CASE
                   WHEN it.product_type = 'STOCK_ETF' THEN
                       COALESCE(NULLIF(it.isin, ''), NULLIF(it.ticker, ''), it.name)
                   WHEN it.product_type = 'FUND' THEN
                       COALESCE(NULLIF(it.isin, ''), it.name)
               END AS asset_key
        FROM investment_transactions it
        WHERE it.type = 'SPLIT'
          AND it.split_ratio IS NOT NULL
    ";

/// `GainsTimelineQueries.GET_SETTLEMENTS_BASE`.
fn settlements_base() -> String {
    format!(
        "
        SELECT h.entity_id,
               {} AS ea_key,
               h.source,
               h.product_type,
               h.name AS asset_key,
               COALESCE(h.effective_maturity, h.last_tx_date) AS date,
               h.currency,
               COALESCE(
                   h.returned,
                   COALESCE(h.repaid, '0') + COALESCE(h.interests, '0')
               ) - COALESCE(h.fees, '0') - COALESCE(h.retentions, '0') AS net_proceeds
        FROM investment_historic h
        WHERE h.state IN ('COMPLETED', 'DEFAULTED')
          AND NOT EXISTS (
              SELECT 1
              FROM investment_historic_txs ht
                  JOIN investment_transactions it ON it.id = ht.tx_id
              WHERE ht.historic_entry_id = h.id
                AND (
                    it.type IN ('REPAYMENT', 'INTEREST')
                    OR it.ref LIKE 'manual-settlement-%'
                )
          )
    ",
        account_key("h")
    )
}

/// A row of an import of manual data: source, import id, date, position id.
type ImportRow = (String, String, String, Option<String>);

fn placeholders(count: usize) -> String {
    vec!["?"; count].join(", ")
}

fn texts<'a>(values: impl IntoIterator<Item = &'a str>) -> Vec<Value> {
    values
        .into_iter()
        .map(|value| Value::Text(value.to_owned()))
        .collect()
}

/// `_holder`: the account of an entity, or the source of a row without one.
fn holder(entity_id: &str, account: &str, source: &str) -> String {
    if entity_id.is_empty() {
        return source.to_owned();
    }
    format!("{entity_id}|{account}")
}

/// `sorted({asset.product_type.value for asset in assets})`, optionally only of
/// some types.
fn product_types(assets: &[GainsAssetFilter], only: Option<&[ProductType]>) -> Vec<&'static str> {
    let mut types: Vec<&'static str> = assets
        .iter()
        .map(|asset| asset.product_type)
        .filter(|product_type| only.is_none_or(|only| only.contains(product_type)))
        .map(ProductType::as_str)
        .collect();
    types.sort_unstable();
    types.dedup();
    types
}

/// `_selected_crypto_wallet_ids`: the wallets every crypto filter names, or
/// `None` when some crypto filter names none.
fn selected_wallets(assets: &[GainsAssetFilter]) -> Option<Vec<Uuid>> {
    let crypto: Vec<&GainsAssetFilter> = assets
        .iter()
        .filter(|asset| asset.product_type == ProductType::Crypto)
        .collect();
    if crypto.is_empty() || crypto.iter().any(|asset| asset.wallet_ids.is_empty()) {
        return None;
    }
    Some(
        crypto
            .iter()
            .flat_map(|asset| asset.wallet_ids.iter().copied())
            .collect(),
    )
}

/// `_sum_optional`.
fn sum_optional(
    previous: Option<Dezimal>,
    current: Option<Dezimal>,
) -> Result<Option<Dezimal>, ReadError> {
    Ok(match (previous, current) {
        (None, current) => current,
        (previous, None) => previous,
        (Some(previous), Some(current)) => Some(
            (previous + current)
                .value()
                .map_err(|_| unreadable("an amount"))?,
        ),
    })
}

/// `_merge_market_asset_valuations`: one valuation per stock, fund or crypto
/// asset of a snapshot, after the others.
fn merge_market_valuations(
    valuations: Vec<AssetValuation>,
) -> Result<Vec<AssetValuation>, ReadError> {
    type MergeKey = (
        ProductType,
        String,
        String,
        Option<String>,
        Option<EquityType>,
        Option<Uuid>,
    );
    let mut merged: IndexMap<MergeKey, AssetValuation> = IndexMap::new();
    let mut remaining = Vec::new();
    for valuation in valuations {
        if !matches!(
            valuation.product_type,
            ProductType::StockEtf | ProductType::Fund | ProductType::Crypto
        ) {
            remaining.push(valuation);
            continue;
        }
        let key = (
            valuation.product_type,
            valuation.asset_key.clone(),
            valuation.currency.clone(),
            valuation.portfolio_name.clone(),
            valuation.equity_type,
            valuation.wallet_id,
        );
        match merged.get_mut(&key) {
            None => {
                merged.insert(key, valuation);
            }
            Some(previous) => {
                previous.market_value = (previous.market_value + valuation.market_value)
                    .value()
                    .map_err(|_| unreadable("market_value"))?;
                previous.quantity = sum_optional(previous.quantity, valuation.quantity)?;
                previous.cost_basis = sum_optional(previous.cost_basis, valuation.cost_basis)?;
            }
        }
    }
    remaining.extend(merged.into_values());
    Ok(remaining)
}

/// `GainsTimelineSQLRepository`, for one request on the database a login opened.
#[derive(Debug)]
pub struct GainsTimelineRepository<'a> {
    database: &'a Database,
    time_zone: &'a TimeZone,
}

impl<'a> GainsTimelineRepository<'a> {
    pub fn new(database: &'a Database, time_zone: &'a TimeZone) -> Self {
        GainsTimelineRepository {
            database,
            time_zone,
        }
    }

    /// `_parse_datetime(text)`.
    fn moment(&self, text: &str, name: &str) -> Result<Moment, ReadError> {
        let parsed = DateTime::from_isoformat(text).map_err(|_| unreadable(name))?;
        let (instant, date) = parsed
            .local_instant(self.time_zone)
            .ok_or_else(|| unreadable(name))?;
        Ok(Moment { instant, date })
    }

    /// `_parse_date(value)`: the local date of a truthy text.
    fn local_date(&self, columns: &Columns<'_, '_>, name: &str) -> Result<Option<Date>, ReadError> {
        columns
            .truthy_text(name)?
            .map(|text| self.moment(text, name).map(|moment| moment.date))
            .transpose()
    }

    fn rows<T>(
        &self,
        sql: &str,
        values: &[Value],
        mut map: impl FnMut(Columns<'_, '_>) -> Result<Option<T>, ReadError>,
    ) -> Result<Vec<T>, ReadError> {
        let mut statement = self.database.connection.prepare(sql).map_err(sqlite)?;
        let mut rows = statement
            .query(rusqlite::params_from_iter(values.iter()))
            .map_err(sqlite)?;
        let mut mapped = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            if let Some(value) = map(Columns::new(row))? {
                mapped.push(value);
            }
        }
        Ok(mapped)
    }

    /// `_load_real_snapshots`, by position id in the order of their dates.
    fn real_snapshots(
        &self,
        entity_ids: &[String],
        from_date: Option<Date>,
    ) -> Result<IndexMap<String, AssetSnapshot>, ReadError> {
        let mut sql = format!(
            "{} AND gp.entity_id IN ({})",
            real_snapshots_base(),
            placeholders(entity_ids.len())
        );
        let mut values = texts(entity_ids.iter().map(String::as_str));
        if let Some(from) = from_date {
            let boundary = format!("{from}T00:00:00");
            sql.push_str(
                " AND (gp.date >= ? OR gp.date = (SELECT MAX(g2.date) FROM global_positions g2 WHERE g2.source = 'REAL' AND g2.entity_id = gp.entity_id AND COALESCE(g2.entity_account_id, '') = COALESCE(gp.entity_account_id, '') AND g2.date < ?))",
            );
            values.push(Value::Text(boundary.clone()));
            values.push(Value::Text(boundary));
        }
        sql.push_str(" ORDER BY gp.date ASC");
        let rows = self.rows(&sql, &values, |columns| {
            let id = columns.required_string("id")?;
            let entity_id = columns.required_text("entity_id")?;
            let account = account_text(&columns, "ea_key")?;
            let source = columns.required_text("source")?;
            Ok(Some((
                id,
                AssetSnapshot {
                    holder: holder(entity_id, &account, source),
                    moment: self.moment(columns.required_text("date")?, "date")?,
                    valuations: Vec::new(),
                    holder_deleted_at: self.local_date(&columns, "deleted_at")?,
                },
            )))
        })?;
        Ok(rows.into_iter().collect())
    }

    /// `_load_batched_import_rows`: (source, import id, date, position id).
    fn import_rows(&self, entity_ids: &[String]) -> Result<Vec<ImportRow>, ReadError> {
        let sql = format!(
            "{BATCHED_IMPORTS_BASE} AND (vdi.entity_id IS NULL OR vdi.entity_id IN ({}))",
            placeholders(entity_ids.len())
        );
        self.rows(
            &sql,
            &texts(entity_ids.iter().map(String::as_str)),
            |columns| {
                Ok(Some((
                    columns.required_string("source")?,
                    columns.required_string("import_id")?,
                    columns.required_string("import_date")?,
                    columns.string("gp_id")?,
                )))
            },
        )
    }

    /// `_load_valuations`: the valuations of the positions, merged per position.
    fn valuations(
        &self,
        position_ids: &[String],
        assets: &[GainsAssetFilter],
    ) -> Result<IndexMap<String, Vec<AssetValuation>>, ReadError> {
        let types = product_types(assets, None);
        let wallets = selected_wallets(assets);
        let sql = format!(
            "SELECT * FROM ({ASSET_VALUATIONS_BASE}) WHERE global_position_id IN ({}) AND product_type IN ({})",
            placeholders(position_ids.len()),
            placeholders(types.len())
        );
        let mut values = texts(position_ids.iter().map(String::as_str));
        values.extend(texts(types.iter().copied()));
        let rows = self.rows(&sql, &values, |columns| {
            if columns.is_null("market_value")? {
                return Ok(None);
            }
            let Some(asset_key) = columns.truthy_text("asset_key")? else {
                return Ok(None);
            };
            let product_type: ProductType = columns.enumeration("product_type")?;
            let wallet_id = match (&wallets, product_type) {
                (Some(_), ProductType::Crypto) => columns
                    .truthy_text("wallet_id")?
                    .map(|text| parse_uuid(text, "wallet_id"))
                    .transpose()?,
                _ => None,
            };
            if let Some(wallets) = &wallets
                && product_type == ProductType::Crypto
                && !wallet_id.is_some_and(|wallet| wallets.contains(&wallet))
            {
                return Ok(None);
            }
            let quantity = match columns.optional_amount("quantity")? {
                None => None,
                Some(quantity) if product_type == ProductType::Commodity => {
                    let unit: WeightUnit = columns.enumeration("quantity_unit")?;
                    Some(to_troy_ounces(quantity, unit).map_err(|_| unreadable("quantity"))?)
                }
                Some(quantity) => Some(quantity),
            };
            let mut valuation = AssetValuation::new(
                product_type,
                asset_key.to_owned(),
                columns.required_string("currency")?,
                columns.amount("market_value")?,
            );
            valuation.portfolio_name = columns.truthy_text("portfolio_name")?.map(str::to_owned);
            valuation.equity_type = columns.truthy_enumeration("equity_type")?;
            valuation.quantity = quantity;
            valuation.cost_basis = columns.optional_amount("cost_basis")?;
            valuation.interest_rate = columns.optional_amount("interest_rate")?;
            valuation.start_date = self.local_date(&columns, "start_date")?;
            valuation.maturity = self.local_date(&columns, "maturity")?;
            valuation.extended_maturity = self.local_date(&columns, "extended_maturity")?;
            valuation.extended_interest_rate = columns.optional_amount("extended_interest_rate")?;
            valuation.late_interest_rate = columns.optional_amount("late_interest_rate")?;
            valuation.commodity_type = optional_enum::<CommodityType>(&columns, "commodity_type")?;
            valuation.weight = columns.optional_amount("weight")?;
            valuation.weight_unit = optional_enum::<WeightUnit>(&columns, "weight_unit")?;
            valuation.wallet_id = wallet_id;
            Ok(Some((
                columns.required_string("global_position_id")?,
                valuation,
            )))
        })?;
        let mut by_position: IndexMap<String, Vec<AssetValuation>> = IndexMap::new();
        for (position_id, valuation) in rows {
            by_position.entry(position_id).or_default().push(valuation);
        }
        by_position
            .into_iter()
            .map(|(id, valuations)| Ok((id, merge_market_valuations(valuations)?)))
            .collect()
    }
}

/// `SomeEnum(row[name]) if row[name] is not None else None`.
fn optional_enum<E: StrEnum>(
    columns: &Columns<'_, '_>,
    name: &str,
) -> Result<Option<E>, ReadError> {
    columns
        .text(name)?
        .map(|text| E::from_value(text).ok_or_else(|| unreadable(name)))
        .transpose()
}

/// The account key of a row, which the query gives as a text; an id stored as a
/// number would be formatted differently by Python.
fn account_text(columns: &Columns<'_, '_>, name: &str) -> Result<String, ReadError> {
    Ok(columns.required_text(name)?.to_owned())
}

/// `Dezimal(value)` of the number SQLite computes for the net proceeds: an
/// integer exactly, a float as `Decimal(str(float))`.
fn computed_amount(value: ValueRef<'_>, name: &str) -> Result<Dezimal, ReadError> {
    match value {
        ValueRef::Integer(integer) => Ok(Dezimal::from(integer)),
        ValueRef::Real(real) if real.is_finite() => parse_amount(&format!("{real:e}"), name),
        ValueRef::Text(bytes) => parse_amount(
            std::str::from_utf8(bytes).map_err(|_| unreadable(name))?,
            name,
        ),
        _ => Err(unreadable(name)),
    }
}

impl GainsTimelinePort for GainsTimelineRepository<'_> {
    fn get_asset_snapshots(
        &self,
        assets: &[GainsAssetFilter],
        entity_ids: &[String],
        from_date: Option<Date>,
    ) -> Result<Vec<AssetSnapshot>, ReadError> {
        if entity_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut real = self.real_snapshots(entity_ids, from_date)?;
        let imports = self.import_rows(entity_ids)?;
        let mut position_ids: Vec<String> = real.keys().cloned().collect();
        for (_, _, _, position_id) in &imports {
            if let Some(position_id) = position_id
                && !position_ids.contains(position_id)
            {
                position_ids.push(position_id.clone());
            }
        }
        if position_ids.is_empty() {
            return Ok(Vec::new());
        }
        let valuations = self.valuations(&position_ids, assets)?;
        for (position_id, snapshot) in real.iter_mut() {
            snapshot.valuations = valuations.get(position_id).cloned().unwrap_or_default();
        }
        // `_build_batched_snapshots`: one snapshot per import of manual data.
        let mut by_import: IndexMap<String, (String, String, Vec<String>)> = IndexMap::new();
        for (source, import_id, date, position_id) in imports {
            let entry = by_import
                .entry(import_id)
                .or_insert_with(|| (source, date, Vec::new()));
            if let Some(position_id) = position_id {
                entry.2.push(position_id);
            }
        }
        let mut snapshots: Vec<AssetSnapshot> = real.into_values().collect();
        for (source, date, position_ids) in by_import.into_values() {
            let mut values = Vec::new();
            for position_id in &position_ids {
                values.extend(valuations.get(position_id).cloned().unwrap_or_default());
            }
            snapshots.push(AssetSnapshot {
                holder: source,
                moment: self.moment(&date, "import_date")?,
                valuations: values,
                holder_deleted_at: None,
            });
        }
        for snapshot in &mut snapshots {
            snapshot.valuations =
                merge_market_valuations(std::mem::take(&mut snapshot.valuations))?;
        }
        Ok(snapshots)
    }

    fn get_flows(
        &self,
        assets: &[GainsAssetFilter],
        entity_ids: &[String],
    ) -> Result<Vec<GainsFlow>, ReadError> {
        let types = product_types(assets, None);
        let wallets_selected = selected_wallets(assets).is_some();
        if types.is_empty() || entity_ids.is_empty() {
            return Ok(Vec::new());
        }
        let sql = format!(
            "{} WHERE it.product_type IN ({}) AND it.entity_id IN ({}) ORDER BY it.date ASC",
            flows_base(),
            placeholders(types.len()),
            placeholders(entity_ids.len())
        );
        let mut values = texts(types.iter().copied());
        values.extend(texts(entity_ids.iter().map(String::as_str)));
        let flows = self.rows(&sql, &values, |columns| {
            let Some(asset_key) = columns.truthy_text("asset_key")? else {
                return Ok(None);
            };
            if wallets_selected
                && columns.text("product_type")? == Some(ProductType::Crypto.as_str())
            {
                return Ok(None);
            }
            Ok(Some(GainsFlow {
                holder: holder(
                    columns.required_text("entity_id")?,
                    &account_text(&columns, "ea_key")?,
                    columns.text("source")?.unwrap_or_default(),
                ),
                product_type: columns.enumeration("product_type")?,
                asset_key: asset_key.to_owned(),
                moment: self.moment(columns.required_text("date")?, "date")?,
                amount: columns.amount("amount")?,
                currency: columns.required_string("currency")?,
                portfolio_name: columns.truthy_text("portfolio_name")?.map(str::to_owned),
                equity_type: columns.truthy_enumeration("equity_type")?,
                quantity: columns.optional_amount("quantity")?,
                price: columns.optional_amount("price")?,
                split_ratio: columns.optional_amount("split_ratio")?,
                net_amount: columns.optional_amount("net_amount")?,
                fees: columns.amount("fees")?,
                retentions: columns.amount("retentions")?,
                transaction_type: Some(columns.enumeration::<TxType>("type")?),
                wallet_id: None,
                name: columns.truthy_text("asset_name")?.map(str::to_owned),
                related_portfolios: Vec::new(),
            }))
        })?;
        Ok(deduplicate_factoring_flows(flows))
    }

    fn get_split_ratios(&self, assets: &[GainsAssetFilter]) -> Result<Vec<GainsSplit>, ReadError> {
        let types = product_types(assets, Some(&[ProductType::StockEtf, ProductType::Fund]));
        if types.is_empty() {
            return Ok(Vec::new());
        }
        let sql = format!(
            "{SPLIT_RATIOS_BASE} AND it.product_type IN ({}) ORDER BY it.date ASC",
            placeholders(types.len())
        );
        self.rows(&sql, &texts(types.iter().copied()), |columns| {
            let Some(asset_key) = columns.truthy_text("asset_key")? else {
                return Ok(None);
            };
            Ok(Some(GainsSplit {
                product_type: columns.enumeration("product_type")?,
                asset_key: asset_key.to_owned(),
                day: self.moment(columns.required_text("date")?, "date")?.date,
                ratio: columns.amount("split_ratio")?,
            }))
        })
    }

    fn get_settlements(
        &self,
        assets: &[GainsAssetFilter],
        entity_ids: &[String],
    ) -> Result<Vec<GainsSettlement>, ReadError> {
        let types = product_types(
            assets,
            Some(&[ProductType::Factoring, ProductType::RealEstateCf]),
        );
        if types.is_empty() || entity_ids.is_empty() {
            return Ok(Vec::new());
        }
        let sql = format!(
            "{} AND h.product_type IN ({}) AND h.entity_id IN ({}) ORDER BY date ASC",
            settlements_base(),
            placeholders(types.len()),
            placeholders(entity_ids.len())
        );
        let mut values = texts(types.iter().copied());
        values.extend(texts(entity_ids.iter().map(String::as_str)));
        self.rows(&sql, &values, |columns| {
            let (Some(asset_key), Some(date)) = (
                columns.truthy_text("asset_key")?,
                columns.truthy_text("date")?,
            ) else {
                return Ok(None);
            };
            Ok(Some(GainsSettlement {
                holder: holder(
                    columns.required_text("entity_id")?,
                    &account_text(&columns, "ea_key")?,
                    columns.text("source")?.unwrap_or_default(),
                ),
                product_type: columns.enumeration("product_type")?,
                asset_key: asset_key.to_owned(),
                moment: self.moment(date, "date")?,
                net_proceeds: computed_amount(columns.value("net_proceeds")?, "net_proceeds")?,
                currency: columns.required_string("currency")?,
            }))
        })
    }
}

/// `_deduplicate_factoring_flows`: factoring legs of an account reported twice
/// count once.
fn deduplicate_factoring_flows(flows: Vec<GainsFlow>) -> Vec<GainsFlow> {
    type Fingerprint = (
        String,
        String,
        i128,
        Option<TxType>,
        Dezimal,
        String,
        Option<Dezimal>,
        Option<Dezimal>,
        Dezimal,
        Dezimal,
    );
    let mut seen: HashSet<Fingerprint> = HashSet::new();
    let mut unique = Vec::with_capacity(flows.len());
    for flow in flows {
        if flow.product_type != ProductType::Factoring || !flow.holder.contains('|') {
            unique.push(flow);
            continue;
        }
        let fingerprint = (
            flow.holder.clone(),
            flow.asset_key.clone(),
            flow.moment.instant,
            flow.transaction_type,
            flow.amount,
            flow.currency.clone(),
            flow.quantity,
            flow.net_amount,
            flow.fees,
            flow.retentions,
        );
        if seen.insert(fingerprint) {
            unique.push(flow);
        }
    }
    unique
}
