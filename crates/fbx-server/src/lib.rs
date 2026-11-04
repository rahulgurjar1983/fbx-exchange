#![doc = include_str!("../README.md")]
#![deny(clippy::arithmetic_side_effects)]

mod book;
mod error;
mod replay;
mod snapshot;
mod writer;

pub use book::{Final, Settled};
pub use error::WriterError;
pub use writer::{Handled, RULE_VERSION, Request, Writer};
