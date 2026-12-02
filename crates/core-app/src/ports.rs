// SPDX-License-Identifier: AGPL-3.0-only

//! Ports of the application layer, the counterpart of `ferrofolio/application/ports`.

pub mod market;
pub mod open_banking;

use std::collections::BTreeSet;
use std::fmt::Debug;

use core_domain::Uuid;
use core_domain::auto_contributions::{ContributionQueryRequest, EntityContributions};
use core_domain::cashflow::IgnoredRecurringMovement;
use core_domain::crypto::CryptoWallet;
use core_domain::dates::Date;
use core_domain::datetime::DateTime;
use core_domain::earnings_expenses::{PendingFlow, PeriodicFlow};
use core_domain::entity::Entity;
use core_domain::entity_account::EntityAccount;
use core_domain::exception::CalculationError;
use core_domain::external_entity::ExternalEntity;
use core_domain::external_integration::{
    ExternalIntegration, ExternalIntegrationId, ExternalIntegrationType,
};
use core_domain::fetch_record::FetchRecord;
use core_domain::gains_timeline::{
    AssetSnapshot, GainsAssetFilter, GainsFlow, GainsSettlement, GainsSplit,
};
use core_domain::global_position::{GlobalPosition, Loan, PositionQueryRequest, PositionsByEntity};
use core_domain::historic::{HistoricEntry, HistoricQueryRequest};
use core_domain::labeling::{Label, LabelingRule};
use core_domain::loan_calculator::{LoanCalculationParams, LoanCalculationResult};
use core_domain::mcp::McpConfig;
use core_domain::native_entity::FinancialEntityCredentialsEntry;
use core_domain::networth_timeline::{MortgageValuation, NetworthTimelinePoint};
use core_domain::real_estate::RealEstate;
use core_domain::settings::SectionConfig;
use core_domain::settings::{PartialSettings, SettingsSection};
use core_domain::telemetry::TelemetryConsent;
use core_domain::template::Template;
use core_domain::template_type::TemplateType;
use core_domain::transactions::{
    AccountTx, AccountTxSelection, InvestmentTx, LabelOrigin, TransactionQueryRequest, Tx, TxLabel,
};
use core_domain::virtual_data::VirtualDataImport;

/// The current date and time. Injected so that calculations are reproducible in
/// tests.
pub trait Clock: Send + Sync + Debug {
    /// Today in the server's local time zone, like Python's `date.today()`.
    fn today(&self) -> Date;

    /// Now, aware, like Python's `datetime.now(tzlocal())`; `None` outside the
    /// years Python's `datetime` holds.
    fn now(&self) -> Option<DateTime>;
}

/// A clock that always returns the same date, and midnight in UTC of it as now.
#[derive(Debug, Clone, Copy)]
pub struct FixedClock(pub Date);

impl Clock for FixedClock {
    fn today(&self) -> Date {
        self.0
    }

    fn now(&self) -> Option<DateTime> {
        DateTime::from_isoformat(&format!("{}T00:00:00+00:00", self.0)).ok()
    }
}

/// `LoanCalculatorPort`: computes the next installment of a loan.
pub trait LoanCalculatorPort: Send + Sync + Debug {
    fn calculate(
        &self,
        params: &LoanCalculationParams,
    ) -> Result<LoanCalculationResult, CalculationError>;

    /// `next_installment_date(start, end, frequency, today)`: the due date of the
    /// installment due on or after `today`, the last one once all are past.
    fn next_installment_date(
        &self,
        start: Date,
        end: Date,
        frequency: core_domain::global_position::InstallmentFrequency,
        today: Date,
    ) -> Result<Date, CalculationError>;
}

/// A port failed in a way its caller cannot handle. Python raises an exception
/// there, which the API answers with `500 UNEXPECTED_ERROR` and its message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortError(pub String);

impl std::fmt::Display for PortError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PortError {}

/// `ConfigPort`: the stored settings.
///
/// Ports that read the user's database are built for one request from the
/// database the login opened, so they borrow it and need not be `Send`.
pub trait ConfigPort: Debug {
    /// `load_sections`: each section asked for as stored, or its default when
    /// nothing valid is stored, with the time of the last change among them.
    fn load_sections(
        &self,
        sections: &BTreeSet<SettingsSection>,
    ) -> Result<PartialSettings, PortError>;
}

/// `LabelPort`: the labels of transactions, the reading half.
pub trait LabelPort: Debug {
    /// `get_all`: every label, those with a key first, then by creation and name.
    fn get_all(&self) -> Result<Vec<Label>, PortError>;

    /// `get_usage`: how many transactions carry each label, by the label's id
    /// (`str(UUID(...))`); labels no transaction carries are missing.
    fn get_usage(&self) -> Result<std::collections::HashMap<String, u64>, PortError>;
}

