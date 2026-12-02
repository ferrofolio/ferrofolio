// SPDX-License-Identifier: AGPL-3.0-only

//! The records of the manual imports that follow a change of manual data: the
//! port of `ManualTransactionVirtualImportHelper.refresh`
//! (`ferrofolio/application/use_cases/manual_transaction_common.py`).
//!
//! The manual data of every entity is one import of virtual data, kept at most one
//! per local day: a change on the day of the latest import replaces the entity's
//! records in it, a change on a later day starts a new import that carries the
//! other records forward.

use core_domain::Uuid;
use core_domain::datetime::DateTime;
use core_domain::entity::Feature;
use core_domain::virtual_data::{VirtualDataImport, VirtualDataSource};

use crate::ports::{IdGenerator, VirtualImportStore};
use crate::use_cases::Refusal;

/// A new id, or the pass-on when there are no random numbers.
pub fn new_id(ids: &dyn IdGenerator) -> Result<Uuid, Refusal> {
    Ok(ids.uuid4()?)
}

/// Whether the latest manual import happened on `now`'s day, as Python compares
/// `last_manual_imports[0].date.date() == now.date()`.
pub fn latest_is_same_day(last: &[VirtualDataImport], now: &DateTime) -> bool {
    last.first()
        .is_some_and(|first| first.date.date().is_some() && first.date.date() == now.date())
}

/// Inserts the records, each under a new id, if there are any.
pub fn insert(
    imports: &dyn VirtualImportStore,
    ids: &dyn IdGenerator,
    records: Vec<VirtualDataImport>,
) -> Result<(), Refusal> {
    let mut rows = Vec::with_capacity(records.len());
    for record in records {
        rows.push((new_id(ids)?, record));
    }
    imports.insert(&rows)?;
    Ok(())
}

/// `ManualTransactionVirtualImportHelper.refresh(entity_id, has_transactions)`.
pub fn refresh_transactions(
    imports: &dyn VirtualImportStore,
    ids: &dyn IdGenerator,
    entity_id: Uuid,
    has_transactions: bool,
    now: &DateTime,
) -> Result<(), Refusal> {
    let last = imports.get_last_manual_import_records()?;
    let mut cloned = Vec::new();
    let import_id = match last.first() {
        Some(first) if latest_is_same_day(&last, now) => {
            imports.delete_by_import_feature_and_entity(
                first.import_id,
                Feature::Transactions,
                entity_id,
            )?;
            first.import_id
        }
        _ => {
            let import_id = new_id(ids)?;
            for entry in &last {
                if entry.feature == Some(Feature::Transactions)
                    && entry.entity_id == Some(entity_id)
                {
                    continue;
                }
                cloned.push(VirtualDataImport {
                    import_id,
                    date: *now,
                    ..entry.clone()
                });
            }
            import_id
        }
    };
    if has_transactions {
        cloned.push(VirtualDataImport {
            import_id,
            global_position_id: None,
            source: VirtualDataSource::Manual,
            date: *now,
            feature: Some(Feature::Transactions),
            entity_id: Some(entity_id),
        });
    }
    if !cloned.is_empty() {
        insert(imports, ids, cloned)?;
    }
    Ok(())
}
