use std::fmt;

use fbx_journal::{Checkpoint, Generation, RecordHash};

/// One bounded request for active-chain segment definitions (spec 1n section 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageRequest {
    /// The generation the walk holds, or `None` for the active one.
    pub generation: Option<Generation>,
    /// The last sequence number already seen, or 0 at launch.
    pub after: u64,
    /// The first page's head sequence, which bounds every later page, or `None` on a first
    /// page.
    pub through: Option<u64>,
    /// At most this many segments, from 1 to 100.
    pub limit: u32,
}

/// One segment on the active chain, as its definition call serves it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentDefinition {
    /// The segment's generation; an inherited segment keeps its original one.
    pub generation: Generation,
    /// The first record's sequence number.
    pub first_seq: u64,
    /// The last record's sequence number.
    pub last_seq: u64,
    /// The hash of the record at `last_seq`.
    pub end_hash: RecordHash,
}

/// One bounded page of definitions, with the source's active generation and head.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Definitions {
    /// The active generation.
    pub generation: Generation,
    /// The chain's last defined record and its hash.
    pub head: Checkpoint,
    /// The page's segments, in active-chain order.
    pub segments: Vec<SegmentDefinition>,
    /// The last `last_seq`, or `None` at the head.
    pub next: Option<u64>,
}

/// Why a definition call did not answer, as the listener's 409, 400 and 503.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceError {
    /// The source's active generation is not the one asked for: the walk starts again from
    /// launch.
    GenerationChanged,
    /// A field, cursor or limit is not one the active chain allows.
    Malformed(String),
    /// The source, or the trusted clock behind it, cannot answer now.
    Unavailable(String),
}

impl fmt::Display for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::GenerationChanged => f.write_str("the active generation changed"),
            Self::Malformed(detail) => write!(f, "malformed: {detail}"),
            Self::Unavailable(detail) => write!(f, "unavailable: {detail}"),
        }
    }
}

impl std::error::Error for SourceError {}

/// The verifier's source of active-chain segment definitions (spec 1n section 3).
///
/// The listener that answers the `segment_definitions` call implements this; a test source reads
/// `PostgreSQL` through `fbx_io::JournalDb::segment_definitions`.
pub trait SegmentSource: Sync {
    /// Answers one bounded page.
    fn page(
        &self,
        request: PageRequest,
    ) -> impl Future<Output = Result<Definitions, SourceError>> + Send;
}
