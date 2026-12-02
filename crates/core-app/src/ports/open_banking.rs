// SPDX-License-Identifier: AGPL-3.0-only

//! The ports of the open banking use cases (slice P9a): the providers of external
//! entities (`application/ports/external_entity_fetcher.py`, Enable Banking and
//! GoCardless) and the repositories the use cases write.
//!
//! The providers are synchronous here: the use cases run on the blocking thread
//! of their request, as the other writes do, and the server's adapter waits for
//! the network. Payloads and credentials pass through these ports as values that
//! never reach a log.

use std::collections::HashSet;
use std::fmt::Debug;

use core_domain::Dezimal;
use core_domain::Uuid;
use core_domain::dates::Date;
use core_domain::datetime::DateTime;
use core_domain::entity::Entity;
use core_domain::external_entity::{
    ExternalEntity, ExternalEntityConnectionResult, ExternalEntityLinkCompletion,
    ExternalEntityStatus, ProviderExternalEntityDetails, PsuType,
};
use core_domain::external_integration::{
    EnabledExternalIntegrations, ExternalIntegrationId, ExternalIntegrationPayload,
    ExternalIntegrationType, IntegrationSetupErrorCode,
};
use core_domain::fetch_record::DataSource;
use core_domain::global_position::Account;
use core_domain::transactions::{AccountTx, TxType};

use super::ReadError;
use crate::use_cases::Refusal;

/// The exceptions of the providers that the use cases and routes answer, as
/// Python raises them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderFailure {
    /// `ExternalIntegrationRequired([id])`: `409 REQUIRED_INTEGRATION`.
    IntegrationRequired(ExternalIntegrationId),
    /// `IntegrationSetupError(code)`.
    Setup(IntegrationSetupErrorCode),
    /// `ProviderInstitutionNotFound`.
    InstitutionNotFound,
    /// `ProviderPsuTypeNotSupported`.
    PsuTypeNotSupported,
    /// `ExternalEntityLinkError(orphan_external_entity, details)`; `str(e)` is
    /// `"True"` or `"False"` when the flag was given positionally, else empty.
    LinkError {
        orphan: bool,
        positional: bool,
        details: Option<String>,
    },
    /// `ExternalEntityNotFound`.
    EntityNotFound,
    /// `ExternalEntityLinkExpired`.
    LinkExpired,
    /// `ExternalEntityFailed`.
    Failed,
    /// `TooManyRequests`: `429 TOO_MANY_REQUESTS`.
    TooManyRequests,
    /// `ExternalProviderAppNotLinked`: `409 EXTERNAL_PROVIDER_APP_NOT_LINKED`.
    AppNotLinked,
    /// A `ValueError` with its message.
    InvalidValue(String),
    /// Any other exception, which Python answers with `500 UNEXPECTED_ERROR` and
    /// `str(e)`; the message names no credential.
    Unexpected(String),
    /// Python reads the provider's answer with coercions or messages Rust does not
    /// reproduce; the request goes to Python before anything is written.
    PassOn(String),
}

/// `ExternalEntityLoginRequest`.
#[derive(Debug, Clone, PartialEq)]
pub struct LoginRequest {
    pub external_entity: ExternalEntity,
    pub redirect_host: Option<String>,
    pub relink: bool,
    pub institution_id: Option<String>,
    pub user_language: Option<String>,
    pub completion_url: Option<String>,
    pub psu_type: Option<PsuType>,
}

/// An account movement as the providers map it (`psd2_transactions.py`), before
/// the use case gives it an id and the entity: the day is made aware at local
/// midnight, as `datetime.combine(tx_date, time.min, tzinfo=tzlocal())` does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderTx {
    pub r#ref: String,
    pub name: String,
    pub counterparty: Option<String>,
    pub amount: Dezimal,
    pub currency: String,
    pub r#type: TxType,
    pub date: Date,
    pub iban: Option<String>,
}

impl ProviderTx {
    /// `_build_tx`: the movement of `entity`, with its id and time.
    pub fn into_account_tx(self, id: Uuid, entity: &Entity, date: DateTime) -> AccountTx {
        AccountTx {
            base: core_domain::transactions::BaseTx {
                id: Some(id),
                r#ref: self.r#ref,
                name: self.name,
                amount: self.amount,
                currency: self.currency,
                r#type: self.r#type,
                date,
                entity: entity.clone(),
                source: DataSource::Real,
                product_type: core_domain::global_position::ProductType::Account,
                entity_account_id: None,
            },
            fees: Dezimal::ZERO,
            retentions: Dezimal::ZERO,
            interest_rate: None,
            avg_balance: None,
            net_amount: Some(self.amount),
            counterparty: self.counterparty,
            iban: self.iban,
            linked_tx: None,
            labels: None,
            labels_locked: false,
            transfer_pair: None,
        }
    }
}

/// `ExternalEntityFetcher`: a provider of external entities.
pub trait ExternalEntityFetcher: Debug {
    /// `setup(integrations)`.
    fn setup(&self, integrations: &EnabledExternalIntegrations) -> Result<(), ProviderFailure>;

