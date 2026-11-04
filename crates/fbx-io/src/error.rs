use std::fmt;

use fbx_journal::JournalError;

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
    Journal(JournalError),
    Database(tokio_postgres::Error),
    Migration(String),
    Invalid(&'static str),
}

impl IoError {
    pub(crate) const fn held(holder: String) -> Self {
        Self {
            kind: Kind::Held(holder),
        }
    }

    pub(crate) const fn fenced() -> Self {
        Self { kind: Kind::Fenced }
    }

    pub(crate) fn chain_break(detail: impl fmt::Display) -> Self {
        Self {
            kind: Kind::ChainBreak(detail.to_string()),
        }
    }

    pub(crate) const fn invalid(reason: &'static str) -> Self {
        Self {
            kind: Kind::Invalid(reason),
        }
    }

    pub(crate) fn migration(detail: impl fmt::Display) -> Self {
        Self {
            kind: Kind::Migration(detail.to_string()),
        }
    }

    /// Another writer holds a live lease.
    #[must_use]
    pub const fn is_held(&self) -> bool {
        matches!(self.kind, Kind::Held(_))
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

impl fmt::Display for IoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            Kind::Held(holder) => write!(f, "the writer lease is held by {holder}"),
            Kind::Fenced => f.write_str("this writer's lease has expired or been taken over"),
            Kind::ChainBreak(detail) => write!(f, "does not continue the journal: {detail}"),
            Kind::Journal(e) => write!(f, "journal: {e}"),
            Kind::Database(e) => write!(f, "database: {e}"),
            Kind::Migration(e) => write!(f, "migration: {e}"),
            Kind::Invalid(reason) => write!(f, "invalid: {reason}"),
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
