//! ferrofolio backend library; the `ferrofolio` binary is a thin wrapper.

pub mod accounts;
pub mod api;
pub mod app;
pub mod auth;
pub mod config;
pub mod db;
pub mod demo;
pub mod error;
pub mod history;
pub mod investments;
pub mod market;
pub mod portfolios;
pub mod transactions;
pub mod update;
pub mod util;

pub use config::Config;
