use std::fmt;

use fbx_journal::{Generation, JournalError, SegmentKey};

/// Why a journal database or storage call failed.
#[derive(Debug)]
pub struct IoError {
    kind: Kind,
}

#[derive(Debug)]
enum Kind {
    Held(String),
    Fenced,
    ChainBreak(String),
    GenerationChanged(Generation),
    Journal(JournalError),
    Database(tokio_postgres::Error),
    Migration(String),
    Invalid(&'static str),
    IntegrityBreach(String),
    UnrecordedBreach(String),
    MarkedBreach(String),
    StateDir(String),
    Expired(String),
    Storage(String),
    Unanswered(std::time::Duration),
    Unavailable(String),
}

impl IoError {
    pub(crate) fn chain_break(detail: impl fmt::Display) -> Self {
        Self {
            kind: Kind::ChainBreak(detail.to_string()),
        }
    }

    pub(crate) fn integrity_breach(detail: impl fmt::Display) -> Self {
        Self {
            kind: Kind::IntegrityBreach(detail.to_string()),
        }
    }

    /// A `segment_confirmed` names `segment`, ending at `last`, past `acknowledged`, the end of
    /// the run the bucket holds: a confirmation is journaled only after its segment's put, so the
    /// object was in the bucket and is lost (plan 1j hardening item 5). An integrity breach.
    #[must_use]
    pub fn confirmed_but_missing(segment: SegmentKey, last: u64, acknowledged: u64) -> Self {
        Self::integrity_breach(format!(
            "segment {segment}, ending at {last}, was confirmed after its put but is missing from \
             the bucket, whose run ends at {acknowledged}: a lost upload; run check-archive"
        ))
    }

    pub(crate) fn expired(detail: impl fmt::Display) -> Self {
        Self {
            kind: Kind::Expired(detail.to_string()),
        }
    }

    /// The archive's tail is gone past the bucket's expiry (`FBX_ARCHIVE_EXPIRY_DAYS`,
    /// certification only): the journal was down longer than its bucket keeps objects, so the
    /// start cannot prove its tail (plan 1j section 4.1).
    #[must_use]
    pub const fn is_expired(&self) -> bool {
        matches!(self.kind, Kind::Expired(_))
    }

    pub(crate) fn storage(e: impl std::error::Error) -> Self {
        let mut detail = e.to_string();
        let mut source = e.source();
        while let Some(s) = source {
            detail = format!("{detail}: {s}");
            source = s.source();
        }
        Self {
            kind: Kind::Storage(detail),
        }
    }

    /// Stored data contradicts the journal: two different objects under one key, or a defined
    /// segment's object with other bytes (spec 1 Records 3). Trading stops and the on-call is
    /// paged.
    #[must_use]
    pub const fn is_integrity_breach(&self) -> bool {
        matches!(
            self.kind,
            Kind::IntegrityBreach(_) | Kind::UnrecordedBreach(_) | Kind::MarkedBreach(_)
        )
    }

    /// An integrity breach whose `archive_walk` row could not be written, so no later start
    /// would refuse on it (plan 1j hardening item 4): the process must not be restarted to serve.
    #[must_use]
    pub const fn is_unrecorded_breach(&self) -> bool {
        matches!(self.kind, Kind::UnrecordedBreach(_))
    }

    /// An integrity breach found as the durable marker of one that could not be recorded
    /// ([`crate::BreachMarker`]): every start refuses until the on-call clears it.
    #[must_use]
    pub const fn is_marked_breach(&self) -> bool {
        matches!(self.kind, Kind::MarkedBreach(_))
    }

    /// The state directory (`FBX_STATE_DIR`) is missing, not writable, or a marker step in it
    /// failed.
    #[must_use]
    pub const fn is_state_dir(&self) -> bool {
        matches!(self.kind, Kind::StateDir(_))
    }

    pub(crate) const fn marked_breach(detail: String) -> Self {
        Self {
            kind: Kind::MarkedBreach(detail),
        }
    }

    pub(crate) const fn state_dir(detail: String) -> Self {
        Self {
            kind: Kind::StateDir(detail),
        }
    }

