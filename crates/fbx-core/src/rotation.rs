use std::collections::{BTreeMap, BTreeSet};

use crate::error::ClearError;
use crate::types::{AccountId, BatchId};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rotation {
    numbers: BTreeMap<AccountId, BatchId>,
}

impl Rotation {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn open(&mut self, account: AccountId, batch: BatchId) {
        self.numbers.insert(account, batch);
    }

    #[must_use]
    pub fn get(&self, account: AccountId) -> Option<BatchId> {
        self.numbers.get(&account).copied()
    }

    pub fn record_winners(&mut self, winners: &BTreeSet<AccountId>, batch: BatchId) {
        for account in winners {
            self.numbers.insert(*account, batch);
        }
    }

    pub(crate) fn number(&self, account: AccountId) -> Result<BatchId, ClearError> {
        self.get(account)
            .ok_or(ClearError::missing_rotation(account))
    }
}
