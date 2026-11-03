#![doc = include_str!("../README.md")]
#![deny(clippy::arithmetic_side_effects)]

mod allocate;
mod error;
mod outcome;
mod price;
mod rotation;
mod types;

pub use error::ClearError;
pub use outcome::{Batch, Clear, Collar, HoldReason, Outcome, clear};
pub use rotation::Rotation;
pub use types::{AccountId, BatchId, Lots, Order, OrderId, Price, Seq, Side};
