#![doc = include_str!("../README.md")]
#![deny(clippy::arithmetic_side_effects)]
#![cfg_attr(not(test), deny(clippy::wildcard_enum_match_arm))]

mod allocate;
/// The writer's single sequence (spec 1 rule 4).
///
/// Every order, cancel, modify, seal and outcome goes in one order that decides everything.
/// It holds balances, reserves, open orders and
/// the rotation state, does no I/O and reads no clock: journal positions, days and reference
/// prices come in as inputs, so a replay of the same inputs gives the same state.
pub mod engine;
mod error;
mod ledger;
mod outcome;
mod price;
mod rotation;
mod types;

pub use error::ClearError;
pub use ledger::{Asset as LedgerAsset, Ledger};
pub use outcome::{Batch, Clear, Collar, HoldReason, Outcome, PriceRule, clear, clear_under};
pub use price::curves;
pub use rotation::Rotation;
pub use types::{AccountId, BatchId, Lots, Order, OrderId, Price, Seq, Side};
