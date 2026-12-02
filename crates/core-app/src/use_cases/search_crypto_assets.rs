// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/application/use_cases/search_crypto_assets.py` and
//! `get_crypto_asset_details.py`.

use std::sync::Arc;

use core_domain::constants::SUPPORTED_CURRENCIES;
use core_domain::crypto::{
    AvailableCryptoAssetsRequest, AvailableCryptoAssetsResult, CryptoAssetDetails,
    CryptoAssetPlatform,
};
use core_domain::external_integration::ExternalIntegrationId;

use crate::ports::market::{AssetDetailsError, CryptoAssetInfoProvider};
use crate::ports::{EntityByNaturalId, ReadError};

/// `SearchCryptoAssetsImpl` and `GetCryptoAssetDetailsImpl`.
#[derive(Debug, Clone)]
pub struct CryptoAssets {
    provider: Arc<dyn CryptoAssetInfoProvider>,
}

/// Python's slice `items[start:end]` for a nonnegative start.
fn page<T: Clone>(items: &[T], start: i64, end: i64) -> Vec<T> {
    let length = i64::try_from(items.len()).unwrap_or(i64::MAX);
    let clamp = |index: i64| {
        let index = if index < 0 {
            (length + index).max(0)
        } else {
            index.min(length)
        };
        usize::try_from(index).unwrap_or(0)
    };
    let (start, end) = (clamp(start), clamp(end));
    items
        .get(start..end.max(start))
        .map(<[T]>::to_vec)
        .unwrap_or_default()
}

impl CryptoAssets {
    pub fn new(provider: Arc<dyn CryptoAssetInfoProvider>) -> Self {
        CryptoAssets { provider }
    }

    /// `SearchCryptoAssetsImpl.execute`: one page of the matches, CoinGecko named
    /// as the provider whichever source answered. The route bounds the page and
    /// the limit, so the bounds of the page fit.
    pub async fn search(
        &self,
        request: &AvailableCryptoAssetsRequest,
    ) -> AvailableCryptoAssetsResult {
        let empty = |assets, total| AvailableCryptoAssetsResult {
            provider: ExternalIntegrationId::Coingecko,
            assets,
            page: request.page,
            limit: request.limit,
            total,
        };
        let has = |value: &Option<String>| value.as_deref().is_some_and(|value| !value.is_empty());
        if !has(&request.symbol) && !has(&request.name) {
            return empty(Vec::new(), 0);
        }
        let matches = self
            .provider
            .asset_lookup(request.symbol.clone(), request.name.clone())
            .await;
        let total = i64::try_from(matches.len()).unwrap_or(i64::MAX);
        let start = request.page.saturating_sub(1).saturating_mul(request.limit);
        let end = start.saturating_add(request.limit);
        empty(page(&matches, start, end), total)
    }

    /// The network half of `GetCryptoAssetDetailsImpl.execute`: the details,
    /// a platform named after the asset itself where it has none, and the native
    /// entities of the platforms. The entities stored with a natural id are
    /// added by [`relate_stored_entities`](Self::relate_stored_entities).
    pub async fn details(
        &self,
        provider_id: &str,
        provider: ExternalIntegrationId,
    ) -> Result<(CryptoAssetDetails, Vec<bool>), AssetDetailsError> {
        if provider != ExternalIntegrationId::Coingecko {
            return Err(AssetDetailsError::InvalidValue(format!(
                "Unsupported provider: ExternalIntegrationId.{}",
                provider.as_str()
            )));
        }
        let currencies = SUPPORTED_CURRENCIES
            .iter()
            .map(|c| (*c).to_owned())
            .collect();
        let mut details = self
            .provider
            .get_asset_details(provider_id.to_owned(), currencies, provider)
            .await?;
        if details.platforms.is_empty() {
            details.platforms.push(CryptoAssetPlatform {
                provider_id: details.provider_id.clone(),
                name: details.name.clone(),
                contract_address: None,
                icon_url: details.icon_url.clone(),
                related_entity_id: None,
            });
        }
        let mut native = Vec::with_capacity(details.platforms.len());
        for platform in &mut details.platforms {
            let entity = self
                .provider
                .get_native_entity_by_platform(&platform.provider_id, provider);
            native.push(entity.is_some());
            if let Some(entity) = entity {
                platform.related_entity_id = entity.id;
            }
        }
        Ok((details, native))
    }

    /// The database half: each platform without a native entity is related to
    /// the entity stored as `coingecko:<platform>`, if any.
    pub fn relate_stored_entities(
        details: &mut CryptoAssetDetails,
        native: &[bool],
        provider: ExternalIntegrationId,
        entities: &dyn EntityByNaturalId,
    ) -> Result<(), ReadError> {
        for (platform, is_native) in details.platforms.iter_mut().zip(native) {
            if *is_native {
                continue;
            }
            let natural_id = format!(
                "{}:{}",
                provider.as_str().to_lowercase(),
                platform.provider_id
            );
            if let Some(entity) = entities.get_by_natural_id(&natural_id)? {
                platform.related_entity_id = entity.id;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_like_python_slices() {
        let items = [1, 2, 3, 4, 5];
        assert_eq!(page(&items, 0, 2), vec![1, 2]);
        assert_eq!(page(&items, 4, 6), vec![5]);
        assert_eq!(page(&items, 10, 20), Vec::<i32>::new());
    }
}
