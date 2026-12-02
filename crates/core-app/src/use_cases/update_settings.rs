// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/application/use_cases/update_settings.py`.

use core_domain::settings::SectionConfig;

use crate::ports::ConfigStore;
use crate::use_cases::Refusal;

/// `UpdateSettings`.
#[derive(Debug, Clone, Copy)]
pub struct UpdateSettings<'a> {
    config: &'a dyn ConfigStore,
}

impl<'a> UpdateSettings<'a> {
    pub fn new(config: &'a dyn ConfigStore) -> Self {
        UpdateSettings { config }
    }

    /// Stores the sections; whether anything changed.
    pub fn execute(&self, sections: &[SectionConfig]) -> Result<bool, Refusal> {
        Ok(self.config.save(sections)?)
    }
}
