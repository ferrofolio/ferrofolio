// SPDX-License-Identifier: AGPL-3.0-only

//! The template types, ported from `ferrofolio/domain/template_type.py`.

use crate::str_enum::str_enum;
str_enum! {
    /// `TemplateType`: whether a template reads or writes a table.
    pub enum TemplateType {
        Export = "EXPORT",
        Import = "IMPORT",
    }
}
