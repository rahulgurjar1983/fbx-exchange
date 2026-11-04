#![doc = include_str!("../README.md")]
#![deny(clippy::arithmetic_side_effects)]

mod db;
mod error;

pub use db::{ACQUIRE_TIMEOUT, BLOCKER_GRACE, JournalDb, TRANSACTION_TIMEOUT, install};
pub use error::IoError;
