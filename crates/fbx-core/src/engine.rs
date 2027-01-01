use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::error::ClearError;
pub use crate::ledger::Funds;
use crate::ledger::{Asset, Ledger, LedgerAccount};
use crate::outcome::{Batch, Collar, Outcome, PriceRule, clear_under};
use crate::rotation::Rotation;
use crate::types::{AccountId, BatchId, Lots, Order, OrderId, Price, Seq, Side};

/// The test USDT a faucet claim credits: 10,000 USDT in micro-USDT.
pub const USDT_FAUCET_MICROS: u128 = 10_000_000_000;

/// The test BTC a faucet claim credits: 0.1 BTC in satoshis.
pub const BTC_FAUCET_SATS: u64 = 10_000_000;

/// The satoshis in one lot of 0.0001 BTC (record format 1: BTC counts satoshis, orders count
/// lots).
pub const LOT_SATS: u64 = 10_000;

/// The wei in one lot of 0.0001 ETH.
pub const LOT_WEI: u128 = 100_000_000_000_000;

/// The test ETH a faucet claim credits when the ETH book is listed.
pub const ETH_FAUCET_WEI: u128 = 1_000_000_000_000_000_000;

/// The paper ETH balances of the accounts that hold any, as `(account, available, reserved)` in
/// wei, by account rising.
pub type EthFunds = Vec<(AccountId, u128, u128)>;

/// A paper spot market traded against the exchange's common USDT balance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpotMarket {
    /// The original BTC/USDT market.
    BtcUsdt,
    /// The ETH/USDT market.
    EthUsdt,
}

impl SpotMarket {
    const fn base(self) -> Asset {
        match self {
            Self::BtcUsdt => Asset::Btc,
            Self::EthUsdt => Asset::Eth,
        }
    }

    fn base_amount(self, lots: Lots) -> Option<u128> {
        match self {
            Self::BtcUsdt => lots.get().checked_mul(LOT_SATS).map(u128::from),
            Self::EthUsdt => u128::from(lots.get()).checked_mul(LOT_WEI),
        }
    }

    fn held(self, side: Side, price: Price, lots: Lots) -> Held {
        match (side, self) {
            (Side::Buy, _) => Held::Usdt(cost(price, lots).unwrap_or(u128::MAX)),
            (Side::Sell, Self::BtcUsdt) => Held::Btc(lots.get().saturating_mul(LOT_SATS)),
            (Side::Sell, Self::EthUsdt) => Held::Eth(self.base_amount(lots).unwrap_or(u128::MAX)),
        }
    }
}

/// The engine's settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EngineConfig {
    /// The price collar, at acceptance and at the clear.
    pub collar: Collar,
    /// The most open orders an account may have.
    pub max_open_per_account: usize,
    /// The fee an aggressive fill pays, in micro-USDT; passive fills pay nothing (rule 7).
    pub taker_fee: u128,
    /// The largest order size (record format 2, section 9, `max_lots`).
    pub max_lots: Lots,
    /// The lowest limit price (`min_price`).
    pub min_price: Price,
    /// The highest limit price (`max_price`).
    pub max_price: Price,
    /// The largest order value, price times size, in micro-USDT (`max_value`).
    pub max_value: u128,
}

impl EngineConfig {
    /// Spec 1's settings, rule version 1: a 10% collar, 200 open orders per account, a 0.004
    /// USDT taker fee, orders up to 1,000 BTC, and no price range or value limit.
    #[must_use]
    pub const fn spec1() -> Self {
        Self {
            collar: Collar::TEN_PERCENT,
            max_open_per_account: 200,
            taker_fee: 4_000,
            max_lots: Order::MAX_LOTS,
            min_price: Price::new(0),
            max_price: Price::new(u64::MAX),
            max_value: u128::MAX,
        }
    }

    /// The immutable ETH/USDT pilot order limits (plan 1zzl).
    #[must_use]
    pub const fn eth_spot() -> Self {
        Self {
            collar: Collar::TEN_PERCENT,
            max_open_per_account: 20,
            taker_fee: 4_000,
            max_lots: Lots::new(20_000),
            min_price: Price::new(1),
            max_price: Price::new(10_000_000),
            max_value: 10_000_000_000,
        }
    }
}

/// How long an order lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum TimeInForce {
    /// Rests until filled or cancelled.
    GoodTillCancelled,
    /// Takes part in one clear; any unfilled part then expires.
    ImmediateOrCancel,
}

/// A new limit order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    /// The account placing it.
    pub account: AccountId,
    /// The account's own id for it; a repeat returns the first answer.
    pub client_id: u64,
    /// Buy or sell.
    pub side: Side,
    /// The limit, in ticks.
    pub price: Price,
    /// The size, in lots.
    pub lots: Lots,
    /// How long it lives.
    pub tif: TimeInForce,
}

/// Why a request was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Reject {
    /// There is no reference price (rule 3).
    NoReference,
    /// The price is outside the collar around the reference (rule 3).
    Collar,
    /// The size is above the largest order allowed: 1,000 BTC under rule version 1, the
    /// market's `max_lots` under rule version 2.
    TooLarge,
    /// The limit price is outside the market's price range (rule version 2).
    PriceRange,
    /// The order's value, price times size, is above the market's `max_value` (rule version 2).
    ValueTooLarge,
    /// The size is zero.
    ZeroSize,
    /// The balance does not cover the reserve (rule 6).
    Funds,
    /// The account has an order on the other side that this one would cross (rule 6).
    SelfTrade,
    /// The account already has the most open orders allowed.
    TooManyOpen,
    /// No such account.
    UnknownAccount,
    /// The account already exists.
    AccountExists,
    /// No such order for this account.
    UnknownOrder,
    /// The order was filled before the request applied.
    AlreadyFilled,
    /// The order was cancelled before the request applied.
    AlreadyCancelled,
    /// The order expired before the request applied.
    AlreadyExpired,
    /// The order's remaining size is not the one the modify expected (rule 4).
    ChangedByFill,
    /// The account has claimed the faucet today.
    FaucetUsed,
    /// The last batch's queued requests are still being applied; nothing else may run between
    /// an outcome and its queued requests (rule 4).
    OutcomePending,
    /// The account owes a debt in some asset, so it is frozen (record format 2, section 4, "The
    /// freeze"). The exchange's custody state refuses it before the engine sees the request.
    Frozen,
    /// The house cannot cover the faucet's credit (record format 2, section 3); nothing is
    /// journaled for it.
    FaucetEmpty,
}

impl fmt::Display for Reject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoReference => "no reference price",
            Self::Collar => "price outside the collar",
            Self::TooLarge => "size above the largest order",
            Self::PriceRange => "price outside the market's range",
            Self::ValueTooLarge => "order value above the market's limit",
            Self::ZeroSize => "size is zero",
            Self::Funds => "insufficient funds",
            Self::SelfTrade => "would cross the account's own order",
            Self::TooManyOpen => "too many open orders",
            Self::UnknownAccount => "unknown account",
            Self::AccountExists => "account exists",
            Self::UnknownOrder => "unknown order",
            Self::AlreadyFilled => "already filled",
            Self::AlreadyCancelled => "already cancelled",
            Self::AlreadyExpired => "already expired",
            Self::ChangedByFill => "order changed by fill",
            Self::FaucetUsed => "faucet already claimed today",
            Self::OutcomePending => "the last batch's queued requests are still being applied",
            Self::Frozen => "the account owes a debt, so it is frozen",
            Self::FaucetEmpty => "the faucet's test-money float is used up until the operators fund it; nothing was credited; try again later",
        })
    }
}

