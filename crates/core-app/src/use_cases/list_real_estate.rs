// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/application/use_cases/list_real_estate.py`.

use core_domain::real_estate::{
    LoanPayload, RealEstate, RealEstateFlowPayload, RealEstateFlowSubtype,
};

use crate::ports::{Clock, PositionPort, ReadError, RealEstatePort};
use crate::use_cases::get_periodic_flows::next_date;

/// `ListRealEstate`: every property with the next date of each flow, its loans
/// taken from the positions they are linked to.
#[derive(Debug, Clone, Copy)]
pub struct ListRealEstate<'a> {
    real_estate: &'a dyn RealEstatePort,
    positions: &'a dyn PositionPort,
    clock: &'a dyn Clock,
}

impl<'a> ListRealEstate<'a> {
    pub fn new(
        real_estate: &'a dyn RealEstatePort,
        positions: &'a dyn PositionPort,
        clock: &'a dyn Clock,
    ) -> Self {
        ListRealEstate {
            real_estate,
            positions,
            clock,
        }
    }

    /// The properties. The next dates come from the stored flows, before a linked
    /// loan replaces their figures, as in Python.
    pub fn execute(&self) -> Result<Vec<RealEstate>, ReadError> {
        let mut entries = self.real_estate.get_all()?;
        let today = self.clock.today();
        for flow in entries
            .iter_mut()
            .flat_map(|entry| entry.flows.iter_mut())
            .filter_map(|flow| flow.periodic_flow.as_mut())
        {
            flow.next_date = next_date(flow, today).map_err(|_| {
                ReadError::Unreadable("the next date leaves the calendar".to_owned())
            })?;
        }
        self.inject_linked_loans(&mut entries)?;
        Ok(entries)
    }

    /// `_inject_linked_loans`.
    fn inject_linked_loans(&self, entries: &mut [RealEstate]) -> Result<(), ReadError> {
        let linked = |subtype: RealEstateFlowSubtype, hash: Option<&str>| {
            (subtype == RealEstateFlowSubtype::Loan)
                .then_some(hash)
                .flatten()
                .filter(|hash| !hash.is_empty())
                .map(str::to_owned)
        };
        let mut hashes: Vec<String> = Vec::new();
        for flow in entries.iter().flat_map(|entry| entry.flows.iter()) {
            if let Some(hash) = linked(flow.flow_subtype, flow.linked_loan_hash.as_deref())
                && !hashes.contains(&hash)
            {
                hashes.push(hash);
            }
        }
        if hashes.is_empty() {
            return Ok(());
        }
        let loans = self.positions.get_loans_by_hash(&hashes)?;
        for flow in entries.iter_mut().flat_map(|entry| entry.flows.iter_mut()) {
            let Some(hash) = linked(flow.flow_subtype, flow.linked_loan_hash.as_deref()) else {
                continue;
            };
            let Some(loan) = loans.get(&hash) else {
                continue;
            };
            if let Some(periodic) = flow.periodic_flow.as_mut() {
                periodic.amount = loan.current_installment;
                periodic.currency.clone_from(&loan.currency);
                periodic.frequency = loan.installment_frequency.flow_frequency();
                periodic.since = loan.creation;
                periodic.until = Some(loan.maturity);
            }
            flow.payload = RealEstateFlowPayload::Loan(Box::new(LoanPayload {
                r#type: loan.r#type,
                loan_amount: Some(loan.loan_amount),
                interest_rate: loan.interest_rate,
                euribor_rate: loan.euribor_rate,
                interest_type: loan.interest_type,
                fixed_years: loan.fixed_years,
                principal_outstanding: loan.principal_outstanding,
                monthly_interests: loan.installment_interests,
                fixed_interest_rate: loan.fixed_interest_rate,
            }));
        }
        Ok(())
    }
}
