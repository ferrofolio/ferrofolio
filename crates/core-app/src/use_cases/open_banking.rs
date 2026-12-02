// SPDX-License-Identifier: AGPL-3.0-only

//! The open banking use cases (slice P9a), ported statement by statement from
//! `ferrofolio/application/use_cases/get_available_external_entities.py`,
//! `connect_external_entity.py`, `complete_external_entity_connection.py`,
//! `delete_external_entity.py`, `fetch_external_financial_data.py` and the
//! banking half of `connect_external_integration.py` and
//! `disconnect_external_integration.py`.
//!
//! They run on the blocking thread of their request. Every write Python makes in
//! a transaction of its own is one transaction here too (`TransactionRunner`),
//! so the network is never asked while the database is locked for writing.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use core_domain::Uuid;
use core_domain::dates::{Date, add_days};
use core_domain::datetime::{DateTime, TimeZone};
use core_domain::entity::{Entity, EntityOrigin, Feature};
use core_domain::external_entity::{
    ExternalEntity, ExternalEntityConnectionResult, ExternalEntitySetupResponseCode,
    ExternalEntityStatus, FetchResultCode, ProviderExternalEntityDetails, PsuType,
};
use core_domain::external_integration::{
    ExternalIntegrationId, ExternalIntegrationPayload, ExternalIntegrationType,
    IntegrationSetupErrorCode,
};
use core_domain::fetch_record::{DataSource, FetchRecord};
use core_domain::global_position::{
    Account, Accounts, GlobalPosition, ProductPosition, ProductPositions, ProductType,
};
use core_domain::labeling::{LabelingRule, TextMatchOperator};
use core_domain::settings::{PartialSettings, SettingsSection};
use core_domain::transactions::{AccountTx, AccountTxSelection, normalize_iban};

use crate::ports::open_banking::{
    ConnectableIntegration, EntityWrites, ExternalEntityFetcher, ExternalEntityFetchers,
    ExternalEntityStore, FetchedTransactions, IntegrationPayloadStore, LastFetchesDelete,
    LoginRequest, ProviderFailure, TransactionRunner,
};
use crate::ports::{
    ConfigPort, EntityByNaturalId, EntityStore, IdGenerator, LabelingRuleStore, LastFetchesPort,
    LastFetchesStore, PositionStore, ReadError,
};
use crate::services::transaction_labeler::TransactionLabeler;
use crate::use_cases::Refusal;

/// `DEFAULT_PROVIDER` of the use cases.
pub const DEFAULT_PROVIDER: ExternalIntegrationId = ExternalIntegrationId::Gocardless;
/// `EXTERNALLY_PROVIDED_POSITION_UPDATE_COOLDOWN`, in seconds.
pub const POSITION_COOLDOWN: i64 = 7200;
/// `EXTERNALLY_PROVIDED_TRANSACTIONS_UPDATE_COOLDOWN`, in seconds.
pub const TRANSACTIONS_COOLDOWN: i64 = 6 * 3600;
/// `TRANSACTIONS_OVERLAP_DAYS`.
pub const TRANSACTIONS_OVERLAP_DAYS: i64 = 5;
/// `ACCOUNT_MOVEMENTS_MAX_LOOKBACK_DAYS`.
pub const ACCOUNT_MOVEMENTS_MAX_LOOKBACK_DAYS: i64 = 730;

/// Why an open banking use case did not complete, as Python raises it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BankingError {
    /// An exception of a provider.
    Provider(ProviderFailure),
    /// `EntityNotFound(id)`: `404 ENTITY_NOT_FOUND` with `str(id)`.
    EntityNotFound(Uuid),
    /// `ExecutionConflict`: `409 ALREADY_EXECUTING`.
    ExecutionConflict,
    /// A refusal of the database or a step Python does.
    Refusal(Refusal),
}

impl From<ProviderFailure> for BankingError {
    fn from(failure: ProviderFailure) -> Self {
        BankingError::Provider(failure)
    }
}

impl From<ReadError> for BankingError {
    fn from(error: ReadError) -> Self {
        BankingError::Refusal(error.into())
    }
}

impl From<Refusal> for BankingError {
    fn from(refusal: Refusal) -> Self {
        BankingError::Refusal(refusal)
    }
}

/// `self._lock` of the use cases that hold one: one run at a time per process.
#[derive(Debug, Default)]
pub struct UseCaseLocks {
    pub connect: Mutex<()>,
    pub fetch: Mutex<()>,
}

