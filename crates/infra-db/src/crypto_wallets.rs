// SPDX-License-Identifier: AGPL-3.0-only

//! The crypto wallet repository, the reading half of
//! `ferrofolio/infrastructure/repository/crypto/crypto_wallet_repository.py`,
//! without the derived addresses of HD wallets.

use core_app::ports::{CryptoWalletPort, CryptoWalletStore, ReadError};
use core_domain::Uuid;
use core_domain::crypto::{CryptoWallet, HDWallet};
use rusqlite::types::Value;
use serde_json::Value as Json;

use crate::Database;
use crate::columns::{Columns, sqlite, unreadable};
use crate::write::failed;

/// The columns and grouping of `CryptoWalletQueries.GET_BY_ENTITY_ID` and
/// `GET_BY_ENTITY_IDS`, word for word, without the condition.
const SELECT: &str = "
       SELECT cw.id,
              cw.entity_id,
              cw.name,
              cw.address_source,
              cw.created_at,
              cw.include_wallet_tokens,
              hdw.xpub,
              hdw.script_type,
              hdw.coin,
              json_group_array(
                      cwa.address
              ) as addresses
       FROM crypto_wallets cw
                LEFT JOIN crypto_wallet_addresses cwa ON cw.id = cwa.wallet_id
                LEFT JOIN hd_wallet hdw ON cw.id = hdw.wallet_id
";
const GROUP_BY: &str = "
       GROUP BY cw.id, cw.entity_id, cw.name, cw.address_source, cw.created_at,
                cw.include_wallet_tokens, hdw.xpub, hdw.script_type, hdw.coin
    ";

/// `CryptoWalletRepository`, for one request on the database a login opened.
#[derive(Debug)]
pub struct CryptoWalletRepository<'a> {
    database: &'a Database,
}

impl<'a> CryptoWalletRepository<'a> {
    pub fn new(database: &'a Database) -> Self {
        CryptoWalletRepository { database }
    }
}

/// `json.loads(addresses)` without the `None` entries: the addresses
/// `json_group_array` collects, `null` for a wallet without any.
fn addresses(columns: Columns<'_, '_>) -> Result<Vec<String>, ReadError> {
    let Some(text) = columns.truthy_text("addresses")? else {
        return Ok(Vec::new());
    };
    let Ok(Json::Array(items)) = serde_json::from_str::<Json>(text) else {
        return Err(unreadable("addresses"));
    };
    let mut addresses = Vec::new();
    for item in items {
        match item {
            Json::Null => {}
            Json::String(address) => addresses.push(address),
            _ => return Err(unreadable("addresses")),
        }
    }
    Ok(addresses)
}

/// `_map_crypto_rows(..., hd_addresses=False)` for one row.
fn map_wallet(columns: Columns<'_, '_>) -> Result<CryptoWallet, ReadError> {
    let addresses = addresses(columns)?;
    let hd_wallet = if columns.is_null("xpub")? {
        None
    } else {
        Some(HDWallet {
            xpub: columns.required_string("xpub")?,
            addresses: Vec::new(),
            script_type: columns.enumeration("script_type")?,
            coin_type: columns.enumeration("coin")?,
        })
    };
    Ok(CryptoWallet {
        id: columns.uuid("id")?,
        entity_id: columns.uuid("entity_id")?,
        addresses,
        name: columns.required_string("name")?,
        address_source: columns.enumeration("address_source")?,
        hd_wallet,
        include_wallet_tokens: columns.truthy("include_wallet_tokens")?,
    })
}

impl CryptoWalletRepository<'_> {
    /// `GET_BY_ENTITY_IDS` mapped as `_map_crypto_rows` maps it: the wallets of
    /// these entities, given as `str(UUID)`.
    pub(crate) fn get_by_entity_ids(
        &self,
        entity_ids: &[String],
    ) -> Result<Vec<CryptoWallet>, ReadError> {
        let placeholders = vec!["?"; entity_ids.len()].join(",");
        let sql = format!("{SELECT}       WHERE cw.entity_id IN ({placeholders}){GROUP_BY}");
        let values: Vec<Value> = entity_ids
            .iter()
            .map(|id| Value::Text(id.clone()))
            .collect();
        self.query(&sql, &values)
    }

    fn query(&self, sql: &str, values: &[Value]) -> Result<Vec<CryptoWallet>, ReadError> {
        let mut statement = self.database.connection.prepare(sql).map_err(sqlite)?;
        let mut rows = statement
            .query(rusqlite::params_from_iter(values.iter()))
            .map_err(sqlite)?;
        let mut wallets = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            wallets.push(map_wallet(Columns::new(row))?);
        }
        Ok(wallets)
    }
}

impl CryptoWalletPort for CryptoWalletRepository<'_> {
    fn get_by_entity_id(&self, entity_id: Uuid) -> Result<Vec<CryptoWallet>, ReadError> {
        let sql = format!("{SELECT}       WHERE cw.entity_id = ?{GROUP_BY}");
        self.query(&sql, &[Value::Text(entity_id.to_string())])
    }
}

impl CryptoWalletStore for CryptoWalletRepository<'_> {
    fn exists(&self, wallet_id: Uuid) -> Result<bool, ReadError> {
        // `GET_BY_ID`, mapped as `get_by_id` maps it, so that a wallet Python
        // cannot read is left to it.
        let sql = format!("{SELECT}       WHERE cw.id = ?{GROUP_BY}");
        Ok(!self
            .query(&sql, &[Value::Text(wallet_id.to_string())])?
            .is_empty())
    }

    fn is_in_positions(&self, wallet_id: Uuid) -> Result<bool, ReadError> {
        // Python compares the `UUID`s it reads, so any spelling of the id counts.
        let mut statement = self
            .database
            .connection
            .prepare(
                "SELECT DISTINCT wallet_id FROM crypto_currency_positions \
                 WHERE wallet_id IS NOT NULL",
            )
            .map_err(failed)?;
        let mut rows = statement.query([]).map_err(failed)?;
        let wanted = wallet_id.to_string();
        while let Some(row) = rows.next().map_err(failed)? {
            match row.get_ref(0).map_err(failed)? {
                rusqlite::types::ValueRef::Text(bytes) => {
                    let named = std::str::from_utf8(bytes)
                        .ok()
                        .and_then(|text| core_domain::pyuuid::parse(text).ok());
                    // An id Python cannot read fails there; Python decides.
                    if named.as_ref().is_none_or(|named| *named == wanted) {
                        return Ok(true);
                    }
                }
                _ => return Ok(true),
            }
        }
        Ok(false)
    }

    fn rename(&self, wallet_id: Uuid, name: &str) -> Result<(), ReadError> {
        self.database
            .execute(
                "
        UPDATE crypto_wallets
        SET name = ?
        WHERE id = ?
    ",
                [name, &wallet_id.to_string()],
            )
            .map_err(failed)?;
        Ok(())
    }

    fn entity_of(&self, wallet_id: Uuid) -> Result<Option<Uuid>, ReadError> {
        let sql = format!("{SELECT}       WHERE cw.id = ?{GROUP_BY}");
        Ok(self
            .query(&sql, &[Value::Text(wallet_id.to_string())])?
            .first()
            .map(|wallet| wallet.entity_id))
    }

    fn delete(&self, wallet_id: Uuid) -> Result<(), ReadError> {
        self.database
            .execute(
                "DELETE FROM crypto_wallets WHERE id = ?",
                [wallet_id.to_string()],
            )
            .map_err(failed)?;
        Ok(())
    }
}