    /// `create_or_link(request)`.
    fn create_or_link(
        &self,
        request: &LoginRequest,
    ) -> Result<ExternalEntityConnectionResult, ProviderFailure>;

    /// `complete_link(external_entity, callback_payload)`; the payload is the
    /// query of the callback, `request.args.to_dict()`.
    fn complete_link(
        &self,
        external_entity: &ExternalEntity,
        callback: &[(String, String)],
    ) -> Result<ExternalEntityLinkCompletion, ProviderFailure>;

    /// `unlink(provider_instance_id)`.
    fn unlink(&self, provider_instance_id: Option<&str>) -> Result<(), ProviderFailure>;

    /// `get_entity(provider_entity_id)`.
    fn get_entity(
        &self,
        provider_entity_id: &str,
    ) -> Result<Option<ProviderExternalEntityDetails>, ProviderFailure>;

    /// `get_entities(country=country)`.
    fn get_entities(
        &self,
        country: &str,
    ) -> Result<Vec<ProviderExternalEntityDetails>, ProviderFailure>;

    /// `global_position(request)`: the accounts, without ids, in order.
    fn accounts(&self, external_entity: &ExternalEntity) -> Result<Vec<Account>, ProviderFailure>;

    /// `transactions(request)`: the new movements of the accounts, those whose
    /// ref is in `registered` left out.
    fn transactions(
        &self,
        external_entity: &ExternalEntity,
        from_date: Date,
        registered: &HashSet<String>,
    ) -> Result<Vec<ProviderTx>, ProviderFailure>;
}

/// The fetchers by provider, `external_entity_fetchers`.
pub trait ExternalEntityFetchers: Debug {
    fn get(&self, provider: ExternalIntegrationId) -> Option<&dyn ExternalEntityFetcher>;
}

/// `ConnectableIntegration`, the providers of entities only: `setup(payload)`
/// checks the credentials with the provider.
pub trait ConnectableIntegration: Debug {
    fn setup_integration(
        &self,
        integration: ExternalIntegrationId,
        payload: &ExternalIntegrationPayload,
    ) -> Result<(), ProviderFailure>;
}

/// Python's `async with transaction_handler.start()` and the transaction of each
/// repository call: `work` runs in one transaction that is committed when it
/// returns `Ok`.
pub trait TransactionRunner: Debug {
    fn run(&self, work: &mut dyn FnMut() -> Result<(), Refusal>) -> Result<(), Refusal>;
}

/// The external entities, reads and writes.
pub trait ExternalEntityStore: Debug {
    fn get_by_id(&self, id: &str) -> Result<Option<ExternalEntity>, ReadError>;
    fn get_by_entity_id(&self, entity_id: Uuid) -> Result<Option<ExternalEntity>, ReadError>;
    fn get_all(&self) -> Result<Vec<ExternalEntity>, ReadError>;
    fn upsert(&self, external_entity: &ExternalEntity) -> Result<(), ReadError>;
    fn update_status(&self, id: Uuid, status: ExternalEntityStatus) -> Result<(), ReadError>;
    fn delete_by_id(&self, id: Uuid) -> Result<(), ReadError>;
}

/// The payloads of the integrations, reads and writes. Payloads are credentials.
pub trait IntegrationPayloadStore: Debug {
    /// `get_payloads_by_type(type)`.
    fn get_payloads_by_type(
        &self,
        r#type: ExternalIntegrationType,
    ) -> Result<EnabledExternalIntegrations, ReadError>;
    /// `activate(integration, payload)`, the payload as `json.dumps` text.
    fn activate(&self, integration: ExternalIntegrationId, payload: &str) -> Result<(), ReadError>;
    /// `deactivate(integration)`.
    fn deactivate(&self, integration: ExternalIntegrationId) -> Result<(), ReadError>;
}

/// The writes of entities the connection makes.
pub trait EntityWrites: Debug {
    fn update(&self, entity: &Entity) -> Result<(), ReadError>;
    fn delete_by_id(&self, entity_id: Uuid) -> Result<(), ReadError>;
}

/// The transactions of a fetched entity.
pub trait FetchedTransactions: Debug {
    /// `get_latest_account_tx_date(entity_id)`.
    fn get_latest_account_tx_date(&self, entity_id: Uuid) -> Result<Option<DateTime>, ReadError>;
    /// `get_refs_by_entity(entity_id)`.
    fn get_refs_by_entity(&self, entity_id: Uuid) -> Result<HashSet<String>, ReadError>;
    /// `save(Transactions(account=txs))`.
    fn save_account(&self, txs: &[AccountTx]) -> Result<(), ReadError>;
    /// `delete_by_entity_and_source(entity_id, source)`.
    fn delete_by_entity_and_source(
        &self,
        entity_id: Uuid,
        source: DataSource,
    ) -> Result<(), ReadError>;
    /// Whether the entity has transactions of the source.
    fn has_by_entity_and_source(
        &self,
        entity_id: Uuid,
        source: DataSource,
    ) -> Result<bool, ReadError>;
}

/// `LastFetchesPort.delete_by_entity_id`.
pub trait LastFetchesDelete: Debug {
    fn delete_by_entity_id(&self, entity_id: Uuid) -> Result<(), ReadError>;
}
