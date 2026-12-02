// SPDX-License-Identifier: AGPL-3.0-only

//! The instrument providers of `ferrofolio/infrastructure/client/instrument` and
//! their adapter (`instrument_provider_adapter.py`): the search, the details and
//! the daily prices and splits of stocks, ETFs and funds, each falling back to
//! the next provider in Python's order.

mod common;
pub mod extraetf;
pub mod finect;
mod html;
pub mod justetf;
pub mod local_etf;
pub mod tradingview;
pub mod yahoo;

use core_app::ports::market::{
    BoxFuture, HistoryAnswer, InstrumentHistoryProvider, InstrumentInfoProvider,
    ProviderUnavailable,
};
use core_domain::Dezimal;
use core_domain::dates::Date;
use core_domain::instrument::{
    InstrumentDataRequest, InstrumentInfo, InstrumentOverview, InstrumentSplit, InstrumentType,
};
use infra_http::Client;

use crate::sources::InstrumentSources;
use extraetf::ExtraEtfClient;
use finect::FinectClient;
use justetf::JustEtfClient;
use tradingview::TradingViewClient;
use yahoo::{HistoryFailure, YahooClient};

/// `MAX_INSTRUMENTS_RETURNED`.
const MAX_INSTRUMENTS_RETURNED: usize = 15;

/// `InstrumentProviderAdapter` with every client enabled, as `server.py` sets it
/// up.
#[derive(Debug)]
pub struct InstrumentProviderAdapter {
    yahoo: YahooClient,
    finect: FinectClient,
    tradingview: TradingViewClient,
    extraetf: ExtraEtfClient,
    justetf: JustEtfClient,
}

/// `_is_gbp_pence_currency`: `GBp`, `GBX` and the like. Python counted `GBP`,
/// pounds, as pence too and divided its prices by 100; since slice P8b neither
/// does.
fn is_gbp_pence(currency: &str) -> bool {
    let currency = currency.trim();
    let characters: Vec<char> = currency.chars().collect();
    if characters.len() < 3 {
        return false;
    }
    let prefix: String = characters.iter().take(2).collect();
    if prefix.to_uppercase() != "GB" {
        return false;
    }
    matches!(characters.last(), Some('p' | 'x' | 'X'))
}

fn pounds(price: Dezimal) -> Option<Dezimal> {
    (price / Dezimal::from_scaled(100, 0)).value().ok()
}

/// A source of the history chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Yahoo,
    Finect,
    JustEtf,
}

impl Source {
    fn name(self) -> &'static str {
        match self {
            Source::Yahoo => "yfinance",
            Source::Finect => "finect",
            Source::JustEtf => "justetf",
        }
    }
}

impl InstrumentProviderAdapter {
    pub fn new(http: &Client, sources: &InstrumentSources) -> Self {
        InstrumentProviderAdapter {
            yahoo: YahooClient::new(
                http.clone(),
                sources.yahoo_query1.clone(),
                sources.yahoo_query2.clone(),
                sources.yahoo_cookie.clone(),
            ),
            finect: FinectClient::new(http.clone(), sources.finect.clone()),
            tradingview: TradingViewClient::new(http.clone(), sources.tradingview.clone()),
            extraetf: ExtraEtfClient::new(http.clone(), sources.extraetf.clone()),
            justetf: JustEtfClient::new(
                http.clone(),
                sources.justetf_profile.clone(),
                sources.justetf_quotes.clone(),
                sources.justetf_history.clone(),
            ),
        }
    }

