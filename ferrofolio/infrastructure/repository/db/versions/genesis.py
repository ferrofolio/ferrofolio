"""The schema of a new Ferrofolio database, created in one step.

Ferrofolio started from the schema the inherited Finanze migrations had built and
dropped what only removed features used (the Polymarket positions, the public
keychain, the Google Sheets integration and the entities of removed connectors).
It does not open databases created by Finanze: their migrations are unknown here,
so the upgrader stops with MigrationAheadOfTime.
"""

import json
from datetime import datetime
from uuid import uuid4

from infrastructure.repository.db.client import DBCursor
from infrastructure.repository.db.query_mixin import QueryMixin
from infrastructure.repository.db.upgrader import DBVersionMigration

DDL = """
CREATE TABLE stock_positions
(
    id                 CHAR(36) PRIMARY KEY,
    global_position_id CHAR(36) REFERENCES global_positions (id) ON DELETE CASCADE ON UPDATE CASCADE,
    name               TEXT NOT NULL,
    ticker             VARCHAR(16) NOT NULL,
    isin               VARCHAR(12) NOT NULL,
    market             VARCHAR(50) NOT NULL,
    shares             TEXT NOT NULL,
    initial_investment TEXT NOT NULL,
    average_buy_price  TEXT NOT NULL,
    market_value       TEXT NOT NULL,
    currency           CHAR(3) NOT NULL,
    type               VARCHAR(32) NOT NULL,
    subtype            VARCHAR(32),
    info_sheet_url     TEXT,
    issuer             VARCHAR(50)
);
CREATE INDEX idx_sp_global_position_id ON stock_positions (global_position_id);

CREATE TABLE periodic_contributions
(
    id                CHAR(36) NOT NULL PRIMARY KEY,
    entity_id         CHAR(36) NOT NULL REFERENCES entities (id) ON DELETE CASCADE ON UPDATE CASCADE,
    target            TEXT NOT NULL,
    target_type       VARCHAR(32) NOT NULL,
    alias             VARCHAR(100),
    amount            TEXT NOT NULL,
    currency          CHAR(3) NOT NULL,
    since             DATE NOT NULL,
    until             DATE,
    frequency         VARCHAR(32) NOT NULL,
    active            BOOLEAN NOT NULL,
    is_real           BOOLEAN NOT NULL,
    created_at        TIMESTAMP NOT NULL,
    target_name       TEXT,
    source            VARCHAR(255),
    target_subtype    VARCHAR(32),
    entity_account_id CHAR(36) REFERENCES entity_accounts(id) ON DELETE CASCADE ON UPDATE CASCADE
);
CREATE INDEX idx_pcont_entity_target ON periodic_contributions (entity_id, target);

CREATE TABLE investment_transactions
(
    id                     CHAR(36) NOT NULL PRIMARY KEY,
    ref                    TEXT NOT NULL,
    name                   TEXT NOT NULL,
    amount                 TEXT NOT NULL,
    currency               CHAR(3) NOT NULL,
    type                   VARCHAR(32) NOT NULL,
    date                   DATETIME NOT NULL,
    entity_id              CHAR(36) NOT NULL REFERENCES entities (id) ON DELETE CASCADE ON UPDATE CASCADE,
    is_real                BOOLEAN NOT NULL,
    created_at             DATETIME NOT NULL,
    product_type           VARCHAR(32),
    isin                   VARCHAR(12) DEFAULT NULL,
    market                 VARCHAR(32) DEFAULT NULL,
    order_date             DATETIME DEFAULT NULL,
    linked_tx              CHAR(36) DEFAULT NULL,
    net_amount             TEXT DEFAULT NULL,
    shares                 TEXT DEFAULT NULL,
    price                  TEXT DEFAULT NULL,
    fees                   TEXT DEFAULT NULL,
    retentions             TEXT DEFAULT NULL,
    ticker                 VARCHAR(16) DEFAULT NULL,
    interests              TEXT DEFAULT NULL,
    iban                   VARCHAR(50),
    portfolio_name         VARCHAR(255),
    source                 VARCHAR(255),
    product_subtype        VARCHAR(32),
    asset_contract_address TEXT DEFAULT NULL,
    entity_account_id      CHAR(36) REFERENCES entity_accounts(id) ON DELETE CASCADE ON UPDATE CASCADE,
    split_ratio            TEXT
);
CREATE INDEX idx_itxs_investment_entity_id ON investment_transactions (entity_id);
CREATE INDEX idx_itxs_investment_date ON investment_transactions (date DESC);
CREATE INDEX idx_itxs_investment_isin ON investment_transactions (isin);
CREATE INDEX idx_itxs_investment_product_type ON investment_transactions (product_type);
CREATE INDEX idx_itxs_investment_is_real ON investment_transactions (is_real);

CREATE TABLE account_transactions
(
    id                    CHAR(36) NOT NULL PRIMARY KEY,
    ref                   TEXT NOT NULL,
    name                  TEXT NOT NULL,
    amount                TEXT NOT NULL,
    currency              CHAR(3) NOT NULL,
    type                  VARCHAR(32) NOT NULL,
    date                  DATETIME NOT NULL,
    entity_id             CHAR(36) NOT NULL REFERENCES entities (id) ON DELETE CASCADE ON UPDATE CASCADE,
    is_real               BOOLEAN NOT NULL,
    created_at            DATETIME NOT NULL,
    interest_rate         TEXT DEFAULT NULL,
    avg_balance           TEXT DEFAULT NULL,
    fees                  TEXT DEFAULT NULL,
    retentions            TEXT DEFAULT NULL,
    net_amount            TEXT,
    source                VARCHAR(255),
    entity_account_id     CHAR(36) REFERENCES entity_accounts(id) ON DELETE CASCADE ON UPDATE CASCADE,
    counterparty          TEXT,
    iban                  TEXT,
    linked_tx             TEXT,
    labels_locked         BOOLEAN NOT NULL DEFAULT FALSE,
    external_unmatched_at DATETIME
);
CREATE INDEX idx_account_entity_id ON account_transactions (entity_id);
CREATE INDEX idx_account_date ON account_transactions (date DESC);
CREATE INDEX idx_account_type ON account_transactions (type);
CREATE INDEX idx_account_entity_ref ON account_transactions (entity_id, ref);

CREATE TABLE investment_historic
(
    id                  CHAR(36) NOT NULL PRIMARY KEY,
    name                TEXT NOT NULL,
    invested            TEXT NOT NULL,
    repaid              TEXT,
    returned            TEXT,
    currency            CHAR(3) NOT NULL,
    last_invest_date    DATETIME NOT NULL,
    last_tx_date        DATETIME NOT NULL,
    effective_maturity  DATE,
    net_return          TEXT,
    fees                TEXT,
    retentions          TEXT,
    interests           TEXT,
    state               VARCHAR(32),
    entity_id           CHAR(36) NOT NULL REFERENCES entities (id) ON DELETE CASCADE ON UPDATE CASCADE,
    product_type        VARCHAR(32) NOT NULL,
    created_at          DATETIME NOT NULL,
    gross_interest_rate TEXT,
    interest_rate       TEXT,
    maturity            DATE,
    extended_maturity   DATE,
    type                VARCHAR(32),
    business_type       VARCHAR(32),
    entity_account_id   CHAR(36) REFERENCES entity_accounts(id) ON DELETE CASCADE ON UPDATE CASCADE,
    source              VARCHAR(32) NOT NULL DEFAULT 'REAL',
    manual_key          CHAR(36)
);
CREATE INDEX idx_ihist_entity_id ON investment_historic (entity_id);
CREATE INDEX idx_ihist_product_type ON investment_historic (product_type);
CREATE INDEX idx_ihist_manual_key ON investment_historic (manual_key);

CREATE TABLE investment_historic_txs
(
    tx_id             CHAR(36) NOT NULL PRIMARY KEY,
    historic_entry_id CHAR(36) NOT NULL,
    FOREIGN KEY (historic_entry_id) REFERENCES investment_historic (id) ON DELETE CASCADE ON UPDATE CASCADE,
    FOREIGN KEY (tx_id) REFERENCES investment_transactions (id) ON DELETE CASCADE ON UPDATE CASCADE
);
CREATE INDEX idx_ihist_txs_historic_entry_id ON investment_historic_txs (historic_entry_id);

CREATE TABLE fund_portfolios
(
    id                 CHAR(36) PRIMARY KEY,
    global_position_id CHAR(36) NOT NULL REFERENCES global_positions (id) ON DELETE CASCADE ON UPDATE CASCADE,
    name               TEXT NOT NULL,
    currency           CHAR(3),
    initial_investment TEXT,
    market_value       TEXT,
    account_id         CHAR(36) DEFAULT NULL REFERENCES account_positions (id)
);
CREATE INDEX idx_fpo_global_position_id ON fund_portfolios (global_position_id);

CREATE TABLE virtual_data_imports
(
    id                 CHAR(36) PRIMARY KEY,
    import_id          CHAR(36) NOT NULL,
    global_position_id CHAR(36) REFERENCES global_positions (id) ON DELETE CASCADE ON UPDATE CASCADE,
    source             VARCHAR(255) NOT NULL,
    date               DATETIME NOT NULL,
    feature            VARCHAR(255),
    entity_id          CHAR(36) REFERENCES entities (id) ON DELETE CASCADE ON UPDATE CASCADE
);
CREATE INDEX idx_vdimports_date_import_id ON virtual_data_imports (date DESC, import_id);

CREATE TABLE commodity_positions
(
    id                 CHAR(36) PRIMARY KEY,
    global_position_id CHAR(36) NOT NULL REFERENCES global_positions (id) ON DELETE CASCADE ON UPDATE CASCADE,
    name               TEXT NOT NULL,
    type               VARCHAR(32) NOT NULL,
    amount             TEXT NOT NULL,
    unit               VARCHAR(32) NOT NULL,
    market_value       TEXT NOT NULL,
    currency           CHAR(3) NOT NULL,
    initial_investment TEXT,
    average_buy_price  TEXT
);
CREATE INDEX idx_comp_global_position_id ON commodity_positions (global_position_id);

CREATE TABLE external_integrations
(
    id      VARCHAR(36) NOT NULL PRIMARY KEY,
    name    VARCHAR(48) NOT NULL,
    type    VARCHAR(32) NOT NULL,
    status  VARCHAR(32) NOT NULL,
    payload JSON
);

CREATE TABLE periodic_flows
(
    id         CHAR(36) PRIMARY KEY,
    name       TEXT NOT NULL,
    amount     TEXT NOT NULL,
    currency   CHAR(3) NOT NULL,
    flow_type  VARCHAR(16) NOT NULL,
    frequency  VARCHAR(32) NOT NULL,
    category   TEXT,
    enabled    BOOLEAN NOT NULL DEFAULT TRUE,
    since      DATE NOT NULL,
    until      DATE,
    max_amount TEXT,
    icon       TEXT,
    label_id   CHAR(36) REFERENCES labels(id) ON DELETE SET NULL
);
CREATE INDEX idx_periodic_flows_enabled ON periodic_flows (enabled);
CREATE INDEX idx_periodic_flows_flow_type ON periodic_flows (flow_type);
CREATE INDEX idx_periodic_flows_label_id ON periodic_flows(label_id);

CREATE TABLE real_estate
(
    id                     CHAR(36) PRIMARY KEY,
    name                   VARCHAR(100) NOT NULL,
    currency               CHAR(3) NOT NULL,
    photo_url              TEXT,
    is_residence           BOOLEAN NOT NULL,
    is_rented              BOOLEAN NOT NULL,
    bathrooms              INTEGER,
    bedrooms               INTEGER,
    address                TEXT,
    cadastral_reference    TEXT,
    purchase_date          DATE NOT NULL,
    purchase_price         TEXT NOT NULL,
    purchase_expenses      JSON NOT NULL,
    estimated_market_value TEXT NOT NULL,
    annual_appreciation    TEXT,
    valuations             JSON NOT NULL,
    rental_data            JSON,
    created_at             TIMESTAMP NOT NULL,
    updated_at             TIMESTAMP
);

CREATE TABLE real_estate_flows
(
    real_estate_id   CHAR(36) NOT NULL REFERENCES real_estate (id) ON DELETE CASCADE,
    periodic_flow_id CHAR(36) NOT NULL REFERENCES periodic_flows (id) ON DELETE CASCADE,
    flow_subtype     VARCHAR(16) NOT NULL,
    description      TEXT NOT NULL,
    payload          JSON NOT NULL,
    extra_reference  VARCHAR(255),
    PRIMARY KEY (real_estate_id, periodic_flow_id),
    UNIQUE (periodic_flow_id)
);
CREATE INDEX idx_real_estate_flows_real_estate_id ON real_estate_flows (real_estate_id);
CREATE INDEX idx_real_estate_flows_periodic_flow_id ON real_estate_flows (periodic_flow_id);

CREATE TABLE entities
(
    id         CHAR(36) NOT NULL PRIMARY KEY,
    name       VARCHAR(50) NOT NULL,
    natural_id VARCHAR(50),
    type       VARCHAR(32) NOT NULL,
    origin     VARCHAR(32) NOT NULL,
    icon_url   TEXT
);

CREATE TABLE external_entities
(
    id                   CHAR(36) NOT NULL PRIMARY KEY,
    entity_id            CHAR(36) NOT NULL REFERENCES entities (id) ON DELETE CASCADE ON UPDATE CASCADE,
    status               VARCHAR(32) NOT NULL,
    provider             VARCHAR(36) NOT NULL REFERENCES external_integrations (id) ON DELETE CASCADE ON UPDATE CASCADE,
    date                 TIMESTAMP NOT NULL,
    provider_instance_id TEXT,
    payload              JSON
);
CREATE INDEX idx_ee_entity_id ON external_entities (entity_id);

CREATE TABLE fund_positions
(
    id                 CHAR(36) PRIMARY KEY,
    name               TEXT NOT NULL,
    isin               VARCHAR(12) NOT NULL,
    market             VARCHAR(50),
    shares             TEXT NOT NULL,
    initial_investment TEXT NOT NULL,
    average_buy_price  TEXT NOT NULL,
    market_value       TEXT NOT NULL,
    currency           CHAR(3) NOT NULL,
    global_position_id CHAR(36) REFERENCES global_positions ON DELETE CASCADE ON UPDATE CASCADE NOT NULL,
    portfolio_id       CHAR(36) REFERENCES fund_portfolios ON DELETE CASCADE ON UPDATE CASCADE,
    asset_type         VARCHAR(32),
    info_sheet_url     TEXT,
    type               VARCHAR(50),
    issuer             VARCHAR(50)
);
CREATE INDEX idx_fp_global_position_id ON fund_positions (global_position_id);
CREATE INDEX idx_fp_portfolio_id ON fund_positions (portfolio_id);

CREATE TABLE account_positions
(
    id                 CHAR(36) primary key,
    global_position_id CHAR(36) NOT NULL REFERENCES global_positions (id) ON DELETE CASCADE ON UPDATE CASCADE,
    type               VARCHAR(32) NOT NULL,
    name               TEXT,
    iban               VARCHAR(32),
    total              TEXT NOT NULL,
    currency           CHAR(3) NOT NULL,
    interest           TEXT,
    retained           TEXT,
    pending_transfers  TEXT
);
CREATE INDEX idx_ap_global_position_id ON account_positions (global_position_id);

CREATE TABLE card_positions
(
    id                 CHAR(36) primary key,
    global_position_id CHAR(36) NOT NULL REFERENCES global_positions (id) ON DELETE CASCADE ON UPDATE CASCADE,
    type               VARCHAR(32) NOT NULL,
    name               TEXT,
    currency           CHAR(3) NOT NULL,
    ending             TEXT,
    card_limit         TEXT,
    used               TEXT,
    active             BOOLEAN NOT NULL,
    related_account    CHAR(36) references account_positions on update cascade on delete cascade
);
CREATE INDEX idx_cp_global_position_id ON card_positions (global_position_id);

CREATE TABLE crowdlending_positions
(
    id                     CHAR(36) primary key,
    global_position_id     CHAR(36) NOT NULL REFERENCES global_positions (id) ON DELETE CASCADE ON UPDATE CASCADE,
    currency               CHAR(3) NOT NULL,
    distribution           JSON NOT NULL,
    total                  TEXT default '0' NOT NULL,
    weighted_interest_rate TEXT default '0' NOT NULL
);
CREATE INDEX idx_clp_global_position_id ON crowdlending_positions (global_position_id);

CREATE TABLE deposit_positions
(
    id                 CHAR(36) primary key,
    global_position_id CHAR(36) NOT NULL REFERENCES global_positions (id) ON DELETE CASCADE ON UPDATE CASCADE,
    name               TEXT NOT NULL,
    amount             TEXT NOT NULL,
    currency           CHAR(3) NOT NULL,
    expected_interests TEXT NOT NULL,
    interest_rate      TEXT NOT NULL,
    creation           DATETIME NOT NULL,
    maturity           DATE NOT NULL
);
CREATE INDEX idx_dp_global_position_id ON deposit_positions (global_position_id);

CREATE TABLE factoring_positions
(
    id                       CHAR(36) primary key,
    global_position_id       CHAR(36) NOT NULL REFERENCES global_positions (id) ON DELETE CASCADE ON UPDATE CASCADE,
    name                     TEXT NOT NULL,
    amount                   TEXT NOT NULL,
    currency                 CHAR(3) NOT NULL,
    interest_rate            TEXT NOT NULL,
    gross_interest_rate      TEXT NOT NULL,
    last_invest_date         DATETIME NOT NULL,
    maturity                 DATE NOT NULL,
    type                     VARCHAR(32) NOT NULL,
    state                    VARCHAR(32) NOT NULL,
    profitability            TEXT default '0' NOT NULL,
    start                    DATETIME NOT NULL DEFAULT '',
    late_interest_rate       TEXT,
    gross_late_interest_rate TEXT
);
CREATE INDEX idx_facp_global_position_id ON factoring_positions (global_position_id);

CREATE TABLE real_estate_cf_positions
(
    id                     CHAR(36) primary key,
    global_position_id     CHAR(36) NOT NULL REFERENCES global_positions (id) ON DELETE CASCADE ON UPDATE CASCADE,
    name                   TEXT NOT NULL,
    amount                 TEXT NOT NULL,
    pending_amount         TEXT NOT NULL,
    currency               CHAR(3) NOT NULL,
    interest_rate          TEXT NOT NULL,
    last_invest_date       DATETIME,
    maturity               DATE NOT NULL,
    type                   VARCHAR(32) NOT NULL,
    business_type          VARCHAR(32) NOT NULL,
    state                  VARCHAR(32) NOT NULL,
    extended_maturity      DATE,
    profitability          TEXT default '0' NOT NULL,
    start                  DATETIME NOT NULL DEFAULT '',
    extended_interest_rate TEXT
);
CREATE INDEX idx_recfp_global_position_id ON real_estate_cf_positions (global_position_id);

CREATE TABLE global_positions
(
    id                CHAR(36) PRIMARY KEY,
    entity_id         CHAR(36) NOT NULL REFERENCES entities (id) ON DELETE CASCADE ON UPDATE CASCADE,
    date              DATETIME NOT NULL,
    source            VARCHAR(255) NOT NULL,
    entity_account_id CHAR(36) REFERENCES entity_accounts(id) ON DELETE CASCADE ON UPDATE CASCADE
);
CREATE INDEX idx_global_positions_date ON global_positions (date desc);
CREATE INDEX idx_gp_entity_id ON global_positions (entity_id);

CREATE TABLE manual_position_data
(
    entry_id                 CHAR(36) NOT NULL PRIMARY KEY,
    global_position_id       CHAR(36) NOT NULL REFERENCES global_positions (id) ON DELETE CASCADE ON UPDATE CASCADE,
    product_type             VARCHAR(32) NOT NULL,
    track_ticker             BOOLEAN NOT NULL,
    tracker_key              TEXT,
    track_loan               BOOLEAN NOT NULL DEFAULT 0,
    tracking_ref_outstanding TEXT,
    tracking_ref_date        DATE
);

CREATE TABLE crypto_assets
(
    id           CHAR(36) NOT NULL PRIMARY KEY,
    name         VARCHAR(150) NOT NULL,
    symbol       VARCHAR(30) NOT NULL,
    icon_urls    JSON,
    external_ids JSON NOT NULL
);

CREATE TABLE templates
(
    id         CHAR(36) PRIMARY KEY,
    name       TEXT NOT NULL,
    feature    VARCHAR(20) NOT NULL,
    type       VARCHAR(20) NOT NULL,
    fields     JSON NOT NULL,
    products   JSON,
    created_at TIMESTAMP NOT NULL,
    updated_at TIMESTAMP NOT NULL
);

CREATE TABLE crypto_currency_initial_investments
(
    id                       CHAR(36) PRIMARY KEY,
    crypto_currency_position CHAR(36) NOT NULL REFERENCES crypto_currency_positions (id) ON DELETE CASCADE ON UPDATE CASCADE,
    currency                 CHAR(3) NOT NULL,
    initial_investment       TEXT NOT NULL,
    average_buy_price        TEXT NOT NULL
);
CREATE INDEX idx_ccii_position ON crypto_currency_initial_investments (crypto_currency_position);

CREATE TABLE sys_config
(
    key   VARCHAR(128) PRIMARY KEY,
    value TEXT
);

CREATE TABLE crypto_wallets
(
    id                    CHAR(36) NOT NULL PRIMARY KEY,
    entity_id             CHAR(36) NOT NULL REFERENCES entities ON UPDATE CASCADE ON DELETE CASCADE,
    name                  TEXT NOT NULL,
    address_source        VARCHAR(20) NOT NULL,
    created_at            TIMESTAMP NOT NULL,
    include_wallet_tokens INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_cw_entity_id ON crypto_wallets (entity_id);

CREATE TABLE crypto_wallet_addresses
(
    wallet_id CHAR(36) NOT NULL,
    address   TEXT NOT NULL,
    FOREIGN KEY (wallet_id) REFERENCES crypto_wallets (id) ON DELETE CASCADE ON UPDATE CASCADE
);

CREATE TABLE crypto_currency_positions
(
    id                 CHAR(36) NOT NULL PRIMARY KEY,
    global_position_id CHAR(36) NOT NULL REFERENCES global_positions ON UPDATE CASCADE ON DELETE CASCADE,
    wallet_id          CHAR(36) REFERENCES crypto_wallets ON UPDATE CASCADE ON DELETE SET NULL,
    name               VARCHAR(150) NOT NULL,
    symbol             VARCHAR(30) NOT NULL,
    amount             TEXT NOT NULL,
    type               VARCHAR(20) NOT NULL,
    market_value       TEXT,
    currency           CHAR(3),
    contract_address   TEXT,
    crypto_asset_id    CHAR(36) REFERENCES crypto_assets ON UPDATE CASCADE ON DELETE SET NULL,
    chain              TEXT,
    protocol           TEXT,
    position_type      VARCHAR(20) NOT NULL DEFAULT 'HOLDING',
    icon_url           TEXT
);
CREATE INDEX idx_ccp_global_position_id ON crypto_currency_positions (global_position_id);
CREATE INDEX idx_ccp_wallet_id ON crypto_currency_positions (wallet_id);

CREATE TABLE hd_addresses
(
    id            CHAR(36) NOT NULL PRIMARY KEY,
    hd_wallet_id  CHAR(36) NOT NULL,
    address_index INTEGER NOT NULL,
    change        INTEGER NOT NULL,
    derived_path  TEXT NOT NULL,
    address       TEXT NOT NULL,
    pubkey        TEXT NOT NULL,
    balance       TEXT NOT NULL DEFAULT '0',
    FOREIGN KEY (hd_wallet_id) REFERENCES hd_wallet (wallet_id) ON DELETE CASCADE ON UPDATE CASCADE
);
CREATE INDEX idx_hd_addresses_wallet ON hd_addresses (hd_wallet_id);

CREATE TABLE hd_wallet
(
    wallet_id   CHAR(36) NOT NULL PRIMARY KEY,
    xpub        TEXT NOT NULL,
    script_type VARCHAR(20) NOT NULL,
    coin        VARCHAR(30) NOT NULL,
    FOREIGN KEY (wallet_id) REFERENCES crypto_wallets (id) ON DELETE CASCADE ON UPDATE CASCADE
);

CREATE TABLE entity_accounts
(
    id         CHAR(36) NOT NULL PRIMARY KEY,
    name       VARCHAR(100),
    entity_id  CHAR(36) NOT NULL REFERENCES entities(id) ON DELETE CASCADE ON UPDATE CASCADE,
    created_at TIMESTAMP NOT NULL,
    deleted_at TIMESTAMP
);
CREATE INDEX idx_ea_entity_id ON entity_accounts (entity_id);

CREATE TABLE entity_credentials
(
    entity_account_id CHAR(36) NOT NULL PRIMARY KEY REFERENCES entity_accounts(id) ON DELETE CASCADE ON UPDATE CASCADE,
    entity_id         CHAR(36) NOT NULL REFERENCES entities(id) ON DELETE CASCADE ON UPDATE CASCADE,
    credentials       JSON NOT NULL,
    created_at        TIMESTAMP NOT NULL,
    last_used_at      TIMESTAMP DEFAULT NULL,
    expiration        TIMESTAMP DEFAULT NULL
);

CREATE TABLE entity_sessions
(
    entity_account_id CHAR(36) NOT NULL PRIMARY KEY REFERENCES entity_accounts(id) ON DELETE CASCADE ON UPDATE CASCADE,
    entity_id         CHAR(36) NOT NULL REFERENCES entities(id) ON DELETE CASCADE ON UPDATE CASCADE,
    created_at        TIMESTAMP NOT NULL,
    expiration        TIMESTAMP,
    payload           JSON NOT NULL
);

CREATE TABLE last_fetches
(
    id                CHAR(36) NOT NULL PRIMARY KEY,
    entity_id         CHAR(36) NOT NULL REFERENCES entities(id) ON DELETE CASCADE ON UPDATE CASCADE,
    feature           VARCHAR(255) NOT NULL,
    date              TIMESTAMP NOT NULL,
    entity_account_id CHAR(36) REFERENCES entity_accounts(id) ON DELETE CASCADE ON UPDATE CASCADE
);
CREATE INDEX idx_lfetches_entity_id ON last_fetches (entity_id);
CREATE UNIQUE INDEX idx_lfetches_unique ON last_fetches (entity_id, feature, COALESCE(entity_account_id, ''));

CREATE TABLE derivative_positions
(
    id                 CHAR(36) PRIMARY KEY,
    global_position_id CHAR(36) NOT NULL REFERENCES global_positions (id) ON DELETE CASCADE ON UPDATE CASCADE,
    symbol             TEXT NOT NULL,
    underlying_asset   VARCHAR(32) NOT NULL,
    contract_type      VARCHAR(32) NOT NULL,
    direction          VARCHAR(16) NOT NULL,
    size               TEXT NOT NULL,
    entry_price        TEXT NOT NULL,
    currency           VARCHAR(10) NOT NULL,
    mark_price         TEXT,
    market_value       TEXT,
    unrealized_pnl     TEXT,
    leverage           TEXT,
    margin             TEXT,
    margin_type        VARCHAR(16),
    liquidation_price  TEXT,
    isin               VARCHAR(12),
    strike_price       TEXT,
    knock_out_price    TEXT,
    ratio              TEXT,
    issuer             TEXT,
    underlying_symbol  VARCHAR(20),
    underlying_isin    VARCHAR(12),
    expiry             DATE,
    name               TEXT,
    initial_investment TEXT
);
CREATE INDEX idx_derp_global_position_id ON derivative_positions (global_position_id);

CREATE TABLE loan_positions
(
    id                    CHAR(36) PRIMARY KEY,
    global_position_id    CHAR(36) NOT NULL REFERENCES global_positions (id) ON DELETE CASCADE ON UPDATE CASCADE,
    type                  VARCHAR(32) NOT NULL,
    currency              CHAR(3) NOT NULL,
    name                  TEXT,
    current_installment   TEXT NOT NULL,
    installment_frequency VARCHAR(32) NOT NULL,
    interest_type         VARCHAR(16) NOT NULL,
    interest_rate         TEXT NOT NULL,
    installment_interests TEXT,
    loan_amount           TEXT NOT NULL,
    principal_outstanding TEXT NOT NULL,
    creation              DATE NOT NULL,
    maturity              DATE NOT NULL,
    unpaid                TEXT,
    euribor_rate          TEXT,
    fixed_years           INTEGER,
    fixed_interest_rate   TEXT,
    next_payment_date     DATE,
    hash                  VARCHAR(64) NOT NULL
);
CREATE INDEX idx_lp_global_position_id ON loan_positions (global_position_id);

CREATE TABLE credit_positions
(
    id                 CHAR(36) PRIMARY KEY,
    global_position_id CHAR(36) NOT NULL REFERENCES global_positions (id) ON DELETE CASCADE ON UPDATE CASCADE,
    currency           VARCHAR(10) NOT NULL,
    credit_limit       TEXT NOT NULL,
    drawn_amount       TEXT NOT NULL,
    interest_rate      TEXT NOT NULL,
    name               TEXT,
    pledged_amount     TEXT,
    creation           DATE
);
CREATE INDEX idx_crp_global_position_id ON credit_positions (global_position_id);

CREATE TABLE networth_timeline_points
(
    date      TEXT PRIMARY KEY,
    currency  VARCHAR(10) NOT NULL,
    total     TEXT NOT NULL,
    breakdown TEXT NOT NULL
);

CREATE TABLE networth_timeline_meta
(
    id                 INTEGER PRIMARY KEY CHECK (id = 1),
    inputs_signature   TEXT,
    last_computed_date TEXT
);

CREATE TABLE tracked_updates
(
    id               CHAR(36) NOT NULL PRIMARY KEY,
    use_case_name    VARCHAR(255) NOT NULL UNIQUE,
    last_executed_at TIMESTAMP NOT NULL
);

CREATE TABLE pending_flows
(
    id                CHAR(36) PRIMARY KEY,
    name              TEXT NOT NULL,
    amount            TEXT NOT NULL,
    currency          CHAR(3) NOT NULL,
    flow_type         VARCHAR(16) NOT NULL,
    category          TEXT,
    status            VARCHAR(16) NOT NULL DEFAULT 'ACTIVE',
    status_changed_at DATETIME,
    date              DATE,
    icon              TEXT
);
CREATE INDEX idx_pending_flows_status ON pending_flows (status);
CREATE INDEX idx_pending_flows_flow_type ON pending_flows (flow_type);

CREATE TABLE instrument_price_history
(
    id             CHAR(36) NOT NULL PRIMARY KEY,
    instrument_key VARCHAR(255) NOT NULL,
    date           DATE NOT NULL,
    price          TEXT NOT NULL,
    currency       CHAR(3) NOT NULL,
    source         VARCHAR(64) NOT NULL,
    created_at     TIMESTAMP NOT NULL,
    UNIQUE (instrument_key, date)
);
CREATE INDEX idx_instrument_price_history_key_date ON instrument_price_history (instrument_key, date);

CREATE TABLE instrument_symbol_map
(
    id             CHAR(36) NOT NULL PRIMARY KEY,
    instrument_key VARCHAR(255) NOT NULL UNIQUE,
    symbol         VARCHAR(64) NOT NULL,
    source         VARCHAR(64) NOT NULL,
    resolved_at    TIMESTAMP NOT NULL
);

CREATE TABLE instrument_split_cache
(
    id             CHAR(36) NOT NULL PRIMARY KEY,
    instrument_key VARCHAR(255) NOT NULL,
    date           DATE NOT NULL,
    ratio          TEXT NOT NULL,
    UNIQUE (instrument_key, date)
);

CREATE TABLE instrument_split_checked
(
    id             CHAR(36) NOT NULL PRIMARY KEY,
    instrument_key VARCHAR(255) NOT NULL UNIQUE,
    checked_at     TIMESTAMP NOT NULL,
    checked_from   DATE,
    checked_to     DATE
);

CREATE TABLE instrument_price_gap
(
    id             CHAR(36) NOT NULL PRIMARY KEY,
    instrument_key VARCHAR(255) NOT NULL,
    gap_date       DATE NOT NULL,
    UNIQUE (instrument_key, gap_date)
);

CREATE TABLE instrument_no_result
(
    id             CHAR(36) NOT NULL PRIMARY KEY,
    instrument_key VARCHAR(255) NOT NULL UNIQUE,
    marked_at      TIMESTAMP NOT NULL
);

CREATE TABLE fetch_pointers
(
    entity_account_id CHAR(36) NOT NULL REFERENCES entity_accounts(id) ON DELETE CASCADE ON UPDATE CASCADE,
    entity_id         CHAR(36) NOT NULL REFERENCES entities(id) ON DELETE CASCADE ON UPDATE CASCADE,
    key               VARCHAR(255) NOT NULL,
    threshold         DATE NOT NULL,
    PRIMARY KEY (entity_account_id, key)
);
CREATE INDEX idx_fetch_pointers_entity_id ON fetch_pointers (entity_id);

CREATE TABLE labels
(
    id          CHAR(36) NOT NULL PRIMARY KEY,
    key         VARCHAR(64) UNIQUE,
    name        TEXT,
    description TEXT,
    color       VARCHAR(16),
    icon        VARCHAR(64),
    category    VARCHAR(16) NOT NULL DEFAULT 'EXPENSE',
    created_at  DATETIME NOT NULL,
    subcategory VARCHAR(16) NOT NULL DEFAULT 'NONE',
    CHECK (key IS NOT NULL OR name IS NOT NULL)
);

CREATE TABLE labeling_rules
(
    id         CHAR(36) NOT NULL PRIMARY KEY,
    name       TEXT,
    enabled    BOOLEAN NOT NULL DEFAULT TRUE,
    kind       VARCHAR(16) NOT NULL DEFAULT 'MATCH',
    conditions TEXT NOT NULL,
    created_at DATETIME NOT NULL,
    updated_at DATETIME NOT NULL
);

CREATE TABLE labeling_rule_labels
(
    rule_id  CHAR(36) NOT NULL REFERENCES labeling_rules (id) ON DELETE CASCADE,
    label_id CHAR(36) NOT NULL REFERENCES labels (id) ON DELETE CASCADE,
    PRIMARY KEY (rule_id, label_id)
);
CREATE INDEX idx_labeling_rule_labels_label_id ON labeling_rule_labels (label_id);

CREATE TABLE account_transaction_labels
(
    tx_id      CHAR(36) NOT NULL REFERENCES account_transactions (id) ON DELETE CASCADE,
    label_id   CHAR(36) NOT NULL REFERENCES labels (id) ON DELETE CASCADE,
    origin     VARCHAR(16) NOT NULL,
    rule_id    CHAR(36) REFERENCES labeling_rules (id) ON DELETE SET NULL,
    provider   TEXT,
    confidence TEXT,
    created_at DATETIME NOT NULL,
    PRIMARY KEY (tx_id, label_id)
);
CREATE INDEX idx_atl_label_id ON account_transaction_labels (label_id);
CREATE INDEX idx_atl_rule_id ON account_transaction_labels (rule_id);

CREATE TABLE account_transfer_pairs
(
    tx_id        CHAR(36) NOT NULL PRIMARY KEY REFERENCES account_transactions (id) ON DELETE CASCADE,
    paired_tx_id CHAR(36) NOT NULL REFERENCES account_transactions (id) ON DELETE CASCADE,
    rule_id      CHAR(36) REFERENCES labeling_rules (id) ON DELETE CASCADE,
    created_at   DATETIME NOT NULL
);
CREATE INDEX idx_atp_paired_tx_id ON account_transfer_pairs (paired_tx_id);
CREATE INDEX idx_atp_rule_id ON account_transfer_pairs (rule_id);

CREATE TABLE ignored_recurring_movements
(
    id         CHAR(36) NOT NULL PRIMARY KEY,
    key        TEXT NOT NULL,
    type       VARCHAR(32) NOT NULL,
    currency   CHAR(3) NOT NULL,
    amount     TEXT NOT NULL,
    created_at DATETIME NOT NULL
);

CREATE TABLE settings
(
    key        VARCHAR(32) PRIMARY KEY,
    value      TEXT NOT NULL,
    updated_at TIMESTAMP NOT NULL
);

CREATE TABLE mcp_config
(
    id              INTEGER NOT NULL PRIMARY KEY CHECK (id = 1),
    enabled         BOOLEAN NOT NULL DEFAULT 0,
    allow_writes    BOOLEAN NOT NULL DEFAULT 0,
    token           TEXT,
    updated_at      TIMESTAMP NOT NULL,
    category_access TEXT NOT NULL DEFAULT '{}'
);
"""

