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

#[derive(Debug)]
enum Kind {
    Input(&'static str),
    Refused(String),
    OutOfOrder(&'static str),
    Stopped,
    Replay(Position, String),
    Io(IoError),
    Journal(JournalError),
    Commit(CommitError),
    Engine(EngineError),
    Clear(ClearError),
    Unexpected(String),
}

impl WriterError {
    pub(crate) const fn input(what: &'static str) -> Self {
        Self {
            kind: Kind::Input(what),
        }
    }

    pub(crate) fn refused(detail: impl fmt::Display) -> Self {
        Self {
            kind: Kind::Refused(detail.to_string()),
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
            _ => self,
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
        matches!(self.kind, Kind::Refused(_))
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
}

impl fmt::Display for WriterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            Kind::Input(what) => write!(f, "{what} is above 2^53 - 1"),
            Kind::Refused(detail) => write!(f, "refused: {detail}"),
            Kind::OutOfOrder(what) => write!(f, "out of order: {what}"),
            Kind::Stopped => f.write_str("the writer has stopped"),
            Kind::Replay(at, detail) => write!(f, "replay at {at}: {detail}"),
            Kind::Io(e) => write!(f, "{e}"),
            Kind::Journal(e) => write!(f, "{e}"),
            Kind::Commit(e) => write!(f, "{e}"),
            Kind::Engine(e) => write!(f, "{e}"),
            Kind::Clear(e) => write!(f, "{e}"),
            Kind::Unexpected(detail) => write!(f, "unexpected: {detail}"),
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