/// The answer to a request.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Reply {
    /// The order is open in the current batch.
    Accepted {
        /// Its id.
        order: OrderId,
    },
    /// The request was refused.
    Rejected(Reject),
    /// The order was cancelled.
    Cancelled {
        /// Its id.
        order: OrderId,
    },
    /// The order's size was lowered in place; it keeps its priority.
    Modified {
        /// Its id.
        order: OrderId,
    },
    /// The order was replaced by a new one in the current batch, losing its priority (rule 5).
    Replaced {
        /// The cancelled order.
        old: OrderId,
        /// The new order.
        new: OrderId,
    },
    /// An account request (open, faucet) was carried out.
    Done,
    /// The order is sealed; the request applies right after the outcome and gets its own
    /// final reply then.
    Queued {
        /// The order.
        order: OrderId,
    },
    /// Cancel-all: the unsealed orders cancelled now, and the sealed ones queued.
    CancelAll {
        /// Cancelled at once.
        cancelled: Vec<OrderId>,
        /// Queued until the outcome.
        queued: Vec<OrderId>,
    },
}

/// A reply and the batch of the order it is about (rule 4): `None` for the open batch, whose
/// id is set when it seals, and for requests that name no single order.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Answer {
    /// The reply.
    pub reply: Reply,
    /// The target order's priority batch.
    pub batch: Option<BatchId>,
}

/// The funds an open order holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Held {
    /// A buy holds its price times its remaining size, in micro-USDT.
    Usdt(u128),
    /// A sell holds its remaining size, in satoshis.
    Btc(u64),
    /// An ETH sell holds its remaining size, in wei.
    Eth(u128),
}

/// A request waiting for a sealed order's outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum QueuedRequest {
    /// A cancel.
    Cancel,
    /// A modify to this price and size, if the order still has the expected size.
    Modify {
        /// The new limit.
        price: Price,
        /// The new size.
        lots: Lots,
        /// The size the request expects the order to have.
        expected: Lots,
    },
}

/// An open order as its account sees it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OpenOrder {
    /// Its id.
    pub id: OrderId,
    /// Buy or sell.
    pub side: Side,
    /// Its limit.
    pub price: Price,
    /// Its remaining size.
    pub lots: Lots,
    /// Its priority batch, or `None` while the batch it joined is still open.
    pub batch: Option<BatchId>,
    /// The journal position it was accepted at.
    pub seq: Seq,
    /// How long it lives.
    pub tif: TimeInForce,
    /// Whether it is sealed into a batch awaiting its outcome.
    pub sealed: bool,
    /// The funds it holds for its size.
    pub held: Held,
    /// The fee a buy holds until the outcome of the batch it joined, in micro-USDT; 0 for a
    /// sell and for a passive order.
    pub fee_reserved: u128,
    /// The requests queued against it, by the position they were made at.
    pub queued: Vec<(Seq, QueuedRequest)>,
}

/// A clear as the journal records it: the price, each order's fill and the accounts that won a
/// tied lot (spec 1 Records 4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fills {
    /// The batch's price.
    pub price: Price,
    /// The lots filled per order.
    pub lots: BTreeMap<OrderId, Lots>,
    /// The accounts whose rotation number becomes the batch's id.
    pub tie_winners: BTreeSet<AccountId>,
}

/// What applying an outcome did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    /// The batch.
    pub batch: BatchId,
    /// The core's outcome.
    pub outcome: Outcome,
    /// The immediate-or-cancel orders that expired.
    pub expired: Vec<OrderId>,
    /// The fee each filled order paid, in micro-USDT: 0 for a passive fill.
    pub fees: BTreeMap<OrderId, u128>,
    /// The fee reserve each sealed order got back uncharged, in micro-USDT; an order that got
    /// none back is absent (record format 1, `fee_released`).
    pub released: BTreeMap<OrderId, u128>,
}

/// What applying an outcome did to the orders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Effects {
    /// The immediate-or-cancel orders that expired.
    pub expired: Vec<OrderId>,
    /// The fee each filled order paid, in micro-USDT: 0 for a passive fill.
    pub fees: BTreeMap<OrderId, u128>,
    /// The fee reserve each sealed order got back uncharged, in micro-USDT, when not 0.
    pub released: BTreeMap<OrderId, u128>,
}

/// Why the engine could not seal or apply an outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineError {
    kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    SealPending,
    QueuePending,
    NothingSealed,
    Clear(ClearError),
    Overflow,
}

impl EngineError {
    /// A batch is sealed and has no outcome yet, so the next cannot seal (rule 4).
    #[must_use]
    pub const fn is_seal_pending(&self) -> bool {
        matches!(self.kind, Kind::SealPending)
    }

    /// Requests queued against the last batch have not all been applied (rule 4, next seal).
    #[must_use]
    pub const fn is_queue_pending(&self) -> bool {
        matches!(self.kind, Kind::QueuePending)
    }

    /// No batch is sealed, so there is no outcome to apply.
    #[must_use]
    pub const fn is_nothing_sealed(&self) -> bool {
        matches!(self.kind, Kind::NothingSealed)
    }
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            Kind::SealPending => f.write_str("the last sealed batch has no outcome yet"),
            Kind::QueuePending => f.write_str("queued requests have not all been applied"),
            Kind::NothingSealed => f.write_str("no batch is sealed"),
            Kind::Clear(e) => write!(f, "clearing failed: {e}"),
            Kind::Overflow => f.write_str("arithmetic overflow while applying an outcome"),
        }
    }
}

impl std::error::Error for EngineError {}

/// The account entry in the existing spot snapshot state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    /// Its balances.
    pub funds: Funds,
    /// The UTC day of its last faucet claim, if any.
    pub faucet_day: Option<u32>,
    /// The first answer to each client order id it has used.
    pub answers: BTreeMap<u64, Answer>,
}

/// How an order left the book.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gone {
    /// Filled in full.
    Filled,
    /// Cancelled by its account.
    Cancelled,
    /// An immediate-or-cancel order's unfilled part expired.
    Expired,
}

/// An open order and its account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Live {
    /// The account that placed it.
    pub account: AccountId,
    /// The order. Its `queued` list is kept once, in [`EngineState::queued`], and is empty here.
    pub open: OpenOrder,
}

/// The batch sealed and awaiting its outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sealed {
    /// The batch.
    pub batch: BatchId,
    /// The reference price frozen at the seal.
    pub reference: Option<Price>,
    /// The orders sealed into it, by order id rising.
    pub orders: Vec<Order>,
}

/// The engine's whole state, field by field, for a snapshot encoder (spec 1 Records 6). The
/// configuration is not part of it: a decoder gives it back from the rule version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineState {
    /// Every account.
    pub accounts: BTreeMap<AccountId, Account>,
    /// Every open order, by id.
    pub live: BTreeMap<OrderId, Live>,
    /// Every filled, cancelled or expired order: its account, how it went, and its batch.
    pub gone: BTreeMap<OrderId, (AccountId, Gone, Option<BatchId>)>,
    /// Each account's rotation number.
    pub rotation: Rotation,
    /// The accounts opened since the last seal, whose rotation numbers the next seal sets.
    pub opened_this_batch: BTreeSet<AccountId>,
    /// The sealed batch, if one awaits its outcome.
    pub sealed: Option<Sealed>,
    /// The requests queued against sealed orders, in the order they apply.
    pub queued: Vec<(Seq, AccountId, OrderId, QueuedRequest)>,
    /// The fees collected, in micro-USDT.
    pub fee_account: u128,
}

/// The writer's state and its rules (spec 1 rules 2 to 8 and 11).
///
/// Two engines are equal when every balance, order, queued request, rotation number and
/// remembered answer is equal, which is what a replay must reproduce.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Engine {
    ledger: Ledger,
    spot: SpotBook,
    eth: Option<SpotBook>,
}

/// One market's auction and request state. Balances belong to the exchange.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpotBook {
    market: SpotMarket,
    config: EngineConfig,
    answers: BTreeMap<AccountId, BTreeMap<u64, Answer>>,
    live: BTreeMap<OrderId, Live>,
    gone: BTreeMap<OrderId, (AccountId, Gone, Option<BatchId>)>,
    rotation: Rotation,
    opened_this_batch: BTreeSet<AccountId>,
    sealed: Option<Sealed>,
    queued: Vec<(Seq, AccountId, OrderId, QueuedRequest)>,
}

