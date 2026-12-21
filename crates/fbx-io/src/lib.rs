#![doc = include_str!("../README.md")]
#![deny(clippy::arithmetic_side_effects)]

mod archive;
mod db;
mod error;
mod reader;
mod rebuild;
pub mod restore;
mod schema;
mod store;
#[cfg(feature = "test-util")]
pub mod trace;
#[cfg(not(feature = "test-util"))]
mod trace;

pub use archive::{Archiver, Stopped, WalkPage};
pub use db::{
    BLOCKER_GRACE, Breach, JournalBounds, JournalDb, Published, RESTORE_READS, SEGMENT_DEFINITIONS,
    SegmentDefinition, SegmentDefinitions, WalkMark, generation_first_kind, install, is_mainnet,
    launch_record, launches_mainnet,
};
#[cfg(feature = "test-util")]
pub use db::{DefinitionFault, HeldForTest};
pub use error::IoError;
pub use reader::ArchiveReader;
pub use rebuild::Built;
#[cfg(feature = "test-util")]
pub use rebuild::{RebuildGate, RebuildPlant};
pub use schema::{Schema, migrate, schema_against};
pub use store::{Put, SegmentStore, compressed_snapshot_key};
