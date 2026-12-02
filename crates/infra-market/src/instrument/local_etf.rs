// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `local_etf_client`: a list of ETFs compiled into the binary
//! (`data/etfs.json`, which Python's client reads too; see
//! `scripts/convert_local_etfs.py`), the last fallback of the ETF search.

use std::sync::OnceLock;

use core_domain::instrument::{InstrumentDataRequest, InstrumentOverview, InstrumentType};

const DATA: &str = include_str!("../../data/etfs.json");

/// An entry: ISIN, ticker, name and currency.
type Entry = [Option<String>; 4];

fn entries() -> &'static [Entry] {
    static ENTRIES: OnceLock<Vec<Entry>> = OnceLock::new();
    ENTRIES.get_or_init(|| {
        serde_json::from_str(DATA).unwrap_or_else(|error| {
            tracing::error!(%error, "the local ETF list cannot be read");
            Vec::new()
        })
    })
}

/// `LocalEtfClient.search`: every ETF whose ISIN, ticker or name starts with the
/// query, ignoring case, in the order of the list.
pub fn search(request: &InstrumentDataRequest) -> Vec<InstrumentOverview> {
    if request.r#type != InstrumentType::Etf {
        return Vec::new();
    }
    let Some(query) = request.query() else {
        return Vec::new();
    };
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    entries()
        .iter()
        .filter(|[isin, ticker, name, _]| {
            [isin, ticker, name].into_iter().any(|field| {
                field
                    .as_deref()
                    .unwrap_or_default()
                    .to_lowercase()
                    .starts_with(&query)
            })
        })
        .map(|[isin, ticker, name, currency]| InstrumentOverview {
            isin: isin.clone(),
            name: name.clone(),
            currency: currency.clone(),
            symbol: ticker.clone(),
            r#type: Some(InstrumentType::Etf),
            market: None,
            price: None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_etfs_by_prefix() {
        assert!(entries().len() > 4000);
        let mut request = InstrumentDataRequest::new(InstrumentType::Etf);
        request.name = Some(" ishares core msci w".to_owned());
        let found = search(&request);
        assert_eq!(found.len(), 3);
        assert_eq!(
            found.first().and_then(|etf| etf.isin.as_deref()),
            Some("IE00B4L5Y983")
        );
        assert_eq!(
            found.first().and_then(|etf| etf.symbol.as_deref()),
            Some("EUNL")
        );
    }
}
