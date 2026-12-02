// SPDX-License-Identifier: AGPL-3.0-only

//! The real estate repository, the reading half of
//! `ferrofolio/infrastructure/repository/real_estate/real_estate_repository.py`.
//!
//! A property is a row with its purchase expenses, valuations and rental data as
//! JSON, and its flows joined with their periodic flows. Each value is read in the
//! form the writer stores; pydantic and Python's constructors read many other
//! forms, which Rust leaves to Python.

use core_app::ports::{ReadError, RealEstatePort, RealEstateStore};
use core_domain::Dezimal;
use core_domain::Uuid;
use core_domain::datetime::pydantic_datetime;
use core_domain::earnings_expenses::{FlowFrequency, FlowType, PeriodicFlow};
use core_domain::global_position::{InterestType, LoanType};
use core_domain::real_estate::{
    Amortization, BasicInfo, LoanPayload, Location, PurchaseExpense, PurchaseInfo, RealEstate,
    RealEstateFlow, RealEstateFlowPayload, RealEstateFlowSubtype, RentalData, Valuation,
    ValuationInfo,
};
use core_domain::template::json_truthy;
use rusqlite::types::ValueRef;
use serde_json::{Map, Value as Json};

use crate::Database;
use crate::columns::{Columns, parse_amount, parse_uuid, sqlite, unreadable};
use crate::read::{flag, iso_date};

/// `RealEstateQueries.GET_ALL`.
const GET_ALL: &str = "SELECT * FROM real_estate ORDER BY name";

/// `RealEstateQueries.SELECT_FLOWS_BY_REAL_ESTATE_ID`.
const SELECT_FLOWS: &str = "
        SELECT *
        FROM real_estate_flows ref
            JOIN periodic_flows pf ON ref.periodic_flow_id = pf.id
        WHERE ref.real_estate_id = ?
    ";

/// `RealEstateRepository`, for one request on the database a login opened.
#[derive(Debug)]
pub struct RealEstateRepository<'a> {
    database: &'a Database,
}

impl<'a> RealEstateRepository<'a> {
    pub fn new(database: &'a Database) -> Self {
        RealEstateRepository { database }
    }
}

type Fields = Map<String, Json>;

/// A JSON column the writer stores with `json.dumps`.
fn json_column(text: &str, name: &str) -> Result<Json, ReadError> {
    serde_json::from_str(text).map_err(|_| unreadable(name))
}

