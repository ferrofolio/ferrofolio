// SPDX-License-Identifier: AGPL-3.0-only

//! Real estate, the types of `ferrofolio/domain/real_estate.py` that the list of
//! properties needs.

use crate::dates::Date;
use crate::dezimal::Dezimal;
use crate::earnings_expenses::PeriodicFlow;
use crate::global_position::{InterestType, LoanType};
use crate::str_enum::str_enum;

str_enum! {
    /// `RealEstateFlowSubtype`: what a flow of a property is.
    pub enum RealEstateFlowSubtype {
        Loan = "LOAN",
        Supply = "SUPPLY",
        Cost = "COST",
        Rent = "RENT",
    }
}

/// `LoanPayload`: the figures of a property's loan.
#[derive(Debug, Clone, PartialEq)]
pub struct LoanPayload {
    pub r#type: LoanType,
    pub loan_amount: Option<Dezimal>,
    pub interest_rate: Dezimal,
    pub euribor_rate: Option<Dezimal>,
    pub interest_type: InterestType,
    pub fixed_years: Option<i64>,
    pub principal_outstanding: Dezimal,
    pub monthly_interests: Option<Dezimal>,
    pub fixed_interest_rate: Option<Dezimal>,
}

impl LoanPayload {
    /// `_empty_loan_payload()` of the repository, for a loan stored without
    /// figures.
    pub fn empty() -> Self {
        LoanPayload {
            r#type: LoanType::Mortgage,
            loan_amount: None,
            interest_rate: Dezimal::ZERO,
            euribor_rate: None,
            interest_type: InterestType::Fixed,
            fixed_years: None,
            principal_outstanding: Dezimal::ZERO,
            monthly_interests: None,
            fixed_interest_rate: None,
        }
    }
}

/// `RealEstateFlowPayload`: the payload of each kind of flow.
#[derive(Debug, Clone, PartialEq)]
pub enum RealEstateFlowPayload {
    Loan(Box<LoanPayload>),
    Rent,
    Supply { tax_deductible: bool },
    Cost { tax_deductible: bool },
}

/// `RealEstateFlow`. The id is `str(UUID)` of the stored flow id.
#[derive(Debug, Clone, PartialEq)]
pub struct RealEstateFlow {
    pub periodic_flow_id: String,
    pub periodic_flow: Option<PeriodicFlow>,
    pub flow_subtype: RealEstateFlowSubtype,
    pub description: String,
    pub payload: RealEstateFlowPayload,
    pub linked_loan_hash: Option<String>,
}

/// `PurchaseExpense`.
#[derive(Debug, Clone, PartialEq)]
pub struct PurchaseExpense {
    pub concept: String,
    pub amount: Dezimal,
    pub description: Option<String>,
}

/// `Valuation`.
#[derive(Debug, Clone, PartialEq)]
pub struct Valuation {
    pub date: Date,
    pub amount: Dezimal,
    pub notes: Option<String>,
    pub market_value: bool,
}

/// `Location`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Location {
    pub address: Option<String>,
    pub cadastral_reference: Option<String>,
}

/// `BasicInfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BasicInfo {
    pub name: String,
    pub is_residence: bool,
    pub is_rented: bool,
    pub bathrooms: Option<i64>,
    pub bedrooms: Option<i64>,
    pub photo_url: Option<String>,
}

/// `PurchaseInfo`.
#[derive(Debug, Clone, PartialEq)]
pub struct PurchaseInfo {
    pub date: Date,
    pub price: Dezimal,
    pub expenses: Vec<PurchaseExpense>,
}

/// `ValuationInfo`.
#[derive(Debug, Clone, PartialEq)]
pub struct ValuationInfo {
    pub estimated_market_value: Dezimal,
    pub valuations: Vec<Valuation>,
    pub annual_appreciation: Option<Dezimal>,
}

/// `Amortization`.
#[derive(Debug, Clone, PartialEq)]
pub struct Amortization {
    pub concept: String,
    pub base_amount: Dezimal,
    pub amount: Dezimal,
    pub percentage: Dezimal,
}

/// `RentalData`.
#[derive(Debug, Clone, PartialEq)]
pub struct RentalData {
    pub amortizations: Vec<Amortization>,
    pub marginal_tax_rate: Option<Dezimal>,
    pub vacancy_rate: Option<Dezimal>,
}

/// `RealEstate`. The id is `str(UUID)` of the stored id; the times are the text
/// `isoformat()` writes of the stored times as pydantic reads them.
#[derive(Debug, Clone, PartialEq)]
pub struct RealEstate {
    pub id: String,
    pub basic_info: BasicInfo,
    pub location: Location,
    pub purchase_info: PurchaseInfo,
    pub valuation_info: ValuationInfo,
    pub flows: Vec<RealEstateFlow>,
    pub currency: String,
    pub rental_data: Option<RentalData>,
    pub created_at: String,
    pub updated_at: Option<String>,
}
