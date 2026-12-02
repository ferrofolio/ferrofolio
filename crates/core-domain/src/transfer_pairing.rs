// SPDX-License-Identifier: AGPL-3.0-only

//! `ferrofolio/domain/transfer_pairing.py`: which outflow and inflow of two
//! accounts are the two sides of one transfer (`match_transfers`).
//!
//! Python pairs the transactions of each connected group of candidate pairs with a
//! minimum-cost matching whose cost includes how similar the names are, measured
//! with `difflib.SequenceMatcher`. Rust pairs only where the choice is forced:
//! every transaction is a candidate of at most one pair, and then each candidate
//! pair is a pair whatever its cost. A transaction with two or more candidates is
//! left to Python ([`NeedsPython`]), and so are pairs whose times Python cannot
//! compare (a naive and an aware one), on which it fails.

use std::cmp::Ordering;
use std::collections::HashMap;

use crate::labeling::{DEFAULT_TRANSFER_MAX_DAYS, LabelingRuleConditions, NeedsPython};
use crate::transactions::{AccountTx, TxType};
use crate::{Dezimal, Uuid};

/// `TRANSFER_TX_TYPES`.
pub const TRANSFER_TX_TYPES: [TxType; 2] = [TxType::Inflow, TxType::Outflow];
/// `TRANSFER_AMOUNT_TOLERANCE`.
const TRANSFER_AMOUNT_TOLERANCE: Dezimal = Dezimal::from_scaled(1, 2);

/// `transfer_max_days(conditions)`.
pub fn transfer_max_days(conditions: &LabelingRuleConditions) -> i64 {
    conditions.max_days.unwrap_or(DEFAULT_TRANSFER_MAX_DAYS)
}