/// Why a port could not read what it was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadError {
    /// The read failed as it fails in Python, which answers `500`.
    Failed(PortError),
    /// The stored data has a form Python's writer does not produce and Rust does
    /// not read exactly as Python does, such as a value of the wrong type that
    /// pydantic may coerce. The route passes the request on to Python, which
    /// answers as it always has.
    Unreadable(String),
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReadError::Failed(error) => write!(f, "{error}"),
            ReadError::Unreadable(reason) => write!(f, "unreadable stored data: {reason}"),
        }
    }
}

impl std::error::Error for ReadError {}

impl From<PortError> for ReadError {
    fn from(error: PortError) -> Self {
        ReadError::Failed(error)
    }
}

/// `LabelingRulePort`: the rules that label transactions, the reading half.
pub trait LabelingRulePort: Debug {
    /// `get_all(enabled_only=False)`: every rule, by creation and id.
    fn get_all(&self) -> Result<Vec<LabelingRule>, ReadError>;
}

/// `PeriodicFlowPort`: the recurring earnings and expenses, the reading half.
pub trait PeriodicFlowPort: Debug {
    /// `get_all`: every flow in the order the database returns them, each with
    /// its real estate link and without a next date.
    fn get_all(&self) -> Result<Vec<PeriodicFlow>, ReadError>;
}

/// `PendingFlowPort`: the single expected earnings and expenses, the reading half.
pub trait PendingFlowPort: Debug {
    /// `get_all`: every flow in the order the database returns them.
    fn get_all(&self) -> Result<Vec<PendingFlow>, ReadError>;
}

/// `AutoContributionsPort`: the periodic contributions, the reading half.
pub trait AutoContributionsPort: Debug {
    /// `get_all_grouped_by_entity`: the contributions by entity id, in the order
    /// the database returns the rows.
    fn get_all_grouped_by_entity(
        &self,
        query: &ContributionQueryRequest,
    ) -> Result<EntityContributions, ReadError>;
}

/// `EntityPort`: the reading half of the entities the use cases need.
pub trait EntityPort: Debug {
    /// `get_disabled_entities`: the ids of the entities whose data is excluded.
    fn get_disabled_entities(&self) -> Result<Vec<Uuid>, ReadError>;

    /// `get_all`: every entity, in the order the database returns them.
    fn get_all(&self) -> Result<Vec<Entity>, ReadError>;
}

/// `EntityPort.get_by_natural_id`: the entity a natural id names, the first row
/// of `SELECT * FROM entities WHERE natural_id = ?`.
pub trait EntityByNaturalId: Debug {
    fn get_by_natural_id(&self, natural_id: &str) -> Result<Option<Entity>, ReadError>;
}

/// `PositionPort`: the positions, the reading half.
pub trait PositionPort: Debug {
    /// `get_last_by_entity_broken_down`: the latest real positions of each entity,
    /// one for each of its accounts, followed by the positions of the last import
    /// of virtual data, each with its products.
    fn get_last_by_entity_broken_down(
        &self,
        query: &PositionQueryRequest,
    ) -> Result<PositionsByEntity, ReadError>;

    /// `get_last_grouped_by_entity(query)`: the positions of each entity added
    /// together (`_aggregate_positions` of the real ones, plus that of the
    /// virtual ones), in the order of `get_last_by_entity_broken_down`.
    fn get_last_grouped_by_entity(
        &self,
        query: &PositionQueryRequest,
    ) -> Result<indexmap::IndexMap<Entity, GlobalPosition>, ReadError>;

    /// `get_loans_by_hash(hashes)`: the loans of the latest position of each entity
    /// and account whose hash is one of these, by hash; of two with the same hash
    /// the one the database returns last.
    fn get_loans_by_hash(
        &self,
        hashes: &[String],
    ) -> Result<indexmap::IndexMap<String, Loan>, ReadError>;
}

/// `CredentialsPort`: the stored logins, the reading half. The credentials
/// themselves are never read.
pub trait CredentialsPort: Debug {
    /// `get_available_entities`: every stored login, without its credentials.
    fn get_available_entities(&self) -> Result<Vec<FinancialEntityCredentialsEntry>, ReadError>;
}

/// `EntityAccountPort`: the accounts of the user at entities, the reading half.
pub trait EntityAccountPort: Debug {
    /// `get_by_ids`: the accounts with these ids that are not deleted.
    fn get_by_ids(&self, ids: &[Uuid]) -> Result<Vec<EntityAccount>, ReadError>;
}

/// `ExternalEntityPort`: the links to entities through providers, the reading half.
pub trait ExternalEntityPort: Debug {
    /// `get_by_entity_id`: the first link of the entity.
    fn get_by_entity_id(&self, entity_id: Uuid) -> Result<Option<ExternalEntity>, ReadError>;
}

/// `ExternalIntegrationPort`: the integrations, the reading half.
pub trait ExternalIntegrationPort: Debug {
    /// `get_all`: every integration, in the order the database returns them.
    fn get_all(&self) -> Result<Vec<ExternalIntegration>, ReadError>;

