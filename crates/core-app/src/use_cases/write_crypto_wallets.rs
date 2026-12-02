// SPDX-License-Identifier: AGPL-3.0-only

//! Ports of `ferrofolio/application/use_cases/update_crypto_wallet.py` and
//! `delete_crypto_wallet.py`.
//!
//! Deleting a wallet that a crypto position names also saves the entity's latest
//! real positions again without it, with new ids (`_save_positions_without_wallet`).

use core_domain::Uuid;
use core_domain::datetime::DateTime;
use core_domain::fetch_record::DataSource;
use core_domain::global_position::{PositionQueryRequest, ProductPosition, ProductType};

use crate::ports::{CryptoWalletStore, IdGenerator, PositionStore};
use crate::services::manual_imports::new_id;
use crate::services::position_snapshot::{assign_loan_hashes, regenerate_snapshot_ids};
use crate::use_cases::Refusal;

/// `UpdateCryptoWalletConnection`: renames a wallet.
#[derive(Debug, Clone, Copy)]
pub struct RenameCryptoWallet<'a> {
    wallets: &'a dyn CryptoWalletStore,
}

impl<'a> RenameCryptoWallet<'a> {
    pub fn new(wallets: &'a dyn CryptoWalletStore) -> Self {
        RenameCryptoWallet { wallets }
    }

    pub fn execute(&self, wallet_id: Uuid, name: &str) -> Result<(), Refusal> {
        self.wallets.rename(wallet_id, name)?;
        Ok(())
    }
}

/// `DeleteCryptoWalletConnection`.
#[derive(Debug, Clone, Copy)]
pub struct DeleteCryptoWallet<'a> {
    wallets: &'a dyn CryptoWalletStore,
    /// The positions and ids for the wallets that positions name; without them
    /// such a deletion is left to Python.
    positions: Option<(&'a dyn PositionStore, &'a dyn IdGenerator)>,
}

impl<'a> DeleteCryptoWallet<'a> {
    pub fn new(wallets: &'a dyn CryptoWalletStore) -> Self {
        DeleteCryptoWallet {
            wallets,
            positions: None,
        }
    }

    /// A deletion that also saves the positions that name the wallet again.
    pub fn with_positions(
        wallets: &'a dyn CryptoWalletStore,
        positions: &'a dyn PositionStore,
        ids: &'a dyn IdGenerator,
    ) -> Self {
        DeleteCryptoWallet {
            wallets,
            positions: Some((positions, ids)),
        }
    }

    /// Deletes the wallet; `now` is `datetime.now().astimezone()`.
    pub fn execute(&self, wallet_id: Uuid, now: &DateTime) -> Result<(), Refusal> {
        if self.wallets.exists(wallet_id)? && self.wallets.is_in_positions(wallet_id)? {
            let Some((positions, ids)) = self.positions else {
                return Err(Refusal::PassOn(
                    "a wallet whose positions Python saves again".to_owned(),
                ));
            };
            if let Some(entity_id) = self.wallets.entity_of(wallet_id)? {
                save_positions_without_wallet(positions, ids, wallet_id, entity_id, now)?;
            }
        }
        self.wallets.delete(wallet_id)?;
        Ok(())
    }
}

/// `_save_positions_without_wallet`: each latest real position of the entity
/// that holds the wallet, saved again without it under new ids.
fn save_positions_without_wallet(
    positions: &dyn PositionStore,
    ids: &dyn IdGenerator,
    wallet_id: Uuid,
    entity_id: Uuid,
    now: &DateTime,
) -> Result<(), Refusal> {
    let by_entity = positions.get_last_by_entity_broken_down(&PositionQueryRequest {
        entities: Some(vec![entity_id]),
        real: Some(true),
        ..PositionQueryRequest::default()
    })?;
    let current = by_entity
        .into_iter()
        .find(|(entity, _)| entity.id == Some(entity_id))
        .map(|(_, positions)| positions)
        .unwrap_or_default();
    for position in current {
        let Some(ProductPosition::CryptoCurrencies(crypto)) =
            position.products.get(&ProductType::Crypto)
        else {
            continue;
        };
        if !crypto
            .entries
            .iter()
            .any(|wallet| wallet.id == Some(wallet_id))
        {
            continue;
        }
        let mut corrected = position.clone();
        if let Some(ProductPosition::CryptoCurrencies(crypto)) =
            corrected.products.get_mut(&ProductType::Crypto)
        {
            crypto.entries.retain(|wallet| wallet.id != Some(wallet_id));
        }
        corrected.id = new_id(ids)?;
        corrected.date = Some(*now);
        corrected.source = DataSource::Real;
        regenerate_snapshot_ids(&mut corrected, ids)?;
        assign_loan_hashes(&mut corrected)?;
        positions.save(&corrected)?;
    }
    Ok(())
}