/// `is_pairable(tx)`.
pub fn is_pairable(tx: &AccountTx) -> bool {
    TRANSFER_TX_TYPES.contains(&tx.base.r#type)
        && !tx.labels_locked
        && tx.linked_tx.as_ref().is_none_or(String::is_empty)
        && tx.transfer_pair.is_none()
}

/// `transfer_eligible(conditions, tx)`.
fn transfer_eligible(conditions: &LabelingRuleConditions, tx: &AccountTx) -> bool {
    if !is_pairable(tx) {
        return false;
    }
    let amount = tx.base.amount.abs();
    if amount.is_zero() {
        return false;
    }
    if conditions.min_amount.is_some_and(|min| amount < min) {
        return false;
    }
    if conditions.max_amount.is_some_and(|max| amount > max) {
        return false;
    }
    if let Some(currency) = conditions.currency.as_ref().filter(|c| !c.is_empty())
        && tx.base.currency.to_uppercase() != currency.to_uppercase()
    {
        return false;
    }
    if let Some(entities) = conditions.entities.as_ref().filter(|e| !e.is_empty())
        && !tx
            .base
            .entity
            .id
            .is_some_and(|id| entities.contains(&id.to_string()))
    {
        return false;
    }
    if let Some(ibans) = conditions.ibans.as_ref().filter(|ibans| !ibans.is_empty())
        && !tx.iban.as_ref().is_some_and(|iban| ibans.contains(iban))
    {
        return false;
    }
    true
}

/// `_different_accounts(tx, other)`.
fn different_accounts(tx: &AccountTx, other: &AccountTx) -> bool {
    match (
        tx.iban.as_deref().filter(|iban| !iban.is_empty()),
        other.iban.as_deref().filter(|iban| !iban.is_empty()),
    ) {
        (Some(iban), Some(other_iban)) => iban != other_iban,
        _ => tx.base.entity.id != other.base.entity.id,
    }
}

/// `_node_key(tx)` compared as Python compares the tuples: date, reference, name
/// and the text of the id.
///
/// Python refuses to order a naive and an aware date; [`match_transfers`] returns
/// [`NeedsPython`] before sorting when its outflows mix the two, so the awareness
/// tie-break below never decides between two real pairs. It only keeps this a
/// total order, which `sort_by` requires.
fn node_order(a: &AccountTx, b: &AccountTx) -> Ordering {
    let dates = a
        .base
        .date
        .python_cmp(&b.base.date)
        .unwrap_or_else(|| a.base.date.is_aware().cmp(&b.base.date.is_aware()));
    let ids = |tx: &AccountTx| tx.base.id.map(|id| id.to_string()).unwrap_or_default();
    dates
        .then_with(|| a.base.r#ref.cmp(&b.base.r#ref))
        .then_with(|| a.base.name.cmp(&b.base.name))
        .then_with(|| ids(a).cmp(&ids(b)))
}

/// `match_transfers(candidates, pool, conditions)`: the pairs of an outflow and an
/// inflow, sorted by the outflow.
pub fn match_transfers<'t>(
    candidates: &[&'t AccountTx],
    pool: &[&'t AccountTx],
    conditions: &LabelingRuleConditions,
) -> Result<Vec<(&'t AccountTx, &'t AccountTx)>, NeedsPython> {
    let max_days = transfer_max_days(conditions);
    let eligible_pool: Vec<&AccountTx> = pool
        .iter()
        .copied()
        .filter(|tx| transfer_eligible(conditions, tx))
        .collect();

    // The edges by (outflow, inflow), each once, and how many each node has. A
    // node with a second candidate leaves the pairing to Python, which may choose
    // by cost; stop there instead of building every edge first.
    let mut edges: Vec<(&AccountTx, &AccountTx)> = Vec::new();
    let mut degree: HashMap<Option<Uuid>, usize> = HashMap::new();
    for tx in candidates
        .iter()
        .copied()
        .filter(|tx| transfer_eligible(conditions, tx))
    {
        for other in &eligible_pool {
            if other.base.id == tx.base.id || !different_accounts(tx, other) {
                continue;
            }
            if other.base.r#type == tx.base.r#type {
                continue;
            }
            if other.base.currency.to_uppercase() != tx.base.currency.to_uppercase() {
                continue;
            }
            let difference = (tx.base.amount.abs() - other.base.amount.abs())
                .value()
                .map_err(|_| NeedsPython)?;
            if difference.abs() > TRANSFER_AMOUNT_TOLERANCE {
                continue;
            }
            let (Some(day), Some(other_day)) = (tx.base.date.date(), other.base.date.date()) else {
                return Err(NeedsPython);
            };
            let days = (i64::from(day.since(other_day).map_err(|_| NeedsPython)?.get_days())).abs();
            if days > max_days {
                continue;
            }
            let (outflow, inflow) = if tx.base.r#type == TxType::Outflow {
                (tx, *other)
            } else {
                (*other, tx)
            };
            if edges
                .iter()
                .any(|(out, inn)| out.base.id == outflow.base.id && inn.base.id == inflow.base.id)
            {
                continue;
            }
            // `_cost` subtracts the times, which Python cannot do for a naive and an
            // aware one.
            if outflow.base.date.is_aware() != inflow.base.date.is_aware() {
                return Err(NeedsPython);
            }
            let outflow_degree = degree.entry(outflow.base.id).or_default();
            *outflow_degree += 1;
            let outflow_ambiguous = *outflow_degree > 1;
            let inflow_degree = degree.entry(inflow.base.id).or_default();
            *inflow_degree += 1;
            if outflow_ambiguous || *inflow_degree > 1 {
                return Err(NeedsPython);
            }
            edges.push((outflow, inflow));
        }
    }
    let mut pairs = edges;
    // `sorted(component, key=_node_key)` compares the outflows' dates, which Python
    // raises a `TypeError` for across a naive and an aware one; hand that to Python
    // instead of leaving the sort without a total order.
    let aware = pairs.first().map(|(outflow, _)| outflow.base.date.is_aware());
    if pairs
        .iter()
        .any(|(outflow, _)| Some(outflow.base.date.is_aware()) != aware)
    {
        return Err(NeedsPython);
    }
    pairs.sort_by(|a, b| node_order(a.0, b.0));
    Ok(pairs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::datetime::DateTime;
    use crate::entity::{Entity, EntityOrigin, EntityType};
    use crate::fetch_record::DataSource;
    use crate::global_position::ProductType;
    use crate::transactions::BaseTx;

    fn transfer(id: u128, r#type: TxType, date: &str, iban: &str, amount: &str) -> AccountTx {
        AccountTx {
            base: BaseTx {
                id: Some(Uuid::from_u128(id)),
                r#ref: String::new(),
                name: String::new(),
                amount: Dezimal::from_python_str(amount).unwrap(),
                currency: "EUR".to_owned(),
                r#type,
                date: DateTime::from_isoformat(date).unwrap(),
                entity: Entity {
                    id: None,
                    name: "Bank".to_owned(),
                    natural_id: None,
                    r#type: EntityType::FinancialInstitution,
                    origin: EntityOrigin::Manual,
                    icon_url: None,
                },
                source: DataSource::default(),
                product_type: ProductType::Account,
                entity_account_id: None,
            },
            fees: Dezimal::ZERO,
            retentions: Dezimal::ZERO,
            interest_rate: None,
            avg_balance: None,
            net_amount: None,
            counterparty: None,
            iban: Some(iban.to_owned()),
            linked_tx: None,
            labels: None,
            labels_locked: false,
            transfer_pair: None,
        }
    }

    #[test]
    fn mixed_naive_and_aware_outflows_need_python() {
        let out_naive = transfer(1, TxType::Outflow, "2026-11-01T12:00:00", "ES1111", "100");
        let in_naive = transfer(2, TxType::Inflow, "2026-11-01T13:00:00", "ES2222", "100");
        let out_aware = transfer(
            3,
            TxType::Outflow,
            "2026-11-02T12:00:00+00:00",
            "ES3333",
            "200",
        );
        let in_aware = transfer(
            4,
            TxType::Inflow,
            "2026-11-02T13:00:00+00:00",
            "ES4444",
            "200",
        );
        let candidates = [&out_naive, &in_naive, &out_aware, &in_aware];
        let result = match_transfers(
            &candidates,
            &candidates,
            &LabelingRuleConditions::default(),
        );
        assert_eq!(result, Err(NeedsPython));
    }
}
