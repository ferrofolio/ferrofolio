//! Domain model of ferrofolio.
//!
//! This crate is free of I/O. It holds the types and rules that the server,
//! the plugins and (through `ferrofolio-types`) the clients agree on.

pub mod account;
pub mod interest;
pub mod investment;
pub mod money;
pub mod performance;
pub mod permission;
pub mod reserve;

pub use account::AccountKind;
pub use interest::InterestInterval;
pub use investment::{AssetClass, SavingsInterval};
pub use money::{Currency, CurrencyError, Money};
pub use permission::{Action, PortfolioRole};
pub use reserve::{Allocation, ReserveKind};
