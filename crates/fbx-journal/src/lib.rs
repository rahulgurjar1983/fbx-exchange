#![doc = include_str!("../README.md")]
#![deny(clippy::arithmetic_side_effects)]
#![cfg_attr(not(test), deny(clippy::wildcard_enum_match_arm))]

mod address;
mod chain;
mod commitment;
mod custody;
mod custody_kinds;
mod error;
mod expiry;
mod hash;
mod kinds;
mod launch_terms;
mod option_mark;
mod options;
mod position;
mod record;
mod segment;
mod spot;
mod transaction;
mod walk;

pub use address::{
    NetworkFamily, bitcoin_network, is_ethereum_network, network_family, withdrawal_address,
};
pub use chain::Chain;
pub use commitment::{BOOK_BYTES, Commitment, SEAL_TAG, SealedOrder, SealedState};
pub use custody::{
    AssetLimits, Custody, FORMAT_2_RAILS, Limits, MAINNET_RAILS, MarketLimits, Opening,
    OperatorKey, PerAsset, REHEARSAL_RAILS, Rail, TETHER_CONTRACT, canonical_address,
    canonical_address_with_tokens, hard_maximum,
};
pub use custody_kinds::{
    AMOUNT_BOUND, AdjustReason, AttemptKind, AttemptTerms, BitcoinTermInput, BitcoinTermOutput,
    BitcoinTerms, Block, BroadcastResult, CustodyBalance, CustodyEvent, EthereumTerms, Feed,
    FinalOut, GAS_FLOOR, INDEX_TOP, Identity, InputsOrNonce, KillSwitch, Ledger, OperatorSignature,
    Outpoint, PilotBlock, PilotEvent, PilotKind, PilotSignature, PilotStop, ProofAttempt,
    QuarantineReason, RailHeight, Spender, SuspenseReason, SwitchRecord, ZrEvent,
    canonical_ip_range, is_ledger, ledger_id, ledger_of,
};
pub use error::{CommitError, JournalError};
pub use expiry::{CoverPayment, ExpirySample, OptionFix, covered_call_payment, option_fixing};
pub use hash::{Checkpoint, RecordHash};
pub use kinds::{
    Asset, BOOK, Credit, RecordedOutcome, SNAPSHOT_FORMAT_2, SNAPSHOT_FORMAT_5, SNAPSHOT_FORMATS,
    SNAPSHOT_SWITCH_READERS, option_snapshot_encoding, reject_name,
};
pub use launch_terms::{
    MONEY_V0_BTC_LIMIT, MONEY_V0_USDT_LIMIT, MoneyV0Refusal, check_money_v0_floor,
    check_money_v0_limits, check_money_v0_lowering,
};
pub use option_mark::{OptionMark, option_mark};
pub use options::{
    BookId, OptionAsset, OptionCover, OptionEffect, OptionEvent, OptionFixingFailure, OptionHold,
    OptionLotAction, OptionOrderChange, OptionOrderRejection, OptionSide, OptionSkipReason,
    OptionSource, OptionTimeInForce, SeriesId,
};
pub use position::{Generation, Position, UtcMicros};
pub use record::{
    Body, MAX_JSON_INT, RECORD_FORMAT, RULE_VERSION_2, RULE_VERSION_3, Record, RecordFormat,
    SkipReason, format_1_listing, listing,
};
pub use segment::{Segment, SegmentKey};
pub use spot::{ETH_BOOK, EthSpotRecord};
pub use transaction::{
    BitcoinInput, BitcoinOutput, BitcoinShape, BitcoinTransaction, EthereumTransaction,
    bitcoin_script_address, bitcoin_script_address_on, bitcoin_shape, bitcoin_transaction,
    ethereum_transaction, ethereum_transaction_on_any_chain, is_witness_stack,
};
pub use walk::{Stop, Walk, walk, walk_from};