/// What the use cases read and write, for one request.
#[derive(Debug, Clone, Copy)]
pub struct OpenBankingPorts<'a> {
    pub entities: &'a dyn EntityStore,
    pub natural_ids: &'a dyn EntityByNaturalId,
    pub entity_writes: &'a dyn EntityWrites,
    pub external_entities: &'a dyn ExternalEntityStore,
    pub integrations: &'a dyn IntegrationPayloadStore,
    pub fetchers: &'a dyn ExternalEntityFetchers,
    pub tx: &'a dyn TransactionRunner,
    pub ids: &'a dyn IdGenerator,
    /// `datetime.now(tzlocal())` of the request.
    pub now: DateTime,
    /// `date.today()`.
    pub today: Date,
    pub time_zone: &'a TimeZone,
}

/// A missing fetcher, where Python indexes `external_entity_fetchers[provider]`
/// (`KeyError`) or calls a method of `None` (`AttributeError`).
fn fetcher<'a>(
    ports: &OpenBankingPorts<'a>,
    provider: ExternalIntegrationId,
    indexed: bool,
) -> Result<&'a dyn ExternalEntityFetcher, BankingError> {
    ports.fetchers.get(provider).ok_or_else(|| {
        BankingError::Provider(if indexed {
            ProviderFailure::Unexpected(format!(
                "<ExternalIntegrationId.{}: '{}'>",
                provider.as_str(),
                provider.as_str()
            ))
        } else {
            ProviderFailure::Unexpected("'NoneType' object has no attribute 'setup'".to_owned())
        })
    })
}

/// `provider.setup(await get_payloads_by_type(ENTITY_PROVIDER))`.
fn setup(ports: &OpenBankingPorts<'_>, provider: &dyn ExternalEntityFetcher) -> Result<(), BankingError> {
    let enabled = ports
        .integrations
        .get_payloads_by_type(ExternalIntegrationType::EntityProvider)?;
    provider.setup(&enabled)?;
    Ok(())
}

/// `GetAvailableExternalEntitiesImpl.execute`.
pub fn get_available_external_entities(
    ports: &OpenBankingPorts<'_>,
    country: &str,
    providers: Option<&[ExternalIntegrationId]>,
) -> Result<Vec<ProviderExternalEntityDetails>, BankingError> {
    let provider_ids = match providers {
        Some(providers) if !providers.is_empty() => providers.to_vec(),
        _ => vec![DEFAULT_PROVIDER],
    };
    // `{e.natural_id: e for e in setup_entities}`: the last entity wins.
    let mut by_natural_id: HashMap<Option<String>, Entity> = HashMap::new();
    for entity in ports.entities.get_all()? {
        by_natural_id.insert(entity.natural_id.clone(), entity);
    }
    let linked: HashSet<Uuid> = ports
        .external_entities
        .get_all()?
        .into_iter()
        .map(|external| external.entity_id)
        .collect();
    let enabled = ports
        .integrations
        .get_payloads_by_type(ExternalIntegrationType::EntityProvider)?;
    let mut candidates = Vec::new();
    for provider_id in provider_ids {
        let Some(provider) = ports.fetchers.get(provider_id) else {
            continue;
        };
        provider.setup(&enabled)?;
        candidates.extend(provider.get_entities(country)?);
    }
    Ok(candidates
        .into_iter()
        .filter(|candidate| {
            match by_natural_id.get(&Some(candidate.bic.clone())) {
                None => true,
                Some(entity) => {
                    entity.id.is_none_or(|id| !linked.contains(&id))
                        && entity.origin != EntityOrigin::Native
                }
            }
        })
        .collect())
}

/// `ConnectExternalEntityRequest`.
#[derive(Debug, Clone, PartialEq)]
pub struct ConnectRequest {
    pub institution_id: Option<String>,
    pub external_entity_id: Option<Uuid>,
    pub provider: Option<ExternalIntegrationId>,
    pub relink: bool,
    pub redirect_host: Option<String>,
    pub user_language: Option<String>,
    pub completion_url: Option<String>,
    pub psu_type: Option<PsuType>,
}