    /// The ids of `get_payloads_by_type(type)`: the integrations of the type that
    /// are switched on with a payload. The payloads, which hold credentials, are
    /// checked as Python reads them but not returned.
    fn get_connected_by_type(
        &self,
        r#type: ExternalIntegrationType,
    ) -> Result<Vec<ExternalIntegrationId>, ReadError>;

    /// Whether `get_payload(integration)` is not `None`: the integration is
    /// switched on with a payload. The payload is checked as Python reads it but
    /// not returned.
    fn has_payload(&self, integration: ExternalIntegrationId) -> Result<bool, ReadError>;
}

/// `CryptoWalletPort`: the connected wallets, the reading half.
pub trait CryptoWalletPort: Debug {
    /// `get_by_entity_id(entity_id, hd_addresses=False)`: the wallets of the entity,
    /// without the derived addresses of HD wallets.
    fn get_by_entity_id(&self, entity_id: Uuid) -> Result<Vec<CryptoWallet>, ReadError>;
}

/// `LastFetchesPort`: when each feature was last fetched, the reading half.
pub trait LastFetchesPort: Debug {
    /// `get_by_entity_id`: the records of the entity.
    fn get_by_entity_id(&self, entity_id: Uuid) -> Result<Vec<FetchRecord>, ReadError>;
}

/// `VirtualImportRegistry`: the imports of virtual data, the reading half.
pub trait VirtualImportRegistry: Debug {
    /// `get_last_import_records()`: the records of the latest import.
    fn get_last_import_records(&self) -> Result<Vec<VirtualDataImport>, ReadError>;
}

/// `TransactionPort`: the transactions, the reading half.
pub trait TransactionPort: Debug {
    /// `get_by_filters`: one page of the transactions of the query, account and
    /// investment transactions together, in the order the query sorts them, each
    /// account transaction with its labels and transfer pair.
    fn get_by_filters(&self, query: &TransactionQueryRequest) -> Result<Vec<Tx>, ReadError>;

    /// `get_account_txs(selection)`: the account transactions of the selection,
    /// newest first, each with its labels and transfer pair.
    fn get_account_txs(&self, selection: &AccountTxSelection) -> Result<Vec<AccountTx>, ReadError>;

    /// `get_investment_txs_in_range(entity_ids, from_date, to_date)`: the
    /// investment transactions of the days, both included, oldest first.
    fn get_investment_txs_in_range(
        &self,
        entity_ids: Option<&[Uuid]>,
        from_date: Date,
        to_date: Date,
    ) -> Result<Vec<InvestmentTx>, ReadError>;
}

/// `IgnoredRecurringMovementPort`: the recurring movements the user ignores, the
/// reading half.
pub trait IgnoredRecurringMovementPort: Debug {
    /// `get_all`: every entry, in the order they were created.
    fn get_all(&self) -> Result<Vec<IgnoredRecurringMovement>, ReadError>;
}

/// `RealEstatePort`: the properties, the reading half.
pub trait RealEstatePort: Debug {
    /// `get_all`: every property by name, each with its flows.
    fn get_all(&self) -> Result<Vec<RealEstate>, ReadError>;
}

/// `TemplatePort`: the import and export templates, the reading half.
pub trait TemplatePort: Debug {
    /// `get_by_type(template_type)`: the templates of the type.
    fn get_by_type(&self, template_type: TemplateType) -> Result<Vec<Template>, ReadError>;
}

/// `McpConfigPort`: the configuration of the MCP server, the reading half.
pub trait McpConfigPort: Debug {
    /// `get()`: the stored configuration, or the defaults.
    fn get(&self) -> Result<McpConfig, ReadError>;
}

/// `secrets.token_urlsafe(32)`: 32 bytes of a CSPRNG in URL-safe Base64. The
/// tokens authorise clients and are never logged.
pub trait TokenGenerator: Debug {
    fn token_urlsafe(&self) -> Result<String, PortError>;
}

/// `McpConfigPort`, the writing half.
pub trait McpConfigStore: McpConfigPort {
    /// `save(config)`: the one row of the configuration. Python writes it without
    /// recording a change of the data (`skip_last_update`).
    fn save(&self, config: &McpConfig) -> Result<(), ReadError>;
}

/// `TemplatePort`, the writing half and the lookups of the writes.
pub trait TemplateStore: TemplatePort {
    /// `get_by_id(template_id)`.
    fn get_by_id(&self, template_id: Uuid) -> Result<Option<Template>, ReadError>;
    /// `get_by_name_and_type(name, template_type)`: the first template stored
    /// with that name and type.
    fn get_by_name_and_type(
        &self,
        name: &str,
        template_type: TemplateType,
    ) -> Result<Option<Template>, ReadError>;
    /// `save(template)`: a new template with the template's id.
    fn save(&self, template: &Template) -> Result<(), ReadError>;
    /// `update(template)`: the template with the template's id.
    fn update(&self, template: &Template) -> Result<(), ReadError>;
    /// `delete(template_id)`.
    fn delete(&self, template_id: Uuid) -> Result<(), ReadError>;
}

