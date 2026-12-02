// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/application/use_cases/update_contributions.py`: the manual
//! contributions are replaced as a whole and recorded in the manual import of the
//! day.

use core_domain::Uuid;
use core_domain::auto_contributions::ManualPeriodicContribution;
use core_domain::datetime::DateTime;
use core_domain::entity::Feature;
use core_domain::virtual_data::{VirtualDataImport, VirtualDataSource};
use indexmap::IndexMap;

use crate::ports::{
    AutoContributionsStore, EntityStore, IdGenerator, NewManualContribution, VirtualImportStore,
};
use crate::services::manual_imports::{insert, latest_is_same_day, new_id};
use crate::use_cases::Refusal;

/// `UpdateContributions`.
#[derive(Debug, Clone, Copy)]
pub struct UpdateContributions<'a> {
    pub entities: &'a dyn EntityStore,
    pub contributions: &'a dyn AutoContributionsStore,
    pub imports: &'a dyn VirtualImportStore,
    pub ids: &'a dyn IdGenerator,
}

impl UpdateContributions<'_> {
    pub fn execute(
        &self,
        contributions: Vec<ManualPeriodicContribution>,
        now: &DateTime,
    ) -> Result<(), Refusal> {
        self.contributions.delete_manual()?;
        let mut by_entity: IndexMap<Uuid, Vec<NewManualContribution>> = IndexMap::new();
        for contribution in contributions {
            let entity_id = contribution.entity_id;
            if self.entities.get_by_id(entity_id)?.is_none() {
                return Err(Refusal::EntityNotFound(entity_id));
            }
            by_entity
                .entry(entity_id)
                .or_default()
                .push(NewManualContribution {
                    id: new_id(self.ids)?,
                    contribution,
                });
        }
        for (entity_id, periodic) in &by_entity {
            self.contributions.save_manual(*entity_id, periodic)?;
        }
        let last = self.imports.get_last_manual_import_records()?;
        let import_id = match last.first() {
            Some(first) if latest_is_same_day(&last, now) => {
                self.imports
                    .delete_by_import_and_feature(first.import_id, Feature::AutoContributions)?;
                first.import_id
            }
            _ => {
                let import_id = new_id(self.ids)?;
                if !last.is_empty() {
                    let carried = last
                        .iter()
                        .filter(|entry| {
                            matches!(
                                entry.feature,
                                Some(Feature::Transactions | Feature::Position)
                            )
                        })
                        .map(|entry| VirtualDataImport {
                            import_id,
                            date: *now,
                            ..entry.clone()
                        })
                        .collect();
                    insert(self.imports, self.ids, carried)?;
                }
                import_id
            }
        };
        let records = by_entity
            .keys()
            .map(|entity_id| VirtualDataImport {
                import_id,
                global_position_id: None,
                source: VirtualDataSource::Manual,
                date: *now,
                feature: Some(Feature::AutoContributions),
                entity_id: Some(*entity_id),
            })
            .collect();
        insert(self.imports, self.ids, records)
    }
}
