// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/domain/gains_timeline.py`.

use indexmap::IndexMap;

use crate::commodity::{CommodityType, WeightUnit};
use crate::dates::Date;
use crate::global_position::{EquityType, ProductType};
use crate::str_enum::str_enum;
use crate::transactions::TxType;
use crate::{Dezimal, Uuid};

/// `GAINS_PRODUCT_TYPES`, in the order of `ProductType`.
pub const GAINS_PRODUCT_TYPES: [ProductType; 7] = [
    ProductType::StockEtf,
    ProductType::Fund,
    ProductType::RealEstateCf,
    ProductType::Factoring,
    ProductType::Deposit,
    ProductType::Crypto,
    ProductType::Commodity,
];

str_enum! {
    /// `FixedIncomeAccrual`: whether fixed income accrues interest between payments.
    #[derive(Default)]
    pub enum FixedIncomeAccrual {
        #[default]
        None = "NONE",
        Net = "NET",
        Gross = "GROSS",
    }
}

str_enum! {
    /// `GainsCalculationMode`.
    #[derive(Default)]
    pub enum GainsCalculationMode {
        #[default]
        Hybrid = "HYBRID",
        Snapshots = "SNAPSHOTS",
    }
}

str_enum! {
    /// `GainsMethod`.
    #[derive(Default)]
    pub enum GainsMethod {
        #[default]
        HybridValue = "HYBRID_VALUE",
        SnapshotBookBasis = "SNAPSHOT_BOOK_BASIS",
        NotApplicable = "NOT_APPLICABLE",
    }
}

str_enum! {
    /// `GainsBasis`.
    #[derive(Default)]
    pub enum GainsBasis {
        #[default]
        NetContributions = "NET_CONTRIBUTIONS",
        BookBasis = "BOOK_BASIS",
        NotApplicable = "NOT_APPLICABLE",
    }
}

str_enum! {
    /// `GainsQuality`.
    #[derive(Default)]
    pub enum GainsQuality {
        #[default]
        Complete = "COMPLETE",
        Estimated = "ESTIMATED",
        Degraded = "DEGRADED",
        Unavailable = "UNAVAILABLE",
    }
}

str_enum! {
    /// `GainsBasisStatus`.
    #[derive(Default)]
    pub enum GainsBasisStatus {
        Complete = "COMPLETE",
        PartialUnknown = "PARTIAL_UNKNOWN",
        Unknown = "UNKNOWN",
        #[default]
        NotApplicable = "NOT_APPLICABLE",
    }
}

str_enum! {
    /// `GainsWarning`.
    pub enum GainsWarning {
        UnreconciledFlows = "UNRECONCILED_FLOWS",
        ReplayedPositions = "REPLAYED_POSITIONS",
        InferredFlows = "INFERRED_FLOWS",
        OrphanSells = "ORPHAN_SELLS",
        PartialCostBasis = "PARTIAL_COST_BASIS",
    }
}

str_enum! {
    /// `GainsNotApplicableReason`.
    pub enum GainsNotApplicableReason {
        IrrUnvaluedFlows = "IRR_UNVALUED_FLOWS",
        NoCostBasis = "NO_COST_BASIS",
    }
}

str_enum! {
    /// `GainsFlowProvenance`: where a booked flow came from.
    pub enum GainsFlowProvenance {
        Activity = "ACTIVITY",
        Settlement = "SETTLEMENT",
        TransferPair = "TRANSFER_PAIR",
        OpeningBasis = "OPENING_BASIS",
        QuantityResidual = "QUANTITY_RESIDUAL",
        NetContributionFallback = "NET_CONTRIBUTION_FALLBACK",
        ReplayedPositions = "REPLAYED_POSITIONS",
        Unknown = "UNKNOWN",
    }
}