    pub(crate) const fn unanswered(bound: std::time::Duration) -> Self {
        Self {
            kind: Kind::Unanswered(bound),
        }
    }

    /// The call may succeed if made again (plan 1j hardening item 3): the client's own
    /// statement bound passed, the connection closed or failed, or the database answered with a
    /// SQLSTATE of class 08 (connection exception) or 53 (insufficient resources), 25006 (read
    /// only: a standby, as right after a failover), 40001 (serialization failure), 40003
    /// (statement completion unknown), 40P01 (deadlock), 55P03 (lock not available), 57014
    /// (query canceled), 57P01-57P03 (the server shutting down or starting), 57P05 (idle session
    /// timeout) or 58030 (an I/O error). Judged by the error's
    /// type and SQLSTATE, never its text. Anything else, such as a missing grant, is permanent.
    #[must_use]
    pub fn is_transient(&self) -> bool {
        match &self.kind {
            Kind::Unanswered(_) => true,
            Kind::Database(e) => e.code().map_or_else(
                || {
                    e.is_closed()
                        || std::error::Error::source(e)
                            .is_some_and(<dyn std::error::Error>::is::<std::io::Error>)
                },
                |code| transient_state(code.code()),
            ),
            Kind::Held(_)
            | Kind::Fenced
            | Kind::ChainBreak(_)
            | Kind::GenerationChanged(_)
            | Kind::Journal(_)
            | Kind::Migration(_)
            | Kind::Invalid(_)
            | Kind::IntegrityBreach(_)
            | Kind::UnrecordedBreach(_)
            | Kind::MarkedBreach(_)
            | Kind::StateDir(_)
            | Kind::Expired(_)
            | Kind::Storage(_)
            | Kind::Unavailable(_) => false,
        }
    }

    pub(crate) const fn invalid(reason: &'static str) -> Self {
        Self {
            kind: Kind::Invalid(reason),
        }
    }

    /// The same integrity breach, saying it could not be recorded and why (plan 1j section 4.2):
    /// the stop's cause, which the process logs as it exits. Any other error is kept as it is.
    #[must_use]
    pub fn not_recorded(self, why: impl fmt::Display) -> Self {
        match self.kind {
            Kind::IntegrityBreach(detail) => Self {
                kind: Kind::UnrecordedBreach(format!(
                    "{detail}; the breach could not be recorded: {why}"
                )),
            },
            kind => Self { kind },
        }
    }

    pub(crate) fn from_database(e: tokio_postgres::Error) -> Self {
        let message = || {
            e.as_db_error()
                .map_or_else(String::new, |d| d.message().to_owned())
        };
        let kind = match e.code().map(tokio_postgres::error::SqlState::code) {
            Some("FB001") => Kind::Held(message()),
            Some("FB002" | "25P04") => Kind::Fenced,
            Some("FB003") => Kind::ChainBreak(message()),
            _ => Kind::Database(e),
        };
        Self { kind }
    }

    pub(crate) fn migration(detail: impl fmt::Display) -> Self {
        Self {
            kind: Kind::Migration(detail.to_string()),
        }
    }

    pub(crate) const fn generation_changed(active: Generation) -> Self {
        Self {
            kind: Kind::GenerationChanged(active),
        }
    }

    pub(crate) fn unavailable(detail: impl fmt::Display) -> Self {
        Self {
            kind: Kind::Unavailable(detail.to_string()),
        }
    }

    /// The active generation is not the one a reader asked for, so its walk no longer holds
    /// (spec 1n section 3).
    #[must_use]
    pub const fn is_generation_changed(&self) -> bool {
        matches!(self.kind, Kind::GenerationChanged(_))
    }

    /// A field, cursor or limit is not one the active chain allows.
    #[must_use]
    pub const fn is_invalid(&self) -> bool {
        matches!(self.kind, Kind::Invalid(_))
    }

