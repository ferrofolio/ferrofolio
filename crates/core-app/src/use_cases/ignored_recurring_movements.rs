// SPDX-License-Identifier: AGPL-3.0-only

//! Ports of `ferrofolio/application/use_cases/ignore_recurring_movement.py` and
//! `restore_recurring_movement.py`.

use core_domain::Uuid;
use core_domain::cashflow::IgnoredRecurringMovement;

use crate::ports::IgnoredRecurringMovementStore;
use crate::use_cases::Refusal;

/// `IgnoreRecurringMovement`.
#[derive(Debug, Clone, Copy)]
pub struct IgnoreRecurringMovement<'a> {
    ignored: &'a dyn IgnoredRecurringMovementStore,
}

impl<'a> IgnoreRecurringMovement<'a> {
    pub fn new(ignored: &'a dyn IgnoredRecurringMovementStore) -> Self {
        IgnoreRecurringMovement { ignored }
    }

    /// Stores the movement under `id`, the `uuid4()` of the repository, with its
    /// currency in upper case.
    pub fn execute(
        &self,
        mut movement: IgnoredRecurringMovement,
        id: Uuid,
    ) -> Result<IgnoredRecurringMovement, Refusal> {
        movement.id = Some(id);
        movement.currency = movement.currency.to_uppercase();
        self.ignored.save(&movement)?;
        Ok(movement)
    }
}

/// `RestoreRecurringMovement`.
#[derive(Debug, Clone, Copy)]
pub struct RestoreRecurringMovement<'a> {
    ignored: &'a dyn IgnoredRecurringMovementStore,
}

impl<'a> RestoreRecurringMovement<'a> {
    pub fn new(ignored: &'a dyn IgnoredRecurringMovementStore) -> Self {
        RestoreRecurringMovement { ignored }
    }

    /// Deletes the entry, if there is one.
    pub fn execute(&self, id: Uuid) -> Result<(), Refusal> {
        self.ignored.delete(id)?;
        Ok(())
    }
}