/// `TelemetryConsentPort`: the consent to error reporting, the reading half.
/// Python writes a new consent when none is stored, which Rust leaves to it.
pub trait TelemetryConsentPort: Debug {
    /// `get()`: the stored consent.
    fn get(&self) -> Result<TelemetryConsent, ReadError>;
}

/// `HistoricPort`: the history of finished investments, the reading half.
pub trait HistoricPort: Debug {
    /// `get_by_filters`: one page of the entries of the query, each with its
    /// related transactions when `fetch_related_txs` asks for them.
    fn get_by_filters(
        &self,
        query: &HistoricQueryRequest,
        fetch_related_txs: bool,
    ) -> Result<Vec<HistoricEntry>, ReadError>;
}

/// The exchange rates, `rates[target][source]`, as the exchange-rate storage
/// gives them (`market::ExchangeRateStorage`). A use case given `None` stops
/// where it would need a rate; the routes give it the server's rates.
pub type ExchangeRateTable = core_domain::exchange_rate::ExchangeRates;

/// `GainsTimelinePort`: what the gains timeline reads.
pub trait GainsTimelinePort: Debug {
    /// `get_asset_snapshots`: the snapshots of the entities, without those that
    /// a later one before `from_date` replaces.
    fn get_asset_snapshots(
        &self,
        assets: &[GainsAssetFilter],
        entity_ids: &[String],
        from_date: Option<Date>,
    ) -> Result<Vec<AssetSnapshot>, ReadError>;

    /// `get_flows`: the investment transactions of the product types.
    fn get_flows(
        &self,
        assets: &[GainsAssetFilter],
        entity_ids: &[String],
    ) -> Result<Vec<GainsFlow>, ReadError>;

    /// `get_split_ratios`: the split ratios stored with transactions.
    fn get_split_ratios(&self, assets: &[GainsAssetFilter]) -> Result<Vec<GainsSplit>, ReadError>;

    /// `get_settlements`: the settled investments without settling transactions.
    fn get_settlements(
        &self,
        assets: &[GainsAssetFilter],
        entity_ids: &[String],
    ) -> Result<Vec<GainsSettlement>, ReadError>;
}

/// `InstrumentPriceHistoryPort`: the instrument prices, splits and resolved
/// symbols Python caches in the database for the gains timeline. Every write is a
/// transaction of its own that does not record a change of the data, as
/// Python's `tx(skip_last_update=True)`.
pub trait InstrumentPriceHistoryPort: Debug {
    /// `get_history`: the stored prices of the key within the days, by date.
    fn get_history(
        &self,
        instrument_key: &str,
        from_date: Date,
        to_date: Date,
    ) -> Result<Vec<core_domain::instrument::InstrumentPricePoint>, ReadError>;

    /// `upsert`: stores the prices, replacing those of the same days.
    fn upsert(
        &self,
        instrument_key: &str,
        points: &[core_domain::instrument::InstrumentPricePoint],
        source: &str,
    ) -> Result<(), ReadError>;

    /// `get_covered_range`: the first and the last day with a stored price.
    fn get_covered_range(&self, instrument_key: &str) -> Result<Option<(Date, Date)>, ReadError>;

    /// `get_resolved_symbol`: the symbol and source that answered last.
    fn get_resolved_symbol(
        &self,
        instrument_key: &str,
    ) -> Result<Option<(String, String)>, ReadError>;

    /// `save_resolved_symbol`.
    fn save_resolved_symbol(
        &self,
        instrument_key: &str,
        symbol: &str,
        source: &str,
    ) -> Result<(), ReadError>;

    /// `get_splits`: the stored splits, by date.
    fn get_splits(
        &self,
        instrument_key: &str,
    ) -> Result<Vec<core_domain::instrument::InstrumentSplit>, ReadError>;

    /// `save_splits`.
    fn save_splits(
        &self,
        instrument_key: &str,
        splits: &[core_domain::instrument::InstrumentSplit],
    ) -> Result<(), ReadError>;

    /// `is_splits_checked`: whether the splits were checked within a week for a
    /// range that covers the days.
    fn is_splits_checked(
        &self,
        instrument_key: &str,
        from_date: Option<Date>,
        to_date: Option<Date>,
    ) -> Result<bool, ReadError>;

    /// `mark_splits_checked`.
    fn mark_splits_checked(
        &self,
        instrument_key: &str,
        from_date: Option<Date>,
        to_date: Option<Date>,
    ) -> Result<(), ReadError>;

    /// `get_empty_gap_days`: the days known to have no price.
    fn get_empty_gap_days(
        &self,
        instrument_key: &str,
        from_date: Date,
        to_date: Date,
    ) -> Result<BTreeSet<Date>, ReadError>;

    /// `mark_empty_gap_days`.
    fn mark_empty_gap_days(&self, instrument_key: &str, days: &[Date]) -> Result<(), ReadError>;

    /// `is_no_result`: whether no provider knows the instrument.
    fn is_no_result(&self, instrument_key: &str) -> Result<bool, ReadError>;

