use std::fmt;

use fbx_core::{AccountId, OrderId};

/// Why a sealed state could not be encoded.
///
/// Each means the writer built a sealed state the exchange should never build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitError {
    kind: Kind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    BadBook,
    MissingRotation(AccountId),
    BatchMismatch(OrderId),
    TooMany,
}

impl CommitError {
    /// The book id is outside its grammar: 1 to 40 characters of `A-Z`, `0-9` and single
    /// hyphens, neither first nor last (record format 1, section 3).
    #[must_use]
    pub const fn bad_book() -> Self {
        Self {
            kind: Kind::BadBook,
        }
    }

    /// An account with an open order has no rotation number.
    #[must_use]
    pub const fn missing_rotation(account: AccountId) -> Self {
        Self {
            kind: Kind::MissingRotation(account),
        }
    }

    /// An order's batch number is not the sequence number of its batch position.
    #[must_use]
    pub const fn batch_mismatch(order: OrderId) -> Self {
        Self {
            kind: Kind::BatchMismatch(order),
        }
    }

    pub(crate) const fn too_many() -> Self {
        Self {
            kind: Kind::TooMany,
        }
    }

    /// The account with no rotation number, for that error only.
    #[must_use]
    pub const fn account(&self) -> Option<AccountId> {
        match self.kind {
            Kind::MissingRotation(account) => Some(account),
            Kind::BadBook | Kind::BatchMismatch(_) | Kind::TooMany => None,
        }
    }

    /// The order whose batch did not match, for that error only.
    #[must_use]
    pub const fn order(&self) -> Option<OrderId> {
        match self.kind {
            Kind::BatchMismatch(order) => Some(order),
            Kind::BadBook | Kind::MissingRotation(_) | Kind::TooMany => None,
        }
    }

    /// The sealed state had 2^32 or more orders or rotation entries.
    #[must_use]
    pub const fn is_too_many(&self) -> bool {
        matches!(self.kind, Kind::TooMany)
    }

    /// The book id was outside its grammar, so the 40 bytes could not hold it unambiguously.
    #[must_use]
    pub const fn is_bad_book(&self) -> bool {
        matches!(self.kind, Kind::BadBook)
    }
}

impl fmt::Display for CommitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            Kind::BadBook => f.write_str(
                "a book id that is not 1 to 40 characters of A-Z, 0-9 and single hyphens",
            ),
            Kind::MissingRotation(account) => {
                write!(
                    f,
                    "account {} has an open order and no rotation number",
                    account.get()
                )
            }
            Kind::BatchMismatch(order) => {
                write!(
                    f,
                    "order {} has a batch that is not its batch position",
                    order.get()
                )
            }
            Kind::TooMany => f.write_str("a sealed state has 2^32 or more orders or accounts"),
        }
    }
}

impl std::error::Error for CommitError {}

/// Why a record, a segment or a chain step was refused.
///
/// A refusal on reading means stored bytes are not what this crate writes; on writing, it
/// means the writer asked for something the journal cannot hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalError {
    reason: &'static str,
    detail: String,
}

impl JournalError {
    pub(crate) fn new(reason: &'static str, detail: impl fmt::Display) -> Self {
        Self {
            reason,
            detail: detail.to_string(),
        }
    }

    /// A short, fixed description of the refusal.
    #[must_use]
    pub const fn reason(&self) -> &'static str {
        self.reason
    }
}

impl fmt::Display for JournalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.reason, self.detail)
    }
}

impl std::error::Error for JournalError {}