/// `GainsAssetFilter`: one product type, optionally narrowed to assets,
/// portfolios, equity types or wallets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GainsAssetFilter {
    pub product_type: ProductType,
    pub asset_keys: Vec<String>,
    pub portfolio_names: Vec<String>,
    pub equity_types: Vec<EquityType>,
    pub wallet_ids: Vec<Uuid>,
}

impl GainsAssetFilter {
    /// `__post_init__`: the `ValueError` Python raises, with its message.
    pub fn post_init(self) -> Result<Self, String> {
        if !GAINS_PRODUCT_TYPES.contains(&self.product_type) {
            return Err(format!(
                "Unsupported gains product type: {}",
                self.product_type.as_str()
            ));
        }
        if !self.portfolio_names.is_empty() && self.product_type != ProductType::Fund {
            return Err("Portfolio filters are only supported for funds.".to_owned());
        }
        if !self.equity_types.is_empty() && self.product_type != ProductType::StockEtf {
            return Err("Equity type filters are only supported for stocks and ETFs.".to_owned());
        }
        if !self.wallet_ids.is_empty() && self.product_type != ProductType::Crypto {
            return Err("Wallet filters are only supported for crypto.".to_owned());
        }
        Ok(self)
    }
}

/// `GainsTimelineQuery`.
#[derive(Debug, Clone, PartialEq)]
pub struct GainsTimelineQuery {
    pub assets: Vec<GainsAssetFilter>,
    pub base_currency: String,
    pub entities: Option<Vec<Uuid>>,
    pub from_date: Option<Date>,
    pub to_date: Option<Date>,
    pub accrue_fixed_income: FixedIncomeAccrual,
    pub calculation_mode: GainsCalculationMode,
}

/// The `datetime` of a snapshot, flow or settlement as the use case reads it:
/// the instant that orders it and the calendar date `.date()` gives. The
/// repository makes every moment aware in the server's local time zone, so the
/// date is the local date and moments compare by instant; moments without an
/// offset (as in Python's unit tests) compare by their wall time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Moment {
    /// Microseconds since 1970, UTC for an aware moment, wall time otherwise.
    pub instant: i128,
    pub date: Date,
}

/// `AssetValuation`: one asset of a snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct AssetValuation {
    pub product_type: ProductType,
    pub asset_key: String,
    pub currency: String,
    pub market_value: Dezimal,
    pub portfolio_name: Option<String>,
    pub equity_type: Option<EquityType>,
    pub quantity: Option<Dezimal>,
    pub cost_basis: Option<Dezimal>,
    pub interest_rate: Option<Dezimal>,
    pub start_date: Option<Date>,
    pub maturity: Option<Date>,
    pub extended_maturity: Option<Date>,
    pub extended_interest_rate: Option<Dezimal>,
    pub late_interest_rate: Option<Dezimal>,
    pub commodity_type: Option<CommodityType>,
    pub weight: Option<Dezimal>,
    pub weight_unit: Option<WeightUnit>,
    pub wallet_id: Option<Uuid>,
}

impl AssetValuation {
    /// A valuation with the required fields and every optional one unset.
    pub fn new(
        product_type: ProductType,
        asset_key: String,
        currency: String,
        market_value: Dezimal,
    ) -> Self {
        AssetValuation {
            product_type,
            asset_key,
            currency,
            market_value,
            portfolio_name: None,
            equity_type: None,
            quantity: None,
            cost_basis: None,
            interest_rate: None,
            start_date: None,
            maturity: None,
            extended_maturity: None,
            extended_interest_rate: None,
            late_interest_rate: None,
            commodity_type: None,
            weight: None,
            weight_unit: None,
            wallet_id: None,
        }
    }
}

/// `AssetSnapshot`: what a holder reported at one moment.
#[derive(Debug, Clone, PartialEq)]
pub struct AssetSnapshot {
    pub holder: String,
    pub moment: Moment,
    pub valuations: Vec<AssetValuation>,
    pub holder_deleted_at: Option<Date>,
}