    /// `mark_no_result`.
    fn mark_no_result(&self, instrument_key: &str) -> Result<(), ReadError>;
}

/// `NetworthTimelinePort`, the reading half: the points Python computed and
/// stored, and the outstanding of property-linked mortgages.
pub trait NetworthTimelinePort: Debug {
    /// `get_points(from_date, to_date)`, by date.
    fn get_points(
        &self,
        from_date: Option<Date>,
        to_date: Option<Date>,
    ) -> Result<Vec<NetworthTimelinePoint>, ReadError>;

    /// `get_mortgage_valuations(loan_refs)`, by the date of their snapshot.
    fn get_mortgage_valuations(
        &self,
        loan_refs: &[String],
    ) -> Result<Vec<MortgageValuation>, ReadError>;
}

// The writing halves. A write port runs inside one transaction of the database
// (`infra_db::Database::write`); an error rolls the whole transaction back, and the
// route passes the request on to Python, which then does the work itself. Each
// repository stamps the rows it writes with the time it was given, as Python's
// repositories stamp them with `datetime.now(tzlocal())`.

/// `LabelPort`, the writing half, with `get_by_id`.
pub trait LabelStore: LabelPort {
    /// `get_by_id(label_id)`: the label stored under `str(label_id)`.
    fn get_by_id(&self, label_id: Uuid) -> Result<Option<Label>, ReadError>;

    /// `save(label)` of a new label, which has its id.
    fn save(&self, label: &Label) -> Result<(), ReadError>;

    /// `update(label)`: the name, description, colour, icon, category and
    /// subcategory of the label with the label's id.
    fn update(&self, label: &Label) -> Result<(), ReadError>;

    /// `delete(label_id)`; the database deletes its uses with it.
    fn delete(&self, label_id: Uuid) -> Result<(), ReadError>;
}

/// `LabelingRulePort`, the writing half, with the other reads.
pub trait LabelingRuleStore: LabelingRulePort {
    /// `get_all(enabled_only=True)`.
    fn get_enabled(&self) -> Result<Vec<LabelingRule>, ReadError>;

    /// `get_by_id(rule_id)`.
    fn get_by_id(&self, rule_id: Uuid) -> Result<Option<LabelingRule>, ReadError>;

    /// `save(rule)` of a new rule, which has its id.
    fn save(&self, rule: &LabelingRule) -> Result<(), ReadError>;

    /// `update(rule)`: the name, the flag, the conditions and the labels.
    fn update(&self, rule: &LabelingRule) -> Result<(), ReadError>;

    /// `delete(rule_id)`.
    fn delete(&self, rule_id: Uuid) -> Result<(), ReadError>;
}

/// `TransactionPort`, the reads the labeling needs besides those above.
pub trait TransactionLookup: TransactionPort {
    /// `count_account_txs(selection)`.
    fn count_account_txs(&self, selection: &AccountTxSelection) -> Result<i64, ReadError>;

    /// `get_by_id(tx_id)`: the transaction of either kind, an account transaction
    /// with its labels and transfer pair.
    fn get_by_id(&self, tx_id: Uuid) -> Result<Option<Tx>, ReadError>;
}

/// `TransactionLabelPort`: the labels, transfer pairs and settlement links of
/// account transactions.
pub trait TransactionLabelPort: Debug {
    /// `add(tx_id, labels)`; a label the transaction carries already stays.
    fn add(&self, tx_id: Uuid, labels: &[TxLabel]) -> Result<(), ReadError>;

    /// `delete(tx_ids, origins)`: the labels of the transactions, of the origins
    /// if given.
    fn delete(&self, tx_ids: &[Uuid], origins: Option<&[LabelOrigin]>) -> Result<(), ReadError>;

    /// `delete_by_rule(rule_id)`: the labels the rule gave transactions that are
    /// not locked.
    fn delete_by_rule(&self, rule_id: Uuid) -> Result<(), ReadError>;

    /// `set_locked(tx_ids, locked)`.
    fn set_locked(&self, tx_ids: &[Uuid], locked: bool) -> Result<(), ReadError>;

    /// `set_linked_tx(tx_id, linked_tx)`.
    fn set_linked_tx(&self, tx_id: Uuid, linked_tx: Option<&str>) -> Result<(), ReadError>;

    /// `get_linked_refs(entity_ids)`: the settled investments, by entity.
    fn get_linked_refs(
        &self,
        entity_ids: &[Uuid],
    ) -> Result<std::collections::HashSet<(Uuid, String)>, ReadError>;

    /// `add_transfer_pair(tx_id, paired_tx_id, rule_id)`, both ways.
    fn add_transfer_pair(
        &self,
        tx_id: Uuid,
        paired_tx_id: Uuid,
        rule_id: Option<Uuid>,
    ) -> Result<(), ReadError>;

    /// `delete_transfer_pair(tx_id)`, both ways.
    fn delete_transfer_pair(&self, tx_id: Uuid) -> Result<(), ReadError>;

