// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/application/use_cases/get_external_integrations.py`.

use core_domain::external_integration::{
    AvailableExternalIntegrations, ExternalIntegrationFamily, ExternalIntegrationId,
};

use crate::ports::{ExternalIntegrationPort, ReadError};

/// `GetExternalIntegrations`: every integration with its state, whether the server
/// can connect it, its payload schema, optional fields and AI provider family.
#[derive(Debug, Clone, Copy)]
pub struct GetExternalIntegrations<'a> {
    integrations: &'a dyn ExternalIntegrationPort,
    /// The integrations the server has a client for (`integrations`).
    connectable: &'a [ExternalIntegrationId],
}

impl<'a> GetExternalIntegrations<'a> {
    pub fn new(
        integrations: &'a dyn ExternalIntegrationPort,
        connectable: &'a [ExternalIntegrationId],
    ) -> Self {
        GetExternalIntegrations {
            integrations,
            connectable,
        }
    }

    /// The integrations; one without a payload schema, for which Python raises
    /// `KeyError`, is left to Python.
    pub fn execute(&self) -> Result<AvailableExternalIntegrations, ReadError> {
        let mut integrations = self.integrations.get_all()?;
        for integration in &mut integrations {
            integration.available = self.connectable.contains(&integration.id);
            integration.family =
                integration
                    .id
                    .ai_provider_family()
                    .map(|family| ExternalIntegrationFamily {
                        id: family.as_str().to_owned(),
                        name: family.display_name().to_owned(),
                    });
            let schema = integration.id.payload_schema().ok_or_else(|| {
                ReadError::Unreadable("an integration without a payload schema".to_owned())
            })?;
            integration.payload_schema = Some(
                schema
                    .iter()
                    .map(|(field, label)| ((*field).to_owned(), (*label).to_owned()))
                    .collect(),
            );
            if let Some(optional) = integration.id.optional_fields() {
                integration.optional_fields =
                    Some(optional.iter().map(|field| (*field).to_owned()).collect());
            }
        }
        Ok(AvailableExternalIntegrations { integrations })
    }
}