/// `ConnectExternalEntityImpl.execute`.
pub fn connect_external_entity(
    ports: &OpenBankingPorts<'_>,
    locks: &UseCaseLocks,
    request: &ConnectRequest,
) -> Result<ExternalEntityConnectionResult, BankingError> {
    let mut external_entity: Option<ExternalEntity> = None;
    let mut institution: Option<ProviderExternalEntityDetails> = None;
    let mut natural_id: Option<String> = None;
    let mut entity: Option<Entity> = None;
    let mut update_entity = false;
    let mut created_entity = false;
    let provider_id;
    let provider;
    if let Some(external_entity_id) = request.external_entity_id {
        let found = ports
            .external_entities
            .get_by_id(&external_entity_id.to_string())?
            .ok_or(BankingError::EntityNotFound(external_entity_id))?;
        entity = ports.entities.get_by_id(found.entity_id)?;
        provider_id = found.provider;
        provider = fetcher(ports, provider_id, true)?;
        setup(ports, provider)?;
        external_entity = Some(found);
    } else {
        provider_id = request.provider.unwrap_or(DEFAULT_PROVIDER);
        provider = fetcher(ports, provider_id, true)?;
        setup(ports, provider)?;
        let institution_id = request.institution_id.clone().unwrap_or_default();
        let details = provider
            .get_entity(&institution_id)?
            .ok_or(ProviderFailure::InstitutionNotFound)?;
        let natural = if details.bic.is_empty() {
            details.id.clone()
        } else {
            details.bic.clone()
        };
        match ports.natural_ids.get_by_natural_id(&natural)? {
            Some(mut found) => {
                if found.origin == EntityOrigin::Native {
                    return Err(ProviderFailure::InvalidValue(
                        "Cannot create existing entity as externally provided".to_owned(),
                    )
                    .into());
                }
                let found_id = found
                    .id
                    .ok_or_else(|| Refusal::PassOn("an entity without an id".to_owned()))?;
                external_entity = ports.external_entities.get_by_entity_id(found_id)?;
                if external_entity
                    .as_ref()
                    .is_some_and(|external| external.status == ExternalEntityStatus::Linked)
                    && found.origin == EntityOrigin::ExternallyProvided
                {
                    return Ok(ExternalEntityConnectionResult::code(
                        ExternalEntitySetupResponseCode::AlreadyLinked,
                    ));
                }
                found.icon_url = details.icon.clone();
                update_entity = true;
                entity = Some(found);
            }
            None => {
                if let Some(mut existing) = ports.entities.get_by_name(&details.name)?
                    && existing.origin == EntityOrigin::Manual
                {
                    // Python logs "Migrating manually created entity to externally provided".
                    existing.origin = EntityOrigin::ExternallyProvided;
                    existing.natural_id = Some(natural.clone());
                    entity = Some(existing);
                    update_entity = true;
                }
            }
        }
        natural_id = Some(natural);
        institution = Some(details);
    }

    let Ok(_guard) = locks.connect.try_lock() else {
        return Err(BankingError::ExecutionConflict);
    };

    let mut entity = match entity {
        Some(entity) => entity,
        None => {
            // `Entity(name=institution_details.name, ...)`, which fails on `None`.
            let details = institution.ok_or_else(|| {
                ProviderFailure::Unexpected("'NoneType' object has no attribute 'name'".to_owned())
            })?;
            let new = Entity {
                id: Some(uuid4(ports)?),
                name: details.name,
                natural_id: natural_id.clone(),
                r#type: details.r#type,
                origin: EntityOrigin::ExternallyProvided,
                icon_url: details.icon,
            };
            ports.tx.run(&mut || Ok(ports.entities.insert(&new)?))?;
            created_entity = true;
            new
        }
    };
    let entity_id = entity
        .id
        .ok_or_else(|| Refusal::PassOn("an entity without an id".to_owned()))?;
    let mut external_entity = match external_entity {
        Some(external) => external,
        None => ExternalEntity {
            id: uuid4(ports)?,
            entity_id,
            status: ExternalEntityStatus::Unlinked,
            provider: provider_id,
            date: None,
            provider_instance_id: None,
            payload: None,
        },
    };
    let login = LoginRequest {
        external_entity: external_entity.clone(),
        redirect_host: request.redirect_host.clone(),
        relink: request.relink,
        institution_id: request.institution_id.clone(),
        user_language: request.user_language.clone(),
        completion_url: request.completion_url.clone(),
        psu_type: request.psu_type,
    };
    let mut response = match provider.create_or_link(&login) {
        Ok(response) => response,
        Err(failure @ ProviderFailure::LinkError { orphan, .. }) => {
            if orphan {
                let id = external_entity.id;
                ports
                    .tx
                    .run(&mut || Ok(ports.external_entities.delete_by_id(id)?))?;
            }
            return Err(failure.into());
        }
        Err(ProviderFailure::PsuTypeNotSupported) if created_entity => {
            // Python binds the `UUID` itself, which `sqlite3` refuses: the
            // entity stays and the request fails.
            return Err(ProviderFailure::Unexpected(
                "Error binding parameter 1: type 'UUID' is not supported".to_owned(),
            )
            .into());
        }
        Err(failure) => return Err(failure.into()),
    };
    if response.code == ExternalEntitySetupResponseCode::ContinueWithLink {
        external_entity.date = Some(ports.now);
        external_entity.status = ExternalEntityStatus::Unlinked;
        external_entity.provider_instance_id = response.provider_instance_id.clone();
        external_entity.payload = response.payload.clone();
        let saved = ports.tx.run(&mut || {
            ports.external_entities.upsert(&external_entity)?;
            if update_entity {
                ports.entity_writes.update(&entity)?;
            }
            Ok(())
        });
        if let Err(error) = saved {
            // Best effort, as Python, which logs a failure.
            if let Some(instance) = response.provider_instance_id.as_deref() {
                let _ = provider.unlink(Some(instance));
            }
            return Err(error.into());
        }
        entity.id = Some(entity_id);
        response.id = Some(external_entity.id);
    }
    Ok(response)
}

