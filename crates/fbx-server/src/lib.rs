#![doc = include_str!("../README.md")]
#![deny(clippy::arithmetic_side_effects)]

mod error;
mod replay;
mod writer;

pub use error::WriterError;
pub use writer::{Handled, RULE_VERSION, Request, Writer};