impl Engine {
    /// An engine with no accounts.
    #[must_use]
    pub fn new(config: EngineConfig) -> Self {
        Self {
            ledger: Ledger::default(),
            spot: SpotBook::new(SpotMarket::BtcUsdt, config),
            eth: None,
        }
    }

    /// The legacy BTC snapshot state, including the shared BTC and USDT ledger.
    #[must_use]
    pub fn state(&self) -> EngineState {
        let mut answers = self.spot.answers.iter().peekable();
        let accounts = self
            .ledger
            .accounts()
            .map(|(id, a)| {
                let answers = answers
                    .next_if(|(owner, _)| *owner == id)
                    .map(|(_, answers)| answers.clone())
                    .unwrap_or_default();
                (
                    *id,
                    Account {
                        funds: a.funds,
                        faucet_day: a.faucet_day,
                        answers,
                    },
                )
            })
            .collect();
        EngineState {
            accounts,
            live: self.spot.live.clone(),
            gone: self.spot.gone.clone(),
            rotation: self.spot.rotation.clone(),
            opened_this_batch: self.spot.opened_this_batch.clone(),
            sealed: self.spot.sealed.clone(),
            queued: self.spot.queued.clone(),
            fee_account: self.ledger.fee_account(),
        }
    }

    /// An engine in `state` under `config`: the inverse of [`Engine::state`].
    #[must_use]
    pub fn from_state(config: EngineConfig, state: EngineState) -> Self {
        let mut answers = BTreeMap::new();
        let accounts = state
            .accounts
            .into_iter()
            .map(|(id, a)| {
                if !a.answers.is_empty() {
                    answers.insert(id, a.answers);
                }
                (id, LedgerAccount::from_legacy(a.funds, a.faucet_day))
            })
            .collect();
        Self {
            ledger: Ledger::from_accounts(accounts, state.fee_account),
            eth: None,
            spot: SpotBook {
                market: SpotMarket::BtcUsdt,
                config,
                answers,
                live: state.live,
                gone: state.gone,
                rotation: state.rotation,
                opened_this_batch: state.opened_this_batch,
                sealed: state.sealed,
                queued: state.queued,
            },
        }
    }

    /// The common account balances and fee account used by the writer.
    #[must_use]
    pub const fn ledger(&self) -> &Ledger {
        &self.ledger
    }

    /// Borrows the shared ledger for a writer-ordered transaction in another book.
    #[must_use]
    pub const fn ledger_mut(&mut self) -> &mut Ledger {
        &mut self.ledger
    }

    /// Opens an account. Its rotation number becomes the id of the batch it opened in, set
    /// when that batch seals (rule 11).
    ///
    /// # Errors
    ///
    /// Fails with [`Reject::AccountExists`] if the account is already open.
    pub fn open_account(&mut self, account: AccountId, _at: Seq) -> Result<(), Reject> {
        self.ledger.open_account(account)?;
        self.spot.opened_this_batch.insert(account);
        if let Some(eth) = &mut self.eth {
            eth.opened_this_batch.insert(account);
        }
        Ok(())
    }

    /// Credits the day's test assets once per day, including 1 ETH when ETH/USDT is listed.
    ///
    /// # Errors
    ///
    /// Fails if the account is unknown or has claimed on `day` or a later day.
    pub fn faucet(&mut self, account: AccountId, day: u32) -> Result<(), Reject> {
        self.faucet_paying(account, day, BTC_FAUCET_SATS, USDT_FAUCET_MICROS)
    }

    /// Credits `btc` satoshis and `usdt` micro-USDT as the day's one claim, for terms whose
    /// faucet pays only some assets (plan 1zb section 16, slice FA). A listed ETH book adds
    /// its fixed ETH grant on a full BTC and USDT claim. Either all amounts are credited or none are.
    ///
    /// # Errors
    ///
    /// Fails if the account is unknown, has claimed on `day` or a later day, or a credit would
    /// overflow. An ETH-enabled ledger also refuses a partial claim.
    pub fn faucet_paying(
        &mut self,
        account: AccountId,
        day: u32,
        btc: u64,
        usdt: u128,
    ) -> Result<(), Reject> {
        if self.spot.draining() || self.eth.as_ref().is_some_and(SpotBook::draining) {
            return Err(Reject::OutcomePending);
        }
        let eth = if self.eth.is_none() {
            0
        } else if btc == BTC_FAUCET_SATS && usdt == USDT_FAUCET_MICROS {
            ETH_FAUCET_WEI
        } else {
            return Err(Reject::FaucetEmpty);
        };
        self.ledger.faucet_paying(account, day, btc, usdt, eth)
    }

    /// Credits a deposit's satoshis to the account's free BTC, in any count: record format 2's
    /// deposits are not whole lots, while a reserve still is (record format 2, Done-when 0).
    ///
    /// # Errors
    ///
    /// Refuses, changing nothing, an unknown account, a credit while the last batch's queued
    /// requests are still being applied, or one that would overflow.
    pub fn credit_btc(&mut self, account: AccountId, sats: u128) -> Result<(), Reject> {
        if self.spot.draining() {
            return Err(Reject::OutcomePending);
        }
        self.ledger.credit(account, Asset::Btc, sats)
    }

    /// Takes up to `sats` from the account's free BTC and returns what it took: a deposit that
    /// left the chain takes back what it can, and the rest is the account's debt (record format
    /// 2, section 3).
    ///
    /// # Errors
    ///
    /// `UnknownAccount` for an account that was never opened.
    pub fn take_btc(&mut self, account: AccountId, sats: u128) -> Result<u128, Reject> {
        self.ledger.take(account, Asset::Btc, sats)
    }

    /// Takes up to `micros` from the account's free USDT and returns what it took.
    ///
    /// # Errors
    ///
    /// `UnknownAccount` for an account that was never opened.
    pub fn take_usdt(&mut self, account: AccountId, micros: u128) -> Result<u128, Reject> {
        self.ledger.take(account, Asset::Usdt, micros)
    }

    /// Freezes or thaws an account. While it owes a debt, a place and a modify that changes the
    /// price or raises the size are rejected `frozen`; a cut and a cancel pass (record format 2,
    /// section 4, "The freeze").
    pub fn set_frozen(&mut self, account: AccountId, frozen: bool) {
        self.ledger.set_frozen(account, frozen);
    }

    /// Credits a deposit's micro-USDT to the account's free USDT.
    ///
    /// # Errors
    ///
    /// As [`Engine::credit_btc`].
    pub fn credit_usdt(&mut self, account: AccountId, micros: u128) -> Result<(), Reject> {
        if self.spot.draining() {
            return Err(Reject::OutcomePending);
        }
        self.ledger.credit(account, Asset::Usdt, micros)
    }

    /// Places a new order in the open batch, at journal position `at`, checked against
    /// `reference` (rules 2, 3 and 6). A repeated client id returns the first answer and
    /// changes nothing.
    pub fn place(&mut self, place: Place, at: Seq, reference: Option<Price>) -> Answer {
        self.btc_mut().place(place, at, reference)
    }

    /// The answer already given to an account's client order id, if any.
    #[must_use]
    pub fn remembered(&self, account: AccountId, client_id: u64) -> Option<&Answer> {
        self.spot.remembered(account, client_id)
    }

    /// The reason a new order would be refused, changing nothing: the checks of `check_and_open`
    /// without opening the order. `replacing` skips the open-order limit for the order a modify
    /// replaces. `None` when the engine would take the order.
    ///
    /// The live writer asks this before it journals a place, so a place it refuses leaves no
    /// record and no remembered answer (plan 1zz R); replay never asks it. The account and batch
    /// state [`Engine::place`] answers first (no such account, an outcome's queued requests still
    /// applying) are the caller's to check: a queued modify applies while they do.
    #[must_use]
    pub fn refusal(
        &self,
        place: &Place,
        reference: Option<Price>,
        replacing: bool,
    ) -> Option<Reject> {
        self.spot.refusal(&self.ledger, place, reference, replacing)
    }

