// SPDX-License-Identifier: AGPL-3.0-only

//! Services: pure ones that implement application ports without any I/O, and the
//! transaction labeler, which works through ports.

pub mod loan_calculator;
pub mod manual_historic;
pub mod manual_imports;
pub mod position_snapshot;
pub mod transaction_labeler;
pub mod xirr;
