// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/application/use_cases/get_instruments.py` and
//! `get_instrument_info.py`: the search and the details of instruments, from the
//! providers' adapter, with the issuer of the details resolved from the name.

use std::sync::Arc;

use core_domain::instrument::{InstrumentDataRequest, InstrumentInfo, InstrumentOverview};
use core_domain::instrument_issuer::resolve_issuer;

use crate::ports::market::InstrumentInfoProvider;

/// `GetInstrumentsImpl` and `GetInstrumentInfoImpl`.
#[derive(Debug, Clone)]
pub struct GetInstruments {
    provider: Arc<dyn InstrumentInfoProvider>,
}

impl GetInstruments {
    pub fn new(provider: Arc<dyn InstrumentInfoProvider>) -> Self {
        GetInstruments { provider }
    }

    /// `GetInstrumentsImpl.execute`.
    pub async fn lookup(&self, request: InstrumentDataRequest) -> Vec<InstrumentOverview> {
        self.provider.lookup(request).await
    }

    /// `GetInstrumentInfoImpl.execute`: the details with the issuer the name
    /// names, if any.
    pub async fn info(&self, request: InstrumentDataRequest) -> Option<InstrumentInfo> {
        let mut info = self.provider.get_info(request).await?;
        info.issuer = resolve_issuer(None, &[info.name.as_str()]);
        Some(info)
    }
}
