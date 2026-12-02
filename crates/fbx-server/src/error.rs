use std::fmt;

use fbx_core::ClearError;
use fbx_core::engine::EngineError;
use fbx_io::IoError;
use fbx_journal::{CommitError, JournalError, Position};

/// Why the writer refused a request or stopped.
#[derive(Debug)]
pub struct WriterError {
    kind: Kind,
}

/// Why the writer refused a withdrawal call (spec 1o section 2, "Typed outcomes") or a request
/// on a mainnet journal (spec 1s section 4): what a route answers by, so it never reads a
/// refusal's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The account used the `client_id` before with another rail, `to` or amount.
    ClientId,
    /// Withdrawals of the asset are paused: a shortage is unreconciled.
    Paused,
    /// The account owes a debt, so it is frozen.
    Frozen,
    /// The amount is above the account's `available`, or the account holds nothing yet.
    Insufficient,
    /// The request would pass the asset's gross-flow bound, the account's daily limit in force
    /// or the exchange's.
    Limit,
    /// The request's UTC day is before the asset's newest request's.
    Clock,
    /// The id is not a withdrawal of the account.
    NoWithdrawal,
    /// The withdrawal is `sending` or later, so no longer `requested`.
    NotRequested,
    /// A mainnet journal has not enrolled the account.
    NotEnrolled,
    /// A rail is closing, so a mainnet journal accepts no order.
    Closing,
    /// A mainnet journal takes only account openings and orders from accounts.
    Mainnet,
    /// The journal's terms list no asset for the faucet to pay (plan 1zb section 16, slice FA).
    FaucetClosed,
}