    /// `lookup`: the first 15 results of the first provider with any, prices in
    /// pence as pounds; nothing where the search fails.
    pub async fn lookup(&self, request: &InstrumentDataRequest) -> Vec<InstrumentOverview> {
        if request.query().is_none() {
            return Vec::new();
        }
        let results = if request.r#type == InstrumentType::Stock {
            self.stock_search(request).await
        } else {
            self.fund_etf_search(request).await
        };
        let results = match results {
            Ok(results) => results,
            Err(error) => {
                tracing::error!(%error, "InstrumentProviderAdapter lookup failed, returning empty list");
                return Vec::new();
            }
        };
        results
            .into_iter()
            .take(MAX_INSTRUMENTS_RETURNED)
            .map(|mut overview| {
                if overview.currency.as_deref().is_some_and(is_gbp_pence) {
                    overview.currency = Some("GBP".to_owned());
                    overview.price = overview.price.and_then(pounds);
                }
                overview
            })
            .collect()
    }

    /// `_stock_search`: TradingView, then Yahoo.
    async fn stock_search(
        &self,
        request: &InstrumentDataRequest,
    ) -> common::Result<Vec<InstrumentOverview>> {
        match self.tradingview.search(request).await {
            Ok(results) if !results.is_empty() => return Ok(results),
            Ok(_) => tracing::debug!(
                "TradingViewClient returned no results, falling back to YFinanceClient"
            ),
            Err(error) => {
                tracing::error!(%error, "TradingViewClient search failed, falling back to YFinanceClient")
            }
        }
        self.yahoo.lookup(request).await
    }

    /// `_fund_etf_search`: Finect, extraETF (ETFs), Yahoo, the local list
    /// (ETFs). The Financial Times' search, which answered every request with
    /// `403`, is no provider any more, in Python neither.
    async fn fund_etf_search(
        &self,
        request: &InstrumentDataRequest,
    ) -> common::Result<Vec<InstrumentOverview>> {
        match self.finect.search(request).await {
            Ok(results) if !results.is_empty() => return Ok(results),
            Ok(_) => tracing::debug!("FinectClient returned no results"),
            Err(error) => tracing::error!(%error, "FinectClient search failed"),
        }
        let etf = request.r#type == InstrumentType::Etf;
        if etf {
            match self.extraetf.search(request).await {
                Ok(results) if !results.is_empty() => return Ok(results),
                Ok(_) => tracing::debug!("ExtraEtfClient returned no results"),
                Err(error) => tracing::error!(%error, "ExtraEtfClient search failed"),
            }
        }
        match self.yahoo.lookup(request).await {
            Ok(results) if !results.is_empty() => return Ok(results),
            Ok(_) => {}
            Err(error) => {
                tracing::error!(%error, "YFinanceClient lookup failed");
                if !etf {
                    return Ok(Vec::new());
                }
            }
        }
        if etf {
            return Ok(local_etf::search(request));
        }
        Ok(Vec::new())
    }

    /// `get_info`: Yahoo for stocks, else Finect, Yahoo, justETF, extraETF;
    /// prices in pence as pounds; `None` where every provider fails.
    pub async fn get_info(&self, request: &InstrumentDataRequest) -> Option<InstrumentInfo> {
        let query = request.query()?;
        let info = if request.r#type != InstrumentType::Stock {
            self.instrument_info(query, request.r#type).await
        } else {
            self.yahoo.get_instrument_info(query, request.r#type).await
        };
        let mut info = match info {
            Ok(info) => info?,
            Err(error) => {
                tracing::error!(%error, "InstrumentProviderAdapter get_info failed, returning None");
                return None;
            }
        };
        if is_gbp_pence(&info.currency) {
            info.currency = "GBP".to_owned();
            info.price = pounds(info.price)?;
        }
        Some(info)
    }

    /// `_get_instrument_info`.
    async fn instrument_info(
        &self,
        query: &str,
        r#type: InstrumentType,
    ) -> common::Result<Option<InstrumentInfo>> {
        match self.finect.get_instrument_info(query, r#type).await {
            Ok(Some(info)) => return Ok(Some(info)),
            Ok(None) => tracing::debug!("FinectClient returned no info, falling back to Yfinance"),
            Err(error) => tracing::error!(%error, "FinectClient get_instrument_info failed"),
        }
        match self.yahoo.get_instrument_info(query, r#type).await {
            Ok(Some(info)) => return Ok(Some(info)),
            Ok(None) => {
                tracing::debug!("YFinanceClient returned no info, falling back to JustEtfClient")
            }
            Err(error) if r#type == InstrumentType::Etf => {
                tracing::error!(%error, "YFinanceClient get_instrument_info failed for ETF");
            }
            Err(error) => return Err(error),
        }
        match self.justetf.get_instrument_info(query, r#type).await {
            Ok(Some(info)) => return Ok(Some(info)),
            Ok(None) => tracing::debug!("JustEtfClient returned no usable info"),
            Err(error) => tracing::error!(%error, "JustEtfClient get_instrument_info failed"),
        }
        self.extraetf.get_instrument_info(query, r#type).await
    }

    /// `_history_chain`: the providers of a type, the preferred source first.
    fn history_chain(r#type: InstrumentType, preferred: Option<&str>) -> Vec<Source> {
        let mut chain = match r#type {
            InstrumentType::Stock => vec![Source::Yahoo],
            InstrumentType::Etf => vec![Source::Finect, Source::JustEtf, Source::Yahoo],
            InstrumentType::MutualFund => vec![Source::Finect, Source::Yahoo],
        };
        chain.sort_by_key(|source| Some(source.name()) != preferred);
        chain
    }

    /// `get_history`.
    pub async fn history(
        &self,
        request: &InstrumentDataRequest,
        from: Date,
        to: Date,
        preferred_symbol: Option<&str>,
        preferred_source: Option<&str>,
    ) -> Result<HistoryAnswer, ProviderUnavailable> {
        let mut failed = false;
        for source in Self::history_chain(request.r#type, preferred_source) {
            let symbol = if Some(source.name()) == preferred_source {
                preferred_symbol
            } else {
                None
            };
            let result = match source {
                Source::Yahoo => self
                    .yahoo
                    .get_history(request, from, to, symbol)
                    .await
                    .map_err(|error| match error {
                        HistoryFailure::Unavailable => common::Failure("unavailable".to_owned()),
                        HistoryFailure::Failed(failure) => failure,
                    }),
                Source::Finect => self.finect.get_history(request, from, to, symbol).await,
                Source::JustEtf => self.justetf.get_history(request, from, to, symbol).await,
            };
            match result {
                Ok(answer) if !answer.points.is_empty() => return Ok(answer),
                Ok(_) => {
                    tracing::debug!(source = source.name(), "no history, trying next provider")
                }
                Err(error) => {
                    failed = true;
                    tracing::error!(source = source.name(), %error, "get_history failed, trying next provider");
                }
            }
        }
        if failed {
            return Err(ProviderUnavailable(
                request.query().unwrap_or_default().to_owned(),
            ));
        }
        Ok(HistoryAnswer::default())
    }

    /// `get_splits`: Yahoo's, `None` where it fails.
    pub async fn splits(
        &self,
        request: &InstrumentDataRequest,
        from: Date,
        to: Date,
        preferred_symbol: Option<&str>,
        preferred_source: Option<&str>,
    ) -> Option<Vec<InstrumentSplit>> {
        let symbol = preferred_symbol.filter(|_| preferred_source == Some("yfinance"));
        match self.yahoo.get_splits(request, from, to, symbol).await {
            Ok(splits) => splits,
            Err(error) => {
                tracing::error!(%error, "InstrumentProviderAdapter get_splits failed, returning None");
                None
            }
        }
    }
}

