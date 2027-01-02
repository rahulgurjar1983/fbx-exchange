#![doc = include_str!("../README.md")]
#![deny(clippy::arithmetic_side_effects)]
#![cfg_attr(not(test), deny(clippy::wildcard_enum_match_arm))]

mod book;
mod encoding3;
mod encoding4;
mod error;
mod format2_step;
mod ledgers;
mod replay;
mod restore4;
mod snapshot;
mod writer;

pub use book::options::{OptionAnswer, OptionOpenOrder, OptionPlace, OptionReply, OptionView};
pub use book::{BookView, Final, RestingOrder, Resume, Settled};
pub use error::{Reason, WriterError};
pub use format2_step::{Format2Step, FormatStep, STEP_FILE, Steps};
pub use ledgers::{
    AttemptView, AuthorizationView, ChainReading, Cut, DepositState, DepositView, Disposed,
    DispositionView, ExecutionView, FailureView, Gas, KeyView, Landing, LimitsUsage,
    OWNER_WALLET_DELAY_MICROS, OperationKind, OutcomeView, RailState, ResolutionView, Watch,
    WithdrawalState, WithdrawalView, identity_json, utc_day,
};
pub use replay::{
    REPLAY_LOOKAHEAD, Replayed, StartReplay, replay_from_launch, replay_from_launch_windowed,
};
pub use snapshot::{
    FORMAT as SNAPSHOT_FORMAT, SnapshotTimings, snapshot_timings, snapshot_timings_3,
    snapshot_timings_5,
};
pub use writer::{
    AccountOpenMax, AddressAsk, BookOpenMax, FormatSwitch, Handled, Markets, PILOT_LAUNCH_LATER,
    PUBLISHED_PAGE, QueuedMax, RULE_VERSION, Request, SETTLEMENT_HOUSE, Writer,
    pilot_launch_refusal,
};
