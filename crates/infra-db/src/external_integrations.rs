// SPDX-License-Identifier: AGPL-3.0-only

//! The external integration repository, the reading half of
//! `ferrofolio/infrastructure/repository/external_integration/external_integration_repository.py`.
//!
//! The payloads hold credentials: they are checked as Python reads them, never
//! returned, kept or logged.

use core_app::ports::open_banking::IntegrationPayloadStore;
use core_app::ports::{ExternalIntegrationPort, ReadError};
use core_domain::external_integration::{
    EnabledExternalIntegrations, ExternalIntegration, ExternalIntegrationId,
    ExternalIntegrationPayload, ExternalIntegrationStatus, ExternalIntegrationType,
};
use indexmap::IndexMap;
use serde_json::Value as Json;

use crate::Database;
use crate::columns::{Columns, sqlite, unreadable};

/// `ExternalIntegrationQueries.GET_ALL`.
const GET_ALL: &str = "
        SELECT id, name, type, status
        FROM external_integrations
    ";

/// `ExternalIntegrationQueries.GET_PAYLOADS_BY_TYPE`.
const GET_PAYLOADS_BY_TYPE: &str = "
        SELECT id, payload
        FROM external_integrations
        WHERE type = ?
          AND status = ?
          AND payload IS NOT NULL
    ";

/// `ExternalIntegrationQueries.GET_PAYLOAD`.
const GET_PAYLOAD: &str =
    "SELECT payload FROM external_integrations WHERE id = ? AND status = ? AND payload IS NOT NULL";

/// `ExternalIntegrationRepository`, for one request on the database a login opened.
#[derive(Debug)]
pub struct ExternalIntegrationRepository<'a> {
    database: &'a Database,
}

impl<'a> ExternalIntegrationRepository<'a> {
    pub fn new(database: &'a Database) -> Self {
        ExternalIntegrationRepository { database }
    }
}

impl ExternalIntegrationPort for ExternalIntegrationRepository<'_> {
    fn get_all(&self) -> Result<Vec<ExternalIntegration>, ReadError> {
        let mut statement = self.database.connection.prepare(GET_ALL).map_err(sqlite)?;
        let mut rows = statement.query([]).map_err(sqlite)?;
        let mut integrations = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            let columns = Columns::new(row);
            integrations.push(ExternalIntegration::new(
                columns.enumeration::<ExternalIntegrationId>("id")?,
                columns.required_string("name")?,
                columns.enumeration::<ExternalIntegrationType>("type")?,
                columns.enumeration::<ExternalIntegrationStatus>("status")?,
            ));
        }
        Ok(integrations)
    }

    fn get_connected_by_type(
        &self,
        r#type: ExternalIntegrationType,
    ) -> Result<Vec<ExternalIntegrationId>, ReadError> {
        let mut statement = self
            .database
            .connection
            .prepare(GET_PAYLOADS_BY_TYPE)
            .map_err(sqlite)?;
        let mut rows = statement
            .query([r#type.as_str(), ExternalIntegrationStatus::On.as_str()])
            .map_err(sqlite)?;
        let mut ids = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            let columns = Columns::new(row);
            // `{ExternalIntegrationId(id): dict(**json.loads(payload)) ... if payload}`.
            let Some(payload) = columns.truthy_text("payload")? else {
                continue;
            };
            let id = columns.enumeration::<ExternalIntegrationId>("id")?;
            if !matches!(serde_json::from_str::<Json>(payload), Ok(Json::Object(_))) {
                return Err(unreadable("payload"));
            }
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        Ok(ids)
    }

    fn has_payload(&self, integration: ExternalIntegrationId) -> Result<bool, ReadError> {
        let mut statement = self
            .database
            .connection
            .prepare(GET_PAYLOAD)
            .map_err(sqlite)?;
        let mut rows = statement
            .query([integration.as_str(), ExternalIntegrationStatus::On.as_str()])
            .map_err(sqlite)?;
        let Some(row) = rows.next().map_err(sqlite)? else {
            return Ok(false);
        };
        // `ExternalIntegrationPayload(**json.loads(payload)) if payload else None`.
        let Some(payload) = Columns::new(row).truthy_text("payload")? else {
            return Ok(false);
        };
        if !matches!(serde_json::from_str::<Json>(payload), Ok(Json::Object(_))) {
            return Err(unreadable("payload"));
        }
        Ok(true)
    }
}

/// `ExternalIntegrationPayload(**json.loads(payload))`: a dict of the stored
/// values; Rust reads those whose values are all text and leaves the others to
/// Python. The keys keep the order of the text.
fn payload_of(text: &str) -> Result<ExternalIntegrationPayload, ReadError> {
    let keys = core_domain::json_order::object_keys(text.as_bytes(), &[])
        .ok_or_else(|| unreadable("payload"))?;
    let Ok(Json::Object(values)) = serde_json::from_str::<Json>(text) else {
        return Err(unreadable("payload"));
    };
    let mut payload = IndexMap::new();
    for key in keys {
        match values.get(&key) {
            Some(Json::String(value)) => {
                payload.insert(key, value.clone());
            }
            _ => return Err(unreadable("payload")),
        }
    }
    Ok(ExternalIntegrationPayload(payload))
}

impl ExternalIntegrationRepository<'_> {
    /// Whether `get_payload(integration, include_expired=True)` reads the stored
    /// payload as Python does: none, or a JSON object.
    pub fn check_payload_including_expired(
        &self,
        integration: ExternalIntegrationId,
    ) -> Result<(), ReadError> {
        let mut statement = self
            .database
            .connection
            .prepare("SELECT payload FROM external_integrations WHERE id = ? AND status IN (?, ?) AND payload IS NOT NULL")
            .map_err(sqlite)?;
        let mut rows = statement
            .query([
                integration.as_str(),
                ExternalIntegrationStatus::On.as_str(),
                ExternalIntegrationStatus::Expired.as_str(),
            ])
            .map_err(sqlite)?;
        let Some(row) = rows.next().map_err(sqlite)? else {
            return Ok(());
        };
        let Some(payload) = Columns::new(row).truthy_text("payload")? else {
            return Ok(());
        };
        if matches!(serde_json::from_str::<Json>(payload), Ok(Json::Object(_))) {
            Ok(())
        } else {
            Err(unreadable("payload"))
        }
    }
}