# (id, name, type, origin)
ENTITIES = [
    (
        "e0000000-0000-0000-0000-000000000003",
        "Trade Republic",
        "FINANCIAL_INSTITUTION",
        "NATIVE",
    ),
    ("c0000000-0000-0000-0000-000000000001", "Bitcoin", "CRYPTO_WALLET", "NATIVE"),
    ("c0000000-0000-0000-0000-000000000002", "Ethereum", "CRYPTO_WALLET", "NATIVE"),
    ("c0000000-0000-0000-0000-000000000003", "Litecoin", "CRYPTO_WALLET", "NATIVE"),
    ("c0000000-0000-0000-0000-000000000004", "Tron", "CRYPTO_WALLET", "NATIVE"),
    (
        "ccccdddd-0000-0000-0000-000000000000",
        "Commodity Source",
        "COMMODITY",
        "INTERNAL",
    ),
    (
        "c0000000-0000-0000-0000-000000000005",
        "Binance Smart Chain",
        "CRYPTO_WALLET",
        "NATIVE",
    ),
    ("ce000000-0000-0000-0000-000000000001", "Binance", "CRYPTO_EXCHANGE", "NATIVE"),
    ("c0000000-0000-0000-0000-000000000006", "Zerion", "CRYPTO_WALLET", "NATIVE"),
]

