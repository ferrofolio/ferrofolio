// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/application/use_cases/get_telemetry_consent.py`.

use core_domain::telemetry::TelemetryConsent;

use crate::ports::{ReadError, TelemetryConsentPort};

/// `GetTelemetryConsent`: the stored consent to error reporting.
#[derive(Debug, Clone, Copy)]
pub struct GetTelemetryConsent<'a> {
    consent: &'a dyn TelemetryConsentPort,
}

impl<'a> GetTelemetryConsent<'a> {
    pub fn new(consent: &'a dyn TelemetryConsentPort) -> Self {
        GetTelemetryConsent { consent }
    }

    pub fn execute(&self) -> Result<TelemetryConsent, ReadError> {
        self.consent.get()
    }
}