impl IntegrationPayloadStore for ExternalIntegrationRepository<'_> {
    fn get_payloads_by_type(
        &self,
        r#type: ExternalIntegrationType,
    ) -> Result<EnabledExternalIntegrations, ReadError> {
        let mut statement = self
            .database
            .connection
            .prepare(GET_PAYLOADS_BY_TYPE)
            .map_err(sqlite)?;
        let mut rows = statement
            .query([r#type.as_str(), ExternalIntegrationStatus::On.as_str()])
            .map_err(sqlite)?;
        let mut payloads = EnabledExternalIntegrations::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            let columns = Columns::new(row);
            let Some(payload) = columns.truthy_text("payload")? else {
                continue;
            };
            let id = columns.enumeration::<ExternalIntegrationId>("id")?;
            payloads.insert(id, payload_of(payload)?);
        }
        Ok(payloads)
    }

    /// `ExternalIntegrationQueries.ACTIVATE`.
    fn activate(&self, integration: ExternalIntegrationId, payload: &str) -> Result<(), ReadError> {
        self.database
            .execute(
                "
        UPDATE external_integrations
        SET status  = ?,
            payload = ?
        WHERE id = ?
    ",
                rusqlite::params![
                    ExternalIntegrationStatus::On.as_str(),
                    payload,
                    integration.as_str()
                ],
            )
            .map_err(crate::write::failed)?;
        Ok(())
    }

    /// `ExternalIntegrationQueries.DEACTIVATE`.
    fn deactivate(&self, integration: ExternalIntegrationId) -> Result<(), ReadError> {
        self.database
            .execute(
                "
        UPDATE external_integrations
        SET status  = ?,
            payload = NULL
        WHERE id = ?
    ",
                rusqlite::params![ExternalIntegrationStatus::Off.as_str(), integration.as_str()],
            )
            .map_err(crate::write::failed)?;
        Ok(())
    }
}
