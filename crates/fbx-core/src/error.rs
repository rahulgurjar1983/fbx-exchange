use std::fmt;

use crate::types::AccountId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClearError {
    kind: Kind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    MissingRotation(AccountId),
    InvalidBatch(&'static str),
    Overflow,
}

impl ClearError {
    pub(crate) const fn missing_rotation(account: AccountId) -> Self {
        Self {
            kind: Kind::MissingRotation(account),
        }
    }

    pub(crate) const fn invalid_batch(reason: &'static str) -> Self {
        Self {
            kind: Kind::InvalidBatch(reason),
        }
    }

    pub(crate) const fn overflow() -> Self {
        Self {
            kind: Kind::Overflow,
        }
    }

    #[must_use]
    pub const fn is_missing_rotation(&self) -> bool {
        matches!(self.kind, Kind::MissingRotation(_))
    }

    #[must_use]
    pub const fn is_invalid_batch(&self) -> bool {
        matches!(self.kind, Kind::InvalidBatch(_))
    }

    #[must_use]
    pub const fn is_overflow(&self) -> bool {
        matches!(self.kind, Kind::Overflow)
    }

    #[must_use]
    pub const fn account(&self) -> Option<AccountId> {
        match self.kind {
            Kind::MissingRotation(account) => Some(account),
            Kind::InvalidBatch(_) | Kind::Overflow => None,
        }
    }
}

impl fmt::Display for ClearError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            Kind::MissingRotation(account) => {
                write!(f, "account {} has no rotation number", account.get())
            }
            Kind::InvalidBatch(reason) => write!(f, "invalid batch: {reason}"),
            Kind::Overflow => f.write_str("arithmetic overflow while clearing a batch"),
        }
    }
}

impl std::error::Error for ClearError {}
