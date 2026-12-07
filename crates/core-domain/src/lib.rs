// SPDX-License-Identifier: AGPL-3.0-only

//! Domain types of Ferrofolio, the counterpart of `ferrofolio/domain`.
//!
//! This crate has no dependencies on other layers. Types are ported from Python as
//! the routes that use them move to Rust (docs/rust-backend.md); each module
//! is named after its Python module.

pub mod ai;
pub mod auto_contributions;
pub mod available_sources;
pub mod budget;
pub mod calculations;
pub mod cashflow;
pub mod commodity;
pub mod constants;
pub mod crypto;
pub mod crypto_chain;
pub mod currency_symbols;
pub mod dates;
pub mod datetime;
pub mod dezimal;
pub mod earnings_expenses;
pub mod entity;
pub mod entity_account;
pub mod euribor;
pub mod exception;
pub mod exchange_rate;
pub mod external_entity;
pub mod external_integration;
pub mod fetch_record;
pub mod forecast;
pub mod gains_timeline;
pub mod global_position;
pub mod historic;
pub mod instrument;
pub mod instrument_issuer;
pub mod investment_returns;
pub mod json_order;
pub mod labeling;
pub mod loan_calculator;
pub mod mcp;
pub mod money_event;
pub mod native_entities;
pub mod native_entity;
pub mod networth_timeline;
pub mod position_aggregation;
pub mod profitability;
pub mod public_key;
pub mod pyjson;
pub mod pyrepr;
pub mod python_printable;
pub mod python_text;
pub mod pyuuid;
pub mod real_estate;
pub mod settings;
pub mod settlement;
pub mod str_enum;
pub mod telemetry;
pub mod template;
pub mod template_fields;
pub mod template_type;
pub mod text;
pub mod transactions;
pub mod transfer_pairing;
pub mod unicode_digits;
pub mod virtual_data;

pub use dezimal::Dezimal;
pub use str_enum::StrEnum;
/// Python's `uuid.UUID`, the identifier of entities, positions and records.
pub use uuid::Uuid;
