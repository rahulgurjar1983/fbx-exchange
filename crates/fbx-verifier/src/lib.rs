#![doc = include_str!("../README.md")]
#![deny(clippy::arithmetic_side_effects)]

mod audit;
mod checkpoint;
mod error;
mod source;
mod verifier;

pub use audit::{AuditReport, Finding, FindingKind};
pub use checkpoint::{Checkpoint, SegmentEnd};
pub use error::VerifierError;
pub use source::{Definitions, PageRequest, SegmentDefinition, SegmentSource, SourceError};
pub use verifier::{
    Bucket, Config, Failure, Pass, Replacement, Stop, Verdict, VerifiedRun, Verifier,
    VersionProblem,
};