# (id, name, type); every integration starts switched off
EXTERNAL_INTEGRATIONS = [
    ("ETHERSCAN", "Etherscan", "CRYPTO_PROVIDER"),
    ("GOCARDLESS", "GoCardless", "ENTITY_PROVIDER"),
    ("ETHPLORER", "Ethplorer", "CRYPTO_PROVIDER"),
    ("ENABLE_BANKING", "Enable Banking", "ENTITY_PROVIDER"),
    ("ZERION", "Zerion", "CRYPTO_PROVIDER"),
    ("OPENROUTER", "OpenRouter", "AI_PROVIDER"),
    ("OPENAI", "OpenAI", "AI_PROVIDER"),
    ("OPENAI_COMPATIBLE", "Custom AI", "AI_PROVIDER"),
    ("LOCAL_MODELS", "Local models", "AI_PROVIDER"),
    ("CLAUDE_AGENT", "Claude Agent", "AI_PROVIDER"),
    ("CHATGPT", "ChatGPT", "AI_PROVIDER"),
]

# (id or None for a random one, name, symbol, icon URLs, external ids)
CRYPTO_ASSETS = [
    (
        None,
        "Bitcoin",
        "BTC",
        [
            "https://www.cryptocompare.com/media/37746251/btc.png",
            "https://coin-images.coingecko.com/coins/images/1/large/bitcoin.png",
        ],
        {"COINGECKO": "bitcoin"},
    ),
    (
        None,
        "Ethereum",
        "ETH",
        [
            "https://www.cryptocompare.com/media/37746238/eth.png",
            "https://coin-images.coingecko.com/coins/images/279/large/ethereum.png",
        ],
        {"COINGECKO": "ethereum"},
    ),
    (
        None,
        "Litecoin",
        "LTC",
        [
            "https://www.cryptocompare.com/media/37746243/ltc.png",
            "https://coin-images.coingecko.com/coins/images/2/large/litecoin.png",
        ],
        {"COINGECKO": "litecoin"},
    ),
    (
        None,
        "TRON",
        "TRX",
        [
            "https://www.cryptocompare.com/media/37746879/trx.png",
            "https://coin-images.coingecko.com/coins/images/1094/large/tron-logo.png",
        ],
        {"COINGECKO": "tron"},
    ),
    (
        None,
        "Binance Coin",
        "BNB",
        [
            "https://www.cryptocompare.com/media/40485170/bnb.png",
            "https://coin-images.coingecko.com/coins/images/825/large/bnb-icon2_2x.png",
        ],
        {"COINGECKO": "binancecoin"},
    ),
    (
        None,
        "Tether",
        "USDT",
        [
            "https://www.cryptocompare.com/media/37746338/usdt.png",
            "https://coin-images.coingecko.com/coins/images/325/large/Tether.png",
        ],
        {"COINGECKO": "tether"},
    ),
    (
        None,
        "USD Coin",
        "USDC",
        [
            "https://www.cryptocompare.com/media/34835941/usdc.png",
            "https://coin-images.coingecko.com/coins/images/6319/large/usdc.png",
        ],
        {"COINGECKO": "usd-coin"},
    ),
    (
        "bfc00000-0000-0000-0000-000000000001",
        "Binance Futures Credit",
        "BNFCR",
        ["/icons/binance-dark.png"],
        {},
    ),
]