fn uuid4(ports: &OpenBankingPorts<'_>) -> Result<Uuid, BankingError> {
    ports
        .ids
        .uuid4()
        .map_err(|error| BankingError::Refusal(Refusal::PassOn(error.0)))
}

/// What completing a link can fail with, as `complete_external_entity_link`
/// answers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompleteError {
    /// `ExternalEntityNotFound`: `404`.
    NotFound,
    /// `ExternalEntityLinkError`: `500` with its details.
    LinkError(Option<String>),
    /// `ValueError`: `400`.
    InvalidValue,
    /// Any other exception: `500`.
    Failed,
    /// Python does the work.
    PassOn(String),
}

/// `CompleteExternalEntityConnectionImpl.execute`; `payload` is the callback's
/// query in order, `external_entity_id` the id the route names.
pub fn complete_external_entity_connection(
    ports: &OpenBankingPorts<'_>,
    external_entity_id: Option<&str>,
    payload: &[(String, String)],
) -> Result<(), CompleteError> {
    let get = |key: &str| {
        payload
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    };
    if get("error").is_some() {
        // `request.payload.get("details")[0]`: the first character of the text.
        let details = get("details")
            .filter(|details| !details.is_empty())
            .and_then(|details| details.chars().next())
            .map(String::from);
        return Err(CompleteError::LinkError(details));
    }
    let raw_ref = get("ref");
    let is_callback = raw_ref.is_some();
    let external_entity_id = match external_entity_id.filter(|id| !id.is_empty()) {
        Some(id) => id,
        None => match raw_ref {
            Some(reference) => reference,
            None => return Err(CompleteError::InvalidValue),
        },
    };
    let failed = |error: ReadError| match Refusal::from(error) {
        Refusal::PassOn(reason) => CompleteError::PassOn(reason),
        _ => CompleteError::Failed,
    };
    let Some(mut external_entity) = ports
        .external_entities
        .get_by_id(external_entity_id)
        .map_err(failed)?
    else {
        return Err(CompleteError::NotFound);
    };
    if external_entity.status == ExternalEntityStatus::Linked {
        return Ok(());
    }
    let provider = ports
        .fetchers
        .get(external_entity.provider)
        .ok_or(CompleteError::Failed)?;
    let enabled = ports
        .integrations
        .get_payloads_by_type(ExternalIntegrationType::EntityProvider)
        .map_err(failed)?;
    let provider_failed = |failure: ProviderFailure| match failure {
        ProviderFailure::LinkError { details, .. } => CompleteError::LinkError(details),
        ProviderFailure::EntityNotFound => CompleteError::NotFound,
        ProviderFailure::InvalidValue(_) => CompleteError::InvalidValue,
        ProviderFailure::PassOn(reason) => CompleteError::PassOn(reason),
        _ => CompleteError::Failed,
    };
    provider.setup(&enabled).map_err(provider_failed)?;
    let completion = provider
        .complete_link(&external_entity, payload)
        .map_err(provider_failed)?;
    if !is_callback && !completion.linked {
        return Err(CompleteError::LinkError(Some(
            "Entity not properly linked.".to_owned(),
        )));
    }
    if let Some(instance) = completion.provider_instance_id {
        external_entity.provider_instance_id = Some(instance);
    }
    if let Some(payload) = completion.payload {
        external_entity.payload = Some(payload);
    }
    external_entity.status = ExternalEntityStatus::Linked;
    ports
        .tx
        .run(&mut || Ok(ports.external_entities.upsert(&external_entity)?))
        .map_err(|refusal| match refusal {
            Refusal::PassOn(reason) => CompleteError::PassOn(reason),
            _ => CompleteError::Failed,
        })
}

