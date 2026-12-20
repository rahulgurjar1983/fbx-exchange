use std::fmt;

use fbx_journal::{Generation, JournalError};

/// Why a journal database or storage call failed.
#[derive(Debug)]
pub struct IoError {
    kind: Kind,
}

#[derive(Debug)]
enum Kind {
    Held(String),
    Fenced,
    TransactionTimeout,
    ChainBreak(String),
    GenerationChanged(Generation),
    Journal(JournalError),
    Database(tokio_postgres::Error),
    Migration(String),
    Invalid(&'static str),
    IntegrityBreach(String),
    Expired(String),
    Storage(String),
    Unavailable(String),
    PastReadBound(String),
    NotSent {
        waited: bool,
        done: u64,
        bound_ms: u64,
    },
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
        matches!(self.kind, Kind::IntegrityBreach(_))
    }

    pub(crate) fn unanswered(bound: std::time::Duration) -> Self {
        Self {
            kind: Kind::Storage(format!(
                "the journal database gave no answer in {} ms",
                bound.as_millis()
            )),
        }
    }

    pub(crate) fn waited(bound: std::time::Duration) -> Self {
        Self {
            kind: Kind::NotSent {
                waited: true,
                done: 0,
                bound_ms: u64::try_from(bound.as_millis()).unwrap_or(u64::MAX),
            },
        }
    }

    pub(crate) fn late(bound: std::time::Duration, done: u64) -> Self {
        Self {
            kind: Kind::NotSent {
                waited: false,
                done,
                bound_ms: u64::try_from(bound.as_millis()).unwrap_or(u64::MAX),
            },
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
            Kind::IntegrityBreach(detail) => {
                Self::integrity_breach(format!("{detail}; the breach could not be recorded: {why}"))
            }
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
            Some("FB002") => Kind::Fenced,
            Some("FB003") => Kind::ChainBreak(message()),
            _ => return e.into(),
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

    pub(crate) fn past_read_bound(key: &str, bound: usize) -> Self {
        Self {
            kind: Kind::PastReadBound(format!(
                "the object at {key} is past its read bound of {bound} bytes"
            )),
        }
    }

    /// An object is larger than the most a reader takes of it (plan 1zz S1): it was not read,
    /// and the caller passes it over as it would an unreadable one.
    #[must_use]
    pub const fn is_past_read_bound(&self) -> bool {
        matches!(self.kind, Kind::PastReadBound(_))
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

    /// The bucket could not be read or written: a timeout, a refused call or a transport error.
    #[must_use]
    pub const fn is_storage(&self) -> bool {
        matches!(self.kind, Kind::Storage(_))
    }

    /// The server cancelled the statement, as its `statement_timeout` does.
    #[must_use]
    pub(crate) fn is_query_canceled(&self) -> bool {
        matches!(&self.kind, Kind::Database(e)
            if e.code() == Some(&tokio_postgres::error::SqlState::QUERY_CANCELED))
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

    /// The database ended the writer's session at its transaction timeout.
    #[must_use]
    pub const fn is_transaction_timeout(&self) -> bool {
        matches!(self.kind, Kind::TransactionTimeout)
    }

    /// A definition's deadline passed while its session's one rebuild slot was still held by
    /// earlier work: nothing was rebuilt for it and nothing was sent (plan 1zzb section 6).
    #[must_use]
    pub const fn is_waited(&self) -> bool {
        matches!(self.kind, Kind::NotSent { waited: true, .. })
    }

    /// A definition's own rebuild, or the time left for its statement, missed its deadline:
    /// nothing was sent, so no row was written (plan 1zzb section 6).
    #[must_use]
    pub const fn is_late(&self) -> bool {
        matches!(self.kind, Kind::NotSent { waited: false, .. })
    }

    /// For [`IoError::is_late`], the records the rebuild had parsed by the deadline.
    #[must_use]
    pub const fn late_done(&self) -> Option<u64> {
        match self.kind {
            Kind::NotSent {
                waited: false,
                done,
                ..
            } => Some(done),
            _ => None,
        }
    }

    /// Records or a segment do not continue the journal where it ends.
    #[must_use]
    pub const fn is_chain_break(&self) -> bool {
        matches!(self.kind, Kind::ChainBreak(_))
    }
}

impl fmt::Display for IoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            Kind::Held(detail) => write!(f, "the writer lease is {detail}"),
            Kind::Fenced => f.write_str("this writer's lease has expired or been taken over"),
            Kind::TransactionTimeout => {
                f.write_str("the writer's transaction outlasted its transaction_timeout")
            }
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
            Kind::IntegrityBreach(detail) => write!(f, "integrity breach: {detail}"),
            Kind::Expired(detail) => write!(f, "expired: {detail}"),
            Kind::Storage(detail) => write!(f, "storage: {detail}"),
            Kind::Unavailable(detail) => write!(f, "unavailable: {detail}"),
            Kind::PastReadBound(detail) => f.write_str(detail),
            Kind::NotSent {
                waited: true,
                bound_ms,
                ..
            } => write!(
                f,
                "the definition was not sent: an earlier rebuild still held the session after {bound_ms} ms"
            ),
            Kind::NotSent { done, bound_ms, .. } => write!(
                f,
                "the definition was not sent: its rebuild had {done} records done when its {bound_ms} ms ran out"
            ),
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
        let kind = if e.code().is_some_and(|code| code.code() == "25P04") {
            Kind::TransactionTimeout
        } else {
            Kind::Database(e)
        };
        Self { kind }
    }
}

impl From<JournalError> for IoError {
    fn from(e: JournalError) -> Self {
        Self {
            kind: Kind::Journal(e),
        }
    }
}
