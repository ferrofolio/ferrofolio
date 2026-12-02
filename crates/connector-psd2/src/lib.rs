// SPDX-License-Identifier: AGPL-3.0-only

//! The open banking connectors (slice P9a): Enable Banking and GoCardless Bank
//! Account Data, the port of `ferrofolio/infrastructure/client/financial/
//! {enablebanking,gocardless}` and `client/entity/financial/psd2`.
//!
//! Both APIs are reached directly over `infra-http`, without an SDK: Enable
//! Banking with an RS256 JWT signed by `ring` (`jwt`), GoCardless with the token
//! pair of its secret id and key, as the `nordigen` package requests them. The
//! connectors only read: balances, accounts and booked transactions, and the
//! links (authorizations, sessions, requisitions) that give access to them.
//! Credentials, tokens, IBANs and the providers' answers are never logged.

pub mod auth_state;
pub mod base64;
pub mod enablebanking;
pub mod gocardless;
mod http;
pub mod jwt;
pub mod transactions;
pub mod urls;

use core_domain::datetime::{DateTime, TimeZone};

pub use crate::auth_state::StateKey;
pub use crate::enablebanking::EnableBankingClient;
pub use crate::gocardless::GoCardlessClient;

/// Where the providers are reached: the production APIs, or a fake upstream in
/// tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Psd2Sources {
    /// `EnableBankingClient.BASE_URL`.
    pub enable_banking: String,
    /// `NordigenClient.base_url`.
    pub gocardless: String,
}

impl Psd2Sources {
    pub fn production() -> Self {
        Psd2Sources {
            enable_banking: "https://api.enablebanking.com".to_owned(),
            gocardless: "https://bankaccountdata.gocardless.com/api/v2".to_owned(),
        }
    }

    /// Both under one local server, with the prefixes the parity fixtures use.
    pub fn local(base: &str) -> Self {
        Psd2Sources {
            enable_banking: format!("{base}/enablebanking"),
            gocardless: format!("{base}/gocardless/api/v2"),
        }
    }
}

/// The two connectors with their in-memory state (credentials, tokens and
/// caches), shared by every request as Python shares its singletons.
#[derive(Debug)]
pub struct Psd2 {
    pub enable_banking: EnableBankingClient,
    pub gocardless: GoCardlessClient,
}

impl Psd2 {
    pub fn new(http: &infra_http::Client, sources: &Psd2Sources) -> Self {
        Psd2 {
            enable_banking: EnableBankingClient::new(http.clone(), &sources.enable_banking),
            gocardless: GoCardlessClient::new(http.clone(), &sources.gocardless),
        }
    }
}

/// What the connectors read besides the request: the time, the server's time
/// zone, the public port (GoCardless's default redirect) and the key of the
/// callback's state.
#[derive(Debug, Clone)]
pub struct Context {
    /// `datetime.now(tzlocal())`.
    pub now: DateTime,
    pub time_zone: TimeZone,
    /// The port Python's `public_port(args)` gives `GoCardlessClient`.
    pub public_port: u16,
    pub state_key: StateKey,
}
