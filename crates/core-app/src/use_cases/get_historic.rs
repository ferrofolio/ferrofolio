// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/application/use_cases/get_historic.py`.

use core_domain::historic::{HistoricEntry, HistoricQueryRequest};

use crate::ports::{EntityPort, HistoricPort, ReadError};

/// `GetHistoric`: one page of the history of finished investments, without the
/// entries of disabled entities, each with its related transactions.
#[derive(Debug, Clone, Copy)]
pub struct GetHistoric<'a> {
    historic: &'a dyn HistoricPort,
    entities: &'a dyn EntityPort,
}

impl<'a> GetHistoric<'a> {
    pub fn new(historic: &'a dyn HistoricPort, entities: &'a dyn EntityPort) -> Self {
        GetHistoric { historic, entities }
    }

    /// The entries of the query, with the disabled entities excluded as Python
    /// sets `query.excluded_entities` before it asks the repository.
    pub fn execute(&self, query: &HistoricQueryRequest) -> Result<Vec<HistoricEntry>, ReadError> {
        let mut query = query.clone();
        query.excluded_entities = Some(self.entities.get_disabled_entities()?);
        self.historic.get_by_filters(&query, true)
    }
}
