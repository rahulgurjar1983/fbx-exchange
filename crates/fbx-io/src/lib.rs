#![doc = include_str!("../README.md")]
#![deny(clippy::arithmetic_side_effects)]

mod archive;
mod db;
mod error;
mod store;

pub use archive::Archiver;
pub use db::{ACQUIRE_TIMEOUT, BLOCKER_GRACE, JournalDb, TRANSACTION_TIMEOUT, install};
pub use error::IoError;
pub use store::{Put, SegmentStore};