/// What deleting an external entity also deletes.
#[derive(Debug, Clone, Copy)]
pub struct DeletePorts<'a> {
    pub transactions: &'a dyn FetchedTransactions,
    pub last_fetches: &'a dyn LastFetchesDelete,
}

/// `DeleteExternalEntityImpl.execute`; `Ok(false)` for an unknown id.
pub fn delete_external_entity(
    ports: &OpenBankingPorts<'_>,
    deletes: &DeletePorts<'_>,
    external_entity_id: Uuid,
) -> Result<bool, BankingError> {
    let Some(external_entity) = ports
        .external_entities
        .get_by_id(&external_entity_id.to_string())?
    else {
        return Ok(false);
    };
    let provider = fetcher(ports, external_entity.provider, false)?;
    setup(ports, provider)?;
    match provider.unlink(external_entity.provider_instance_id.as_deref()) {
        Ok(()) => {}
        // Python logs a warning and deletes it all the same.
        Err(ProviderFailure::EntityNotFound) => {}
        Err(failure) => return Err(failure.into()),
    }
    let entity_id = external_entity.entity_id;
    ports.tx.run(&mut || {
        deletes
            .transactions
            .delete_by_entity_and_source(entity_id, DataSource::Real)?;
        deletes.last_fetches.delete_by_entity_id(entity_id)?;
        ports.external_entities.delete_by_id(external_entity.id)?;
        Ok(())
    })?;
    Ok(true)
}

/// `FetchResult` as the route answers it: the code and the details.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchOutcome {
    pub code: FetchResultCode,
    pub details: Option<FetchDetails>,
}

/// The details of a fetch result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchDetails {
    /// `{"lastUpdate": ..., "wait": ...}` of a cooldown.
    Cooldown { last_update: String, wait: i64 },
    /// `{"completedFeatures": [...], "failedFeatures": [...]?}`.
    Features {
        completed: Vec<Feature>,
        failed: Vec<Feature>,
    },
}

impl FetchOutcome {
    fn code(code: FetchResultCode) -> Self {
        FetchOutcome {
            code,
            details: None,
        }
    }
}

/// What a fetch reads and writes beyond the common ports.
#[derive(Debug, Clone, Copy)]
pub struct FetchPorts<'a> {
    pub positions: &'a dyn PositionStore,
    pub last_fetches: &'a dyn LastFetchesPort,
    pub last_fetch_writes: &'a dyn LastFetchesStore,
    pub transactions: &'a dyn FetchedTransactions,
    pub config: &'a dyn ConfigPort,
    pub rules: &'a dyn LabelingRuleStore,
    pub labeler: TransactionLabeler<'a>,
}

/// Whether a stored time is in the past by at least `seconds`, and how long ago
/// it was, in microseconds; `None` where Python cannot subtract (a naive time).
fn elapsed_micros(now: &DateTime, then: &DateTime) -> Option<i128> {
    Some(now.timestamp_micros()? - then.timestamp_micros()?)
}

/// `handle_cooldown(records, cooldown)`.
fn handle_cooldown(
    ports: &OpenBankingPorts<'_>,
    records: &[&FetchRecord],
    cooldown: i64,
) -> Result<Option<FetchOutcome>, BankingError> {
    let Some(last) = records.first().map(|record| record.date) else {
        return Ok(None);
    };
    let elapsed = elapsed_micros(&ports.now, &last)
        .ok_or_else(|| Refusal::PassOn("a naive time of a fetch".to_owned()))?;
    let cooldown_micros = i128::from(cooldown) * 1_000_000;
    if elapsed >= cooldown_micros {
        return Ok(None);
    }
    // `int(update_cooldown - elapsed)`, toward zero.
    let wait = (cooldown_micros - elapsed) / 1_000_000;
    let local = last
        .to_local(ports.time_zone)
        .ok_or_else(|| Refusal::PassOn("a time beyond the calendar".to_owned()))?;
    Ok(Some(FetchOutcome {
        code: FetchResultCode::Cooldown,
        details: Some(FetchDetails::Cooldown {
            last_update: local.isoformat(),
            wait: i64::try_from(wait).unwrap_or(i64::MAX),
        }),
    }))
}


/// Whether the external labeling runs after a fetch: enabled, with providers,
/// and run automatically (`classify_external(..., LabelingTrigger.AUTO)`).
pub fn external_labeling_runs(settings: &PartialSettings) -> bool {
    let Some(labeling) = &settings.labeling else {
        return false;
    };
    let config = &labeling.external;
    // `effective_ai_providers(default, override)`: `list(override or default)`.
    let entries = if config.providers.is_empty() {
        settings
            .ai
            .as_ref()
            .map_or(0, |ai| ai.providers.len())
    } else {
        config.providers.len()
    };
    config.enabled && entries > 0 && config.auto_run
}