/// A string of a JSON object: `None` when missing or `null`, an error for any
/// other type, which pydantic would reject or coerce.
fn optional_string(fields: &Fields, key: &str, name: &str) -> Result<Option<String>, ReadError> {
    match fields.get(key) {
        None | Some(Json::Null) => Ok(None),
        Some(Json::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(unreadable(name)),
    }
}

fn required_string(fields: &Fields, key: &str, name: &str) -> Result<String, ReadError> {
    optional_string(fields, key, name)?.ok_or_else(|| unreadable(name))
}

/// `Dezimal(data[key])` of an amount the writer stores as `str(Dezimal)`.
fn amount_text(fields: &Fields, key: &str, name: &str) -> Result<Option<Dezimal>, ReadError> {
    optional_string(fields, key, name)?
        .map(|text| parse_amount(&text, name))
        .transpose()
}

fn objects(value: Json, name: &str) -> Result<Vec<Fields>, ReadError> {
    let Json::Array(items) = value else {
        return Err(unreadable(name));
    };
    items
        .into_iter()
        .map(|item| match item {
            Json::Object(fields) => Ok(fields),
            _ => Err(unreadable(name)),
        })
        .collect()
}

/// `_deserialize_purchase_expense`.
fn purchase_expense(fields: &Fields) -> Result<PurchaseExpense, ReadError> {
    let name = "purchase_expenses";
    Ok(PurchaseExpense {
        concept: required_string(fields, "concept", name)?,
        amount: amount_text(fields, "amount", name)?.ok_or_else(|| unreadable(name))?,
        description: optional_string(fields, "description", name)?,
    })
}

/// `_deserialize_valuation`.
fn valuation(fields: &Fields) -> Result<Valuation, ReadError> {
    let name = "valuations";
    let date = required_string(fields, "date", name)?;
    Ok(Valuation {
        date: iso_date(&date).ok_or_else(|| unreadable(name))?,
        amount: amount_text(fields, "amount", name)?.ok_or_else(|| unreadable(name))?,
        notes: optional_string(fields, "notes", name)?,
        market_value: fields.get("market_value").is_some_and(json_truthy),
    })
}

/// `Dezimal(x) if x is not None else Dezimal("0")` of an amortization.
fn amortization_amount(fields: &Fields, key: &str) -> Result<Dezimal, ReadError> {
    Ok(amount_text(fields, key, "rental_data")?.unwrap_or(Dezimal::ZERO))
}

/// `_deserialize_rental_data`: no rental data for an empty column, as for text
/// that is not JSON, which Python reads as none too; Rust leaves such text to
/// Python unless serde_json and Python's `json` agree that it is not JSON.
fn rental_data(value: ValueRef<'_>) -> Result<Option<RentalData>, ReadError> {
    let name = "rental_data";
    let text = match value {
        ValueRef::Null => return Ok(None),
        ValueRef::Text(bytes) => std::str::from_utf8(bytes).map_err(|_| unreadable(name))?,
        _ => return Err(unreadable(name)),
    };
    if text.is_empty() {
        return Ok(None);
    }
    let Json::Object(parsed) = json_column(text, name)? else {
        return Err(unreadable(name));
    };
    let Some(Json::Array(list)) = parsed.get("amortizations") else {
        return Err(unreadable(name));
    };
    let amortizations = objects(Json::Array(list.clone()), name)?
        .iter()
        .map(|fields| {
            Ok(Amortization {
                concept: required_string(fields, "concept", name)?,
                base_amount: amortization_amount(fields, "base_amount")?,
                amount: amortization_amount(fields, "amount")?,
                percentage: amortization_amount(fields, "percentage")?,
            })
        })
        .collect::<Result<_, ReadError>>()?;
    Ok(Some(RentalData {
        amortizations,
        marginal_tax_rate: amount_text(&parsed, "marginal_tax_rate", name)?,
        vacancy_rate: amount_text(&parsed, "vacancy_rate", name)?,
    }))
}

/// `_deserialize_payload(flow_subtype, data)` of a payload that is not empty.
fn payload(
    subtype: RealEstateFlowSubtype,
    data: &Fields,
) -> Result<RealEstateFlowPayload, ReadError> {
    let name = "payload";
    let tax_deductible = || match data.get("tax_deductible") {
        None => Ok(false),
        Some(Json::Bool(flag)) => Ok(*flag),
        Some(_) => Err(unreadable(name)),
    };
    Ok(match subtype {
        RealEstateFlowSubtype::Loan => {
            let member = |key: &str| -> Result<&str, ReadError> {
                match data.get(key) {
                    Some(Json::String(text)) => Ok(text),
                    _ => Err(unreadable(name)),
                }
            };
            // `Dezimal(data[key]) if data.get(key) else None`: an empty text counts
            // as missing.
            let truthy_amount = |key: &str| -> Result<Option<Dezimal>, ReadError> {
                match data.get(key) {
                    None | Some(Json::Null) => Ok(None),
                    Some(Json::String(text)) if text.is_empty() => Ok(None),
                    Some(Json::String(text)) => parse_amount(text, name).map(Some),
                    Some(_) => Err(unreadable(name)),
                }
            };
            let fixed_years = match data.get("fixed_years") {
                None | Some(Json::Null) => None,
                Some(Json::Number(number)) => {
                    Some(number.as_i64().ok_or_else(|| unreadable(name))?)
                }
                Some(_) => return Err(unreadable(name)),
            };
            RealEstateFlowPayload::Loan(Box::new(LoanPayload {
                r#type: LoanType::from_value(member("type")?).ok_or_else(|| unreadable(name))?,
                loan_amount: truthy_amount("loan_amount")?,
                interest_rate: amount_text(data, "interest_rate", name)?
                    .ok_or_else(|| unreadable(name))?,
                euribor_rate: truthy_amount("euribor_rate")?,
                interest_type: InterestType::from_value(member("interest_type")?)
                    .ok_or_else(|| unreadable(name))?,
                fixed_years,
                fixed_interest_rate: amount_text(data, "fixed_interest_rate", name)?,
                principal_outstanding: amount_text(data, "principal_outstanding", name)?
                    .ok_or_else(|| unreadable(name))?,
                monthly_interests: amount_text(data, "monthly_interests", name)?,
            }))
        }
        RealEstateFlowSubtype::Rent => RealEstateFlowPayload::Rent,
        RealEstateFlowSubtype::Supply => RealEstateFlowPayload::Supply {
            tax_deductible: tax_deductible()?,
        },
        RealEstateFlowSubtype::Cost => RealEstateFlowPayload::Cost {
            tax_deductible: tax_deductible()?,
        },
    })
}

/// A date the writer stores as `date.isoformat()`, which pydantic reads.
fn iso_date_column(
    columns: Columns<'_, '_>,
    name: &str,
) -> Result<Option<core_domain::dates::Date>, ReadError> {
    columns
        .text(name)?
        .map(|text| iso_date(text).ok_or_else(|| unreadable(name)))
        .transpose()
}

/// `_build_flow(flow_row)`.
fn build_flow(columns: Columns<'_, '_>) -> Result<RealEstateFlow, ReadError> {
    let flow_subtype: RealEstateFlowSubtype = columns.enumeration("flow_subtype")?;
    let payload_data = match columns.text("payload")? {
        None | Some("") => Map::new(),
        Some(text) => match json_column(text, "payload")? {
            Json::Object(fields) => fields,
            _ => return Err(unreadable("payload")),
        },
    };
    let payload = if payload_data.is_empty() {
        match flow_subtype {
            RealEstateFlowSubtype::Loan => {
                RealEstateFlowPayload::Loan(Box::new(LoanPayload::empty()))
            }
            subtype => self::payload(subtype, &payload_data)?,
        }
    } else {
        self::payload(flow_subtype, &payload_data)?
    };
    let id = parse_uuid(
        columns.required_text("periodic_flow_id")?,
        "periodic_flow_id",
    )?
    .to_string();
    let enabled = flag(columns.value("enabled")?, "enabled").map_err(|_| unreadable("enabled"))?;
    let periodic_flow = PeriodicFlow {
        id: id.clone(),
        name: columns.required_string("name")?,
        amount: columns.amount("amount")?,
        currency: columns.required_string("currency")?,
        flow_type: FlowType::parse(columns.required_text("flow_type")?)
            .ok_or_else(|| unreadable("flow_type"))?,
        frequency: FlowFrequency::from_value(columns.required_text("frequency")?)
            .ok_or_else(|| unreadable("frequency"))?,
        category: columns.string("category")?,
        enabled,
        since: iso_date_column(columns, "since")?.ok_or_else(|| unreadable("since"))?,
        until: iso_date_column(columns, "until")?,
        icon: columns.string("icon")?,
        linked: None,
        real_estate_flow: None,
        next_date: None,
        max_amount: columns.truthy_amount("max_amount")?,
        label_id: None,
    };
    Ok(RealEstateFlow {
        periodic_flow_id: id,
        periodic_flow: Some(periodic_flow),
        flow_subtype,
        description: columns.required_string("description")?,
        payload,
        linked_loan_hash: columns.string("extra_reference")?,
    })
}

/// A count the writer stores as an `int` or `None`.
fn optional_integer(columns: Columns<'_, '_>, name: &str) -> Result<Option<i64>, ReadError> {
    match columns.value(name)? {
        ValueRef::Null => Ok(None),
        ValueRef::Integer(value) => Ok(Some(value)),
        _ => Err(unreadable(name)),
    }
}

/// A `datetime` field read by pydantic, as `isoformat()` writes it.
fn pydantic_time(text: &str, name: &str) -> Result<String, ReadError> {
    pydantic_datetime(text).ok_or_else(|| unreadable(name))
}

impl RealEstateRepository<'_> {
    /// The flows of a property, as `_build_real_estate` reads them.
    fn flows(&self, id: ValueRef<'_>) -> Result<Vec<RealEstateFlow>, ReadError> {
        let mut statement = self
            .database
            .connection
            .prepare(SELECT_FLOWS)
            .map_err(sqlite)?;
        let mut rows = statement
            .query([rusqlite::types::ToSqlOutput::Borrowed(id)])
            .map_err(sqlite)?;
        let mut flows = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            flows.push(build_flow(Columns::new(row))?);
        }
        Ok(flows)
    }

    /// `_build_real_estate(row, cursor)`.
    fn build(&self, columns: Columns<'_, '_>) -> Result<RealEstate, ReadError> {
        let flows = self.flows(columns.value("id")?)?;
        let id = columns.uuid("id")?.to_string();
        let expenses = objects(
            json_column(
                columns.required_text("purchase_expenses")?,
                "purchase_expenses",
            )?,
            "purchase_expenses",
        )?
        .iter()
        .map(purchase_expense)
        .collect::<Result<_, _>>()?;
        let valuations = objects(
            json_column(columns.required_text("valuations")?, "valuations")?,
            "valuations",
        )?
        .iter()
        .map(valuation)
        .collect::<Result<_, _>>()?;
        let flag_of = |name: &str| flag(columns.value(name)?, name).map_err(|_| unreadable(name));
        Ok(RealEstate {
            id,
            basic_info: BasicInfo {
                name: columns.required_string("name")?,
                is_residence: flag_of("is_residence")?,
                is_rented: flag_of("is_rented")?,
                bathrooms: optional_integer(columns, "bathrooms")?,
                bedrooms: optional_integer(columns, "bedrooms")?,
                photo_url: columns.string("photo_url")?,
            },
            location: Location {
                address: columns.string("address")?,
                cadastral_reference: columns.string("cadastral_reference")?,
            },
            purchase_info: PurchaseInfo {
                date: iso_date_column(columns, "purchase_date")?
                    .ok_or_else(|| unreadable("purchase_date"))?,
                price: columns.amount("purchase_price")?,
                expenses,
            },
            valuation_info: ValuationInfo {
                estimated_market_value: columns.amount("estimated_market_value")?,
                valuations,
                annual_appreciation: columns.optional_amount("annual_appreciation")?,
            },
            flows,
            currency: columns.required_string("currency")?,
            rental_data: rental_data(columns.value("rental_data")?)?,
            created_at: pydantic_time(columns.required_text("created_at")?, "created_at")?,
            updated_at: columns
                .truthy_text("updated_at")?
                .map(|text| pydantic_time(text, "updated_at"))
                .transpose()?,
        })
    }
}

