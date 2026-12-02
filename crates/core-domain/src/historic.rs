// SPDX-License-Identifier: AGPL-3.0-only

//! The history of finished investments, the part of `ferrofolio/domain/historic.py`
//! that `GET /api/v1/historic` reads.

use crate::Dezimal;
use crate::Uuid;
use crate::dates::Date;
use crate::datetime::DateTime;
use crate::entity::Entity;
use crate::fetch_record::DataSource;
use crate::global_position::ProductType;
use crate::str_enum::str_enum;
use crate::transactions::InvestmentTx;

str_enum! {
    /// `HistoricState`: the states of a finished investment.
    pub enum HistoricState {
        Completed = "COMPLETED",
        Defaulted = "DEFAULTED",
    }
}

/// `FINAL_HISTORIC_STATES`: an entry in one of them is settled.
pub fn is_final_state(state: Option<&str>) -> bool {
    state.is_some_and(|state| HistoricState::from_value(state).is_some())
}

str_enum! {
    /// `HistoricSortBy`.
    #[derive(Default)]
    pub enum HistoricSortBy {
        #[default]
        Maturity = "maturity",
        LastInvestDate = "last_invest_date",
        Invested = "invested",
    }
}

str_enum! {
    /// `HistoricTxDeletion`: which transactions go with a deleted manual entry.
    pub enum HistoricTxDeletion {
        None = "NONE",
        Settlement = "SETTLEMENT",
        All = "ALL",
    }
}

str_enum! {
    /// `SortOrder` of the history.
    #[derive(Default)]
    pub enum SortOrder {
        Asc = "asc",
        #[default]
        Desc = "desc",
    }
}

/// The fields of `BaseHistoricEntry`, which every entry has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaseHistoricEntry {
    pub id: Uuid,
    pub name: String,
    pub invested: Dezimal,
    pub repaid: Option<Dezimal>,
    pub returned: Option<Dezimal>,
    pub currency: String,
    pub last_invest_date: DateTime,
    pub last_tx_date: DateTime,
    pub effective_maturity: Option<DateTime>,
    pub net_return: Option<Dezimal>,
    pub fees: Option<Dezimal>,
    pub retentions: Option<Dezimal>,
    pub interests: Option<Dezimal>,
    pub state: Option<String>,
    pub entity: Entity,
    pub product_type: ProductType,
    pub related_txs: Vec<InvestmentTx>,
    pub entity_account_id: Option<Uuid>,
    pub source: DataSource,
    pub manual_key: Option<String>,
}

/// `FactoringEntry`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactoringEntry {
    pub base: BaseHistoricEntry,
    pub interest_rate: Dezimal,
    pub gross_interest_rate: Dezimal,
    pub maturity: Date,
    pub r#type: String,
}

/// `RealEstateCFEntry`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RealEstateCFEntry {
    pub base: BaseHistoricEntry,
    pub interest_rate: Dezimal,
    pub maturity: Date,
    pub extended_maturity: Option<Date>,
    pub r#type: String,
    pub business_type: String,
}

/// An entry of the history: the repository maps only these two kinds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoricEntry {
    Factoring(FactoringEntry),
    RealEstateCf(RealEstateCFEntry),
}

impl HistoricEntry {
    /// The fields every entry has.
    pub fn base(&self) -> &BaseHistoricEntry {
        match self {
            HistoricEntry::Factoring(entry) => &entry.base,
            HistoricEntry::RealEstateCf(entry) => &entry.base,
        }
    }

    /// The fields every entry has, to fill in the related transactions.
    pub fn base_mut(&mut self) -> &mut BaseHistoricEntry {
        match self {
            HistoricEntry::Factoring(entry) => &mut entry.base,
            HistoricEntry::RealEstateCf(entry) => &mut entry.base,
        }
    }
}

/// `HistoricQueryRequest`, as the route builds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoricQueryRequest {
    pub entities: Option<Vec<Uuid>>,
    pub excluded_entities: Option<Vec<Uuid>>,
    pub product_types: Option<Vec<ProductType>>,
    pub page: i64,
    pub limit: i64,
    pub sort_by: HistoricSortBy,
    pub sort_order: SortOrder,
}

impl Default for HistoricQueryRequest {
    fn default() -> Self {
        HistoricQueryRequest {
            entities: None,
            excluded_entities: None,
            product_types: None,
            page: 1,
            limit: 20,
            sort_by: HistoricSortBy::default(),
            sort_order: SortOrder::default(),
        }
    }
}
