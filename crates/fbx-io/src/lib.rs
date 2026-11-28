#![doc = include_str!("../README.md")]
#![deny(clippy::arithmetic_side_effects)]

mod archive;
mod db;
mod error;
mod store;
#[cfg(feature = "test-util")]
pub mod trace;
#[cfg(not(feature = "test-util"))]
mod trace;

pub use archive::{Archiver, Stopped};
pub use db::{
    BLOCKER_GRACE, Breach, JournalBounds, JournalDb, Published, RESTORE_READS, SEGMENT_DEFINITIONS,
    SegmentDefinition, SegmentDefinitions, WalkMark, install, is_mainnet, launch_record,
    launches_mainnet,
};
pub use error::IoError;
pub use store::{Put, SegmentStore};