fn uses_regex(rule: &LabelingRule) -> bool {
    rule.conditions.iter().any(|conditions| {
        conditions
            .text
            .as_ref()
            .is_some_and(|text| text.operator == TextMatchOperator::Regex)
    })
}

/// `FetchExclusions(rules)`: the excluded IBANs.
#[derive(Debug, Clone, Default)]
struct Exclusions(HashSet<String>);

impl Exclusions {
    fn matches(&self, iban: Option<&str>) -> bool {
        match iban.and_then(normalize_iban) {
            Some(iban) => self.0.contains(&iban),
            // `normalize_iban(None)` is `None`, never an excluded value.
            None => false,
        }
    }
}

/// `ExternalFetchRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchRequest {
    pub external_entity_id: Uuid,
    pub features: Option<Vec<Feature>>,
    pub deep: bool,
}

/// `FetchExternalFinancialDataImpl.execute`.
pub fn fetch_external_financial_data(
    ports: &OpenBankingPorts<'_>,
    fetch: &FetchPorts<'_>,
    locks: &UseCaseLocks,
    request: &FetchRequest,
) -> Result<FetchOutcome, BankingError> {
    let external_entity_id = request.external_entity_id;
    let external_entity = ports
        .external_entities
        .get_by_id(&external_entity_id.to_string())?
        .ok_or(BankingError::EntityNotFound(external_entity_id))?;
    let entity_id = external_entity.entity_id;
    let entity = match ports.entities.get_by_id(entity_id)? {
        Some(entity) if entity.origin == EntityOrigin::ExternallyProvided => entity,
        _ => return Err(BankingError::EntityNotFound(entity_id)),
    };
    if external_entity.status != ExternalEntityStatus::Linked {
        return Ok(FetchOutcome::code(FetchResultCode::LinkExpired));
    }
    let features = request
        .features
        .clone()
        .unwrap_or_else(|| vec![Feature::Position, Feature::Transactions]);
    if features.is_empty()
        || features
            .iter()
            .any(|feature| !matches!(feature, Feature::Position | Feature::Transactions))
    {
        return Ok(FetchOutcome::code(FetchResultCode::FeatureNotSupported));
    }

    let Ok(_guard) = locks.fetch.try_lock() else {
        return Err(BankingError::ExecutionConflict);
    };

    let last_fetch = fetch.last_fetches.get_by_entity_id(entity_id)?;
    let of = |feature: Feature| -> Vec<&FetchRecord> {
        last_fetch
            .iter()
            .filter(|record| record.feature == feature)
            .collect()
    };
    let transactions_due = transactions_due(ports, &last_fetch)?;
    if features.contains(&Feature::Position) {
        if let Some(cooldown) = handle_cooldown(ports, &of(Feature::Position), POSITION_COOLDOWN)? {
            return Ok(cooldown);
        }
    } else if !transactions_due
        && let Some(cooldown) =
            handle_cooldown(ports, &of(Feature::Transactions), TRANSACTIONS_COOLDOWN)?
    {
        return Ok(cooldown);
    }

    let settings = fetch
        .config
        .load_sections(&[SettingsSection::Assets].into_iter().collect())
        .map_err(|error| Refusal::PassOn(error.0))?;
    let exclusions = Exclusions(
        settings
            .assets
            .as_ref()
            .map(|assets| {
                assets
                    .accounts
                    .exclusions
                    .iter()
                    .map(|exclusion| exclusion.value().to_owned())
                    .collect()
            })
            .unwrap_or_default(),
    );

    let fetch_transactions = features.contains(&Feature::Transactions) && transactions_due;
    // What Rust leaves to Python, checked before the providers are asked: the
    // external labeling of new movements (an AI provider, P11), rules Python
    // matches with its `re` module, and a deep fetch that keeps the labels of
    // the movements it replaces.
    if fetch_transactions {
        let labeling = fetch
            .config
            .load_sections(
                &[SettingsSection::Labeling, SettingsSection::Ai]
                    .into_iter()
                    .collect(),
            )
            .map_err(|error| Refusal::PassOn(error.0))?;
        if external_labeling_runs(&labeling) {
            return Err(Refusal::PassOn("the external labeling of a fetch".to_owned()).into());
        }
        if fetch.rules.get_enabled()?.iter().any(uses_regex) {
            return Err(Refusal::PassOn("a REGEX labeling rule".to_owned()).into());
        }
        if request.deep
            && fetch
                .transactions
                .has_by_entity_and_source(entity_id, DataSource::Real)?
        {
            return Err(Refusal::PassOn("a deep fetch over stored movements".to_owned()).into());
        }
    }
    let (from_date, registered) = if fetch_transactions {
        let latest = if request.deep {
            None
        } else {
            fetch.transactions.get_latest_account_tx_date(entity_id)?
        };
        let from_date = match latest {
            Some(latest) => latest
                .date()
                .and_then(|day| add_days(day, -TRANSACTIONS_OVERLAP_DAYS)),
            None => add_days(ports.today, -ACCOUNT_MOVEMENTS_MAX_LOOKBACK_DAYS),
        }
        .ok_or_else(|| Refusal::PassOn("a date beyond the calendar".to_owned()))?;
        let registered = if request.deep {
            HashSet::new()
        } else {
            fetch.transactions.get_refs_by_entity(entity_id)?
        };
        (Some(from_date), registered)
    } else {
        (None, HashSet::new())
    };

    let provider = fetcher(ports, external_entity.provider, true)?;
    setup(ports, provider)?;

    let mut completed = Vec::new();
    if features.contains(&Feature::Position) {
        let accounts = match provider.accounts(&external_entity) {
            Ok(accounts) => accounts,
            Err(ProviderFailure::Failed) => {
                return Ok(FetchOutcome::code(FetchResultCode::RemoteFailed));
            }
            Err(ProviderFailure::LinkExpired) => {
                ports.tx.run(&mut || {
                    Ok(ports
                        .external_entities
                        .update_status(external_entity_id, ExternalEntityStatus::Unlinked)?)
                })?;
                return Ok(FetchOutcome::code(FetchResultCode::LinkExpired));
            }
            Err(failure) => return Err(failure.into()),
        };
        let position = position_of(ports, &entity, accounts, &exclusions)?;
        ports.tx.run(&mut || {
            fetch.positions.save(&position)?;
            update_last_fetch(ports, fetch, entity_id, Feature::Position)
        })?;
        completed.push(Feature::Position);
    }

    let mut failed = Vec::new();
    if let Some(from_date) = from_date {
        match fetch_and_store_transactions(
            ports,
            fetch,
            provider,
            &external_entity,
            &entity,
            &exclusions,
            from_date,
            &registered,
            request.deep,
        ) {
            Ok(()) => completed.push(Feature::Transactions),
            // Python logs the failure and reports the feature as failed.
            Err(_) => failed.push(Feature::Transactions),
        }
    }

    let code = if failed.is_empty() {
        FetchResultCode::Completed
    } else if completed.is_empty() {
        FetchResultCode::RemoteFailed
    } else {
        FetchResultCode::PartiallyCompleted
    };
    Ok(FetchOutcome {
        code,
        details: Some(FetchDetails::Features { completed, failed }),
    })
}

