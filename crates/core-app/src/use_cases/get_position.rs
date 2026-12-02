// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/application/use_cases/get_position.py`.

use core_domain::dates::{Date, add_months};
use core_domain::global_position::{
    EntitiesPosition, GlobalPosition, Loan, PositionQueryRequest, ProductPosition, ProductType,
};

use crate::ports::{Clock, EntityPort, PositionPort, ReadError};

/// `GetPosition`: the latest positions of the enabled entities, by entity id.
#[derive(Debug, Clone, Copy)]
pub struct GetPosition<'a> {
    positions: &'a dyn PositionPort,
    entities: &'a dyn EntityPort,
    clock: &'a dyn Clock,
}

impl<'a> GetPosition<'a> {
    pub fn new(
        positions: &'a dyn PositionPort,
        entities: &'a dyn EntityPort,
        clock: &'a dyn Clock,
    ) -> Self {
        GetPosition {
            positions,
            entities,
            clock,
        }
    }

    /// The positions of the query, without the real positions of disabled
    /// entities, each loan with its next payment date where none is stored.
    pub fn execute(&self, query: &PositionQueryRequest) -> Result<EntitiesPosition, ReadError> {
        let query = PositionQueryRequest {
            entities: query.entities.clone(),
            excluded_entities: Some(self.entities.get_disabled_entities()?),
            real: query.real,
            products: query.products.clone(),
        };
        let by_entity = self.positions.get_last_by_entity_broken_down(&query)?;
        let today = self.clock.today();
        // `{str(entity.id): positions ...}`: a later entity with the same id would
        // replace the positions at the place of the first, as in a `dict`.
        let mut result = EntitiesPosition {
            positions: Default::default(),
        };
        for (entity, mut entity_positions) in by_entity {
            for position in &mut entity_positions {
                enrich_loans(position, today)?;
            }
            let key = entity
                .id
                .map_or_else(|| "None".to_owned(), |id| id.to_string());
            result.positions.insert(key, entity_positions);
        }
        Ok(result)
    }
}

/// `_enrich_loans`: the next payment date of each loan that has none stored.
fn enrich_loans(position: &mut GlobalPosition, today: Date) -> Result<(), ReadError> {
    let Some(ProductPosition::Loans(loans)) = position.products.get_mut(&ProductType::Loan) else {
        return Ok(());
    };
    for loan in &mut loans.entries {
        if loan.next_payment_date.is_none() {
            loan.next_payment_date = next_loan_payment_date(loan, today).map_err(|_| {
                ReadError::Unreadable("the next payment date leaves the calendar".to_owned())
            })?;
        }
    }
    Ok(())
}

/// Python's date arithmetic left the range of `date`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Overflow;

/// `_calculate_next_loan_payment_date`: none once the loan has matured; else the
/// creation date while it lies ahead, or the first date after today reached by
/// adding one month at a time to it (each step from the previous date, so a
/// creation on the 31st moves to the 28th in February and stays there); none if
/// that is after the maturity.
pub fn next_loan_payment_date(loan: &Loan, today: Date) -> Result<Option<Date>, Overflow> {
    if loan.maturity <= today {
        return Ok(None);
    }
    let mut candidate = loan.creation;
    while candidate <= today {
        candidate = add_months(candidate, 1).ok_or(Overflow)?;
    }
    if candidate > loan.maturity {
        return Ok(None);
    }
    Ok(Some(candidate))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_domain::Dezimal;
    use core_domain::global_position::LoanType;

    fn loan(creation: &str, maturity: &str) -> Loan {
        let zero = Dezimal::from_python_str("0").unwrap();
        Loan {
            id: None,
            r#type: LoanType::Standard,
            currency: "EUR".to_owned(),
            current_installment: zero,
            interest_rate: zero,
            loan_amount: zero,
            creation: creation.parse().unwrap(),
            maturity: maturity.parse().unwrap(),
            principal_outstanding: zero,
            principal_paid: None,
            interest_type: Default::default(),
            installment_frequency: Default::default(),
            installment_interests: None,
            fixed_interest_rate: None,
            next_payment_date: None,
            euribor_rate: None,
            fixed_years: None,
            name: None,
            unpaid: None,
            hash: String::new(),
            manual_data: None,
            source: Default::default(),
        }
    }

    #[test]
    fn next_payment_dates_follow_python() {
        let today: Date = "2026-11-18".parse().unwrap();
        let next = |creation, maturity| next_loan_payment_date(&loan(creation, maturity), today);
        assert_eq!(
            next("2026-01-31", "2030-01-01"),
            Ok(Some("2026-11-28".parse().unwrap()))
        );
        assert_eq!(next("2020-01-01", "2026-11-18"), Ok(None));
        assert_eq!(
            next("2027-03-01", "2030-01-01"),
            Ok(Some("2027-03-01".parse().unwrap()))
        );
        assert_eq!(next("2026-01-25", "2026-11-20"), Ok(None));
    }
}