    /// `delete_transfer_pairs_by_rule(rule_id)`.
    fn delete_transfer_pairs_by_rule(&self, rule_id: Uuid) -> Result<(), ReadError>;

    /// `delete_unpaired_rule_labels(rule_ids)`.
    fn delete_unpaired_rule_labels(&self, rule_ids: &[Uuid]) -> Result<(), ReadError>;
}

/// `IgnoredRecurringMovementPort`, the writing half.
pub trait IgnoredRecurringMovementStore: IgnoredRecurringMovementPort {
    /// `save(movement)` of a new entry, which has its id.
    fn save(&self, movement: &IgnoredRecurringMovement) -> Result<(), ReadError>;

    /// `delete(ignored_id)`.
    fn delete(&self, ignored_id: Uuid) -> Result<(), ReadError>;
}

/// `ConfigPort`, the writing half.
pub trait ConfigStore: Debug {
    /// `save(new_config)`: stores the sections that differ from what is stored.
    /// Whether it wrote, as Python opens a transaction only then.
    fn save(&self, sections: &[SectionConfig]) -> Result<bool, ReadError>;
}

/// A stored periodic flow, and whether `str(flow.amount)` writes back the text
/// stored, which Rust's `Dezimal` does not keep (`12.50`).
#[derive(Debug, Clone, PartialEq)]
pub struct StoredPeriodicFlow {
    pub flow: PeriodicFlow,
    pub amount_kept: bool,
}

/// `PeriodicFlowPort`, the writing half, with `get_by_id`.
pub trait PeriodicFlowStore: PeriodicFlowPort {
    /// `get_by_id(flow_id)`: the flow stored under `str(flow_id)`, with its real
    /// estate link.
    fn get_by_id(&self, flow_id: Uuid) -> Result<Option<StoredPeriodicFlow>, ReadError>;

    /// `save(flow)` of a new flow, which has its id.
    fn save(&self, flow: &PeriodicFlow) -> Result<(), ReadError>;

    /// `update(flow)`: every column but the id of the flow with the flow's id.
    fn update(&self, flow: &PeriodicFlow) -> Result<(), ReadError>;

    /// `delete(flow_id)`.
    fn delete(&self, flow_id: Uuid) -> Result<(), ReadError>;
}

/// `PendingFlowPort`, the writing half, with `get_by_id`.
pub trait PendingFlowStore: PendingFlowPort {
    /// `get_by_id(flow_id)`: the flow stored under `str(flow_id)`.
    fn get_by_id(&self, flow_id: Uuid) -> Result<Option<PendingFlow>, ReadError>;

    /// `save(flow)` of a new flow, which has its id.
    fn save(&self, flow: &PendingFlow) -> Result<(), ReadError>;

    /// `update(flow)`: every column but the id of the flow with the flow's id.
    fn update(&self, flow: &PendingFlow) -> Result<(), ReadError>;

    /// `delete(flow_id)`.
    fn delete(&self, flow_id: Uuid) -> Result<(), ReadError>;
}

/// `CryptoWalletPort`, the writing half: what renaming and deleting a wallet
/// needs.
pub trait CryptoWalletStore: Debug {
    /// `get_by_id(wallet_id) is not None`: whether the wallet exists.
    fn exists(&self, wallet_id: Uuid) -> Result<bool, ReadError>;

    /// Whether a stored crypto position names the wallet: deleting such a wallet
    /// saves new positions without it, which Python does.
    fn is_in_positions(&self, wallet_id: Uuid) -> Result<bool, ReadError>;

    /// `rename(wallet_id, name)`.
    fn rename(&self, wallet_id: Uuid, name: &str) -> Result<(), ReadError>;

    /// `delete(wallet_id)`.
    fn delete(&self, wallet_id: Uuid) -> Result<(), ReadError>;

    /// `get_by_id(wallet_id).entity_id`: the entity of the wallet, `None` without
    /// one.
    fn entity_of(&self, wallet_id: Uuid) -> Result<Option<Uuid>, ReadError> {
        let _ = wallet_id;
        Err(ReadError::Unreadable("the entity of a wallet".to_owned()))
    }
}

/// `uuid4()` where a use case or repository generates an id.
pub trait IdGenerator: Debug {
    fn uuid4(&self) -> Result<Uuid, PortError>;
}

/// `VirtualImportRegistry`, the writing half, with the reads of the manual
/// imports.
pub trait VirtualImportStore: VirtualImportRegistry {
    /// `get_last_import_records(source=VirtualDataSource.MANUAL)`.
    fn get_last_manual_import_records(&self) -> Result<Vec<VirtualDataImport>, ReadError>;

    /// `insert(entries)`, each row under the `uuid4()` given with it.
    fn insert(&self, entries: &[(Uuid, VirtualDataImport)]) -> Result<(), ReadError>;

    /// `delete_by_import_and_feature(import_id, feature)`.
    fn delete_by_import_and_feature(
        &self,
        import_id: Uuid,
        feature: core_domain::entity::Feature,
    ) -> Result<(), ReadError>;

