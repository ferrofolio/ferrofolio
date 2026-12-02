// SPDX-License-Identifier: AGPL-3.0-only

//! The consent to error reporting, the type of `ferrofolio/domain/telemetry.py`
//! its reading needs.

use uuid::Uuid;

/// `TelemetryConsent` as the route returns it: whether errors are reported and
/// the id of the installation. The time of the last change is read but not
/// returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TelemetryConsent {
    pub error_reporting: bool,
    pub install_id: Option<Uuid>,
}
