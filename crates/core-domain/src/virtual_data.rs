// SPDX-License-Identifier: AGPL-3.0-only

//! Data the user entered or imported, from `ferrofolio/domain/virtual_data.py`.

use uuid::Uuid;

use crate::datetime::DateTime;
use crate::entity::Feature;
use crate::str_enum::str_enum;

str_enum! {
    /// `VirtualDataSource`: where virtual data comes from.
    pub enum VirtualDataSource {
        Manual = "MANUAL",
    }
}

/// `VirtualDataImport`: one record of an import, which names a position or a
/// feature of an entity it holds.
#[derive(Debug, Clone, PartialEq)]
pub struct VirtualDataImport {
    pub import_id: Uuid,
    pub global_position_id: Option<Uuid>,
    pub source: VirtualDataSource,
    pub date: DateTime,
    pub feature: Option<Feature>,
    pub entity_id: Option<Uuid>,
}
