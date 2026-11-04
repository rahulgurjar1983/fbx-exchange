#![doc = include_str!("../README.md")]
#![deny(clippy::arithmetic_side_effects)]

mod chain;
mod commitment;
mod error;
mod hash;
mod kinds;
mod position;
mod record;
mod segment;
mod walk;

pub use chain::Chain;
pub use commitment::{Commitment, SEAL_TAG, SealedOrder, SealedState};
pub use error::{CommitError, JournalError};
pub use hash::{Checkpoint, RecordHash};
pub use kinds::{CancelledBy, RecordedOutcome, RequestKind};
pub use position::{Generation, Position, UtcMicros};
pub use record::{Body, MAX_JSON_INT, Record, SkipReason};
pub use segment::{Segment, SegmentKey};
pub use walk::{Stop, Walk, walk};