    /// Cancels an order: at once if it is not sealed, else queued until the outcome (rule 5).
    pub fn cancel(&mut self, account: AccountId, order: OrderId, at: Seq) -> Answer {
        self.btc_mut().cancel(account, order, at)
    }

    /// Modifies an order to `price` and `lots`, if its remaining size is `expected`, checked
    /// against `reference`: lowering the size keeps its priority; any other change replaces it
    /// with a new order at position `at` in the open batch. A sealed order's modify is queued
    /// until the outcome (rules 4 and 5).
    #[expect(
        clippy::too_many_arguments,
        reason = "a modify names all its fields and its position"
    )]
    pub fn modify(
        &mut self,
        account: AccountId,
        order: OrderId,
        price: Price,
        lots: Lots,
        expected: Lots,
        at: Seq,
        reference: Option<Price>,
    ) -> Answer {
        self.btc_mut()
            .modify(account, order, price, lots, expected, at, reference)
    }

    /// Cancels every unsealed order of the account at once and queues cancels for its sealed
    /// ones (the maker's kill switch).
    pub fn cancel_all(&mut self, account: AccountId, at: Seq) -> Answer {
        self.btc_mut().cancel_all(account, at)
    }

    /// Seals the open batch as `batch`, with the frozen `reference` (rules 4 and 11).
    ///
    /// # Errors
    ///
    /// Fails if the last sealed batch has no outcome yet, or its queued requests have not all
    /// been applied.
    pub fn seal(&mut self, batch: BatchId, reference: Option<Price>) -> Result<(), EngineError> {
        self.spot.seal(batch, reference)
    }

    /// Whether a batch is sealed and awaiting its outcome.
    #[must_use]
    pub const fn is_sealed(&self) -> bool {
        self.spot.is_sealed()
    }

    /// The orders sealed into the batch awaiting its outcome, as the core clears them.
    #[must_use]
    pub fn sealed_orders(&self) -> Vec<Order> {
        self.spot.sealed_orders()
    }

    /// The batch awaiting its outcome, if any (spec 001zz section 5, S2).
    #[must_use]
    pub fn sealed_batch(&self) -> Option<BatchId> {
        self.spot.sealed_batch()
    }

    /// Each live order's priority batch, the batches K keeps (spec 001zz section 5, S2).
    pub fn live_batches(&self) -> impl Iterator<Item = Option<BatchId>> + '_ {
        self.spot.live_batches()
    }

    /// Clears the sealed batch and applies its outcome: fills, released and refunded
    /// reserves, the rotation and IOC expiry (rule 4, Records 4). The requests queued against
    /// the batch are applied after, one at a time, by [`Engine::apply_queued`].
    ///
    /// # Errors
    ///
    /// Fails if no batch is sealed, or if clearing fails.
    pub fn outcome(&mut self) -> Result<Applied, EngineError> {
        self.btc_mut().outcome()
    }

    /// Clears the sealed batch without applying the result: its id and the core's outcome.
    ///
    /// # Errors
    ///
    /// Fails if no batch is sealed, or if clearing fails.
    pub fn compute_outcome(&self) -> Result<(BatchId, Outcome), EngineError> {
        self.spot.compute_outcome()
    }

    /// Clears the sealed batch without applying the result, under the step 2 text of `rule`: the
    /// rule of the sealed batch's rule version (spec 1 rule 9).
    ///
    /// # Errors
    ///
    /// Fails if no batch is sealed, or if clearing fails.
    pub fn compute_outcome_under(
        &self,
        rule: PriceRule,
    ) -> Result<(BatchId, Outcome), EngineError> {
        self.spot.compute_outcome_under(rule)
    }

    /// Applies the sealed batch's outcome as recorded, without clearing it again: the fills of
    /// a clear (`None` for a no-trade or a hold), the rotation, released reserves and IOC
    /// expiry, and the trading fee (rule 7). A restart replays an outcome this way, since a
    /// batch with an outcome record is never computed again (spec 1 Records 4). Returns the
    /// expired orders and each filled order's fee.
    ///
    /// # Errors
    ///
    /// Fails if no batch is sealed, or if a fill names no open order or overflows.
    pub fn apply_outcome(&mut self, fills: Option<&Fills>) -> Result<Effects, EngineError> {
        self.btc_mut().apply_outcome(fills)
    }

    /// The exchange's fee account: every fee paid, in micro-USDT (rule 7).
    #[must_use]
    pub const fn fee_account(&self) -> u128 {
        self.ledger.fee_account()
    }

    /// The oldest queued request not yet applied: the position it was made at, its account,
    /// its order (after any replacement) and the request.
    #[must_use]
    pub fn next_queued(&self) -> Option<(Seq, AccountId, OrderId, QueuedRequest)> {
        self.spot.next_queued()
    }

    /// The number of requests queued against the last sealed batch and not yet applied.
    #[must_use]
    pub fn queued_len(&self) -> usize {
        self.spot.queued_len()
    }

    /// Applies the oldest queued request, after its batch's outcome, at journal position `at`
    /// and against `reference`; a replacement order gets `at` as its position (rule 4). Returns
    /// the position the request was made at and its final answer, or `None` if nothing is
    /// queued or the batch has no outcome yet.
    pub fn apply_queued(&mut self, at: Seq, reference: Option<Price>) -> Option<(Seq, Answer)> {
        self.btc_mut().apply_queued(at, reference)
    }

    /// The open orders of every account, sealed or not.
    #[must_use]
    pub fn open_count(&self) -> usize {
        self.spot.open_count()
    }

    /// The open orders of one account, sealed or not.
    #[must_use]
    pub fn open_count_of(&self, account: AccountId) -> usize {
        self.spot.open_count_of(account)
    }

    /// Whether a new order of the account would reach the engine's checks of the order itself:
    /// the account is open and not frozen, and no outcome's queued requests are still being
    /// applied. Otherwise [`Engine::place`] rejects it for that.
    #[must_use]
    pub fn takes_orders_from(&self, account: AccountId) -> bool {
        self.has_account(account) && !self.spot.draining() && !self.ledger.is_frozen(account)
    }

    /// Whether the account is open.
    #[must_use]
    pub fn has_account(&self, account: AccountId) -> bool {
        self.ledger.has_account(account)
    }

    /// Every open order with its account, by order id.
    pub fn live_orders(&self) -> impl Iterator<Item = &Live> {
        self.spot.live_orders()
    }

    /// An account's balances; zero for an unknown account.
    #[must_use]
    pub fn funds(&self, account: AccountId) -> Funds {
        self.ledger.funds(account)
    }

    /// An account's open orders, by the position they were accepted at, with the funds each
    /// holds and the requests queued against it.
    #[must_use]
    pub fn open_orders(&self, account: AccountId) -> Vec<OpenOrder> {
        self.spot.open_orders(account)
    }

    /// The settings in force.
    #[must_use]
    pub const fn config(&self) -> EngineConfig {
        self.spot.config()
    }

    /// Puts `config` in force for every later request; open orders stay as they are (record
    /// format 2, section 9: a batch opened under new market limits checks its orders against
    /// them).
    pub const fn set_config(&mut self, config: EngineConfig) {
        self.spot.set_config(config);
    }

    /// The rotation state (rule 11).
    #[must_use]
    pub const fn rotation(&self) -> &Rotation {
        self.spot.rotation()
    }

    /// Lists ETH/USDT with its fixed terms. Returns whether a book was added.
    pub fn enable_eth_spot(&mut self) -> bool {
        if self.eth.is_some() {
            return false;
        }
        let mut book = SpotBook::new(SpotMarket::EthUsdt, EngineConfig::eth_spot());
        book.opened_this_batch
            .extend(self.ledger.accounts().map(|(id, _)| *id));
        self.eth = Some(book);
        true
    }

    /// The listed ETH/USDT book's auction state and the paper ETH balances of every account that
    /// holds any, as `(account, available, reserved)` in wei, for a snapshot. `None` while the
    /// book is not listed. The state's accounts carry only their remembered answers in the book.
    #[must_use]
    pub fn eth_state(&self) -> Option<(EngineState, EthFunds)> {
        let book = self.eth.as_ref()?;
        let accounts = book
            .answers
            .iter()
            .map(|(id, answers)| {
                (
                    *id,
                    Account {
                        funds: Funds::default(),
                        faucet_day: None,
                        answers: answers.clone(),
                    },
                )
            })
            .collect();
        let state = EngineState {
            accounts,
            live: book.live.clone(),
            gone: book.gone.clone(),
            rotation: book.rotation.clone(),
            opened_this_batch: book.opened_this_batch.clone(),
            sealed: book.sealed.clone(),
            queued: book.queued.clone(),
            fee_account: 0,
        };
        let funds = self
            .ledger
            .accounts()
            .filter_map(|(id, account)| {
                let (available, reserved) = account.eth_balances();
                (available != 0 || reserved != 0).then_some((*id, available, reserved))
            })
            .collect();
        Some((state, funds))
    }

    /// Whether some account holds paper ETH while the ETH/USDT book is not listed, which no
    /// snapshot can hold.
    #[must_use]
    pub fn eth_unlisted_funds(&self) -> bool {
        self.eth.is_none()
            && self
                .ledger
                .accounts()
                .any(|(_, account)| account.eth_balances() != (0, 0))
    }

    /// Lists ETH/USDT in the state a snapshot holds: the inverse of [`Engine::eth_state`].
    ///
    /// # Errors
    ///
    /// Fails, changing nothing, if the book is already listed, a named account is not open, an
    /// order holds anything but ETH or USDT, or an account's reserved ETH is not what its live
    /// sells hold.
    pub fn restore_eth(&mut self, state: EngineState, funds: EthFunds) -> Result<(), String> {
        if self.eth.is_some() {
            return Err("ETH-USDT is already listed".to_owned());
        }
        let open = |id: &AccountId| {
            if self.ledger.has_account(*id) {
                Ok(())
            } else {
                Err(format!("account {id:?} of the ETH book is not open"))
            }
        };
        let mut held: BTreeMap<AccountId, u128> = BTreeMap::new();
        for live in state.live.values() {
            open(&live.account)?;
            match live.open.held {
                Held::Eth(wei) => {
                    let total = held.entry(live.account).or_default();
                    *total = total
                        .checked_add(wei)
                        .ok_or_else(|| "an ETH reserve overflows".to_owned())?;
                }
                Held::Usdt(_) => {}
                Held::Btc(_) => return Err("an ETH order holds satoshis".to_owned()),
            }
        }
        for id in state.accounts.keys().chain(state.opened_this_batch.iter()) {
            open(id)?;
        }
        let mut seen = BTreeSet::new();
        for (id, available, reserved) in &funds {
            open(id)?;
            if !seen.insert(*id) || (*available == 0 && *reserved == 0) {
                return Err("ETH balances are one row for each account that holds any".to_owned());
            }
            if held.remove(id).unwrap_or(0) != *reserved {
                return Err("an account's reserved ETH is not what its live sells hold".to_owned());
            }
        }
        if held.values().any(|wei| *wei != 0) {
            return Err("a live ETH sell holds ETH its account does not reserve".to_owned());
        }
        for (id, available, reserved) in funds {
            self.ledger.set_eth_funds(id, available, reserved);
        }
        self.eth = Some(SpotBook {
            market: SpotMarket::EthUsdt,
            config: EngineConfig::eth_spot(),
            answers: state
                .accounts
                .into_iter()
                .filter(|(_, account)| !account.answers.is_empty())
                .map(|(id, account)| (id, account.answers))
                .collect(),
            live: state.live,
            gone: state.gone,
            rotation: state.rotation,
            opened_this_batch: state.opened_this_batch,
            sealed: state.sealed,
            queued: state.queued,
        });
        Ok(())
    }

    /// The chosen book, if listed.
    #[must_use]
    pub const fn market(&self, market: SpotMarket) -> Option<&SpotBook> {
        match market {
            SpotMarket::BtcUsdt => Some(&self.spot),
            SpotMarket::EthUsdt => self.eth.as_ref(),
        }
    }

    /// Runs a book against the exchange's shared ledger, if that book is listed.
    pub fn market_mut(&mut self, market: SpotMarket) -> Option<MarketEngine<'_>> {
        let spot = match market {
            SpotMarket::BtcUsdt => &mut self.spot,
            SpotMarket::EthUsdt => self.eth.as_mut()?,
        };
        Some(MarketEngine {
            spot,
            ledger: &mut self.ledger,
        })
    }

    /// Free and reserved paper ETH, in wei.
    #[must_use]
    pub fn eth_funds(&self, account: AccountId) -> (u128, u128) {
        self.ledger.eth_funds(account)
    }

    fn btc_mut(&mut self) -> MarketEngine<'_> {
        MarketEngine {
            spot: &mut self.spot,
            ledger: &mut self.ledger,
        }
    }
}

