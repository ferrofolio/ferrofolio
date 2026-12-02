// SPDX-License-Identifier: AGPL-3.0-only

//! `ferrofolio/domain/position_aggregation.py`: adding the positions of an
//! entity together, as `get_last_grouped_by_entity` does.

use crate::dezimal::{ArithmeticError, Dezimal};
use crate::global_position::{Crowdlending, GlobalPosition, ProductPosition, ProductPositions};

/// Two positions of different entities, which Python refuses with `TypeError`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AddError {
    #[error("the positions belong to different entities")]
    OtherEntity,
    #[error("the products of the positions differ in type")]
    OtherProduct,
    #[error(transparent)]
    Arithmetic(#[from] ArithmeticError),
}

/// `_add_weighted_interest_rate`.
fn weighted_interest_rate(
    total1: Dezimal,
    rate1: Dezimal,
    total2: Dezimal,
    rate2: Dezimal,
) -> Result<Dezimal, ArithmeticError> {
    ((total1 * rate1 + total2 * rate2) / (total1 + total2)).value()
}

/// `_add_crowdlending`. `Dezimal` has no `__bool__`, so only `None` is falsy.
fn add_crowdlending(left: Crowdlending, right: Crowdlending) -> Result<Crowdlending, AddError> {
    let total = match (left.total, right.total) {
        (Some(a), Some(b)) => Some((a + b).value()?),
        _ => None,
    };
    let weighted = match (
        left.total,
        left.weighted_interest_rate,
        right.total,
        right.weighted_interest_rate,
    ) {
        (_, Some(rate1), _, Some(rate2)) => {
            // Python reads `self.total` here, which may be `None` and then fails.
            let (Some(total1), Some(total2)) = (left.total, right.total) else {
                return Err(AddError::Arithmetic(ArithmeticError::InvalidOperation));
            };
            Some(weighted_interest_rate(total1, rate1, total2, rate2)?)
        }
        _ => None,
    };
    let entries = match (left.entries, right.entries) {
        (Some(mut a), Some(b)) => {
            a.extend(b);
            Some(a)
        }
        // `None + list` fails in Python.
        _ => return Err(AddError::OtherProduct),
    };
    Ok(Crowdlending {
        id: left.id,
        total,
        weighted_interest_rate: weighted,
        currency: left.currency,
        distribution: left.distribution,
        entries,
    })
}

/// `self[ptype] + other[ptype]`: the entries of both, those of `left` first.
fn add_product(left: ProductPosition, right: ProductPosition) -> Result<ProductPosition, AddError> {
    use ProductPosition as P;
    macro_rules! joined {
        ($variant:ident, $a:expr, $b:expr) => {{
            let mut a = $a;
            a.entries.extend($b.entries);
            P::$variant(a)
        }};
    }
    Ok(match (left, right) {
        (P::Accounts(a), P::Accounts(b)) => joined!(Accounts, a, b),
        (P::Cards(a), P::Cards(b)) => joined!(Cards, a, b),
        (P::Loans(a), P::Loans(b)) => joined!(Loans, a, b),
        (P::StockInvestments(a), P::StockInvestments(b)) => joined!(StockInvestments, a, b),
        (P::FundInvestments(a), P::FundInvestments(b)) => joined!(FundInvestments, a, b),
        (P::FundPortfolios(a), P::FundPortfolios(b)) => joined!(FundPortfolios, a, b),
        (P::FactoringInvestments(a), P::FactoringInvestments(b)) => {
            joined!(FactoringInvestments, a, b)
        }
        (P::RealEstateCFInvestments(a), P::RealEstateCFInvestments(b)) => {
            joined!(RealEstateCFInvestments, a, b)
        }
        (P::Deposits(a), P::Deposits(b)) => joined!(Deposits, a, b),
        (P::CryptoCurrencies(a), P::CryptoCurrencies(b)) => joined!(CryptoCurrencies, a, b),
        (P::Credits(a), P::Credits(b)) => joined!(Credits, a, b),
        (P::DerivativePositions(a), P::DerivativePositions(b)) => {
            joined!(DerivativePositions, a, b)
        }
        (P::Crowdlending(a), P::Crowdlending(b)) => P::Crowdlending(add_crowdlending(a, b)?),
        // `Commodities` has no `__add__` in Python, which fails on two of them.
        _ => return Err(AddError::OtherProduct),
    })
}

/// `_add_products`. Python merges in the order of a `set` of product types, which
/// depends on the hash seed; the order of the products reaches no answer, which
/// `jsonify` writes with sorted keys, so Rust keeps `left`'s order, then `right`'s.
fn add_products(
    mut left: ProductPositions,
    right: ProductPositions,
) -> Result<ProductPositions, AddError> {
    for (product_type, product) in right {
        let merged = match left.shift_remove(&product_type) {
            Some(existing) => add_product(existing, product)?,
            None => product,
        };
        left.insert(product_type, merged);
    }
    Ok(left)
}

/// `_add_position(self, other)`: the products of both, with the id, date and
/// source of `self` and no entity account, as the new `GlobalPosition` has none.
pub fn add_positions(
    left: GlobalPosition,
    right: GlobalPosition,
) -> Result<GlobalPosition, AddError> {
    if left.entity != right.entity {
        return Err(AddError::OtherEntity);
    }
    Ok(GlobalPosition {
        id: left.id,
        entity: left.entity,
        date: left.date,
        products: add_products(left.products, right.products)?,
        source: left.source,
        entity_account_id: None,
    })
}

/// `_aggregate_positions(positions)`: the first position as it is, or the sum of
/// all, from the left; `None` for no positions.
pub fn aggregate_positions(
    positions: Vec<GlobalPosition>,
) -> Result<Option<GlobalPosition>, AddError> {
    let mut aggregated: Option<GlobalPosition> = None;
    for position in positions {
        aggregated = Some(match aggregated {
            None => position,
            Some(sum) => add_positions(sum, position)?,
        });
    }
    Ok(aggregated)
}
