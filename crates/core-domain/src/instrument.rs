// SPDX-License-Identifier: AGPL-3.0-only

//! Instruments (stocks, ETFs and mutual funds) as the market data providers
//! describe them, from `ferrofolio/domain/instrument.py` and
//! `instrument_history.py`.

use crate::dates::Date;
use crate::dezimal::Dezimal;
use crate::str_enum::str_enum;

str_enum! {
    /// `InstrumentType`.
    pub enum InstrumentType {
        Stock = "STOCK",
        Etf = "ETF",
        MutualFund = "MUTUAL_FUND",
    }
}

/// `InstrumentDataRequest`: what is looked up, by ISIN, ticker or name, of one
/// type, in a currency where the caller knows it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct InstrumentDataRequest {
    pub r#type: InstrumentType,
    pub isin: Option<String>,
    pub name: Option<String>,
    pub ticker: Option<String>,
    pub currency: Option<String>,
}

impl InstrumentDataRequest {
    /// A request of a type with no other field.
    pub fn new(r#type: InstrumentType) -> Self {
        InstrumentDataRequest {
            r#type,
            isin: None,
            name: None,
            ticker: None,
            currency: None,
        }
    }

    /// `request.isin or request.ticker or request.name`: the first that is not
    /// empty.
    pub fn query(&self) -> Option<&str> {
        [&self.isin, &self.ticker, &self.name]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .find(|value| !value.is_empty())
    }
}

/// `InstrumentOverview`: one result of a search.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct InstrumentOverview {
    pub isin: Option<String>,
    pub name: Option<String>,
    pub currency: Option<String>,
    pub symbol: Option<String>,
    pub r#type: Option<InstrumentType>,
    pub market: Option<String>,
    pub price: Option<Dezimal>,
}

/// `InstrumentInfo`: the details of one instrument with its current price.
#[derive(Debug, Clone, PartialEq)]
pub struct InstrumentInfo {
    pub name: String,
    pub currency: String,
    pub r#type: InstrumentType,
    pub price: Dezimal,
    pub symbol: Option<String>,
    pub issuer: Option<String>,
}

/// `InstrumentPricePoint`: the price of an instrument on a day.
#[derive(Debug, Clone, PartialEq)]
pub struct InstrumentPricePoint {
    pub date: Date,
    pub price: Dezimal,
    pub currency: String,
}

/// `InstrumentSplit`: a split of an instrument on a day, new shares per old one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InstrumentSplit {
    pub date: Date,
    pub ratio: Dezimal,
}

/// `len(query) == 12 and query[:2].isalpha() and query[:2].isupper() and
/// query[2:].isalnum()`: the test of the providers and of the gains timeline for
/// an ISIN, character by character as Python counts them.
pub fn looks_like_isin(query: &str) -> bool {
    let characters: Vec<char> = query.chars().collect();
    if characters.len() != 12 {
        return false;
    }
    let (prefix, rest) = characters.split_at(2);
    // `isupper` needs a cased character and no lower-case one; letters of
    // scripts without case are alphabetic but not upper case.
    prefix.iter().all(|c| c.is_alphabetic())
        && prefix.iter().any(|c| c.is_uppercase())
        && !prefix.iter().any(|c| c.is_lowercase())
        && rest.iter().all(|c| c.is_alphanumeric())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_query_is_the_first_field_that_is_not_empty() {
        let mut request = InstrumentDataRequest::new(InstrumentType::Etf);
        assert_eq!(request.query(), None);
        request.name = Some("World".to_owned());
        request.isin = Some(String::new());
        assert_eq!(request.query(), Some("World"));
        request.ticker = Some("EUNL".to_owned());
        assert_eq!(request.query(), Some("EUNL"));
    }

    #[test]
    fn recognises_isins_as_python_does() {
        assert!(looks_like_isin("IE00B4L5Y983"));
        assert!(!looks_like_isin("ie00B4L5Y983"));
        assert!(!looks_like_isin("IE00B4L5Y98"));
        assert!(!looks_like_isin("IE00B4L5Y98-"));
        assert!(!looks_like_isin("1E00B4L5Y983"));
    }
}
