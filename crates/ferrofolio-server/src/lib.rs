//! ferrofolio backend library; the `ferrofolio` binary is a thin wrapper.

pub mod accounts;
pub mod api;
pub mod app;
pub mod auth;
pub mod backup;
pub mod bookings;
pub mod config;
pub mod db;
pub mod demo;
pub mod enable_banking;
pub mod error;
pub mod export;
pub mod history;
pub mod import;
pub mod investments;
pub mod logging;
pub mod maintenance;
pub mod market;
pub mod performance;
pub mod portfolios;
pub mod savings_goals;
pub mod transactions;
pub mod update;
pub mod util;

pub use config::Config;
