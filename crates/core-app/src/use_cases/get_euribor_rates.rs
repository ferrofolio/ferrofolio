// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/application/use_cases/get_euribor_rates.py`.

use std::sync::Arc;

use core_domain::euribor::EuriborHistory;

use crate::ports::market::{EuriborProvider, ProviderError};

/// `GetEuriborRatesImpl`: the yearly Euribor of the last months, from the provider
/// and its cache.
#[derive(Debug, Clone)]
pub struct GetEuriborRates {
    provider: Arc<dyn EuriborProvider>,
}

impl GetEuriborRates {
    pub fn new(provider: Arc<dyn EuriborProvider>) -> Self {
        GetEuriborRates { provider }
    }

    pub async fn execute(&self) -> Result<EuriborHistory, ProviderError> {
        self.provider.get_yearly_euribor_rates().await
    }
}
