#![doc = include_str!("../README.md")]
#![deny(clippy::arithmetic_side_effects)]

mod chrony;
mod clock;
mod feed;
pub mod http;
pub mod keys;
mod reference;
mod service;
pub mod signing;

pub use chrony::{CHRONY_READ_TIMEOUT, ChronyError, TrackingError, parse_tracking, read_chronyc};
pub use clock::{Clock, ClockHealth, ManualClock, SystemClock};
pub use feed::{COINBASE_TICKER, Coinbase, Feed, FeedError, FixedFeed, Quote, parse_ticker};
pub use reference::reference;
pub use service::{Refusal, Service, ServiceConfig, Status};
