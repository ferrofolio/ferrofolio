// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/infrastructure/repository/networth_timeline`: the stored
//! points, the outstanding of linked mortgages, the position snapshots the points
//! are computed from, and the writes of the points and their memoization state.

use std::collections::HashMap;

use core_app::ports::{NetworthTimelinePort, NetworthTimelineStore, ReadError};
use core_domain::Dezimal;
use core_domain::dates::Date;
use core_domain::networth_timeline::{
    HoldingValuation, MortgageValuation, NetworthTimelinePoint, NetworthTimelineState,
    PositionSnapshot,
};
use indexmap::IndexMap;
use rusqlite::types::Value;
use serde_json::Value as Json;

use crate::Database;
use crate::columns::{Columns, parse_amount, sqlite, unreadable};
use crate::pyjson::{PyJson, dumps};
use crate::read::iso_date;
use crate::write::failed;

const GET_POINTS_BASE: &str = "
        SELECT date, currency, total, breakdown
        FROM networth_timeline_points
    ";

const GET_MORTGAGE_VALUATIONS: &str = "
        SELECT gp.date AS date,
               lp.hash AS loan_ref,
               lp.principal_outstanding AS outstanding,
               lp.currency AS currency,
               lp.creation AS origination
        FROM loan_positions lp
            JOIN global_positions gp ON lp.global_position_id = gp.id
        WHERE lp.hash IN ({placeholders})
        ORDER BY gp.date ASC
    ";

/// `NetworthTimelineSQLRepository`, the reading half.
#[derive(Debug)]
pub struct NetworthTimelineRepository<'a> {
    database: &'a Database,
}

impl<'a> NetworthTimelineRepository<'a> {
    pub fn new(database: &'a Database) -> Self {
        NetworthTimelineRepository { database }
    }
}

/// `{k: Dezimal(v) for k, v in json.loads(breakdown).items()}` for the values
/// the writer stores, text of a `Dezimal` (and integers, which Python reads
/// exactly); anything else is left to Python.
fn breakdown(text: &str) -> Result<IndexMap<String, Dezimal>, ReadError> {
    let name = "breakdown";
    if text.is_empty() {
        return Ok(IndexMap::new());
    }
    let Json::Object(fields) = serde_json::from_str::<Json>(text).map_err(|_| unreadable(name))?
    else {
        return Err(unreadable(name));
    };
    let mut values = IndexMap::new();
    for (key, value) in fields {
        let amount = match &value {
            Json::String(text) => parse_amount(text, name)?,
            Json::Number(number) if number.is_i64() || number.is_u64() => {
                parse_amount(&number.to_string(), name)?
            }
            _ => return Err(unreadable(name)),
        };
        values.insert(key, amount);
    }
    Ok(values)
}

impl NetworthTimelinePort for NetworthTimelineRepository<'_> {
    fn get_points(
        &self,
        from_date: Option<Date>,
        to_date: Option<Date>,
    ) -> Result<Vec<NetworthTimelinePoint>, ReadError> {
        let mut sql = GET_POINTS_BASE.to_owned();
        let mut conditions = Vec::new();
        let mut values = Vec::new();
        if let Some(from) = from_date {
            conditions.push("date >= ?");
            values.push(Value::Text(from.to_string()));
        }
        if let Some(to) = to_date {
            conditions.push("date <= ?");
            values.push(Value::Text(to.to_string()));
        }
        if !conditions.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&conditions.join(" AND "));
        }
        sql.push_str(" ORDER BY date ASC");
        let mut statement = self.database.connection.prepare(&sql).map_err(sqlite)?;
        let mut rows = statement
            .query(rusqlite::params_from_iter(values.iter()))
            .map_err(sqlite)?;
        let mut points = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            let columns = Columns::new(row);
            // the breakdown first, as Python reads it before the date
            let parts = breakdown(columns.text("breakdown")?.unwrap_or_default())?;
            let date = columns.required_text("date")?;
            points.push(NetworthTimelinePoint {
                date: iso_date(date).ok_or_else(|| unreadable("date"))?,
                total: columns.amount("total")?,
                breakdown: parts,
            });
        }
        Ok(points)
    }

    fn get_mortgage_valuations(
        &self,
        loan_refs: &[String],
    ) -> Result<Vec<MortgageValuation>, ReadError> {
        if loan_refs.is_empty() {
            return Ok(Vec::new());
        }
        let sql = GET_MORTGAGE_VALUATIONS
            .replace("{placeholders}", &vec!["?"; loan_refs.len()].join(", "));
        let values: Vec<Value> = loan_refs
            .iter()
            .map(|text| Value::Text(text.clone()))
            .collect();
        let mut statement = self.database.connection.prepare(&sql).map_err(sqlite)?;
        let mut rows = statement
            .query(rusqlite::params_from_iter(values.iter()))
            .map_err(sqlite)?;
        let mut valuations = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            let columns = Columns::new(row);
            valuations.push(MortgageValuation {
                loan_ref: columns.required_string("loan_ref")?,
                day: columns.date_of_datetime("date")?,
                outstanding: columns.amount("outstanding")?,
                currency: columns.required_string("currency")?,
                origination: columns.truthy_date_of_datetime("origination")?,
            });
        }
        Ok(valuations)
    }
}