/// `_transactions_due(last_fetch)`.
fn transactions_due(
    ports: &OpenBankingPorts<'_>,
    last_fetch: &[FetchRecord],
) -> Result<bool, BankingError> {
    let Some(record) = last_fetch
        .iter()
        .find(|record| record.feature == Feature::Transactions)
    else {
        return Ok(true);
    };
    let elapsed = elapsed_micros(&ports.now, &record.date)
        .ok_or_else(|| Refusal::PassOn("a naive time of a fetch".to_owned()))?;
    Ok(elapsed >= i128::from(TRANSACTIONS_COOLDOWN) * 1_000_000)
}

/// `GlobalPosition(id=uuid4(), entity=entity, products={ACCOUNT: Accounts(...)})`
/// with the excluded accounts left out (`apply_to_position`).
fn position_of(
    ports: &OpenBankingPorts<'_>,
    entity: &Entity,
    accounts: Vec<Account>,
    exclusions: &Exclusions,
) -> Result<GlobalPosition, BankingError> {
    let mut entries = Vec::new();
    for mut account in accounts {
        if exclusions.matches(account.iban.as_deref()) {
            continue;
        }
        account.id = Some(uuid4(ports)?);
        entries.push(account);
    }
    let mut position = GlobalPosition::new(uuid4(ports)?, entity.clone(), ports.now);
    let mut products = ProductPositions::new();
    products.insert(
        ProductType::Account,
        ProductPosition::Accounts(Accounts { entries }),
    );
    position.products = products;
    Ok(position)
}

