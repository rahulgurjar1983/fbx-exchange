use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::error::ClearError;
use crate::outcome::{Batch, Collar, Outcome, clear};
use crate::rotation::Rotation;
use crate::types::{AccountId, BatchId, Lots, Order, OrderId, Price, Seq, Side};

/// The test USDT a faucet claim credits: 10,000 USDT in micro-USDT.
pub const USDT_FAUCET_MICROS: u128 = 10_000_000_000;

/// The test BTC a faucet claim credits: 0.1 BTC in lots.
pub const BTC_FAUCET_LOTS: u64 = 1_000;

/// The engine's settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineConfig {
    /// The price collar, at acceptance and at the clear.
    pub collar: Collar,
    /// The most open orders an account may have.
    pub max_open_per_account: usize,
}

impl EngineConfig {
    /// Spec 1's settings: a 10% collar and 200 open orders per account.
    #[must_use]
    pub const fn spec1() -> Self {
        Self {
            collar: Collar::TEN_PERCENT,
            max_open_per_account: 200,
        }
    }
}

/// How long an order lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reject {
    /// There is no reference price (rule 3).
    NoReference,
    /// The price is outside the collar around the reference (rule 3).
    Collar,
    /// The size is above 1,000 BTC.
    TooLarge,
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
}

impl fmt::Display for Reject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoReference => "no reference price",
            Self::Collar => "price outside the collar",
            Self::TooLarge => "size above 1,000 BTC",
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
        })
    }
}

/// The answer to a request.
#[derive(Debug, Clone, PartialEq, Eq)]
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

/// An account's balances, in micro-USDT and lots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Funds {
    /// Free USDT.
    pub usdt_available: u128,
    /// USDT held by open buys.
    pub usdt_reserved: u128,
    /// Free BTC.
    pub btc_available_lots: u64,
    /// BTC held by open sells.
    pub btc_reserved_lots: u64,
}

/// An open order as its account sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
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
    /// The queued requests, applied in writer order, each with its final reply.
    pub queued: Vec<(Seq, Reply)>,
}

/// Why the engine could not seal or apply an outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineError {
    kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    SealPending,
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
            Kind::NothingSealed => f.write_str("no batch is sealed"),
            Kind::Clear(e) => write!(f, "clearing failed: {e}"),
            Kind::Overflow => f.write_str("arithmetic overflow while applying an outcome"),
        }
    }
}

impl std::error::Error for EngineError {}

#[derive(Debug, Clone)]
struct Account {
    funds: Funds,
    faucet_day: Option<u32>,
    answers: BTreeMap<u64, Reply>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gone {
    Filled,
    Cancelled,
    Expired,
}

#[derive(Debug, Clone)]
struct Live {
    account: AccountId,
    open: OpenOrder,
}

#[derive(Debug, Clone, Copy)]
enum Pending {
    Cancel(OrderId),
    Modify {
        order: OrderId,
        price: Price,
        lots: Lots,
        expected: Lots,
    },
}

#[derive(Debug, Clone)]
struct Sealed {
    batch: BatchId,
    reference: Option<Price>,
    orders: Vec<Order>,
}

/// The writer's state and its rules (spec 1 rules 2 to 8 and 11).
#[derive(Debug, Clone)]
pub struct Engine {
    config: EngineConfig,
    accounts: BTreeMap<AccountId, Account>,
    live: BTreeMap<OrderId, Live>,
    gone: BTreeMap<OrderId, (AccountId, Gone)>,
    rotation: Rotation,
    opened_this_batch: BTreeSet<AccountId>,
    sealed: Option<Sealed>,
    queued: Vec<(Seq, AccountId, Pending)>,
    reference: Option<Price>,
}

impl Engine {
    /// An engine with no accounts.
    #[must_use]
    pub fn new(config: EngineConfig) -> Self {
        Self {
            config,
            accounts: BTreeMap::new(),
            live: BTreeMap::new(),
            gone: BTreeMap::new(),
            rotation: Rotation::new(),
            opened_this_batch: BTreeSet::new(),
            sealed: None,
            queued: Vec::new(),
            reference: None,
        }
    }

    /// Opens an account. Its rotation number becomes the id of the batch it opened in, set
    /// when that batch seals (rule 11).
    ///
    /// # Errors
    ///
    /// Fails with [`Reject::AccountExists`] if the account is already open.
    pub fn open_account(&mut self, account: AccountId, _at: Seq) -> Result<(), Reject> {
        if self.accounts.contains_key(&account) {
            return Err(Reject::AccountExists);
        }
        self.accounts.insert(
            account,
            Account {
                funds: Funds::default(),
                faucet_day: None,
                answers: BTreeMap::new(),
            },
        );
        self.opened_this_batch.insert(account);
        Ok(())
    }