# (key, color, icon, category, subcategory)
BASE_LABELS = [
    ("salary", "#16a34a", "briefcase", "INCOME", "NONE"),
    ("refunds", "#0891b2", "rotate-ccw", "INCOME", "NONE"),
    ("interest", "#65a30d", "percent", "INCOME", "NONE"),
    ("other_income", "#4ade80", "circle-plus", "INCOME", "NONE"),
    ("housing", "#9333ea", "house", "EXPENSE", "NEED"),
    ("utilities", "#eab308", "zap", "EXPENSE", "NEED"),
    ("groceries", "#f97316", "shopping-cart", "EXPENSE", "NEED"),
    ("restaurants", "#ef4444", "utensils", "EXPENSE", "WANTS"),
    ("transport", "#3b82f6", "car", "EXPENSE", "NEED"),
    ("shopping", "#ec4899", "shopping-bag", "EXPENSE", "WANTS"),
    ("subscriptions", "#8b5cf6", "repeat", "EXPENSE", "WANTS"),
    ("health", "#f43f5e", "heart-pulse", "EXPENSE", "NEED"),
    ("insurance", "#64748b", "shield", "EXPENSE", "NEED"),
    ("leisure", "#a855f7", "ticket", "EXPENSE", "WANTS"),
    ("travel", "#06b6d4", "plane", "EXPENSE", "WANTS"),
    ("personal_care", "#f472b6", "sparkles", "EXPENSE", "WANTS"),
    ("pets", "#a16207", "paw-print", "EXPENSE", "NEED"),
    ("family", "#fb923c", "baby", "EXPENSE", "NEED"),
    ("gifts_donations", "#be185d", "hand-heart", "EXPENSE", "WANTS"),
    ("taxes", "#78716c", "landmark", "EXPENSE", "NEED"),
    ("bank_fees", "#dc2626", "receipt", "EXPENSE", "WANTS"),
    ("cash_withdrawal", "#84cc16", "banknote", "EXPENSE", "NEED"),
    ("debt_payments", "#b91c1c", "credit-card", "EXPENSE", "NEED"),
    ("other_expense", "#9ca3af", "circle-minus", "EXPENSE", "WANTS"),
    ("internal_transfer", "#6b7280", "arrow-left-right", "EXCLUDED", "NONE"),
    ("savings_investment", "#2563eb", "piggy-bank", "EXCLUDED", "SAVINGS"),
]