impl SpotBook {
    fn new(market: SpotMarket, config: EngineConfig) -> Self {
        Self {
            market,
            config,
            answers: BTreeMap::new(),
            live: BTreeMap::new(),
            gone: BTreeMap::new(),
            rotation: Rotation::new(),
            opened_this_batch: BTreeSet::new(),
            sealed: None,
            queued: Vec::new(),
        }
    }

    /// Whether the scheduler has live orders, an outcome or queued changes to process.
    #[must_use]
    pub fn has_work(&self) -> bool {
        !self.live.is_empty() || self.sealed.is_some() || !self.queued.is_empty()
    }

    /// The answer already given to an account's client order id, if any.
    #[must_use]
    pub fn remembered(&self, account: AccountId, client_id: u64) -> Option<&Answer> {
        self.answers.get(&account)?.get(&client_id)
    }

    /// The reason a new order would be refused, changing nothing: the checks of `check_and_open`
    /// without opening the order. `replacing` skips the open-order limit for the order a modify
    /// replaces. `None` when the engine would take the order.
    ///
    /// The live writer asks this before it journals a place, so a place it refuses leaves no
    /// record and no remembered answer (plan 1zz R); replay never asks it. The account and batch
    /// state [`Engine::place`] answers first (no such account, an outcome's queued requests still
    /// applying) are the caller's to check: a queued modify applies while they do.
    #[must_use]
    fn refusal(
        &self,
        ledger: &Ledger,
        place: &Place,
        reference: Option<Price>,
        replacing: bool,
    ) -> Option<Reject> {
        if ledger.is_frozen(place.account) {
            return Some(Reject::Frozen);
        }
        if place.lots.get() == 0 {
            return Some(Reject::ZeroSize);
        }
        if place.lots > self.config.max_lots {
            return Some(Reject::TooLarge);
        }
        if place.price < self.config.min_price || place.price > self.config.max_price {
            return Some(Reject::PriceRange);
        }
        if cost(place.price, place.lots).is_none_or(|v| v > self.config.max_value) {
            return Some(Reject::ValueTooLarge);
        }
        let Some(reference) = reference else {
            return Some(Reject::NoReference);
        };
        match outside_collar(place.side, place.price, reference, self.config.collar) {
            Ok(false) => {}
            Ok(true) => return Some(Reject::Collar),
            Err(reject) => return Some(reject),
        }
        let mut open = 0usize;
        for l in self.live.values().filter(|l| l.account == place.account) {
            open = open.saturating_add(1);
            let crosses = match place.side {
                Side::Buy => l.open.side == Side::Sell && place.price >= l.open.price,
                Side::Sell => l.open.side == Side::Buy && place.price <= l.open.price,
            };
            if crosses {
                return Some(Reject::SelfTrade);
            }
        }
        if !replacing && open >= self.config.max_open_per_account {
            return Some(Reject::TooManyOpen);
        }
        let (asset, amount) = match place.side {
            Side::Buy => (
                Asset::Usdt,
                cost(place.price, place.lots).and_then(|c| c.checked_add(self.config.taker_fee)),
            ),
            Side::Sell => (self.market.base(), self.market.base_amount(place.lots)),
        };
        ledger.check_reserve(place.account, asset, amount).err()
    }