    /// Credits the day's test assets: 10,000 USDT and 0.1 BTC, once per day.
    ///
    /// # Errors
    ///
    /// Fails if the account is unknown or has claimed on `day` or a later day.
    pub fn faucet(&mut self, account: AccountId, day: u32) -> Result<(), Reject> {
        let a = self
            .accounts
            .get_mut(&account)
            .ok_or(Reject::UnknownAccount)?;
        if a.faucet_day.is_some_and(|d| d >= day) {
            return Err(Reject::FaucetUsed);
        }
        let usdt = a
            .funds
            .usdt_available
            .checked_add(USDT_FAUCET_MICROS)
            .ok_or(Reject::Funds)?;
        let btc = a
            .funds
            .btc_available_lots
            .checked_add(BTC_FAUCET_LOTS)
            .ok_or(Reject::Funds)?;
        a.funds.usdt_available = usdt;
        a.funds.btc_available_lots = btc;
        a.faucet_day = Some(day);
        Ok(())
    }

    /// Places a new order in the open batch, at journal position `at`, checked against
    /// `reference` (rules 2, 3 and 6). A repeated client id returns the first answer.
    pub fn place(&mut self, place: Place, at: Seq, reference: Option<Price>) -> Reply {
        self.reference = reference;
        let Some(account) = self.accounts.get(&place.account) else {
            return Reply::Rejected(Reject::UnknownAccount);
        };
        if let Some(first) = account.answers.get(&place.client_id) {
            return first.clone();
        }
        let reply = match self.check_and_open(&place, at, None) {
            Ok(order) => Reply::Accepted { order },
            Err(reject) => Reply::Rejected(reject),
        };
        if let Some(a) = self.accounts.get_mut(&place.account) {
            a.answers.insert(place.client_id, reply.clone());
        }
        reply
    }

    /// Cancels an order: at once if it is not sealed, else queued until the outcome (rule 5).
    pub fn cancel(&mut self, account: AccountId, order: OrderId, at: Seq) -> Reply {
        match self.live.get(&order) {
            Some(l) if l.account == account && l.open.sealed => {
                self.queued.push((at, account, Pending::Cancel(order)));
                Reply::Queued { order }
            }
            Some(l) if l.account == account => self.cancel_now(order),
            _ => Reply::Rejected(self.why_not_live(account, order)),
        }
    }

    /// Modifies an order to `price` and `lots`, if its remaining size is `expected`: lowering
    /// the size keeps its priority; any other change replaces it with a new order in the open
    /// batch. A sealed order's modify is queued until the outcome (rules 4 and 5).
    pub fn modify(
        &mut self,
        account: AccountId,
        order: OrderId,
        price: Price,
        lots: Lots,
        expected: Lots,
        at: Seq,
    ) -> Reply {
        match self.live.get(&order) {
            Some(l) if l.account == account && l.open.sealed => {
                self.queued.push((
                    at,
                    account,
                    Pending::Modify {
                        order,
                        price,
                        lots,
                        expected,
                    },
                ));
                Reply::Queued { order }
            }
            Some(l) if l.account == account => self.modify_now(order, price, lots, expected, at),
            _ => Reply::Rejected(self.why_not_live(account, order)),
        }
    }

    /// Cancels every unsealed order of the account at once and queues cancels for its sealed
    /// ones (the maker's kill switch).
    pub fn cancel_all(&mut self, account: AccountId, at: Seq) -> Reply {
        let mine: Vec<(OrderId, bool)> = self
            .live
            .iter()
            .filter(|(_, l)| l.account == account)
            .map(|(id, l)| (*id, l.open.sealed))
            .collect();
        let mut cancelled = Vec::new();
        let mut queued = Vec::new();
        for (id, sealed) in mine {
            if sealed {
                self.queued.push((at, account, Pending::Cancel(id)));
                queued.push(id);
            } else {
                self.cancel_now(id);
                cancelled.push(id);
            }
        }
        Reply::CancelAll { cancelled, queued }
    }