/// `GainsFlow`: an investment transaction.
#[derive(Debug, Clone, PartialEq)]
pub struct GainsFlow {
    pub holder: String,
    pub product_type: ProductType,
    pub asset_key: String,
    pub moment: Moment,
    pub amount: Dezimal,
    pub currency: String,
    pub portfolio_name: Option<String>,
    pub equity_type: Option<EquityType>,
    pub quantity: Option<Dezimal>,
    pub price: Option<Dezimal>,
    pub split_ratio: Option<Dezimal>,
    pub net_amount: Option<Dezimal>,
    pub fees: Dezimal,
    pub retentions: Dezimal,
    pub transaction_type: Option<TxType>,
    pub wallet_id: Option<Uuid>,
    pub name: Option<String>,
    pub related_portfolios: Vec<String>,
}

/// `GainsSplit`: a split ratio stored with a transaction.
#[derive(Debug, Clone, PartialEq)]
pub struct GainsSplit {
    pub product_type: ProductType,
    pub asset_key: String,
    pub day: Date,
    pub ratio: Dezimal,
}

/// `GainsSettlement`: the net proceeds of a settled investment.
#[derive(Debug, Clone, PartialEq)]
pub struct GainsSettlement {
    pub holder: String,
    pub product_type: ProductType,
    pub asset_key: String,
    pub moment: Moment,
    pub net_proceeds: Dezimal,
    pub currency: String,
}

/// `GainsMetrics`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct GainsMetrics {
    pub value: Dezimal,
    pub cost_basis: Dezimal,
    pub net_contributions: Dezimal,
    pub gain: Option<Dezimal>,
    pub period_return: Option<Dezimal>,
    pub index: Option<Dezimal>,
}

/// `GainsTimelinePoint`; the breakdown is keyed by product type.
#[derive(Debug, Clone, PartialEq)]
pub struct GainsTimelinePoint {
    pub date: Date,
    pub metrics: GainsMetrics,
    pub breakdown: IndexMap<String, GainsMetrics>,
    pub estimated: bool,
}

/// `GainsTimeline`. The rates of return are floats in Python, rounded to ten
/// places, and kept as floats here.
#[derive(Debug, Clone, PartialEq)]
pub struct GainsTimeline {
    pub currency: String,
    pub points: Vec<GainsTimelinePoint>,
    pub method: GainsMethod,
    pub basis: GainsBasis,
    pub quality: GainsQuality,
    pub basis_status: GainsBasisStatus,
    pub xirr: Option<f64>,
    pub annualized_xirr: Option<f64>,
    pub opening_value: Option<Dezimal>,
    pub warnings: Vec<GainsWarning>,
    pub not_applicable_reasons: Vec<GainsNotApplicableReason>,
}

impl GainsTimeline {
    /// `GainsTimeline(currency=...)` with every other field at its default.
    pub fn new(currency: String) -> Self {
        GainsTimeline {
            currency,
            points: Vec::new(),
            method: GainsMethod::default(),
            basis: GainsBasis::default(),
            quality: GainsQuality::default(),
            basis_status: GainsBasisStatus::default(),
            xirr: None,
            annualized_xirr: None,
            opening_value: None,
            warnings: Vec::new(),
            not_applicable_reasons: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filter(product_type: ProductType) -> GainsAssetFilter {
        GainsAssetFilter {
            product_type,
            asset_keys: Vec::new(),
            portfolio_names: Vec::new(),
            equity_types: Vec::new(),
            wallet_ids: Vec::new(),
        }
    }

    #[test]
    fn validates_filters_like_post_init() {
        assert_eq!(
            filter(ProductType::Account).post_init(),
            Err("Unsupported gains product type: ACCOUNT".to_owned())
        );
        let mut wallets = filter(ProductType::Fund);
        wallets.wallet_ids.push(Uuid::nil());
        assert_eq!(
            wallets.post_init(),
            Err("Wallet filters are only supported for crypto.".to_owned())
        );
        assert!(filter(ProductType::Crypto).post_init().is_ok());
    }
}