impl InstrumentInfoProvider for InstrumentProviderAdapter {
    fn lookup(&self, request: InstrumentDataRequest) -> BoxFuture<'_, Vec<InstrumentOverview>> {
        Box::pin(async move { InstrumentProviderAdapter::lookup(self, &request).await })
    }

    fn get_info(&self, request: InstrumentDataRequest) -> BoxFuture<'_, Option<InstrumentInfo>> {
        Box::pin(async move { InstrumentProviderAdapter::get_info(self, &request).await })
    }
}

impl InstrumentHistoryProvider for InstrumentProviderAdapter {
    fn get_history(
        &self,
        request: InstrumentDataRequest,
        from_date: Date,
        to_date: Date,
        preferred_symbol: Option<String>,
        preferred_source: Option<String>,
    ) -> BoxFuture<'_, Result<HistoryAnswer, ProviderUnavailable>> {
        Box::pin(async move {
            self.history(
                &request,
                from_date,
                to_date,
                preferred_symbol.as_deref(),
                preferred_source.as_deref(),
            )
            .await
        })
    }

    fn get_splits(
        &self,
        request: InstrumentDataRequest,
        from_date: Date,
        to_date: Date,
        preferred_symbol: Option<String>,
        preferred_source: Option<String>,
    ) -> BoxFuture<'_, Option<Vec<InstrumentSplit>>> {
        Box::pin(async move {
            self.splits(
                &request,
                from_date,
                to_date,
                preferred_symbol.as_deref(),
                preferred_source.as_deref(),
            )
            .await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_pence() {
        assert!(is_gbp_pence("GBp"));
        assert!(is_gbp_pence(" GBX "));
        assert!(is_gbp_pence("gbp"));
        assert!(!is_gbp_pence("GBP "));
        assert!(!is_gbp_pence("GBP"));
        assert!(!is_gbp_pence("GB"));
        assert!(!is_gbp_pence("EUR"));
    }

    #[test]
    fn puts_the_preferred_source_first() {
        let chain = InstrumentProviderAdapter::history_chain(InstrumentType::Etf, Some("yfinance"));
        assert_eq!(chain, [Source::Yahoo, Source::Finect, Source::JustEtf]);
    }
}
