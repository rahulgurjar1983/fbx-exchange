#![doc = include_str!("../README.md")]
#![deny(clippy::arithmetic_side_effects)]

pub mod auth;
mod chrony;
mod clock;
mod feed;
pub mod http;
/// The isolated internal listener routers.
pub mod internal;
/// Strict internal protocol types.
pub mod internal_protocol;
pub mod keys;
pub mod launch_terms;
#[cfg(feature = "test-util")]
pub mod recover_at;
mod reference;
pub mod retention;
mod service;
mod sign_in;
pub mod signing;
#[cfg(feature = "test-util")]
pub mod test_pause;
pub mod timer_protocol;
pub mod timers;
pub mod unavailable;
mod verified_run;

pub use chrony::{
    CHRONY_READ_TIMEOUT, ChronyError, TrackingError, parse_tracking, read_chronyc,
    read_within_bound,
};
pub use clock::{Clock, ClockHealth, ManualClock, SystemClock, check_trust};
pub use feed::{COINBASE_BOOK, Coinbase, Feed, FeedError, FixedFeed, Quote, parse_book};
pub use reference::{reference, reference_at};
pub use service::{BackupSource, CustodyError, Lapsed, Refusal, Service, ServiceConfig, Status};
pub use verified_run::{BackupPosition, VerifiedRun};
