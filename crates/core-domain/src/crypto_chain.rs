// SPDX-License-Identifier: AGPL-3.0-only

//! The names of blockchains, from `ferrofolio/domain/crypto_chain.py`.

use crate::text::strip;

/// `CHAIN_ALIASES`: chain names that stand for an EVM chain id.
pub const CHAIN_ALIASES: [(&str, &str); 16] = [
    ("ethereum", "1"),
    ("optimism", "10"),
    ("bsc", "56"),
    ("binance-smart-chain", "56"),
    ("gnosis", "100"),
    ("polygon", "137"),
    ("fantom", "250"),
    ("zksync", "324"),
    ("zksync-era", "324"),
    ("base", "8453"),
    ("arbitrum", "42161"),
    ("avalanche", "43114"),
    ("celo", "42220"),
    ("linea", "59144"),
    ("scroll", "534352"),
    ("blast", "81457"),
];

/// `normalize_crypto_chain(chain)`: the chain without surrounding whitespace, in
/// lower case, an alias replaced by its chain id; `None` for nothing left.
///
/// Lower case follows the standard library, as `crypto_rate_key` does (Unicode 18
/// in Rust, 17 in Python 3.15); no chain name has the letters that differ.
pub fn normalize_crypto_chain(chain: Option<&str>) -> Option<String> {
    let normalized = strip(chain?).to_lowercase();
    let resolved = CHAIN_ALIASES
        .iter()
        .find(|(alias, _)| *alias == normalized)
        .map_or(normalized, |(_, id)| (*id).to_owned());
    (!resolved.is_empty()).then_some(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_like_python() {
        assert_eq!(normalize_crypto_chain(None), None);
        assert_eq!(normalize_crypto_chain(Some(" \u{1c}")), None);
        assert_eq!(
            normalize_crypto_chain(Some(" Ethereum ")).as_deref(),
            Some("1")
        );
        assert_eq!(
            normalize_crypto_chain(Some("SOLANA")).as_deref(),
            Some("solana")
        );
        assert_eq!(normalize_crypto_chain(Some("56")).as_deref(), Some("56"));
    }
}