    /// Seals the open batch as `batch`, with the frozen `reference` (rules 4 and 11).
    ///
    /// # Errors
    ///
    /// Fails if the last sealed batch has no outcome yet, or its queued requests have not all
    /// been applied.
    pub fn seal(&mut self, batch: BatchId, reference: Option<Price>) -> Result<(), EngineError> {
        if self.sealed.is_some() {
            return Err(EngineError {
                kind: Kind::SealPending,
            });
        }
        if !self.queued.is_empty() {
            return Err(EngineError {
                kind: Kind::QueuePending,
            });
        }
        for account in std::mem::take(&mut self.opened_this_batch) {
            self.rotation.open(account, batch);
        }
        let mut orders = Vec::with_capacity(self.live.len());
        for (id, l) in &mut self.live {
            let b = *l.open.batch.get_or_insert(batch);
            l.open.sealed = true;
            orders.push(Order {
                id: *id,
                account: l.account,
                side: l.open.side,
                price: l.open.price,
                lots: l.open.lots,
                batch: b,
                seq: l.open.seq,
            });
        }
        self.sealed = Some(Sealed {
            batch,
            reference,
            orders,
        });
        Ok(())
    }

    /// Whether a batch is sealed and awaiting its outcome.
    #[must_use]
    pub const fn is_sealed(&self) -> bool {
        self.sealed.is_some()
    }

    /// The orders sealed into the batch awaiting its outcome, as the core clears them.
    #[must_use]
    pub fn sealed_orders(&self) -> Vec<Order> {
        self.sealed
            .as_ref()
            .map(|s| s.orders.clone())
            .unwrap_or_default()
    }

    /// The batch awaiting its outcome, if any (spec 001zz section 5, S2).
    #[must_use]
    pub fn sealed_batch(&self) -> Option<BatchId> {
        self.sealed.as_ref().map(|s| s.batch)
    }

    /// Each live order's priority batch, the batches K keeps (spec 001zz section 5, S2).
    pub fn live_batches(&self) -> impl Iterator<Item = Option<BatchId>> + '_ {
        self.live.values().map(|l| l.open.batch)
    }

    /// Clears the sealed batch without applying the result: its id and the core's outcome.
    ///
    /// # Errors
    ///
    /// Fails if no batch is sealed, or if clearing fails.
    pub fn compute_outcome(&self) -> Result<(BatchId, Outcome), EngineError> {
        self.compute_outcome_under(PriceRule::AggressorLimit)
    }

    /// Clears the sealed batch without applying the result, under the step 2 text of `rule`: the
    /// rule of the sealed batch's rule version (spec 1 rule 9).
    ///
    /// # Errors
    ///
    /// Fails if no batch is sealed, or if clearing fails.
    pub fn compute_outcome_under(
        &self,
        rule: PriceRule,
    ) -> Result<(BatchId, Outcome), EngineError> {
        let sealed = self.sealed.as_ref().ok_or(EngineError {
            kind: Kind::NothingSealed,
        })?;
        let outcome = clear_under(
            &Batch {
                orders: &sealed.orders,
                current: sealed.batch,
                reference: sealed.reference,
                rotation: &self.rotation,
                collar: self.config.collar,
            },
            rule,
        )
        .map_err(|e| EngineError {
            kind: Kind::Clear(e),
        })?;
        Ok((sealed.batch, outcome))
    }

    /// The oldest queued request not yet applied: the position it was made at, its account,
    /// its order (after any replacement) and the request.
    #[must_use]
    pub fn next_queued(&self) -> Option<(Seq, AccountId, OrderId, QueuedRequest)> {
        self.queued.first().copied()
    }

    /// The number of requests queued against the last sealed batch and not yet applied.
    #[must_use]
    pub fn queued_len(&self) -> usize {
        self.queued.len()
    }

    /// The open orders of every account, sealed or not.
    #[must_use]
    pub fn open_count(&self) -> usize {
        self.live.len()
    }

    /// The open orders of one account, sealed or not.
    #[must_use]
    pub fn open_count_of(&self, account: AccountId) -> usize {
        self.live.values().filter(|l| l.account == account).count()
    }

    /// Every open order with its account, by order id.
    pub fn live_orders(&self) -> impl Iterator<Item = &Live> {
        self.live.values()
    }

    /// An account's open orders, by the position they were accepted at, with the funds each
    /// holds and the requests queued against it.
    #[must_use]
    pub fn open_orders(&self, account: AccountId) -> Vec<OpenOrder> {
        let mut out: Vec<OpenOrder> = self
            .live
            .iter()
            .filter(|(_, l)| l.account == account)
            .map(|(id, l)| {
                let mut open = l.open.clone();
                open.queued = self
                    .queued
                    .iter()
                    .filter(|(_, _, o, _)| o == id)
                    .map(|(at, _, _, r)| (*at, *r))
                    .collect();
                open
            })
            .collect();
        out.sort_by_key(|o| o.seq);
        out
    }

    /// Whether a new request on this order must queue: it is sealed.
    fn waits(&self, order: OrderId) -> bool {
        self.live.get(&order).is_some_and(|l| l.open.sealed)
    }

    /// Whether the last outcome's queued requests are still being applied.
    fn draining(&self) -> bool {
        self.sealed.is_none() && !self.queued.is_empty()
    }

    /// The settings in force.
    #[must_use]
    pub const fn config(&self) -> EngineConfig {
        self.config
    }

    /// Puts `config` in force for every later request; open orders stay as they are (record
    /// format 2, section 9: a batch opened under new market limits checks its orders against
    /// them).
    pub const fn set_config(&mut self, config: EngineConfig) {
        self.config = config;
    }

    /// The rotation state (rule 11).
    #[must_use]
    pub const fn rotation(&self) -> &Rotation {
        &self.rotation
    }

    fn not_live(&self, account: AccountId, order: OrderId) -> Answer {
        match self.gone.get(&order) {
            Some((owner, why, batch)) if *owner == account => answer(
                Reply::Rejected(match why {
                    Gone::Filled => Reject::AlreadyFilled,
                    Gone::Cancelled => Reject::AlreadyCancelled,
                    Gone::Expired => Reject::AlreadyExpired,
                }),
                *batch,
            ),
            _ => answer(Reply::Rejected(Reject::UnknownOrder), None),
        }
    }
}

/// A market with exclusive access to the exchange ledger for auction mutations.
#[derive(Debug)]
pub struct MarketEngine<'a> {
    spot: &'a mut SpotBook,
    ledger: &'a mut Ledger,
}

