#![doc = include_str!("../README.md")]
#![deny(clippy::arithmetic_side_effects)]

mod audit;
mod checkpoint;
mod error;
mod options;
mod source;
mod verifier;

pub use audit::{AuditReport, Finding, FindingKind};
pub use checkpoint::{Checkpoint, SegmentEnd};
pub use error::VerifierError;
pub use fbx_journal::{CoverPayment, ExpirySample, covered_call_payment, option_fixing};
pub use options::{OptionReplay, OptionReplayError, replay_options};
pub use source::{Definitions, PageRequest, SegmentDefinition, SegmentSource, SourceError};
pub use verifier::{
    Bucket, Config, Failure, Pass, Replacement, Stop, Verdict, VerifiedRun, Verifier,
    VersionProblem,
};
