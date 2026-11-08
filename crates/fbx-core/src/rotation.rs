use std::collections::{BTreeMap, BTreeSet};

use crate::error::ClearError;
use crate::types::{AccountId, BatchId};

/// Each account's rotation number, which ranks exact ties (rule 11).
///
/// The number is the batch in which the account last won a tied lot, or the batch in which it
/// opened if it never has. The lowest number goes first. The caller keeps it that way: this
/// type stores what it is given and checks nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Rotation {
    numbers: BTreeMap<AccountId, BatchId>,
}

impl FromIterator<(AccountId, BatchId)> for Rotation {
    fn from_iter<I: IntoIterator<Item = (AccountId, BatchId)>>(iter: I) -> Self {
        Self {
            numbers: iter.into_iter().collect(),
        }
    }
}

impl Rotation {
    /// Makes an empty rotation state.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets an account's number to `batch`, replacing any number it had.
    ///
    /// Call it once per account, with the batch in which the account opened.
    pub fn open(&mut self, account: AccountId, batch: BatchId) {
        self.numbers.insert(account, batch);
    }

    /// Returns an account's number, or `None` if none is stored for it.
    #[must_use]
    pub fn get(&self, account: AccountId) -> Option<BatchId> {
        self.numbers.get(&account).copied()
    }

    /// Every account's number, by account id rising.
    pub fn entries(&self) -> impl Iterator<Item = (AccountId, BatchId)> + '_ {
        self.numbers.iter().map(|(a, b)| (*a, *b))
    }

    /// Sets the number of each account in `winners` to `batch`.
    ///
    /// Call it with the [`Clear::tie_winners`](crate::Clear::tie_winners) of the batch just
    /// cleared and that batch's id, which moves those accounts to the back of the rotation.
    /// No-trades and holds change nothing, so they need no call.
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