const GET_SNAPSHOTS_BASE: &str = "
        SELECT gp.id, gp.entity_id, COALESCE(gp.entity_account_id, '') AS ea_key,
               gp.source, gp.date, ea.deleted_at
        FROM global_positions gp
            LEFT JOIN entity_accounts ea ON gp.entity_account_id = ea.id
        WHERE gp.source = 'REAL'
    ";

const GET_BATCHED_IMPORTS: &str = "
        SELECT vdi.source AS source,
               vdi.import_id AS import_id,
               vdi.date AS import_date,
               vdi.global_position_id AS gp_id
        FROM virtual_data_imports vdi
        WHERE vdi.source = 'MANUAL'
          AND (vdi.feature = 'POSITION' OR vdi.feature IS NULL)
    ";

const GET_HOLDING_VALUATIONS: &str = "
        SELECT global_position_id, 'ACCOUNT' AS product_type, currency, total AS amount, NULL AS loan_ref,
               NULL AS commodity_type, NULL AS weight, NULL AS weight_unit FROM account_positions
        UNION ALL
        SELECT global_position_id, 'STOCK_ETF', currency, market_value, NULL, NULL, NULL, NULL FROM stock_positions
        UNION ALL
        SELECT global_position_id, 'FUND', currency, market_value, NULL, NULL, NULL, NULL FROM fund_positions
        UNION ALL
        SELECT global_position_id, 'DEPOSIT', currency, amount, NULL, NULL, NULL, NULL FROM deposit_positions
        UNION ALL
        SELECT global_position_id, 'FACTORING', currency, amount, NULL, NULL, NULL, NULL FROM factoring_positions
        UNION ALL
        SELECT global_position_id, 'REAL_ESTATE_CF', currency, pending_amount, NULL, NULL, NULL, NULL FROM real_estate_cf_positions
        UNION ALL
        SELECT global_position_id, 'CROWDLENDING', currency, total, NULL, NULL, NULL, NULL FROM crowdlending_positions
        UNION ALL
        SELECT global_position_id, 'CRYPTO', currency, market_value, NULL, NULL, NULL, NULL FROM crypto_currency_positions
        UNION ALL
        SELECT global_position_id, 'COMMODITY', currency, market_value, NULL, type, amount, unit FROM commodity_positions
        UNION ALL
        SELECT global_position_id, 'DERIVATIVE', currency, market_value, NULL, NULL, NULL, NULL FROM derivative_positions
        UNION ALL
        SELECT global_position_id, 'CARD', currency, used, NULL, NULL, NULL, NULL FROM card_positions WHERE type = 'CREDIT'
        UNION ALL
        SELECT global_position_id, 'LOAN', currency, principal_outstanding, hash, NULL, NULL, NULL FROM loan_positions
        UNION ALL
        SELECT global_position_id, 'CREDIT', currency, drawn_amount, NULL, NULL, NULL, NULL FROM credit_positions
    ";