/// `_update_last_fetch(entity_id, [feature])`.
fn update_last_fetch(
    ports: &OpenBankingPorts<'_>,
    fetch: &FetchPorts<'_>,
    entity_id: Uuid,
    feature: Feature,
) -> Result<(), Refusal> {
    let id = ports
        .ids
        .uuid4()
        .map_err(|error| Refusal::PassOn(error.0))?;
    fetch.last_fetch_writes.save(&[(
        id,
        FetchRecord {
            entity_id,
            feature,
            date: ports.now,
            entity_account_id: None,
        },
    )])?;
    Ok(())
}

/// `_fetch_and_store_transactions`, for a fetch whose stored movements need not be
/// kept (the deep fetch over stored ones goes to Python).
#[allow(clippy::too_many_arguments)]
fn fetch_and_store_transactions(
    ports: &OpenBankingPorts<'_>,
    fetch: &FetchPorts<'_>,
    provider: &dyn ExternalEntityFetcher,
    external_entity: &ExternalEntity,
    entity: &Entity,
    exclusions: &Exclusions,
    from_date: Date,
    registered: &HashSet<String>,
    deep: bool,
) -> Result<(), BankingError> {
    let fetched = provider.transactions(external_entity, from_date, registered)?;
    let mut seen: HashSet<String> = registered.clone();
    let mut new_txs: Vec<AccountTx> = Vec::new();
    for tx in fetched {
        // `exclusions.apply_to_transactions`: the movements of excluded accounts.
        if exclusions.matches(tx.iban.as_deref()) {
            continue;
        }
        if !seen.insert(tx.r#ref.clone()) {
            continue;
        }
        let date = DateTime::local_midnight(tx.date, ports.time_zone)
            .ok_or_else(|| Refusal::PassOn("a day beyond the calendar".to_owned()))?;
        new_txs.push(tx.into_account_tx(uuid4(ports)?, entity, date));
    }
    let entity_id = entity
        .id
        .ok_or_else(|| Refusal::PassOn("an entity without an id".to_owned()))?;
    let new_ids: Vec<Uuid> = new_txs.iter().filter_map(|tx| tx.base.id).collect();
    let store = |label: bool| {
        ports.tx.run(&mut || {
            if deep {
                fetch
                    .transactions
                    .delete_by_entity_and_source(entity_id, DataSource::Real)?;
            }
            if !new_txs.is_empty() {
                fetch.transactions.save_account(&new_txs)?;
                if label {
                    fetch.labeler.classify(&AccountTxSelection {
                        ids: Some(new_ids.clone()),
                        ..AccountTxSelection::default()
                    })?;
                }
            }
            update_last_fetch(ports, fetch, entity_id, Feature::Transactions)
        })
    };
    match store(true) {
        Ok(()) => Ok(()),
        // The rule labeling needs Python (two candidates for a transfer): the
        // movements are saved without it (docs/rust-backend.md, "Open banking").
        Err(Refusal::PassOn(_)) => Ok(store(false)?),
        Err(refusal) => Err(refusal.into()),
    }
}

/// `ConnectExternalIntegrationImpl.execute` for Enable Banking and GoCardless:
/// the payload checked with the provider, then stored. `payload_json` is
/// `json.dumps(payload)` of the request's payload in its order.
pub fn connect_banking_integration(
    integrations: &dyn IntegrationPayloadStore,
    connectable: &dyn ConnectableIntegration,
    tx: &dyn TransactionRunner,
    integration: ExternalIntegrationId,
    payload: &ExternalIntegrationPayload,
    payload_json: &str,
) -> Result<(), BankingError> {
    let schema = integration.payload_schema().unwrap_or(&[]);
    if schema
        .iter()
        .any(|(key, _)| !payload.0.contains_key(*key))
    {
        return Err(ProviderFailure::Setup(IntegrationSetupErrorCode::InvalidCredentials).into());
    }
    match connectable.setup_integration(integration, payload) {
        Ok(()) => {}
        Err(failure @ (ProviderFailure::Setup(_) | ProviderFailure::PassOn(_))) => {
            return Err(failure.into());
        }
        Err(_) => {
            return Err(ProviderFailure::Setup(IntegrationSetupErrorCode::Unknown).into());
        }
    }
    tx.run(&mut || Ok(integrations.activate(integration, payload_json)?))?;
    Ok(())
}

/// `DisconnectExternalIntegrationImpl.execute` for Enable Banking and
/// GoCardless, whose `teardown` does nothing.
pub fn disconnect_banking_integration(
    integrations: &dyn IntegrationPayloadStore,
    tx: &dyn TransactionRunner,
    integration: ExternalIntegrationId,
) -> Result<(), BankingError> {
    tx.run(&mut || Ok(integrations.deactivate(integration)?))?;
    Ok(())
}
