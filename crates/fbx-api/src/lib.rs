#![doc = include_str!("../README.md")]
#![deny(clippy::arithmetic_side_effects)]

mod clock;
mod feed;
mod reference;
mod service;

pub use clock::{Clock, ClockHealth, ManualClock};
pub use feed::{Feed, FeedError, FixedFeed, Quote, parse_ticker};
pub use reference::reference;
pub use service::{Refusal, Service, ServiceConfig, Status};
