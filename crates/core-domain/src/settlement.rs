// SPDX-License-Identifier: AGPL-3.0-only

//! `ferrofolio/domain/settlement.py`: which account movement is the cash leg of an
//! investment transaction (`match_settlements`).

use std::collections::{HashMap, HashSet};

use jiff::tz::TimeZone;

use crate::labeling::NeedsPython;
use crate::transactions::{AccountTx, InvestmentTx, TxType};
use crate::{Dezimal, Uuid};

/// `SETTLEMENT_MAX_DAYS`.
pub const SETTLEMENT_MAX_DAYS: i64 = 5;
/// `SETTLEMENT_AMOUNT_TOLERANCE`.
const SETTLEMENT_AMOUNT_TOLERANCE: Dezimal = Dezimal::from_scaled(1, 2);
const MICROSECONDS_PER_DAY: i128 = 86_400 * 1_000_000;

/// `SETTLEMENT_TYPES_BY_DIRECTION[account_type]`.
fn settlement_types(account_type: TxType) -> &'static [TxType] {
    match account_type {
        TxType::Outflow => &[
            TxType::Buy,
            TxType::Subscription,
            TxType::Investment,
            TxType::RightIssue,
        ],
        TxType::Inflow => &[
            TxType::Sell,
            TxType::Repayment,
            TxType::Dividend,
            TxType::Interest,
            TxType::RightSell,
        ],
        _ => &[],
    }
}

/// `getattr(investment_tx, "net_amount", None)`.
fn net_amount(tx: &InvestmentTx) -> Option<Dezimal> {
    match tx {
        InvestmentTx::Stock(tx) => tx.net_amount,
        InvestmentTx::Crypto(tx) => tx.net_amount,
        InvestmentTx::Fund(tx) => tx.net_amount,
        InvestmentTx::FundPortfolio(_) => None,
        InvestmentTx::Factoring(tx)
        | InvestmentTx::RealEstateCf(tx)
        | InvestmentTx::Deposit(tx) => tx.net_amount,
    }
}

/// `_amount_distance(account_tx, investment_tx)`.
fn amount_distance(
    account_tx: &AccountTx,
    investment_tx: &InvestmentTx,
) -> Result<Option<Dezimal>, NeedsPython> {
    let target = account_tx.base.amount.abs();
    let mut distances = Vec::new();
    for candidate in [Some(investment_tx.base().amount), net_amount(investment_tx)]
        .into_iter()
        .flatten()
    {
        let distance = (target - candidate.abs())
            .value()
            .map_err(|_| NeedsPython)?
            .abs();
        if distance <= SETTLEMENT_AMOUNT_TOLERANCE {
            distances.push(distance);
        }
    }
    Ok(distances.into_iter().min())
}

/// `abs(_aware(a) - _aware(b))` in microseconds: a naive time is taken as local
/// time. A local time that is skipped or repeated, whose offset depends on `fold`
/// in Python, is left to Python.
fn gap(a: &AccountTx, b: &InvestmentTx, time_zone: &TimeZone) -> Result<i128, NeedsPython> {
    let (first, _) = a.base.date.local_instant(time_zone).ok_or(NeedsPython)?;
    let (second, _) = b.base().date.local_instant(time_zone).ok_or(NeedsPython)?;
    Ok((first - second).abs())
}

struct Candidate<'a> {
    gap: i128,
    distance: Dezimal,
    account_tx: &'a AccountTx,
    investment_tx: &'a InvestmentTx,
}

/// `match_settlements(account_txs, investment_txs, taken_refs)`: the reference of
/// the investment transaction each matched account transaction settles, by the
/// account transaction's id, in the order Python's dict holds them.
pub fn match_settlements(
    account_txs: &[AccountTx],
    investment_txs: &[InvestmentTx],
    taken_refs: &HashSet<(Uuid, String)>,
    time_zone: &TimeZone,
) -> Result<Vec<(Uuid, String)>, NeedsPython> {
    let max_gap = i128::from(SETTLEMENT_MAX_DAYS) * MICROSECONDS_PER_DAY;
    let mut candidates: Vec<Candidate<'_>> = Vec::new();
    let mut explicit: Vec<Candidate<'_>> = Vec::new();
    for account_tx in account_txs {
        if account_tx.linked_tx.is_some() || account_tx.labels_locked {
            continue;
        }
        let allowed = settlement_types(account_tx.base.r#type);
        if allowed.is_empty() {
            continue;
        }
        for investment_tx in investment_txs {
            let base = investment_tx.base();
            if !allowed.contains(&base.r#type) {
                continue;
            }
            if base.entity.id != account_tx.base.entity.id {
                continue;
            }
            if base.currency.to_uppercase() != account_tx.base.currency.to_uppercase() {
                continue;
            }
            if let Some(entity) = account_tx.base.entity.id
                && taken_refs.contains(&(entity, base.r#ref.clone()))
            {
                continue;
            }
            let gap = gap(account_tx, investment_tx, time_zone)?;
            if gap > max_gap {
                continue;
            }
            if let InvestmentTx::Stock(stock) = investment_tx
                && stock.base.r#type == TxType::Dividend
                && stock
                    .linked_tx
                    .as_ref()
                    .is_some_and(|linked| !linked.is_empty())
            {
                if stock.linked_tx.as_deref() != Some(account_tx.base.r#ref.as_str())
                    || stock.base.entity_account_id != account_tx.base.entity_account_id
                    || stock.net_amount != Some(account_tx.base.amount.abs())
                {
                    continue;
                }
                explicit.push(Candidate {
                    gap,
                    distance: Dezimal::ZERO,
                    account_tx,
                    investment_tx,
                });
                continue;
            }
            let Some(distance) = amount_distance(account_tx, investment_tx)? else {
                continue;
            };
            candidates.push(Candidate {
                gap,
                distance,
                account_tx,
                investment_tx,
            });
        }
    }

    let investment_key = |candidate: &Candidate<'_>| {
        let base = candidate.investment_tx.base();
        (base.entity.id, base.r#ref.clone())
    };
    let mut account_counts: HashMap<Option<Uuid>, usize> = HashMap::new();
    let mut investment_counts: HashMap<(Option<Uuid>, String), usize> = HashMap::new();
    for candidate in &explicit {
        *account_counts
            .entry(candidate.account_tx.base.id)
            .or_default() += 1;
        *investment_counts
            .entry(investment_key(candidate))
            .or_default() += 1;
    }
    let unique_explicit = explicit.into_iter().filter(|candidate| {
        account_counts.get(&candidate.account_tx.base.id) == Some(&1)
            && investment_counts.get(&investment_key(candidate)) == Some(&1)
    });
    // A stable sort, as Python's.
    candidates.sort_by_key(|candidate| (candidate.gap, candidate.distance));

    let mut links: Vec<(Uuid, String)> = Vec::new();
    let mut linked_accounts: HashSet<Option<Uuid>> = HashSet::new();
    let mut used: HashSet<(Option<Uuid>, String)> = HashSet::new();
    for candidate in unique_explicit.chain(candidates) {
        let key = investment_key(&candidate);
        let account_id = candidate.account_tx.base.id;
        if linked_accounts.contains(&account_id) || used.contains(&key) {
            continue;
        }
        let Some(id) = account_id else {
            return Err(NeedsPython);
        };
        links.push((id, candidate.investment_tx.base().r#ref.clone()));
        linked_accounts.insert(account_id);
        used.insert(key);
    }
    Ok(links)
}
