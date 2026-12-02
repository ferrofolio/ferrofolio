// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/domain/euribor.py`.

use crate::Dezimal;

/// `EuriborRate`: the rate of a month, `period` as the ECB writes it (`2026-10`).
#[derive(Debug, Clone, PartialEq)]
pub struct EuriborRate {
    pub period: String,
    pub rate: Dezimal,
}

/// `EuriborHistory`: the latest observations, newest first.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EuriborHistory {
    pub rates: Vec<EuriborRate>,
}
