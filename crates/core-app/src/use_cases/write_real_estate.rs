// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/application/use_cases/delete_real_estate.py`.

use core_domain::Uuid;

use crate::ports::{FileStorage, PeriodicFlowStore, RealEstateStore};
use crate::use_cases::Refusal;

/// `DeleteRealEstate`.
#[derive(Debug, Clone, Copy)]
pub struct DeleteRealEstate<'a> {
    pub real_estate: &'a dyn RealEstateStore,
    pub flows: &'a dyn PeriodicFlowStore,
    pub files: &'a dyn FileStorage,
}

impl DeleteRealEstate<'_> {
    /// Deletes the property, with `remove_related_flows` its periodic flows, and
    /// its photo.
    pub fn execute(&self, id: Uuid, remove_related_flows: bool) -> Result<(), Refusal> {
        let real_estate = self.real_estate.get_by_id(id)?.ok_or_else(|| {
            Refusal::RealEstateNotFound(format!("Real estate with ID {id} does not exist."))
        })?;
        if remove_related_flows {
            for flow in &real_estate.flows {
                if flow.periodic_flow_id.is_empty() {
                    continue;
                }
                let flow_id = Uuid::parse_str(&flow.periodic_flow_id)
                    .map_err(|_| Refusal::PassOn("a flow id".to_owned()))?;
                self.flows.delete(flow_id)?;
            }
        }
        self.real_estate.delete(id)?;
        if let Some(photo_url) = real_estate.basic_info.photo_url.as_deref()
            && !photo_url.is_empty()
        {
            self.files.delete_by_url(photo_url)?;
        }
        Ok(())
    }
}