    /// The database connection failed, was ended or was refused for now, so asking again may
    /// succeed: an error with no SQLSTATE (the socket failed or closed), class 08 (connection
    /// exception), 57P01 to 57P03 (the server shut down, crashed or is starting) or 53300 (too
    /// many connections). Any other code, 57P04 (the database was dropped) among them, is not.
    #[must_use]
    pub fn is_connection(&self) -> bool {
        use tokio_postgres::error::SqlState;
        match &self.kind {
            Kind::Database(e) => e.code().is_none_or(|state| {
                state.code().starts_with("08")
                    || [
                        SqlState::ADMIN_SHUTDOWN,
                        SqlState::CRASH_SHUTDOWN,
                        SqlState::CANNOT_CONNECT_NOW,
                        SqlState::TOO_MANY_CONNECTIONS,
                    ]
                    .contains(state)
            }),
            _ => false,
        }
    }

    /// The source cannot answer now: no defined segment, no trusted time, or a failed read.
    #[must_use]
    pub const fn is_unavailable(&self) -> bool {
        matches!(self.kind, Kind::Unavailable(_))
    }

    /// Another writer holds a live lease.
    #[must_use]
    pub const fn is_held(&self) -> bool {
        matches!(self.kind, Kind::Held(_))
    }

    /// The holder of the live lease, as `fbx_acquire`'s `FB001` names it (`held by <holder>`).
    #[must_use]
    pub fn held_by(&self) -> Option<&str> {
        match &self.kind {
            Kind::Held(detail) => detail.strip_prefix("held by "),
            _ => None,
        }
    }

    /// This writer's lease has expired or been taken over; it must stop (spec 1 Records 3).
    #[must_use]
    pub const fn is_fenced(&self) -> bool {
        matches!(self.kind, Kind::Fenced)
    }

    /// Records or a segment do not continue the journal where it ends.
    #[must_use]
    pub const fn is_chain_break(&self) -> bool {
        matches!(self.kind, Kind::ChainBreak(_))
    }
}

fn transient_state(code: &str) -> bool {
    code.starts_with("08")
        || code.starts_with("53")
        || matches!(
            code,
            "25006"
                | "40001"
                | "40003"
                | "40P01"
                | "55P03"
                | "57014"
                | "57P01"
                | "57P02"
                | "57P03"
                | "57P05"
                | "58030"
        )
}

impl fmt::Display for IoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            Kind::Held(detail) => write!(f, "the writer lease is {detail}"),
            Kind::Fenced => f.write_str("this writer's lease has expired or been taken over"),
            Kind::ChainBreak(detail) => write!(f, "does not continue the journal: {detail}"),
            Kind::GenerationChanged(generation) => {
                write!(f, "the active generation changed to {generation:?}")
            }
            Kind::Journal(e) => write!(f, "journal: {e}"),
            Kind::Database(e) => match e.as_db_error() {
                Some(db) => write!(f, "database: {} ({})", db.message(), db.code().code()),
                None => write!(f, "database: {e}"),
            },
            Kind::Migration(e) => write!(f, "migration: {e}"),
            Kind::Invalid(reason) => write!(f, "invalid: {reason}"),
            Kind::IntegrityBreach(detail)
            | Kind::UnrecordedBreach(detail)
            | Kind::MarkedBreach(detail) => {
                write!(f, "integrity breach: {detail}")
            }
            Kind::Expired(detail) => write!(f, "expired: {detail}"),
            Kind::Storage(detail) => write!(f, "storage: {detail}"),
            Kind::Unanswered(bound) => write!(
                f,
                "storage: the journal database gave no answer in {} ms",
                bound.as_millis()
            ),
            Kind::Unavailable(detail) => write!(f, "unavailable: {detail}"),
            Kind::StateDir(detail) => write!(f, "state directory: {detail}"),
        }
    }
}

impl std::error::Error for IoError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.kind {
            Kind::Journal(e) => Some(e),
            Kind::Database(e) => Some(e),
            _ => None,
        }
    }
}

impl From<tokio_postgres::Error> for IoError {
    fn from(e: tokio_postgres::Error) -> Self {
        Self {
            kind: Kind::Database(e),
        }
    }
}

impl From<JournalError> for IoError {
    fn from(e: JournalError) -> Self {
        Self {
            kind: Kind::Journal(e),
        }
    }
}