    /// `delete_by_import_feature_and_entity(import_id, feature, entity_id)`.
    fn delete_by_import_feature_and_entity(
        &self,
        import_id: Uuid,
        feature: core_domain::entity::Feature,
        entity_id: Uuid,
    ) -> Result<(), ReadError>;
}

/// `TransactionPort`, the writes of the manual transactions.
pub trait TransactionStore: TransactionLookup {
    /// `delete_by_id(tx_id)`: the investment and the account transaction.
    fn delete_by_id(&self, tx_id: Uuid) -> Result<(), ReadError>;

    /// `bool(get_by_entity_and_source(entity_id, source))`: whether the entity has
    /// transactions of the source, each read as Python reads it.
    fn has_by_entity_and_source(
        &self,
        entity_id: Uuid,
        source: core_domain::fetch_record::DataSource,
    ) -> Result<bool, ReadError>;
}

/// `HistoricPort`, the writing half, with `get_by_id`.
pub trait HistoricStore: HistoricPort {
    /// `get_by_id(entry_id, fetch_related_txs)`.
    fn get_by_id(
        &self,
        entry_id: Uuid,
        fetch_related_txs: bool,
    ) -> Result<Option<HistoricEntry>, ReadError>;

    /// `delete_by_id(entry_id)`.
    fn delete_by_id(&self, entry_id: Uuid) -> Result<(), ReadError>;
}

/// `EntityPort`, the reads and writes of single entities.
pub trait EntityStore: EntityPort {
    /// `get_by_id(entity_id)`.
    fn get_by_id(&self, entity_id: Uuid) -> Result<Option<Entity>, ReadError>;

    /// `get_by_name(name)`: the first entity of that name.
    fn get_by_name(&self, name: &str) -> Result<Option<Entity>, ReadError> {
        let _ = name;
        Err(ReadError::Unreadable("entities by name".to_owned()))
    }

    /// `insert(entity)`.
    fn insert(&self, entity: &Entity) -> Result<(), ReadError> {
        let _ = entity;
        Err(ReadError::Unreadable("a new entity".to_owned()))
    }
}

// The writes of whole positions (slice P8c).

/// `PositionPort`, the writing half: the reads and writes of single positions
/// that the position writer and its use cases need.
pub trait PositionStore: PositionPort {
    /// `get_by_id(position_id)`: the position with its entity and products.
    fn get_by_id(&self, position_id: Uuid) -> Result<Option<GlobalPosition>, ReadError>;

    /// `save(position)`: the position and every product, as
    /// `PositionSQLRepository.save` writes them. The loans must carry their hash
    /// (`Loan::compute_hash`), which Python computes while it saves them.
    fn save(&self, position: &GlobalPosition) -> Result<(), ReadError>;

    /// `delete_by_id(position_id)`; the database deletes the products with it.
    fn delete_by_id(&self, position_id: Uuid) -> Result<(), ReadError>;

    /// `delete_position_for_date(entity_id, date, source)`: the entity's
    /// positions of that day.
    fn delete_position_for_date(
        &self,
        entity_id: Uuid,
        day: Date,
        source: core_domain::fetch_record::DataSource,
    ) -> Result<(), ReadError>;

    /// `get_manual_crypto_position_ids(position_ids)`: those of the positions
    /// that hold a crypto asset outside a wallet.
    fn get_manual_crypto_position_ids(
        &self,
        position_ids: &[Uuid],
    ) -> Result<BTreeSet<Uuid>, ReadError>;

    /// `account_exists(entry_id)`.
    fn account_exists(&self, entry_id: Uuid) -> Result<bool, ReadError>;

    /// `fund_portfolio_exists(entry_id)`.
    fn fund_portfolio_exists(&self, entry_id: Uuid) -> Result<bool, ReadError>;
}

/// `ManualPositionDataPort`: how the positions the user entered are tracked.
pub trait ManualPositionDataStore: Debug {
    /// `save(entries)`.
    fn save(
        &self,
        entries: &[core_domain::global_position::ManualPositionData],
    ) -> Result<(), ReadError>;

    /// `delete_by_position_id(global_position_id)`.
    fn delete_by_position_id(&self, global_position_id: Uuid) -> Result<(), ReadError>;

    /// `get_trackable()`: the entries tracking a ticker, with their key only.
    fn get_trackable(
        &self,
    ) -> Result<Vec<core_domain::global_position::ManualPositionData>, ReadError>;

    /// `get_trackable_loans()`: the tracked loans with their reference.
    fn get_trackable_loans(
        &self,
    ) -> Result<Vec<core_domain::global_position::ManualPositionData>, ReadError>;
}

/// `VirtualImportRegistry.is_position_shared`.
pub trait SharedPositions: Debug {
    /// Whether an import other than `current_import_id` names the position.
    fn is_position_shared(
        &self,
        global_position_id: Uuid,
        current_import_id: Uuid,
    ) -> Result<bool, ReadError>;
}

