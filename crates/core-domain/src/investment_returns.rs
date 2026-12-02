// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/domain/investment_returns.py`: what an investment returned,
//! from its repayments, interests and dividends.

use crate::datetime::DateTime;
use crate::dezimal::{ArithmeticError, Checked, Dezimal};
use crate::transactions::{InvestmentTx, TxType};

/// What `compute_return_values` gives, in its order.
#[derive(Debug, Clone, PartialEq)]
pub struct ReturnValues {
    pub fees: Dezimal,
    pub interests: Dezimal,
    pub net_return: Dezimal,
    pub repaid: Dezimal,
    pub retentions: Dezimal,
    pub returned: Dezimal,
    /// The date of the last repayment.
    pub last_return_tx: Option<DateTime>,
}

/// The fees and retentions of a transaction, which only some kinds have; the
/// manual history holds factoring and real estate crowdfunding transactions,
/// which have both.
fn fees_and_retentions(tx: &InvestmentTx) -> (Dezimal, Option<Dezimal>) {
    match tx {
        InvestmentTx::Stock(tx) => (tx.fees, tx.retentions),
        InvestmentTx::Crypto(tx) => (tx.fees, tx.retentions),
        InvestmentTx::Fund(tx) => (tx.fees, tx.retentions),
        InvestmentTx::FundPortfolio(tx) => (tx.fees, None),
        InvestmentTx::Factoring(tx)
        | InvestmentTx::RealEstateCf(tx)
        | InvestmentTx::Deposit(tx) => (tx.fees, Some(tx.retentions)),
    }
}

/// `sum([...], start=Dezimal(0))`, in order.
fn sum(values: impl Iterator<Item = Option<Dezimal>>) -> Result<Dezimal, ReturnError> {
    let mut total = Checked::from(Dezimal::ZERO);
    for value in values {
        // `tx.retentions` of `None` makes Python's sum fail with `TypeError`.
        total = total + value.ok_or(ReturnError::MissingValue)?;
    }
    Ok(total.value()?)
}

/// Why the return values cannot be computed as Python computes them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReturnError {
    /// A decimal signal.
    Arithmetic(ArithmeticError),
    /// A transaction without the value Python adds (`None`), where it fails.
    MissingValue,
}

impl From<ArithmeticError> for ReturnError {
    fn from(error: ArithmeticError) -> Self {
        ReturnError::Arithmetic(error)
    }
}

/// `compute_return_values(related_inv_txs)`.
pub fn compute_return_values(related: &[InvestmentTx]) -> Result<ReturnValues, ReturnError> {
    let of_type = |kind: TxType| -> Vec<&InvestmentTx> {
        related
            .iter()
            .filter(|tx| tx.base().r#type == kind)
            .collect()
    };
    let repayments = of_type(TxType::Repayment);
    let interest_txs = of_type(TxType::Interest);
    let dividends = of_type(TxType::Dividend);
    let mut fees = Dezimal::ZERO;
    let mut retentions = Dezimal::ZERO;
    let mut interests = Dezimal::ZERO;
    let mut repaid = Dezimal::ZERO;
    let mut returned = Dezimal::ZERO;
    let mut net_return = Dezimal::ZERO;
    let mut last_return_tx = None;

    if !repayments.is_empty() {
        fees =
            (fees + sum(repayments.iter().map(|tx| Some(fees_and_retentions(tx).0)))?).value()?;
        retentions =
            (retentions + sum(repayments.iter().map(|tx| fees_and_retentions(tx).1))?).value()?;
        repaid = (repaid + sum(repayments.iter().map(|tx| Some(tx.base().amount)))?).value()?;
        returned = repaid;
        net_return = repaid;
        // `max(..., key=date)`: the first of the latest.
        let mut latest: Option<&DateTime> = None;
        for tx in &repayments {
            let date = &tx.base().date;
            match latest {
                Some(current) if python_cmp(date, current)? != std::cmp::Ordering::Greater => {}
                _ => latest = Some(date),
            }
        }
        last_return_tx = latest.copied();
    }

    for group in [&interest_txs, &dividends] {
        if group.is_empty() {
            continue;
        }
        let group_fees = sum(group.iter().map(|tx| Some(fees_and_retentions(tx).0)))?;
        let group_retentions = sum(group.iter().map(|tx| fees_and_retentions(tx).1))?;
        let added = sum(group.iter().map(|tx| Some(tx.base().amount)))?;
        fees = (fees + group_fees).value()?;
        retentions = (retentions + group_retentions).value()?;
        interests = (interests + added).value()?;
        net_return = (net_return + (added - group_fees - group_retentions)).value()?;
        returned = (returned + added).value()?;
    }

    Ok(ReturnValues {
        fees,
        interests,
        net_return,
        repaid,
        retentions,
        returned,
        last_return_tx,
    })
}

/// Python's comparison of two `datetime`s: a naive one cannot be compared with
/// an aware one (`TypeError`).
fn python_cmp(left: &DateTime, right: &DateTime) -> Result<std::cmp::Ordering, ReturnError> {
    left.python_cmp(right).ok_or(ReturnError::MissingValue)
}