/// A row of the manual imports: source, import id, date and position id.
type ImportRow = (String, String, String, Option<String>);

/// `_parse_date`: `datetime.fromisoformat(value).date()` of a value that is set.
fn parse_date(columns: Columns<'_, '_>, name: &str) -> Result<Option<Date>, ReadError> {
    columns.truthy_date_of_datetime(name)
}

/// `str(round(value, 2))`.
fn round2(value: Dezimal) -> Result<String, ReadError> {
    value
        .round(2)
        .map(|value| value.to_string())
        .map_err(|_| unreadable("an amount beyond the precision"))
}

impl NetworthTimelineRepository<'_> {
    fn real_snapshots(
        &self,
        excluded: &[String],
    ) -> Result<indexmap::IndexMap<String, PositionSnapshot>, ReadError> {
        let mut sql = GET_SNAPSHOTS_BASE.to_owned();
        if !excluded.is_empty() {
            sql.push_str(&format!(
                " AND gp.entity_id NOT IN ({})",
                vec!["?"; excluded.len()].join(", ")
            ));
        }
        sql.push_str(" ORDER BY gp.date ASC");
        let mut statement = self.database.connection.prepare(&sql).map_err(sqlite)?;
        let mut rows = statement
            .query(rusqlite::params_from_iter(excluded.iter()))
            .map_err(sqlite)?;
        let mut snapshots = indexmap::IndexMap::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            let columns = Columns::new(row);
            let holder = format!(
                "{}|{}|{}",
                columns.required_text("entity_id")?,
                columns.required_text("ea_key")?,
                columns.required_text("source")?
            );
            let snapshot = PositionSnapshot {
                holder,
                moment: columns.datetime("date")?,
                holdings: Vec::new(),
                holder_deleted_at: parse_date(columns, "deleted_at")?,
            };
            // `snapshots[row["id"]] = ...`: a repeated id keeps its first place.
            snapshots.insert(columns.required_string("id")?, snapshot);
        }
        Ok(snapshots)
    }

    /// The rows of the manual imports: source, import id, date and position id.
    fn import_rows(&self, excluded: &[String]) -> Result<Vec<ImportRow>, ReadError> {
        let mut sql = GET_BATCHED_IMPORTS.to_owned();
        if !excluded.is_empty() {
            sql.push_str(&format!(
                " AND (vdi.entity_id IS NULL OR vdi.entity_id NOT IN ({}))",
                vec!["?"; excluded.len()].join(", ")
            ));
        }
        let mut statement = self.database.connection.prepare(&sql).map_err(sqlite)?;
        let mut rows = statement
            .query(rusqlite::params_from_iter(excluded.iter()))
            .map_err(sqlite)?;
        let mut result = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            let columns = Columns::new(row);
            result.push((
                columns.required_string("source")?,
                columns.required_string("import_id")?,
                columns.required_string("import_date")?,
                columns.string("gp_id")?,
            ));
        }
        Ok(result)
    }

    /// `_load_holdings`.
    fn holdings(&self) -> Result<HashMap<String, Vec<HoldingValuation>>, ReadError> {
        let mut statement = self
            .database
            .connection
            .prepare(GET_HOLDING_VALUATIONS)
            .map_err(sqlite)?;
        let mut rows = statement.query([]).map_err(sqlite)?;
        let mut holdings: HashMap<String, Vec<HoldingValuation>> = HashMap::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            let columns = Columns::new(row);
            if columns.is_null("amount")? {
                continue;
            }
            let weight = if columns.is_null("weight")? {
                None
            } else {
                Some(columns.amount("weight")?)
            };
            holdings
                .entry(columns.required_string("global_position_id")?)
                .or_default()
                .push(HoldingValuation {
                    product_type: columns.enumeration("product_type")?,
                    currency: columns.string("currency")?,
                    amount: columns.amount("amount")?,
                    loan_ref: columns.string("loan_ref")?,
                    commodity_type: columns.truthy_enumeration("commodity_type")?,
                    weight,
                    weight_unit: columns.truthy_enumeration("weight_unit")?,
                });
        }
        Ok(holdings)
    }
}

