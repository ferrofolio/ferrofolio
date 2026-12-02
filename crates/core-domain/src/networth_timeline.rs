// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/domain/networth_timeline.py`: the stored points, the
//! mortgage valuations, the query, and what the computation of the points reads
//! and keeps (the position snapshots and the memoization state).

use indexmap::IndexMap;

use crate::Dezimal;
use crate::commodity::{CommodityType, WeightUnit};
use crate::dates::Date;
use crate::datetime::DateTime;
use crate::global_position::ProductType;

/// `REAL_ESTATE_BUCKET`.
pub const REAL_ESTATE_BUCKET: &str = "REAL_ESTATE";
/// `REAL_ESTATE_RESIDENCE_BUCKET`.
pub const REAL_ESTATE_RESIDENCE_BUCKET: &str = "REAL_ESTATE_RESIDENCE";

/// `NetworthTimelinePoint`.
#[derive(Debug, Clone, PartialEq)]
pub struct NetworthTimelinePoint {
    pub date: Date,
    pub total: Dezimal,
    pub breakdown: IndexMap<String, Dezimal>,
}

/// `NetworthTimeline`.
#[derive(Debug, Clone, PartialEq)]
pub struct NetworthTimeline {
    pub currency: String,
    pub points: Vec<NetworthTimelinePoint>,
}

/// `NetworthTimelineQuery`; `recalculate`, which no route sets, is left out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworthTimelineQuery {
    pub base_currency: String,
    pub from_date: Option<Date>,
    pub to_date: Option<Date>,
    pub no_calculation: bool,
}

/// `HoldingValuation`: the value of one holding of a snapshot, in its currency.
#[derive(Debug, Clone, PartialEq)]
pub struct HoldingValuation {
    pub product_type: ProductType,
    pub currency: Option<String>,
    pub amount: Dezimal,
    pub loan_ref: Option<String>,
    pub commodity_type: Option<CommodityType>,
    pub weight: Option<Dezimal>,
    pub weight_unit: Option<WeightUnit>,
}

/// `PositionSnapshot`: what one holder held at one time; the latest snapshot on
/// or before a day is its value on that day, until the day the holder was
/// deleted.
#[derive(Debug, Clone, PartialEq)]
pub struct PositionSnapshot {
    pub holder: String,
    pub moment: DateTime,
    pub holdings: Vec<HoldingValuation>,
    pub holder_deleted_at: Option<Date>,
}

/// `NetworthTimelineState`: the memoization state of the stored points.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NetworthTimelineState {
    pub inputs_signature: Option<String>,
    pub last_computed_date: Option<Date>,
}

/// `MortgageValuation`: the outstanding principal of a property-linked mortgage
/// on the day of a position snapshot (`moment.date()`).
#[derive(Debug, Clone, PartialEq)]
pub struct MortgageValuation {
    pub loan_ref: String,
    pub day: Date,
    pub outstanding: Dezimal,
    pub currency: String,
    pub origination: Option<Date>,
}

/// `_CALC_VERSION`.
pub const CALC_VERSION: &str = "3";

/// `GetNetworthTimelineImpl._signature`: the SHA-256 of what changes every
/// stored point, in hex.
///
/// As in Python, the holdings of the snapshots are not part of it: correcting an
/// amount of a past snapshot leaves the points already memoized. Including them
/// would change stored money values, so it waits for a maintainer decision
/// (docs/rust-backend.md, N1).
pub fn signature(
    target_currency: &str,
    excluded_ids: &[String],
    mortgage_refs: &[String],
    snapshots: &[PositionSnapshot],
) -> String {
    use sha2::Digest;
    let mut deleted: Vec<String> = snapshots
        .iter()
        .filter_map(|snapshot| {
            snapshot
                .holder_deleted_at
                .map(|day| format!("{}:{day}", snapshot.holder))
        })
        .collect();
    deleted.sort();
    let mut refs = mortgage_refs.to_vec();
    refs.sort();
    let raw = [
        CALC_VERSION.to_owned(),
        target_currency.to_owned(),
        excluded_ids.join(","),
        refs.join(","),
        deleted.join(","),
    ]
    .join("|");
    sha2::Sha256::digest(raw.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