# (kind, conditions, key of the label the rule applies)
DEFAULT_RULES = [
    ("MATCH", [{"types": ["INTEREST"]}], "interest"),
    ("MATCH", [{"types": ["FEE"]}], "bank_fees"),
    ("TRANSFER", [{"max_days": 3}], "internal_transfer"),
]


class Genesis(DBVersionMigration, QueryMixin):
    @property
    def name(self):
        return "ferrofolio:0_genesis"

    async def upgrade(self, cursor: DBCursor):
        for statement in self.parse_block(DDL):
            await cursor.execute(statement)

        for entity_id, name, entity_type, origin in ENTITIES:
            await cursor.execute(
                "INSERT INTO entities (id, name, natural_id, type, origin, icon_url) "
                "VALUES (?, ?, NULL, ?, ?, NULL)",
                (entity_id, name, entity_type, origin),
            )

        for integration_id, name, integration_type in EXTERNAL_INTEGRATIONS:
            await cursor.execute(
                "INSERT INTO external_integrations (id, name, type, status, payload) "
                "VALUES (?, ?, ?, 'OFF', NULL)",
                (integration_id, name, integration_type),
            )

        for asset_id, name, symbol, icon_urls, external_ids in CRYPTO_ASSETS:
            await cursor.execute(
                "INSERT INTO crypto_assets (id, name, symbol, icon_urls, external_ids) "
                "VALUES (?, ?, ?, ?, ?)",
                (
                    asset_id or str(uuid4()),
                    name,
                    symbol,
                    json.dumps(icon_urls, separators=(",", ":")),
                    json.dumps(external_ids, separators=(",", ":")),
                ),
            )

        now = datetime.now().astimezone().isoformat()
        label_ids = {}
        for key, color, icon, category, subcategory in BASE_LABELS:
            label_ids[key] = str(uuid4())
            await cursor.execute(
                "INSERT INTO labels (id, key, name, description, color, icon, category, "
                "subcategory, created_at) VALUES (?, ?, NULL, NULL, ?, ?, ?, ?, ?)",
                (label_ids[key], key, color, icon, category, subcategory, now),
            )

        for kind, conditions, label_key in DEFAULT_RULES:
            rule_id = str(uuid4())
            await cursor.execute(
                "INSERT INTO labeling_rules (id, name, enabled, kind, conditions, "
                "created_at, updated_at) VALUES (?, NULL, 1, ?, ?, ?, ?)",
                (rule_id, kind, json.dumps(conditions), now, now),
            )
            await cursor.execute(
                "INSERT INTO labeling_rule_labels (rule_id, label_id) VALUES (?, ?)",
                (rule_id, label_ids[label_key]),
            )