impl RealEstateStore for RealEstateRepository<'_> {
    fn get_by_id(&self, real_estate_id: Uuid) -> Result<Option<RealEstate>, ReadError> {
        let mut statement = self
            .database
            .connection
            .prepare("SELECT * FROM real_estate WHERE id = ?")
            .map_err(sqlite)?;
        let mut rows = statement
            .query([real_estate_id.to_string()])
            .map_err(sqlite)?;
        match rows.next().map_err(sqlite)? {
            Some(row) => Ok(Some(self.build(Columns::new(row))?)),
            None => Ok(None),
        }
    }

    fn delete(&self, real_estate_id: Uuid) -> Result<(), ReadError> {
        self.database
            .execute(
                "DELETE FROM real_estate WHERE id = ?",
                [real_estate_id.to_string()],
            )
            .map_err(crate::write::failed)?;
        Ok(())
    }
}

impl RealEstatePort for RealEstateRepository<'_> {
    fn get_all(&self) -> Result<Vec<RealEstate>, ReadError> {
        let mut statement = self.database.connection.prepare(GET_ALL).map_err(sqlite)?;
        let mut rows = statement.query([]).map_err(sqlite)?;
        let mut entries = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            entries.push(self.build(Columns::new(row))?);
        }
        Ok(entries)
    }
}

impl core_app::ports::LinkedLoanFlows for RealEstateRepository<'_> {
    /// `sync_linked_loan_flows(loan)`: the periodic flows linked to the loan's
    /// hash take its installment, frequency and dates.
    fn sync_linked_loan_flows(
        &self,
        loan: &core_domain::global_position::Loan,
    ) -> Result<(), ReadError> {
        if loan.hash.is_empty() {
            return Ok(());
        }
        self.database
            .execute(
                "
        UPDATE periodic_flows
        SET amount = ?, frequency = ?, since = ?, until = ?
        WHERE id IN (
            SELECT periodic_flow_id FROM real_estate_flows
            WHERE extra_reference = ?
        )
    ",
                [
                    loan.current_installment.to_string(),
                    loan.installment_frequency
                        .flow_frequency()
                        .as_str()
                        .to_owned(),
                    loan.creation.to_string(),
                    loan.maturity.to_string(),
                    loan.hash.clone(),
                ],
            )
            .map_err(crate::write::failed)?;
        Ok(())
    }
}