impl MarketEngine<'_> {
    /// The market's auction state.
    #[must_use]
    pub fn book(&self) -> &SpotBook {
        self.spot
    }

    /// Seals this market's open batch, freezing its reference.
    ///
    /// # Errors
    ///
    /// Fails while an outcome or its queued requests are pending.
    pub fn seal(&mut self, batch: BatchId, reference: Option<Price>) -> Result<(), EngineError> {
        self.spot.seal(batch, reference)
    }

    /// Places a new order in the open batch, at journal position `at`, checked against
    /// `reference` (rules 2, 3 and 6). A repeated client id returns the first answer and
    /// changes nothing.
    pub fn place(&mut self, place: Place, at: Seq, reference: Option<Price>) -> Answer {
        if !self.ledger.has_account(place.account) {
            return answer(Reply::Rejected(Reject::UnknownAccount), None);
        }
        if let Some(first) = self.spot.remembered(place.account, place.client_id) {
            return first.clone();
        }
        let reply = if self.spot.draining() {
            Reply::Rejected(Reject::OutcomePending)
        } else {
            match self.check_and_open(&place, at, reference, false) {
                Ok(order) => Reply::Accepted { order },
                Err(reject) => Reply::Rejected(reject),
            }
        };
        let a = answer(reply, None);
        self.spot
            .answers
            .entry(place.account)
            .or_default()
            .insert(place.client_id, a.clone());
        a
    }

    /// Cancels an order: at once if it is not sealed, else queued until the outcome (rule 5).
    pub fn cancel(&mut self, account: AccountId, order: OrderId, at: Seq) -> Answer {
        if self.spot.draining() {
            return answer(Reply::Rejected(Reject::OutcomePending), None);
        }
        let waits = self.spot.waits(order);
        match self.spot.live.get(&order) {
            Some(l) if l.account == account && waits => {
                let batch = l.open.batch;
                self.spot
                    .queued
                    .push((at, account, order, QueuedRequest::Cancel));
                answer(Reply::Queued { order }, batch)
            }
            Some(l) if l.account == account => {
                let batch = l.open.batch;
                answer(self.cancel_now(order), batch)
            }
            _ => self.spot.not_live(account, order),
        }
    }

    /// Modifies an order in this market using the same rules as [`Engine::modify`].
    #[expect(
        clippy::too_many_arguments,
        reason = "a modify names all its fields and its position"
    )]
    pub fn modify(
        &mut self,
        account: AccountId,
        order: OrderId,
        price: Price,
        lots: Lots,
        expected: Lots,
        at: Seq,
        reference: Option<Price>,
    ) -> Answer {
        if self.spot.draining() {
            return answer(Reply::Rejected(Reject::OutcomePending), None);
        }
        let waits = self.spot.waits(order);
        match self.spot.live.get(&order) {
            Some(l) if l.account == account && waits => {
                let batch = l.open.batch;
                self.spot.queued.push((
                    at,
                    account,
                    order,
                    QueuedRequest::Modify {
                        price,
                        lots,
                        expected,
                    },
                ));
                answer(Reply::Queued { order }, batch)
            }
            Some(l) if l.account == account => {
                let batch = l.open.batch;
                answer(
                    self.modify_now(order, price, lots, expected, at, reference),
                    batch,
                )
            }
            _ => self.spot.not_live(account, order),
        }
    }

    /// Cancels every unsealed order of the account at once and queues cancels for its sealed
    /// ones (the maker's kill switch).
    pub fn cancel_all(&mut self, account: AccountId, at: Seq) -> Answer {
        if self.spot.draining() {
            return answer(Reply::Rejected(Reject::OutcomePending), None);
        }
        let mine: Vec<(OrderId, bool)> = self
            .spot
            .live
            .iter()
            .filter(|(_, l)| l.account == account)
            .map(|(id, l)| (*id, l.open.sealed))
            .collect();
        let mut cancelled = Vec::new();
        let mut queued = Vec::new();
        for (id, sealed) in mine {
            if sealed {
                self.spot
                    .queued
                    .push((at, account, id, QueuedRequest::Cancel));
                queued.push(id);
            } else {
                self.cancel_now(id);
                cancelled.push(id);
            }
        }
        answer(Reply::CancelAll { cancelled, queued }, None)
    }

    /// Clears the sealed batch and applies its outcome: fills, released and refunded
    /// reserves, the rotation and IOC expiry (rule 4, Records 4). The requests queued against
    /// the batch are applied after, one at a time, by [`Engine::apply_queued`].
    ///
    /// # Errors
    ///
    /// Fails if no batch is sealed, or if clearing fails.
    pub fn outcome(&mut self) -> Result<Applied, EngineError> {
        let (batch, outcome) = self.spot.compute_outcome()?;
        let fills = match &outcome {
            Outcome::Clear(c) => Some(Fills {
                price: c.price,
                lots: c.fills.clone(),
                tie_winners: c.tie_winners.clone(),
            }),
            Outcome::NoTrade | Outcome::Hold(_) => None,
        };
        let effects = self.apply_outcome(fills.as_ref())?;
        Ok(Applied {
            batch,
            outcome,
            expired: effects.expired,
            fees: effects.fees,
            released: effects.released,
        })
    }

    /// Clears the sealed batch without applying the result, under the step 2 text of `rule`.
    ///
    /// # Errors
    ///
    /// Fails if no batch is sealed, or if clearing fails.
    pub fn compute_outcome_under(
        &self,
        rule: PriceRule,
    ) -> Result<(BatchId, Outcome), EngineError> {
        self.spot.compute_outcome_under(rule)
    }

    /// Applies the sealed batch's outcome as recorded, without clearing it again: the fills of
    /// a clear (`None` for a no-trade or a hold), the rotation, released reserves and IOC
    /// expiry, and the trading fee (rule 7). A restart replays an outcome this way, since a
    /// batch with an outcome record is never computed again (spec 1 Records 4). Returns the
    /// expired orders and each filled order's fee.
    ///
    /// # Errors
    ///
    /// Fails if no batch is sealed, or if a fill names no open order or overflows.
    pub fn apply_outcome(&mut self, fills: Option<&Fills>) -> Result<Effects, EngineError> {
        let sealed = self.spot.sealed.take().ok_or(EngineError {
            kind: Kind::NothingSealed,
        })?;
        let overflow = || EngineError {
            kind: Kind::Overflow,
        };
        let mut fees = BTreeMap::new();
        if let Some(f) = fills {
            for (id, filled) in &f.lots {
                let (account, side, reserved, aggressive) = self
                    .spot
                    .live
                    .get(id)
                    .map(|l| {
                        (
                            l.account,
                            l.open.side,
                            l.open.fee_reserved,
                            l.open.batch == Some(sealed.batch),
                        )
                    })
                    .ok_or_else(overflow)?;
                self.fill(*id, *filled, f.price).ok_or_else(overflow)?;
                let fee = if aggressive {
                    let fee = match side {
                        Side::Buy => reserved,
                        Side::Sell => self
                            .spot
                            .config
                            .taker_fee
                            .min(cost(f.price, *filled).ok_or_else(overflow)?),
                    };
                    self.ledger
                        .pay_fee(account, side, fee)
                        .ok_or_else(overflow)?;
                    if let Some(l) = self.spot.live.get_mut(id) {
                        l.open.fee_reserved = 0;
                    }
                    fee
                } else {
                    0
                };
                fees.insert(*id, fee);
            }
            self.spot
                .rotation
                .record_winners(&f.tie_winners, sealed.batch);
        }
        let mut released = BTreeMap::new();
        for o in &sealed.orders {
            let back = self.release_fee(o.id).ok_or_else(overflow)?;
            if back > 0 {
                released.insert(o.id, back);
            }
        }
        let mut expired = Vec::new();
        for o in &sealed.orders {
            let ioc = self
                .spot
                .live
                .get(&o.id)
                .is_some_and(|l| l.open.tif == TimeInForce::ImmediateOrCancel);
            if ioc {
                self.release(o.id);
                self.remove(o.id, Gone::Expired);
                expired.push(o.id);
            }
        }
        for l in self.spot.live.values_mut() {
            l.open.sealed = false;
        }
        Ok(Effects {
            expired,
            fees,
            released,
        })
    }

    /// Gives an order's unspent fee reserve back to its account and returns how much; `None` if
    /// the account's funds cannot take it, which is an error, never skipped.
    fn release_fee(&mut self, order: OrderId) -> Option<u128> {
        let Some(l) = self.spot.live.get_mut(&order) else {
            return Some(0);
        };
        let fee = std::mem::take(&mut l.open.fee_reserved);
        if fee == 0 {
            return Some(0);
        }
        self.ledger
            .spend_reserved(l.account, Asset::Usdt, fee, fee)?;
        Some(fee)
    }

    /// Applies the oldest queued request, after its batch's outcome, at journal position `at`
    /// and against `reference`; a replacement order gets `at` as its position (rule 4). Returns
    /// the position the request was made at and its final answer, or `None` if nothing is
    /// queued or the batch has no outcome yet.
    pub fn apply_queued(&mut self, at: Seq, reference: Option<Price>) -> Option<(Seq, Answer)> {
        if self.spot.sealed.is_some() || self.spot.queued.is_empty() {
            return None;
        }
        let (made, account, order, request) = self.spot.queued.remove(0);
        let target = self
            .spot
            .live
            .get(&order)
            .filter(|l| l.account == account)
            .map(|l| l.open.batch);
        let Some(batch) = target else {
            return Some((made, self.spot.not_live(account, order)));
        };
        let reply = match request {
            QueuedRequest::Cancel => self.cancel_now(order),
            QueuedRequest::Modify {
                price,
                lots,
                expected,
            } => self.modify_now(order, price, lots, expected, at, reference),
        };
        if let Reply::Replaced { old, new } = reply {
            for q in &mut self.spot.queued {
                if q.2 == old {
                    q.2 = new;
                }
            }
        }
        Some((made, answer(reply, batch)))
    }

    fn check_and_open(
        &mut self,
        place: &Place,
        at: Seq,
        reference: Option<Price>,
        replacing: bool,
    ) -> Result<OrderId, Reject> {
        if let Some(reject) = self.spot.refusal(self.ledger, place, reference, replacing) {
            return Err(reject);
        }
        let fee = match place.side {
            Side::Buy => self.spot.config.taker_fee,
            Side::Sell => 0,
        };
        let held = match place.side {
            Side::Buy => {
                let c = cost(place.price, place.lots).ok_or(Reject::Funds)?;
                let total = c.checked_add(fee).ok_or(Reject::Funds)?;
                self.ledger.reserve(place.account, Asset::Usdt, total)?;
                Held::Usdt(c)
            }
            Side::Sell => {
                let amount = self
                    .spot
                    .market
                    .base_amount(place.lots)
                    .ok_or(Reject::Funds)?;
                self.ledger
                    .reserve(place.account, self.spot.market.base(), amount)?;
                self.spot.market.held(place.side, place.price, place.lots)
            }
        };
        let id = OrderId::new(u128::from(at.get()));
        self.spot.live.insert(
            id,
            Live {
                account: place.account,
                open: OpenOrder {
                    id,
                    side: place.side,
                    price: place.price,
                    lots: place.lots,
                    batch: None,
                    seq: at,
                    tif: place.tif,
                    sealed: false,
                    held,
                    fee_reserved: fee,
                    queued: Vec::new(),
                },
            },
        );
        Ok(id)
    }

    fn cancel_now(&mut self, order: OrderId) -> Reply {
        self.release(order);
        self.remove(order, Gone::Cancelled);
        Reply::Cancelled { order }
    }

    fn modify_now(
        &mut self,
        order: OrderId,
        price: Price,
        lots: Lots,
        expected: Lots,
        at: Seq,
        reference: Option<Price>,
    ) -> Reply {
        let Some(l) = self.spot.live.get(&order).cloned() else {
            return Reply::Rejected(Reject::UnknownOrder);
        };
        if l.open.lots != expected {
            return Reply::Rejected(Reject::ChangedByFill);
        }
        if lots.get() == 0 {
            return Reply::Rejected(Reject::ZeroSize);
        }
        if price == l.open.price && lots <= l.open.lots {
            let Some(less) = l.open.lots.get().checked_sub(lots.get()) else {
                return Reply::Rejected(Reject::UnknownOrder);
            };
            self.release_lots(order, Lots::new(less));
            if let Some(live) = self.spot.live.get_mut(&order) {
                live.open.lots = lots;
                live.open.held = self.spot.market.held(live.open.side, live.open.price, lots);
            }
            return Reply::Modified { order };
        }
        let saved_funds = self.ledger.account(l.account).copied();
        self.release(order);
        self.spot.live.remove(&order);
        let place = Place {
            account: l.account,
            client_id: 0,
            side: l.open.side,
            price,
            lots,
            tif: l.open.tif,
        };
        match self.check_and_open(&place, at, reference, true) {
            Ok(new) => {
                self.spot
                    .gone
                    .insert(order, (l.account, Gone::Cancelled, l.open.batch));
                Reply::Replaced { old: order, new }
            }
            Err(reject) => {
                if let Some(saved) = saved_funds {
                    self.ledger.restore_account(l.account, saved);
                }
                self.spot.live.insert(order, l);
                Reply::Rejected(reject)
            }
        }
    }

    fn fill(&mut self, order: OrderId, filled: Lots, price: Price) -> Option<()> {
        let l = self.spot.live.get(&order)?.clone();
        let paid = cost(price, filled)?;
        let base = self.spot.market.base();
        let base_amount = self.spot.market.base_amount(filled)?;
        match l.open.side {
            Side::Buy => {
                let reserved = cost(l.open.price, filled)?;
                self.ledger.exchange_reserved(
                    l.account,
                    Asset::Usdt,
                    base,
                    reserved,
                    reserved.checked_sub(paid)?,
                    base_amount,
                )?;
            }
            Side::Sell => {
                self.ledger.exchange_reserved(
                    l.account,
                    base,
                    Asset::Usdt,
                    base_amount,
                    0,
                    paid,
                )?;
            }
        }
        let left = l.open.lots.get().checked_sub(filled.get())?;
        if left == 0 {
            self.remove(order, Gone::Filled);
        } else if let Some(live) = self.spot.live.get_mut(&order) {
            live.open.lots = Lots::new(left);
            live.open.held = self
                .spot
                .market
                .held(live.open.side, live.open.price, live.open.lots);
        }
        Some(())
    }

    fn release(&mut self, order: OrderId) {
        if let Some(lots) = self.spot.live.get(&order).map(|l| l.open.lots) {
            self.release_lots(order, lots);
        }
        self.release_fee(order);
    }

    fn release_lots(&mut self, order: OrderId, lots: Lots) {
        let Some(l) = self.spot.live.get(&order) else {
            return;
        };
        let (account, side, price) = (l.account, l.open.side, l.open.price);
        let (asset, amount) = match side {
            Side::Buy => (Asset::Usdt, cost(price, lots)),
            Side::Sell => (self.spot.market.base(), self.spot.market.base_amount(lots)),
        };
        if let Some(amount) = amount {
            self.ledger.spend_reserved(account, asset, amount, amount);
        }
    }

    fn remove(&mut self, order: OrderId, why: Gone) {
        if let Some(l) = self.spot.live.remove(&order) {
            self.spot.gone.insert(order, (l.account, why, l.open.batch));
        }
    }
}

const fn answer(reply: Reply, batch: Option<BatchId>) -> Answer {
    Answer { reply, batch }
}

fn cost(price: Price, lots: Lots) -> Option<u128> {
    u128::from(price.ticks()).checked_mul(u128::from(lots.get()))
}

fn outside_collar(
    side: Side,
    price: Price,
    reference: Price,
    collar: Collar,
) -> Result<bool, Reject> {
    let bp = u128::from(collar.basis_points());
    let p = u128::from(price.ticks())
        .checked_mul(10_000)
        .ok_or(Reject::Collar)?;
    let r = u128::from(reference.ticks());
    Ok(match side {
        Side::Buy => {
            p > r
                .checked_mul(10_000u128.checked_add(bp).ok_or(Reject::Collar)?)
                .ok_or(Reject::Collar)?
        }
        Side::Sell => {
            p < r
                .checked_mul(10_000u128.checked_sub(bp).ok_or(Reject::Collar)?)
                .ok_or(Reject::Collar)?
        }
    })
}
