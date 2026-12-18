//! ferrofolio backend library; the `ferrofolio` binary is a thin wrapper.

pub mod api;
pub mod app;
pub mod config;
pub mod db;

pub use config::Config;