impl NetworthTimelineStore for NetworthTimelineRepository<'_> {
    fn get_state(&self) -> Result<NetworthTimelineState, ReadError> {
        let mut statement = self
            .database
            .connection
            .prepare(
                "
        SELECT inputs_signature, last_computed_date
        FROM networth_timeline_meta
        WHERE id = 1
    ",
            )
            .map_err(sqlite)?;
        let mut rows = statement.query([]).map_err(sqlite)?;
        match rows.next().map_err(sqlite)? {
            Some(row) => {
                let columns = Columns::new(row);
                Ok(NetworthTimelineState {
                    inputs_signature: columns.string("inputs_signature")?,
                    last_computed_date: parse_date(columns, "last_computed_date")?,
                })
            }
            None => Ok(NetworthTimelineState::default()),
        }
    }

    fn get_position_snapshots(
        &self,
        excluded_entity_ids: &[String],
    ) -> Result<Vec<PositionSnapshot>, ReadError> {
        let mut real = self.real_snapshots(excluded_entity_ids)?;
        let import_rows = self.import_rows(excluded_entity_ids)?;
        // `gp_ids`, the real snapshots and the import rows' ids (a `None` of a row
        // without a position counts too), is empty.
        if real.is_empty() && import_rows.is_empty() {
            return Ok(Vec::new());
        }
        let holdings = self.holdings()?;
        for (id, snapshot) in &mut real {
            snapshot.holdings = holdings.get(id).cloned().unwrap_or_default();
        }
        // `_build_batched_snapshots`: one snapshot per import, in the order of its
        // first row, with the date of that row.
        let mut imports: indexmap::IndexMap<String, (String, String, Vec<String>)> =
            indexmap::IndexMap::new();
        for (source, import_id, date, gp_id) in import_rows {
            let entry = imports
                .entry(import_id)
                .or_insert_with(|| (source, date, Vec::new()));
            if let Some(gp_id) = gp_id {
                entry.2.push(gp_id);
            }
        }
        let mut snapshots: Vec<PositionSnapshot> = real.into_values().collect();
        for (source, date, gp_ids) in imports.into_values() {
            let mut entries = Vec::new();
            for gp_id in &gp_ids {
                entries.extend(holdings.get(gp_id).cloned().unwrap_or_default());
            }
            let moment = core_domain::datetime::DateTime::from_isoformat(&date)
                .map_err(|_| unreadable("import_date"))?;
            snapshots.push(PositionSnapshot {
                holder: source,
                moment,
                holdings: entries,
                holder_deleted_at: None,
            });
        }
        Ok(snapshots)
    }

    fn persist(
        &self,
        points: &[NetworthTimelinePoint],
        currency: &str,
        state: &NetworthTimelineState,
        wipe: bool,
    ) -> Result<(), ReadError> {
        if wipe {
            self.database
                .execute("DELETE FROM networth_timeline_points", [])
                .map_err(failed)?;
        }
        for point in points {
            let mut breakdown = Vec::new();
            for (key, value) in &point.breakdown {
                breakdown.push((key.clone(), PyJson::Str(round2(*value)?)));
            }
            self.database
                .execute(
                    "
        INSERT OR REPLACE INTO networth_timeline_points (date, currency, total, breakdown)
        VALUES (?, ?, ?, ?)
    ",
                    [
                        point.date.to_string(),
                        currency.to_owned(),
                        round2(point.total)?,
                        dumps(&PyJson::Object(breakdown)),
                    ],
                )
                .map_err(failed)?;
        }
        self.database
            .execute(
                "
        INSERT OR REPLACE INTO networth_timeline_meta (id, inputs_signature, last_computed_date)
        VALUES (1, ?, ?)
    ",
                rusqlite::params![
                    state.inputs_signature,
                    state.last_computed_date.map(|date| date.to_string())
                ],
            )
            .map_err(failed)?;
        Ok(())
    }
}