#[derive(Debug)]
enum Kind {
    Input(&'static str),
    Refused(String, Option<Reason>),
    OutOfOrder(&'static str),
    Stopped,
    Replay(Position, String),
    Io(IoError),
    Journal(JournalError),
    Commit(CommitError),
    Engine(EngineError),
    Clear(ClearError),
    Unexpected(String),
    AuditStalled(String),
}

impl WriterError {
    pub(crate) const fn input(what: &'static str) -> Self {
        Self {
            kind: Kind::Input(what),
        }
    }

    pub(crate) fn refused(detail: impl fmt::Display) -> Self {
        Self {
            kind: Kind::Refused(detail.to_string(), None),
        }
    }

    /// A refusal with the typed reason a route answers by.
    pub(crate) fn refused_as(reason: Reason, detail: impl fmt::Display) -> Self {
        Self::refused(detail).because(reason)
    }

    /// A refusal with `reason` as its typed reason; any other error as it is.
    pub(crate) fn because(self, reason: Reason) -> Self {
        match self.kind {
            Kind::Refused(detail, _) => Self {
                kind: Kind::Refused(detail, Some(reason)),
            },
            kind @ (Kind::Input(_)
            | Kind::OutOfOrder(_)
            | Kind::Stopped
            | Kind::Replay(..)
            | Kind::Io(_)
            | Kind::Journal(_)
            | Kind::Commit(_)
            | Kind::Engine(_)
            | Kind::Clear(_)
            | Kind::Unexpected(_)
            | Kind::AuditStalled(_)) => Self { kind },
        }
    }

    /// A refusal raised after a change: an [`WriterError::unexpected`] error, so the writer
    /// stops. Any other error as it is.
    pub(crate) fn after_change(e: Self) -> Self {
        match e.kind {
            Kind::Refused(detail, _) => {
                Self::unexpected(format!("refused after a change: {detail}"))
            }
            kind @ (Kind::Input(_)
            | Kind::OutOfOrder(_)
            | Kind::Stopped
            | Kind::Replay(..)
            | Kind::Io(_)
            | Kind::Journal(_)
            | Kind::Commit(_)
            | Kind::Engine(_)
            | Kind::Clear(_)
            | Kind::Unexpected(_)
            | Kind::AuditStalled(_)) => Self { kind },
        }
    }

    pub(crate) const fn stopped() -> Self {
        Self {
            kind: Kind::Stopped,
        }
    }

    pub(crate) const fn out_of_order(what: &'static str) -> Self {
        Self {
            kind: Kind::OutOfOrder(what),
        }
    }

    /// A replay error with `note` after its detail; any other error as it is.
    pub(crate) fn noting(self, note: &str) -> Self {
        match self.kind {
            Kind::Replay(at, detail) => Self::replay(at, format!("{detail}; {note}")),
            Kind::Input(_)
            | Kind::Refused(..)
            | Kind::OutOfOrder(_)
            | Kind::Stopped
            | Kind::Io(_)
            | Kind::Journal(_)
            | Kind::Commit(_)
            | Kind::Engine(_)
            | Kind::Clear(_)
            | Kind::Unexpected(_)
            | Kind::AuditStalled(_) => self,
        }
    }

    pub(crate) fn replay(at: Position, detail: impl fmt::Display) -> Self {
        Self {
            kind: Kind::Replay(at, detail.to_string()),
        }
    }

    pub(crate) fn unexpected(detail: impl fmt::Display) -> Self {
        Self {
            kind: Kind::Unexpected(detail.to_string()),
        }
    }

    pub(crate) fn audit_stalled(detail: impl fmt::Display) -> Self {
        Self {
            kind: Kind::AuditStalled(detail.to_string()),
        }
    }

    /// A request held a number the journal cannot record (above 2^53 - 1); it was refused
    /// before the engine saw it, so nothing changed and nothing was written.
    #[must_use]
    pub const fn is_input(&self) -> bool {
        matches!(self.kind, Kind::Input(_))
    }

    /// An operator's or the custody service's call broke a rule of record format 2 (section
    /// 4); nothing changed and nothing was written.
    #[must_use]
    pub const fn is_refused(&self) -> bool {
        matches!(self.kind, Kind::Refused(..))
    }

    /// The detail of a refusal, without the display prefix.
    #[must_use]
    pub fn refusal_detail(&self) -> Option<&str> {
        match &self.kind {
            Kind::Refused(detail, _) => Some(detail),
            Kind::Input(_)
            | Kind::OutOfOrder(_)
            | Kind::Stopped
            | Kind::Replay(..)
            | Kind::Io(_)
            | Kind::Journal(_)
            | Kind::Commit(_)
            | Kind::Engine(_)
            | Kind::Clear(_)
            | Kind::Unexpected(_)
            | Kind::AuditStalled(_) => None,
        }
    }

    /// The typed reason of a refusal, if it has one: a refusal raised without one, and any other
    /// error, has none.
    #[must_use]
    pub const fn reason(&self) -> Option<Reason> {
        match self.kind {
            Kind::Refused(_, reason) => reason,
            Kind::Input(_)
            | Kind::OutOfOrder(_)
            | Kind::Stopped
            | Kind::Replay(..)
            | Kind::Io(_)
            | Kind::Journal(_)
            | Kind::Commit(_)
            | Kind::Engine(_)
            | Kind::Clear(_)
            | Kind::Unexpected(_)
            | Kind::AuditStalled(_) => None,
        }
    }

    /// A scheduled time was refused because it does not come after the schedule so far: the
    /// last scheduled time, or a region-loss recovery. Nothing changed.
    #[must_use]
    pub const fn is_out_of_order(&self) -> bool {
        matches!(self.kind, Kind::OutOfOrder(_))
    }

    /// The writer has stopped after an earlier failure and takes no more requests.
    #[must_use]
    pub const fn is_stopped(&self) -> bool {
        matches!(self.kind, Kind::Stopped)
    }

    /// The journal does not replay into the engine as it was written.
    #[must_use]
    pub const fn is_replay(&self) -> bool {
        matches!(self.kind, Kind::Replay(..))
    }

    /// The lease was lost to another writer (spec 1 Records 3).
    #[must_use]
    pub const fn is_fenced(&self) -> bool {
        matches!(&self.kind, Kind::Io(e) if e.is_fenced())
    }

    /// The journal and the bucket do not form one chain: the archive's last two segments are
    /// both missing, a wrong or lost bucket or a deletion (plan 1j section 4.1).
    #[must_use]
    pub const fn is_chain_break(&self) -> bool {
        matches!(&self.kind, Kind::Io(e) if e.is_chain_break())
    }

    /// A key holds other bytes or an inadequate lock, or a segment is missing before its expiry,
    /// found at start, while archiving or by the archive walk (spec 1 Records 3).
    #[must_use]
    pub const fn is_integrity_breach(&self) -> bool {
        matches!(&self.kind, Kind::Io(e) if e.is_integrity_breach())
    }

    /// The archive's last two segments are gone past the bucket's expiry, certification only
    /// (plan 1j section 4.1).
    #[must_use]
    pub const fn is_expired(&self) -> bool {
        matches!(&self.kind, Kind::Io(e) if e.is_expired())
    }

    /// The call may succeed if made again: a connection, timeout or serialization failure of
    /// the journal database, judged by type and SQLSTATE (plan 1j hardening item 3).
    #[must_use]
    pub fn is_transient(&self) -> bool {
        matches!(&self.kind, Kind::Io(e) if e.is_transient())
    }

    /// An integrity breach whose row could not be recorded, so no later start would refuse on
    /// it (plan 1j hardening item 4).
    #[must_use]
    pub const fn is_unrecorded_breach(&self) -> bool {
        matches!(&self.kind, Kind::Io(e) if e.is_unrecorded_breach())
    }

    /// The background archive walk recorded no progress for `ARCHIVE_WALK_STALL`, so the writer
    /// stopped rather than trade on without its audit (plan 1j hardening item 3).
    #[must_use]
    pub const fn is_audit_stalled(&self) -> bool {
        matches!(self.kind, Kind::AuditStalled(_))
    }

    /// A reader asked for another generation than the active one (spec 1n section 3).
    #[must_use]
    pub const fn is_generation_changed(&self) -> bool {
        matches!(&self.kind, Kind::Io(e) if e.is_generation_changed())
    }

    /// A paging request is not one the active chain allows (spec 1n section 3).
    #[must_use]
    pub const fn is_invalid(&self) -> bool {
        matches!(&self.kind, Kind::Io(e) if e.is_invalid())
    }
}

impl fmt::Display for WriterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            Kind::Input(what) => write!(f, "{what} is above 2^53 - 1"),
            Kind::Refused(detail, _) => write!(f, "refused: {detail}"),
            Kind::OutOfOrder(what) => write!(f, "out of order: {what}"),
            Kind::Stopped => f.write_str("the writer has stopped"),
            Kind::Replay(at, detail) => write!(f, "replay at {at}: {detail}"),
            Kind::Io(e) => write!(f, "{e}"),
            Kind::Journal(e) => write!(f, "{e}"),
            Kind::Commit(e) => write!(f, "{e}"),
            Kind::Engine(e) => write!(f, "{e}"),
            Kind::Clear(e) => write!(f, "{e}"),
            Kind::Unexpected(detail) => write!(f, "unexpected: {detail}"),
            Kind::AuditStalled(detail) => write!(f, "{detail}"),
        }
    }
}

impl std::error::Error for WriterError {}

impl From<IoError> for WriterError {
    fn from(e: IoError) -> Self {
        Self { kind: Kind::Io(e) }
    }
}

impl From<JournalError> for WriterError {
    fn from(e: JournalError) -> Self {
        Self {
            kind: Kind::Journal(e),
        }
    }
}

impl From<CommitError> for WriterError {
    fn from(e: CommitError) -> Self {
        Self {
            kind: Kind::Commit(e),
        }
    }
}

impl From<EngineError> for WriterError {
    fn from(e: EngineError) -> Self {
        Self {
            kind: Kind::Engine(e),
        }
    }
}

impl From<ClearError> for WriterError {
    fn from(e: ClearError) -> Self {
        Self {
            kind: Kind::Clear(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusals_reason_is_the_one_it_was_given_not_its_text() {
        let given = WriterError::refused_as(
            Reason::Closing,
            "a mainnet action by an account that is not enrolled",
        );
        assert_eq!(given.reason(), Some(Reason::Closing), "{given}");
        let bare = WriterError::refused("mainnet custody state is not implemented");
        assert_eq!(bare.reason(), None, "{bare}");
    }
}