    /// Seals the open batch as `batch`, with the frozen `reference` (rules 4 and 11).
    ///
    /// # Errors
    ///
    /// Fails if the last sealed batch has no outcome yet.
    pub fn seal(&mut self, batch: BatchId, reference: Option<Price>) -> Result<(), EngineError> {
        if self.sealed.is_some() {
            return Err(EngineError {
                kind: Kind::SealPending,
            });
        }
        self.reference = reference;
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

    /// The orders sealed into the batch awaiting its outcome, as the core clears them.
    #[must_use]
    pub fn sealed_orders(&self) -> Vec<Order> {
        self.sealed
            .as_ref()
            .map(|s| s.orders.clone())
            .unwrap_or_default()
    }

    /// Clears the sealed batch and applies its outcome: fills, released and refunded
    /// reserves, the rotation, IOC expiry, and then the queued requests in writer order
    /// (rule 4, Records 4).
    ///
    /// # Errors
    ///
    /// Fails if no batch is sealed, or if clearing fails.
    pub fn outcome(&mut self) -> Result<Applied, EngineError> {
        let sealed = self.sealed.take().ok_or(EngineError {
            kind: Kind::NothingSealed,
        })?;
        let outcome = clear(&Batch {
            orders: &sealed.orders,
            current: sealed.batch,
            reference: sealed.reference,
            rotation: &self.rotation,
            collar: self.config.collar,
        })
        .map_err(|e| EngineError {
            kind: Kind::Clear(e),
        })?;
        if let Outcome::Clear(c) = &outcome {
            for (id, filled) in &c.fills {
                self.fill(*id, *filled, c.price).ok_or(EngineError {
                    kind: Kind::Overflow,
                })?;
            }
            self.rotation.record_winners(&c.tie_winners, sealed.batch);
        }
        let mut expired = Vec::new();
        for o in &sealed.orders {
            let ioc = self
                .live
                .get(&o.id)
                .is_some_and(|l| l.open.tif == TimeInForce::ImmediateOrCancel);
            if ioc {
                self.release(o.id);
                self.remove(o.id, Gone::Expired);
                expired.push(o.id);
            }
        }
        for l in self.live.values_mut() {
            l.open.sealed = false;
        }
        let mut queued = Vec::new();
        for (at, account, pending) in std::mem::take(&mut self.queued) {
            let reply = match pending {
                Pending::Cancel(order) => self.cancel(account, order, at),
                Pending::Modify {
                    order,
                    price,
                    lots,
                    expected,
                } => self.modify(account, order, price, lots, expected, at),
            };
            queued.push((at, reply));
        }
        Ok(Applied {
            batch: sealed.batch,
            outcome,
            expired,
            queued,
        })
    }

    /// An account's balances; zero for an unknown account.
    #[must_use]
    pub fn funds(&self, account: AccountId) -> Funds {
        self.accounts
            .get(&account)
            .map(|a| a.funds)
            .unwrap_or_default()
    }

    /// An account's open orders, by the position they were accepted at.
    #[must_use]
    pub fn open_orders(&self, account: AccountId) -> Vec<OpenOrder> {
        let mut out: Vec<OpenOrder> = self
            .live
            .values()
            .filter(|l| l.account == account)
            .map(|l| l.open.clone())
            .collect();
        out.sort_by_key(|o| o.seq);
        out
    }

    /// The rotation state (rule 11).
    #[must_use]
    pub const fn rotation(&self) -> &Rotation {
        &self.rotation
    }

    fn why_not_live(&self, account: AccountId, order: OrderId) -> Reject {
        match self.gone.get(&order) {
            Some((owner, Gone::Filled)) if *owner == account => Reject::AlreadyFilled,
            Some((owner, Gone::Cancelled)) if *owner == account => Reject::AlreadyCancelled,
            Some((owner, Gone::Expired)) if *owner == account => Reject::AlreadyExpired,
            _ => Reject::UnknownOrder,
        }
    }

    fn check_and_open(
        &mut self,
        place: &Place,
        at: Seq,
        replacing: Option<OrderId>,
    ) -> Result<OrderId, Reject> {
        if place.lots.get() == 0 {
            return Err(Reject::ZeroSize);
        }
        if place.lots > Order::MAX_LOTS {
            return Err(Reject::TooLarge);
        }
        let reference = self.reference.ok_or(Reject::NoReference)?;
        if outside_collar(place.side, place.price, reference, self.config.collar)? {
            return Err(Reject::Collar);
        }
        let mine = self
            .live
            .iter()
            .filter(|(id, l)| l.account == place.account && Some(**id) != replacing);
        let mut open = 0usize;
        for (_, l) in mine {
            open = open.saturating_add(1);
            let crosses = match place.side {
                Side::Buy => l.open.side == Side::Sell && place.price >= l.open.price,
                Side::Sell => l.open.side == Side::Buy && place.price <= l.open.price,
            };
            if crosses {
                return Err(Reject::SelfTrade);
            }
        }
        if open >= self.config.max_open_per_account {
            return Err(Reject::TooManyOpen);
        }
        let funds = &mut self
            .accounts
            .get_mut(&place.account)
            .ok_or(Reject::UnknownAccount)?
            .funds;
        match place.side {
            Side::Buy => {
                let cost = cost(place.price, place.lots).ok_or(Reject::Funds)?;
                let left = funds
                    .usdt_available
                    .checked_sub(cost)
                    .ok_or(Reject::Funds)?;
                let held = funds.usdt_reserved.checked_add(cost).ok_or(Reject::Funds)?;
                funds.usdt_available = left;
                funds.usdt_reserved = held;
            }
            Side::Sell => {
                let left = funds
                    .btc_available_lots
                    .checked_sub(place.lots.get())
                    .ok_or(Reject::Funds)?;
                let held = funds
                    .btc_reserved_lots
                    .checked_add(place.lots.get())
                    .ok_or(Reject::Funds)?;
                funds.btc_available_lots = left;
                funds.btc_reserved_lots = held;
            }
        }
        let id = OrderId::new(u128::from(at.get()));
        self.live.insert(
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
    ) -> Reply {
        let Some(l) = self.live.get(&order).cloned() else {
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
            if let Some(live) = self.live.get_mut(&order) {
                live.open.lots = lots;
            }
            return Reply::Modified { order };
        }
        let saved_funds = self.funds(l.account);
        self.release(order);
        self.live.remove(&order);
        let place = Place {
            account: l.account,
            client_id: 0,
            side: l.open.side,
            price,
            lots,
            tif: l.open.tif,
        };
        match self.check_and_open(&place, at, Some(order)) {
            Ok(new) => {
                self.gone.insert(order, (l.account, Gone::Cancelled));
                Reply::Replaced { old: order, new }
            }
            Err(reject) => {
                if let Some(a) = self.accounts.get_mut(&l.account) {
                    a.funds = saved_funds;
                }
                self.live.insert(order, l);
                Reply::Rejected(reject)
            }
        }
    }

    fn fill(&mut self, order: OrderId, filled: Lots, price: Price) -> Option<()> {
        let l = self.live.get(&order)?.clone();
        let funds = &mut self.accounts.get_mut(&l.account)?.funds;
        match l.open.side {
            Side::Buy => {
                let held = cost(l.open.price, filled)?;
                let paid = cost(price, filled)?;
                funds.usdt_reserved = funds.usdt_reserved.checked_sub(held)?;
                funds.usdt_available = funds.usdt_available.checked_add(held.checked_sub(paid)?)?;
                funds.btc_available_lots = funds.btc_available_lots.checked_add(filled.get())?;
            }
            Side::Sell => {
                funds.btc_reserved_lots = funds.btc_reserved_lots.checked_sub(filled.get())?;
                funds.usdt_available = funds.usdt_available.checked_add(cost(price, filled)?)?;
            }
        }
        let left = l.open.lots.get().checked_sub(filled.get())?;
        if left == 0 {
            self.remove(order, Gone::Filled);
        } else if let Some(live) = self.live.get_mut(&order) {
            live.open.lots = Lots::new(left);
        }
        Some(())
    }

    fn release(&mut self, order: OrderId) {
        if let Some(lots) = self.live.get(&order).map(|l| l.open.lots) {
            self.release_lots(order, lots);
        }
    }

    fn release_lots(&mut self, order: OrderId, lots: Lots) {
        let Some(l) = self.live.get(&order) else {
            return;
        };
        let (account, side, price) = (l.account, l.open.side, l.open.price);
        let Some(a) = self.accounts.get_mut(&account) else {
            return;
        };
        match side {
            Side::Buy => {
                if let Some(c) = cost(price, lots)
                    && let (Some(held), Some(free)) = (
                        a.funds.usdt_reserved.checked_sub(c),
                        a.funds.usdt_available.checked_add(c),
                    )
                {
                    a.funds.usdt_reserved = held;
                    a.funds.usdt_available = free;
                }
            }
            Side::Sell => {
                if let (Some(held), Some(free)) = (
                    a.funds.btc_reserved_lots.checked_sub(lots.get()),
                    a.funds.btc_available_lots.checked_add(lots.get()),
                ) {
                    a.funds.btc_reserved_lots = held;
                    a.funds.btc_available_lots = free;
                }
            }
        }
    }

    fn remove(&mut self, order: OrderId, why: Gone) {
        if let Some(l) = self.live.remove(&order) {
            self.gone.insert(order, (l.account, why));
        }
    }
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
