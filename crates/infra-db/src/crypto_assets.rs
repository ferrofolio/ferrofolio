// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/infrastructure/repository/crypto/crypto_asset_repository.py`:
//! the registry of the crypto assets positions name.

use core_app::ports::{CryptoAssetRegistry, ReadError};
use core_domain::Uuid;
use core_domain::crypto::CryptoAsset;

use crate::Database;
use crate::columns::{Columns, sqlite, unreadable};
use crate::pyjson::{PyJson, dumps};
use crate::write::failed;

const UPSERT: &str = "
             INSERT INTO crypto_assets (id, name, symbol, icon_urls, external_ids)
             VALUES (?, ?, ?, ?, ?)
             ON CONFLICT
                 (id)
                 DO UPDATE SET
                name = excluded.name,
                symbol = excluded.symbol,
                icon_urls = excluded.icon_urls,
                external_ids = excluded.external_ids
             ";

/// `CryptoAssetRegistryRepository`.
#[derive(Debug)]
pub struct CryptoAssetRepository<'a> {
    database: &'a Database,
}

impl<'a> CryptoAssetRepository<'a> {
    pub fn new(database: &'a Database) -> Self {
        CryptoAssetRepository { database }
    }
}

impl CryptoAssetRegistry for CryptoAssetRepository<'_> {
    /// Python maps the whole row, reading the JSON columns with fallbacks; only
    /// the id reaches what the positions store.
    fn get_by_symbol(&self, symbol: &str) -> Result<Option<Uuid>, ReadError> {
        let mut statement = self
            .database
            .connection
            .prepare("SELECT * FROM crypto_assets WHERE symbol = ? LIMIT 1")
            .map_err(sqlite)?;
        let mut rows = statement.query([symbol]).map_err(sqlite)?;
        match rows.next().map_err(sqlite)? {
            Some(row) => {
                let columns = Columns::new(row);
                // `name` and `symbol` must be text for pydantic.
                columns.required_text("name")?;
                Ok(Some(columns.uuid("id")?))
            }
            None => Ok(None),
        }
    }

    fn save(&self, asset: &CryptoAsset) -> Result<(), ReadError> {
        let id = asset
            .id
            .ok_or_else(|| unreadable("an asset without an id"))?;
        // `json.dumps(icon_urls) if icon_urls else None`.
        let icon_urls = asset
            .icon_urls
            .as_ref()
            .filter(|urls| !urls.is_empty())
            .map(|urls| dumps(&PyJson::List(urls.iter().map(PyJson::str).collect())));
        // `json.dumps(external_ids) if external_ids else json.dumps({})`.
        let external_ids = dumps(&PyJson::object(
            asset
                .external_ids
                .iter()
                .map(|(key, value)| (key.clone(), PyJson::str(value))),
        ));
        self.database
            .execute(
                UPSERT,
                rusqlite::params![
                    id.to_string(),
                    asset.name,
                    asset.symbol,
                    icon_urls,
                    external_ids
                ],
            )
            .map_err(failed)?;
        Ok(())
    }
}
