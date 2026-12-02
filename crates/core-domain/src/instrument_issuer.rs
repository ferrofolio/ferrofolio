// SPDX-License-Identifier: AGPL-3.0-only

//! The issuer of a fund or ETF from its name, from
//! `ferrofolio/domain/instrument_issuer.py`.

use crate::str_enum::str_enum;

str_enum! {
    /// `KnownIssuer`.
    pub enum KnownIssuer {
        TwentyOneShares = "21Shares",
        Allianz = "Allianz",
        Amundi = "Amundi",
        Andbank = "Andbank",
        Apollo = "Apollo",
        Ark = "Ark",
        Axa = "AXA",
        Azvalor = "Azvalor",
        Bbva = "BBVA",
        Bitwise = "Bitwise",
        Blackrock = "BlackRock",
        BnpParibas = "BNP Paribas",
        Caser = "Caser",
        Cbnk = "CBNK",
        Coinshares = "CoinShares",
        Crescenta = "Crescenta",
        Dda = "DDA",
        Dws = "DWS",
        Eqt = "EQT",
        Fidelity = "Fidelity",
        FirstTrust = "First Trust",
        FranklinTempleton = "Franklin Templeton",
        Generali = "Generali",
        GlobalX = "Global X",
        Goldman = "Goldman",
        Graniteshares = "GraniteShares",
        Groupama = "Groupama",
        Hanetf = "HANetf",
        Hsbc = "HSBC",
        Ing = "ING",
        Invesco = "Invesco",
        JpMorgan = "JP Morgan",
        Kraneshares = "KraneShares",
        LegalGeneral = "Legal & General",
        LeverageShares = "Leverage Shares",
        MorganStanley = "Morgan Stanley",
        MyInvestor = "MyInvestor",
        Pimco = "PIMCO",
        Robeco = "Robeco",
        Sprott = "Sprott",
        StateStreet = "State Street",
        Ubs = "UBS",
        Vaneck = "VanEck",
        Vanguard = "Vanguard",
        Vontobel = "Vontobel",
        Wisdomtree = "WisdomTree",
        Xtrackers = "Xtrackers",
    }
}

impl KnownIssuer {
    /// `compact`: the value without spaces and ampersands, in lower case.
    pub fn compact(self) -> String {
        self.as_str().replace([' ', '&'], "").to_lowercase()
    }
}

/// `_MANUAL_ALIASES`, in their order.
const MANUAL_ALIASES: [(&str, KnownIssuer); 16] = [
    ("ishrs ", KnownIssuer::Blackrock),
    ("ishares", KnownIssuer::Blackrock),
    ("is ", KnownIssuer::Blackrock),
    ("bgf ", KnownIssuer::Blackrock),
    ("jpm ", KnownIssuer::JpMorgan),
    ("dbx ", KnownIssuer::Xtrackers),
    ("franklin ", KnownIssuer::FranklinTempleton),
    ("templeton ", KnownIssuer::FranklinTempleton),
    ("spdr", KnownIssuer::StateStreet),
    ("ssga ", KnownIssuer::StateStreet),
    ("lyxor", KnownIssuer::Amundi),
    ("sycomore", KnownIssuer::Generali),
    ("incomeshares", KnownIssuer::LeverageShares),
    ("income shares", KnownIssuer::LeverageShares),
    ("deutsche digital assets", KnownIssuer::Dda),
    ("l&g ", KnownIssuer::LegalGeneral),
];

/// `_ISSUER_ALIASES`: the dict `{**values, **compacts, **manual}`, a key in the
/// position of its first insertion with the issuer of its last.
fn issuer_aliases() -> Vec<(String, KnownIssuer)> {
    let mut aliases: Vec<(String, KnownIssuer)> = Vec::new();
    let mut insert = |alias: String, issuer: KnownIssuer| match aliases
        .iter_mut()
        .find(|(known, _)| *known == alias)
    {
        Some(entry) => entry.1 = issuer,
        None => aliases.push((alias, issuer)),
    };
    for issuer in KnownIssuer::ALL {
        insert(issuer.as_str().to_lowercase(), *issuer);
    }
    for issuer in KnownIssuer::ALL {
        insert(issuer.compact(), *issuer);
    }
    for (alias, issuer) in MANUAL_ALIASES {
        insert(alias.to_owned(), issuer);
    }
    aliases
}

/// `_match_issuer`: the first alias the stripped, lower-cased text starts with.
fn match_issuer(text: &str) -> Option<KnownIssuer> {
    let cleaned = text.trim().to_lowercase();
    issuer_aliases()
        .into_iter()
        .find(|(alias, _)| cleaned.starts_with(alias.as_str()))
        .map(|(_, issuer)| issuer)
}

/// `resolve_issuer(issuer, *fallback_sources)`: a known issuer's name for the
/// given issuer, else the issuer as given, stripped; without one, the issuer the
/// first fallback names.
pub fn resolve_issuer(issuer: Option<&str>, fallback_sources: &[&str]) -> Option<String> {
    if let Some(issuer) = issuer {
        return Some(match match_issuer(issuer) {
            Some(known) => known.as_str().to_owned(),
            None => issuer.trim().to_owned(),
        });
    }
    fallback_sources
        .iter()
        .find_map(|source| match_issuer(source))
        .map(|known| known.as_str().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_issuers_from_names() {
        let resolve = |name: &str| resolve_issuer(None, &[name]);
        assert_eq!(
            resolve("iShares Core MSCI World UCITS ETF").as_deref(),
            Some("BlackRock")
        );
        assert_eq!(
            resolve("  Vanguard FTSE All-World").as_deref(),
            Some("Vanguard")
        );
        assert_eq!(
            resolve("L&G Cyber Security").as_deref(),
            Some("Legal & General")
        );
        assert_eq!(resolve("JPMorgan ETFs").as_deref(), Some("JP Morgan"));
        assert_eq!(resolve("Legal&General x"), None);
        assert_eq!(resolve("Unknown Fund"), None);
        assert_eq!(
            resolve_issuer(Some(" Someone "), &["Vanguard"]).as_deref(),
            Some("Someone")
        );
        assert_eq!(
            resolve_issuer(Some("spdr gold"), &[]).as_deref(),
            Some("State Street")
        );
    }
}