/// `CryptoAssetRegistryPort`: the crypto assets positions name.
pub trait CryptoAssetRegistry: Debug {
    /// `get_by_symbol(symbol)`: the id of the first asset with that symbol.
    fn get_by_symbol(&self, symbol: &str) -> Result<Option<Uuid>, ReadError>;

    /// `save(asset)`: inserts the asset or updates the one with its id.
    fn save(&self, asset: &core_domain::crypto::CryptoAsset) -> Result<(), ReadError>;
}

/// The writes of manual entries of the history.
pub trait ManualHistoricStore: HistoricStore {
    /// `get_by_manual_key(manual_key, fetch_related_txs=True)`.
    fn get_by_manual_key(&self, manual_key: &str) -> Result<Option<HistoricEntry>, ReadError>;

    /// `get_manual_by_entity(entity_id)`, without the related transactions.
    fn get_manual_by_entity(&self, entity_id: Uuid) -> Result<Vec<HistoricEntry>, ReadError>;

    /// `upsert(entry)`: replaces the entry with the same manual key, stamped with
    /// the repository's time.
    fn upsert(&self, entry: &HistoricEntry) -> Result<(), ReadError>;
}

/// `TransactionPort.save` of investment transactions, stamped with the
/// repository's time.
pub trait InvestmentTxStore: TransactionStore {
    fn save_investment(&self, txs: &[InvestmentTx]) -> Result<(), ReadError>;
}

/// `RealEstatePort.sync_linked_loan_flows(loan)`: the periodic flows of the
/// properties linked to the loan follow its installment and dates.
pub trait LinkedLoanFlows: Debug {
    fn sync_linked_loan_flows(
        &self,
        loan: &core_domain::global_position::Loan,
    ) -> Result<(), ReadError>;
}

/// `TrackedUpdatesPort`: when a tracked update ran last.
pub trait TrackedUpdatesStore: Debug {
    /// `get_last_executed(use_case_name)`.
    fn get_last_executed(&self, use_case_name: &str) -> Result<Option<DateTime>, ReadError>;

    /// `update_last_executed(use_case_name, executed_at)` under a new id.
    fn update_last_executed(
        &self,
        use_case_name: &str,
        executed_at: &DateTime,
        id: Uuid,
    ) -> Result<(), ReadError>;
}

/// `LastFetchesPort.save(records)`, each row under the `uuid4()` given with it.
pub trait LastFetchesStore: Debug {
    fn save(&self, records: &[(Uuid, FetchRecord)]) -> Result<(), ReadError>;
}

/// `NetworthTimelinePort`, the half that computes and stores the points.
pub trait NetworthTimelineStore: NetworthTimelinePort {
    /// `get_state()`.
    fn get_state(&self)
    -> Result<core_domain::networth_timeline::NetworthTimelineState, ReadError>;

    /// `get_position_snapshots(excluded_entity_ids)`.
    fn get_position_snapshots(
        &self,
        excluded_entity_ids: &[String],
    ) -> Result<Vec<core_domain::networth_timeline::PositionSnapshot>, ReadError>;

    /// `persist(points, currency, state, wipe)`.
    fn persist(
        &self,
        points: &[NetworthTimelinePoint],
        currency: &str,
        state: &core_domain::networth_timeline::NetworthTimelineState,
        wipe: bool,
    ) -> Result<(), ReadError>;
}

/// A manual contribution as `AutoContributionsSQLRepository.save` stores it.
#[derive(Debug, Clone, PartialEq)]
pub struct NewManualContribution {
    pub id: Uuid,
    pub contribution: core_domain::auto_contributions::ManualPeriodicContribution,
}

/// `AutoContributionsPort`, the writes of the manual contributions.
pub trait AutoContributionsStore: AutoContributionsPort {
    /// `delete_by_source(DataSource.MANUAL)`.
    fn delete_manual(&self) -> Result<(), ReadError>;

    /// `save(entity_id, AutoContributions(periodic), DataSource.MANUAL)`, stamped
    /// with the repository's time.
    fn save_manual(
        &self,
        entity_id: Uuid,
        periodic: &[NewManualContribution],
    ) -> Result<(), ReadError>;
}

/// `RealEstatePort`, the reads and writes of single properties.
pub trait RealEstateStore: RealEstatePort {
    /// `get_by_id(real_estate_id)`: the property with its flows.
    fn get_by_id(&self, real_estate_id: Uuid) -> Result<Option<RealEstate>, ReadError>;

    /// `delete(real_estate_id)`; the database deletes its flow links with it.
    fn delete(&self, real_estate_id: Uuid) -> Result<(), ReadError>;
}

/// `FileStoragePort`: the files users upload, such as the photos of properties.
pub trait FileStorage: Debug {
    /// `delete_by_url(url)`. A URL whose file Rust does not resolve exactly as
    /// Python does fails before anything is deleted.
    fn delete_by_url(&self, url: &str) -> Result<(), PortError>;
}
