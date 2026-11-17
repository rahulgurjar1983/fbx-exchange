//! The order views of spec 1r: a projection of the active chain's acknowledged records, folded
//! by the rules of its section 1, and answered as of one position.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use fbx_core::engine::{QueuedRequest, Reject, TimeInForce};
use fbx_core::{AccountId, Side};
use fbx_journal::{
    Body, Generation, Position, RecordHash, RecordedOutcome, UtcMicros, reject_name,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Why the projection stopped: the record or segment it could not take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Break {
    /// The failing record's position, or the first position of the failing segment.
    pub at: Position,
    /// The failing segment's key, or `None` for a bad record.
    pub segment: Option<String>,
    /// What went wrong, for the log.
    pub why: String,
}

impl Break {
    pub(crate) fn record(at: Position, why: impl Into<String>) -> Self {
        Self {
            at,
            segment: None,
            why: why.into(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Req {
    Cancel,
    Modify {
        price: u64,
        lots: u64,
        expected: Option<u64>,
    },
}

impl Req {
    fn of(request: QueuedRequest) -> Self {
        match request {
            QueuedRequest::Cancel => Self::Cancel,
            QueuedRequest::Modify {
                price,
                lots,
                expected,
            } => Self::Modify {
                price: price.ticks(),
                lots: lots.get(),
                expected: Some(expected.get()),
            },
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Ev {
    Modified {
        lots: u64,
        queued_at: Option<u64>,
    },
    Replaced {
        price: u64,
        lots: u64,
        queued_at: Option<u64>,
    },
    Cancelled {
        queued_at: Option<u64>,
        all: bool,
    },
    Expired,
    Fill(usize),
    FeeReleased(u64),
    Queued {
        request: Req,
        all: bool,
    },
    Refused {
        request: Req,
        reason: &'static str,
        queued_at: Option<u64>,
    },
}

#[derive(Debug, Clone, Copy)]
struct At {
    seq: u64,
    generation: Generation,
    time: UtcMicros,
}

impl At {
    const fn position(self) -> Position {
        Position::new(self.generation, self.seq)
    }
}

#[derive(Debug, Clone)]
struct OrderRec {
    entry: At,
    account: AccountId,
    client_id: u64,
    side: Side,
    tif: TimeInForce,
    price: u64,
    lots: u64,
    replaces: Option<u64>,
    events: Vec<(At, Ev)>,
    index: usize,
    fills: Vec<usize>,
    fold: Fold,
}

#[derive(Debug, Clone)]
struct Rejection {
    at: At,
    client_id: u64,
    side: Side,
    tif: TimeInForce,
    price: u64,
    lots: u64,
    reason: &'static str,
}

#[derive(Debug, Clone, Copy)]
struct FillRec {
    at: At,
    order: u64,
    lots: u64,
    price: u64,
    fee: u64,
    outcome: At,
    batch: Position,
}

#[derive(Debug, Clone)]
enum Entry {
    Order(u64),
    Rejected(Rejection),
}

/// An account's entries and fills, indexed by the list filters (spec 1r section 3).
#[derive(Debug, Clone, Default)]
struct AccountRec {
    entries: Vec<Entry>,
    seqs: Vec<u64>,
    times: Vec<u64>,
    times_fall: bool,
    by_client: HashMap<u64, Vec<usize>>,
    open: BTreeSet<usize>,
    closed: BTreeSet<usize>,
    ended: Vec<(u64, usize)>,
    fills: Vec<FillRec>,
    fills_fall: bool,
}

impl AccountRec {
    fn add(&mut self, entry: Entry, at: At, client_id: u64, closed: bool) -> usize {
        let index = self.entries.len();
        if self.times.last().is_some_and(|t| *t > at.time.get()) {
            self.times_fall = true;
        }
        self.entries.push(entry);
        self.seqs.push(at.seq);
        self.times.push(at.time.get());
        self.by_client.entry(client_id).or_default().push(index);
        if closed {
            self.closed.insert(index);
            self.ended.push((at.seq, index));
        } else {
            self.open.insert(index);
        }
        index
    }

    fn end(&mut self, index: usize, seq: u64) {
        self.open.remove(&index);
        self.closed.insert(index);
        self.ended.push((seq, index));
    }

    fn add_fill(&mut self, fill: FillRec) -> usize {
        if self
            .fills
            .last()
            .is_some_and(|f| f.outcome.time > fill.outcome.time)
        {
            self.fills_fall = true;
        }
        self.fills.push(fill);
        self.fills.len().saturating_sub(1)
    }

    /// The entry indices a page may show: after `after`, at or before `p`, and within the times
    /// while the entries' times rise.
    fn bounds(&self, p: u64, q: &OrderQuery) -> (usize, usize) {
        let mut lo = q
            .after
            .map_or(0, |a| self.seqs.partition_point(|s| *s <= a));
        let mut hi = self.seqs.partition_point(|s| *s <= p);
        if !self.times_fall {
            if let Some(start) = q.start {
                lo = lo.max(self.times.partition_point(|t| *t < start));
            }
            if let Some(end) = q.end {
                hi = hi.min(self.times.partition_point(|t| *t < end));
            }
        }
        (lo, hi.max(lo))
    }

    /// The fill indices a page may show, the same way.
    fn fill_bounds(&self, p: u64, q: &FillQuery) -> (usize, usize) {
        let mut lo = q
            .after
            .map_or(0, |a| self.fills.partition_point(|f| f.at.seq <= a));
        let mut hi = self.fills.partition_point(|f| f.at.seq <= p);
        if !self.fills_fall {
            if let Some(start) = q.start {
                lo = lo.max(self.fills.partition_point(|f| f.outcome.time.get() < start));
            }
            if let Some(end) = q.end {
                hi = hi.min(self.fills.partition_point(|f| f.outcome.time.get() < end));
            }
        }
        (lo, hi.max(lo))
    }
}

/// Two rising index lists merged into one.
fn merged(
    a: impl Iterator<Item = usize>,
    b: impl Iterator<Item = usize>,
) -> impl Iterator<Item = usize> {
    let (mut a, mut b) = (a.peekable(), b.peekable());
    std::iter::from_fn(move || match (a.peek(), b.peek()) {
        (Some(x), Some(y)) if x <= y => a.next(),
        (Some(_) | None, Some(_)) => b.next(),
        (Some(_), None) => a.next(),
        (None, None) => None,
    })
}

/// The most fills or requests one order view holds: the list maximum.
fn nested_cap() -> usize {
    usize::try_from(fbx_budget::HISTORY_PAGE_MAX).unwrap_or(usize::MAX)
}

#[derive(Debug, Clone, Copy)]
struct SealRec {
    at: At,
    scheduled: UtcMicros,
}

#[derive(Debug, Clone, Copy)]
struct OutcomeRec {
    at: At,
    result: &'static str,
}

#[derive(Debug, Clone, Copy)]
struct SkipRec {
    at: At,
    scheduled: UtcMicros,
    reason: &'static str,
}

#[derive(Debug, Clone)]
struct Recovery {
    seq: u64,
    parent: Position,
    orphaned: Vec<Generation>,
}

/// The projection's head: the last record it took.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Head {
    /// Its position.
    pub position: Position,
    /// Its hash, the next record's `prev`.
    pub hash: RecordHash,
}

/// The projection of spec 1r section 2.
#[derive(Debug)]
pub(crate) struct Projection {
    head: Option<Head>,
    generations: Vec<(u64, Generation)>,
    recoveries: Vec<Recovery>,
    seals: Vec<SealRec>,
    outcomes: BTreeMap<u64, OutcomeRec>,
    skipped: Vec<SkipRec>,
    orders: HashMap<u64, OrderRec>,
    accounts: HashMap<AccountId, AccountRec>,
    run: Option<(At, Position)>,
    last_fill: Option<u64>,
    fee: u64,
    served: Option<Position>,
    broken: Option<Break>,
    #[cfg(feature = "test-util")]
    visits: std::sync::atomic::AtomicU64,
}

fn side_name(side: Side) -> &'static str {
    match side {
        Side::Buy => "buy",
        Side::Sell => "sell",
    }
}

const fn tif_name(tif: TimeInForce) -> &'static str {
    match tif {
        TimeInForce::GoodTillCancelled => "gtc",
        TimeInForce::ImmediateOrCancel => "ioc",
    }
}

pub(crate) fn time_text(time: UtcMicros) -> String {
    const FORMAT: &[time::format_description::BorrowedFormatItem<'_>] = time::macros::format_description!(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:6]Z"
    );
    i128::from(time.get())
        .checked_mul(1_000)
        .and_then(|n| time::OffsetDateTime::from_unix_timestamp_nanos(n).ok())
        .and_then(|t| t.format(FORMAT).ok())
        .unwrap_or_default()
}

pub(crate) fn position_json(p: Position) -> Value {
    json!({"gen": format!("{:032x}", p.generation().get()), "seq": p.seq()})
}

fn at_json(at: At) -> Value {
    position_json(at.position())
}

/// `quote ÷ lots` in ticks with four places, rounded to nearest, ties to even (spec 1r,
/// "Quantities").
pub(crate) fn average(quote: u128, lots: u128) -> Option<String> {
    let scaled = quote.checked_mul(10_000)?;
    let whole = scaled.checked_div(lots)?;
    let rest = scaled.checked_rem(lots)?;
    let twice = rest.checked_mul(2)?;
    let up = twice > lots || (twice == lots && whole.checked_rem(2)? == 1);
    let rounded = if up { whole.checked_add(1)? } else { whole };
    let units = rounded.checked_div(10_000)?;
    let places = rounded.checked_rem(10_000)?;
    Some(format!("{units}.{places:04}"))
}

impl Projection {
    /// An empty projection; `fee` is the trading fee a buy holds until its batch's outcome.
    pub(crate) fn new(fee: u64) -> Self {
        Self {
            head: None,
            generations: Vec::new(),
            recoveries: Vec::new(),
            seals: Vec::new(),
            outcomes: BTreeMap::new(),
            skipped: Vec::new(),
            orders: HashMap::new(),
            accounts: HashMap::new(),
            run: None,
            last_fill: None,
            fee,
            served: None,
            broken: None,
            #[cfg(feature = "test-util")]
            visits: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// Counts one entry or record a read examined, so a test can bound a page's work.
    fn visit(&self) {
        #[cfg(feature = "test-util")]
        self.visits
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// The entries and records reads examined since the last call.
    #[cfg(feature = "test-util")]
    pub(crate) fn take_visits(&self) -> u64 {
        self.visits.swap(0, std::sync::atomic::Ordering::Relaxed)
    }

    /// The last record taken.
    pub(crate) const fn head(&self) -> Option<Head> {
        self.head
    }

    /// Takes the next record of the active chain, checked against the head: its sequence
    /// number follows, its `prev` is the head's hash, its stored hash is its own, its generation
    /// is the head's unless it starts one, and a fill follows its outcome or another fill of a
    /// lower order id.
    pub(crate) fn apply(
        &mut self,
        record: &fbx_journal::Record,
        stored: &[u8],
    ) -> Result<(), Break> {
        let position = record.position;
        let bad = |why: &str| Break::record(position, why);
        let hash = record.hash().map_err(|e| bad(&e.to_string()))?;
        if hash.as_bytes().as_slice() != stored {
            return Err(bad("its stored hash is not its own"));
        }
        let expected = self
            .head
            .map_or(Some(1), |h| h.position.seq().checked_add(1));
        if Some(position.seq()) != expected {
            return Err(bad("its sequence number does not follow the head"));
        }
        let starts = matches!(
            record.body,
            Body::Launch { .. } | Body::FormatUpgrade { .. } | Body::RegionLossRecovery { .. }
        );
        if let Some(h) = self.head {
            if record.prev != h.hash {
                return Err(bad("its prev is not the head's hash"));
            }
            if !starts && position.generation() != h.position.generation() {
                return Err(bad("its generation is not the head's"));
            }
        }
        if starts {
            self.generations
                .push((position.seq(), position.generation()));
        }
        let at = At {
            seq: position.seq(),
            generation: position.generation(),
            time: record.time,
        };
        let fill = matches!(record.body, Body::Fill { .. });
        let run = if fill { self.run } else { None };
        if fill && run.is_none() {
            return Err(bad("a fill that does not follow its outcome"));
        }
        let filled = match &record.body {
            Body::Fill { order, .. } => Some(*order),
            _ => None,
        };
        if let (Some(order), Some(last)) = (filled, self.last_fill)
            && order <= last
        {
            return Err(bad("two fills of one outcome out of ascending order id"));
        }
        self.take(record, at, run).map_err(|why| bad(&why))?;
        self.last_fill = filled;
        if !matches!(record.body, Body::Outcome { .. } | Body::Fill { .. }) {
            self.run = None;
        }
        self.head = Some(Head { position, hash });
        Ok(())
    }

    fn owned(&self, id: u64, account: Option<AccountId>, seq: u64) -> Result<(), String> {
        match self.orders.get(&id) {
            Some(o) if Some(o.account) == account && o.entry.seq < seq => Ok(()),
            _ => Err(format!("it names order {id}, which is not its account's")),
        }
    }

    fn push(&mut self, id: u64, at: At, ev: Ev, fill: Option<&FillRec>) {
        let Some(o) = self.orders.get_mut(&id) else {
            return;
        };
        o.events.push((at, ev));
        if let Ev::Fill(i) = ev {
            o.fills.push(i);
        }
        let mut fold = std::mem::replace(&mut o.fold, Fold::new(o.entry));
        let was_open = fold.status == "open";
        fold.step(o, at, ev);
        if let Some(f) = fill {
            fold.fill(o, at, f);
        }
        let ends = was_open && fold.status != "open";
        o.fold = fold;
        let (account, index) = (o.account, o.index);
        if ends && let Some(rec) = self.accounts.get_mut(&account) {
            rec.end(index, at.seq);
        }
    }

    fn account(&mut self, account: Option<AccountId>) -> Result<&mut AccountRec, String> {
        let account = account.ok_or_else(|| "an order record with no account".to_owned())?;
        Ok(self.accounts.entry(account).or_default())
    }

    fn add_order(&mut self, rec: OrderRec) -> Result<(), String> {
        let (at, client_id) = (rec.entry, rec.client_id);
        let index =
            self.account(Some(rec.account))?
                .add(Entry::Order(at.seq), at, client_id, false);
        self.orders.insert(at.seq, OrderRec { index, ..rec });
        Ok(())
    }

    fn take(
        &mut self,
        record: &fbx_journal::Record,
        at: At,
        run: Option<(At, Position)>,
    ) -> Result<(), String> {
        if self.take_entry(record, at)? || self.take_change(record, at, run)? {
            return Ok(());
        }
        self.take_market(&record.body, at);
        Ok(())
    }

    fn take_entry(&mut self, record: &fbx_journal::Record, at: At) -> Result<bool, String> {
        let account = record.account;
        match &record.body {
            Body::OrderAccepted {
                client_id,
                side,
                price,
                lots,
                tif,
                ..
            } => {
                let owner = account.ok_or_else(|| "an order with no account".to_owned())?;
                self.add_order(OrderRec {
                    entry: at,
                    account: owner,
                    client_id: *client_id,
                    side: *side,
                    tif: *tif,
                    price: price.ticks(),
                    lots: lots.get(),
                    replaces: None,
                    events: Vec::new(),
                    index: 0,
                    fills: Vec::new(),
                    fold: Fold::new(at),
                })?;
            }
            Body::OrderRejected {
                client_id,
                side,
                price,
                lots,
                tif,
                reason,
                ..
            } => {
                let rejection = Rejection {
                    at,
                    client_id: *client_id,
                    side: *side,
                    tif: *tif,
                    price: price.ticks(),
                    lots: lots.get(),
                    reason: reject_name(*reason),
                };
                let client_id = rejection.client_id;
                self.account(account)?
                    .add(Entry::Rejected(rejection), at, client_id, true);
            }
            Body::OrderReplaced {
                order,
                price,
                lots,
                queued_at,
                ..
            } => {
                self.owned(*order, account, at.seq)?;
                let (owner, client_id, side, tif) = self
                    .orders
                    .get(order)
                    .map(|o| (o.account, o.client_id, o.side, o.tif))
                    .ok_or_else(|| "a replacement of no order".to_owned())?;
                self.push(
                    *order,
                    at,
                    Ev::Replaced {
                        price: price.ticks(),
                        lots: lots.get(),
                        queued_at: *queued_at,
                    },
                    None,
                );
                self.add_order(OrderRec {
                    entry: at,
                    account: owner,
                    client_id,
                    side,
                    tif,
                    price: price.ticks(),
                    lots: lots.get(),
                    replaces: Some(*order),
                    events: Vec::new(),
                    index: 0,
                    fills: Vec::new(),
                    fold: Fold::new(at),
                })?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn take_change(
        &mut self,
        record: &fbx_journal::Record,
        at: At,
        run: Option<(At, Position)>,
    ) -> Result<bool, String> {
        let account = record.account;
        let (order, ev) = match &record.body {
            Body::OrderModified {
                order,
                lots,
                queued_at,
            } => (
                *order,
                Ev::Modified {
                    lots: lots.get(),
                    queued_at: *queued_at,
                },
            ),
            Body::OrderCancelled { order, queued_at } => (
                *order,
                Ev::Cancelled {
                    queued_at: *queued_at,
                    all: false,
                },
            ),
            Body::OrderExpired { order } => (*order, Ev::Expired),
            Body::FeeReleased { order, released } => (*order, Ev::FeeReleased(*released)),
            Body::RequestQueued { order, request } => (
                *order,
                Ev::Queued {
                    request: Req::of(*request),
                    all: false,
                },
            ),
            Body::RequestRefused {
                order,
                request,
                reason,
                queued_at,
                ..
            } => {
                if *reason == Reject::UnknownOrder {
                    return Ok(true);
                }
                (
                    *order,
                    Ev::Refused {
                        request: Req::of(*request),
                        reason: reject_name(*reason),
                        queued_at: *queued_at,
                    },
                )
            }
            Body::CancelAll { cancelled, queued } => {
                self.take_cancel_all(account, at, cancelled, queued)?;
                return Ok(true);
            }
            Body::Fill {
                order,
                lots,
                price,
                fee,
            } => {
                self.owned(*order, account, at.seq)?;
                let (outcome, batch) = run.ok_or_else(|| "a fill with no outcome".to_owned())?;
                let fill = FillRec {
                    at,
                    order: *order,
                    lots: lots.get(),
                    price: price.ticks(),
                    fee: *fee,
                    outcome,
                    batch,
                };
                let index = self.account(account)?.add_fill(fill);
                self.push(*order, at, Ev::Fill(index), Some(&fill));
                return Ok(true);
            }
            _ => return Ok(false),
        };
        self.owned(order, account, at.seq)?;
        self.push(order, at, ev, None);
        Ok(true)
    }

    fn take_cancel_all(
        &mut self,
        account: Option<AccountId>,
        at: At,
        cancelled: &[u64],
        queued: &[u64],
    ) -> Result<(), String> {
        for id in cancelled {
            self.owned(*id, account, at.seq)?;
            self.push(
                *id,
                at,
                Ev::Cancelled {
                    queued_at: None,
                    all: true,
                },
                None,
            );
        }
        for id in queued {
            self.owned(*id, account, at.seq)?;
            self.push(
                *id,
                at,
                Ev::Queued {
                    request: Req::Cancel,
                    all: true,
                },
                None,
            );
        }
        Ok(())
    }

    fn take_market(&mut self, body: &Body, at: At) {
        match body {
            Body::Seal { scheduled, .. } => self.seals.push(SealRec {
                at,
                scheduled: *scheduled,
            }),
            Body::Outcome { batch, outcome, .. } => {
                let result = match outcome {
                    RecordedOutcome::Clear { .. } => "clear",
                    RecordedOutcome::NoTrade => "no_trade",
                    RecordedOutcome::Hold(_) => "hold",
                };
                self.outcomes.insert(batch.seq(), OutcomeRec { at, result });
                self.run = Some((at, *batch));
            }
            Body::SealSkipped { scheduled, reason } => self.skipped.push(SkipRec {
                at,
                scheduled: *scheduled,
                reason: skip_name(*reason),
            }),
            Body::RegionLossRecovery { parent, orphaned } => self.recoveries.push(Recovery {
                seq: at.seq,
                parent: parent.position,
                orphaned: orphaned.iter().map(|k| k.generation()).collect(),
            }),
            _ => {}
        }
    }

    /// The generation of the active chain at `seq`, if `seq` is at or before the head.
    pub(crate) fn generation_at(&self, seq: u64) -> Option<Generation> {
        let head = self.head?;
        if seq == 0 || seq > head.position.seq() {
            return None;
        }
        self.generations
            .iter()
            .rev()
            .find(|(first, _)| *first <= seq)
            .map(|(_, g)| *g)
    }

    /// The recovery that orphaned `p`, with its parent: the newest recovery whose parent `p`
    /// is past, in the parent's generation or one of the orphaned segments'.
    fn orphaned_by(&self, p: Position) -> Option<(Position, Position)> {
        let generations = &self.generations;
        self.recoveries
            .iter()
            .rev()
            .find(|r| {
                p.seq() > r.parent.seq()
                    && (r.parent.generation() == p.generation()
                        || r.orphaned.contains(&p.generation()))
            })
            .map(|r| {
                let generation = generations
                    .iter()
                    .find(|(first, _)| *first == r.seq)
                    .map_or(Generation::new(0), |(_, g)| *g);
                (Position::new(generation, r.seq), r.parent)
            })
    }

    fn seal_after(&self, seq: u64) -> Option<SealRec> {
        let i = self.seals.partition_point(|s| s.at.seq <= seq);
        self.seals.get(i).copied()
    }

    fn newest_seal(&self, p: u64) -> Option<SealRec> {
        let i = self.seals.partition_point(|s| s.at.seq <= p);
        i.checked_sub(1).and_then(|i| self.seals.get(i)).copied()
    }

    fn outcome_by(&self, seal: u64, p: u64) -> Option<OutcomeRec> {
        self.outcomes.get(&seal).filter(|o| o.at.seq <= p).copied()
    }

    /// Whether `id` is `account`'s accepted order at `p`.
    pub(crate) fn owns(&self, account: AccountId, id: u64, p: u64) -> bool {
        self.orders
            .get(&id)
            .is_some_and(|o| o.account == account && o.entry.seq <= p)
    }

    fn fill_json(&self, f: &FillRec) -> Value {
        let order = self.orders.get(&f.order);
        let joining = order.and_then(|o| self.seal_after(o.entry.seq));
        let liquidity = if joining.is_some_and(|j| j.at.seq == f.batch.seq()) {
            "aggressive"
        } else {
            "passive"
        };
        let quote = u128::from(f.price).saturating_mul(u128::from(f.lots));
        json!({
            "id": at_json(f.at),
            "order": f.order,
            "market": "BTC/USDT",
            "side": order.map(|o| side_name(o.side)),
            "batch": position_json(f.batch),
            "outcome": at_json(f.outcome),
            "price": f.price,
            "lots": f.lots,
            "quote": quote.to_string(),
            "fee": f.fee.to_string(),
            "liquidity": liquidity,
            "time": time_text(f.outcome.time),
        })
    }

    /// One order as of `p`, with or without its nested lists; `seals_at` is the market's
    /// estimate of the next seal.
    pub(crate) fn order_json(
        &self,
        id: u64,
        p: u64,
        nested: bool,
        seals_at: Option<UtcMicros>,
    ) -> Option<Value> {
        let o = self.orders.get(&id).filter(|o| o.entry.seq <= p)?;
        let account = self.accounts.get(&o.account);
        let newest = o.events.last().map_or(o.entry.seq, |(at, _)| at.seq);
        let folded;
        let fold = if p >= newest {
            &o.fold
        } else {
            let mut fold = Fold::new(o.entry);
            for (at, ev) in o.events.iter().take_while(|(at, _)| at.seq <= p) {
                self.visit();
                fold.step(o, *at, *ev);
                if let Ev::Fill(i) = ev
                    && let Some(f) = account.and_then(|a| a.fills.get(*i))
                {
                    fold.fill(o, *at, f);
                }
            }
            folded = fold;
            &folded
        };
        let remaining = o.lots.saturating_sub(fold.cut).saturating_sub(fold.filled);
        let joining = self.seal_after(o.entry.seq).filter(|j| j.at.seq <= p);
        let joined_out = joining.is_some_and(|j| self.outcome_by(j.at.seq, p).is_some());
        let open = fold.status == "open";
        let fee_reserved = if open && o.side == Side::Buy && !joined_out {
            u128::from(self.fee)
        } else {
            0
        };
        let phase = if open {
            self.phase_json(o.entry.seq, p, seals_at)
        } else {
            Value::Null
        };
        let mut view = json!({
            "id": id,
            "client_id": o.client_id,
            "market": "BTC/USDT",
            "side": side_name(o.side),
            "price": o.price,
            "lots": o.lots,
            "tif": tif_name(o.tif),
            "entered_at": time_text(o.entry.time),
            "entered_position": at_json(o.entry),
            "status": fold.status,
            "phase": phase,
            "priority_batch": joining.map(|j| at_json(j.at)),
            "seq": o.entry.seq,
            "cut_lots": fold.cut,
            "filled_lots": fold.filled,
            "remaining_lots": remaining,
            "filled_quote": fold.quote.to_string(),
            "avg_price": average(fold.quote, u128::from(fold.filled)),
            "fees_paid": fold.fees.to_string(),
            "fee_reserved": fee_reserved.to_string(),
            "fee_released": fold.released.to_string(),
            "replaces": o.replaces,
            "replaced_by": fold.replaced_by,
            "ended": fold.ended.map(|(at, by)| json!({"position": at_json(at), "time": time_text(at.time), "by": by})),
            "updated_at": time_text(fold.updated.time),
            "updated_position": at_json(fold.updated),
        });
        if let Value::Object(map) = &mut view {
            map.insert(
                "request_count".to_owned(),
                json!(u64::try_from(fold.requests.len()).unwrap_or(u64::MAX)),
            );
            map.insert("fill_count".to_owned(), json!(fold.fill_count));
            if nested {
                let cap = nested_cap();
                let fills: Vec<Value> = o
                    .fills
                    .iter()
                    .filter_map(|i| account.and_then(|a| a.fills.get(*i)))
                    .take_while(|f| f.at.seq <= p)
                    .take(cap)
                    .map(|f| {
                        self.visit();
                        self.fill_json(f)
                    })
                    .collect();
                let more = u64::try_from(cap).is_ok_and(|c| fold.fill_count > c);
                map.insert(
                    "requests".to_owned(),
                    Value::Array(fold.requests.iter().take(cap).cloned().collect()),
                );
                map.insert("fills".to_owned(), Value::Array(fills));
                map.insert(
                    "fills_more".to_owned(),
                    if more {
                        json!(format!("/v1/fills?order={id}"))
                    } else {
                        Value::Null
                    },
                );
            }
        }
        Some(view)
    }

    fn phase_json(&self, entry: u64, p: u64, seals_at: Option<UtcMicros>) -> Value {
        match self.newest_seal(p) {
            Some(s) if s.at.seq > entry && self.outcome_by(s.at.seq, p).is_none() => {
                json!({"state": "sealed", "batch": at_json(s.at)})
            }
            _ => json!({"state": "unsealed", "seals_at": seals_at.map(time_text)}),
        }
    }

    fn rejection_json(r: &Rejection) -> Value {
        json!({
            "id": Value::Null,
            "rejection": at_json(r.at),
            "client_id": r.client_id,
            "market": "BTC/USDT",
            "side": side_name(r.side),
            "price": r.price,
            "requested_lots": r.lots,
            "tif": tif_name(r.tif),
            "reason": r.reason,
            "entered_at": time_text(r.at.time),
            "status": "rejected",
        })
    }

    /// The account's orders and rejected placements as of `p`, oldest first, after `after`,
    /// filtered; up to `limit`, with whether more follow.
    pub(crate) fn orders_page(
        &self,
        account: AccountId,
        p: u64,
        q: &OrderQuery,
        seals_at: Option<UtcMicros>,
    ) -> (Vec<Value>, Option<u64>) {
        let Some(rec) = self.accounts.get(&account) else {
            return (Vec::new(), None);
        };
        let (lo, hi) = rec.bounds(p, q);
        let candidates: Box<dyn Iterator<Item = usize> + '_> = if let Some(c) = q.client_id {
            let list = rec.by_client.get(&c).map_or(&[][..], Vec::as_slice);
            let from = list.partition_point(|i| *i < lo);
            Box::new(
                list.get(from..)
                    .unwrap_or_default()
                    .iter()
                    .copied()
                    .take_while(move |i| *i < hi),
            )
        } else {
            match q.status {
                StatusFilter::All => Box::new(lo..hi),
                StatusFilter::Open => {
                    let mut late: Vec<usize> = rec
                        .ended
                        .iter()
                        .rev()
                        .take_while(|(end, _)| *end > p)
                        .inspect(|_| self.visit())
                        .map(|(_, i)| *i)
                        .filter(|i| (lo..hi).contains(i))
                        .collect();
                    late.sort_unstable();
                    Box::new(merged(rec.open.range(lo..hi).copied(), late.into_iter()))
                }
                StatusFilter::Closed => Box::new(rec.closed.range(lo..hi).copied()),
            }
        };
        let mut out = Vec::new();
        let mut last = None;
        for index in candidates {
            self.visit();
            let (Some(entry), Some(seq)) = (rec.entries.get(index), rec.seqs.get(index).copied())
            else {
                continue;
            };
            if seq > p || q.after.is_some_and(|a| seq <= a) {
                continue;
            }
            let (view, client_id, time) = match entry {
                Entry::Order(id) => {
                    let Some(view) = self.order_json(*id, p, false, seals_at) else {
                        continue;
                    };
                    let Some(o) = self.orders.get(id) else {
                        continue;
                    };
                    (view, o.client_id, o.entry.time)
                }
                Entry::Rejected(r) => (Self::rejection_json(r), r.client_id, r.at.time),
            };
            let status = view["status"].as_str().unwrap_or_default();
            let wanted = match q.status {
                StatusFilter::All => true,
                StatusFilter::Open => status == "open",
                StatusFilter::Closed => status != "open",
            };
            if !wanted
                || q.client_id.is_some_and(|c| c != client_id)
                || q.start.is_some_and(|s| time.get() < s)
                || q.end.is_some_and(|e| time.get() >= e)
            {
                continue;
            }
            if out.len() >= q.limit {
                return (out, last);
            }
            out.push(view);
            last = Some(seq);
        }
        (out, None)
    }

    /// The account's fills as of `p`, oldest first, after `after`, filtered; up to `limit`, with
    /// the last entry's sequence number when more follow.
    pub(crate) fn fills_page(
        &self,
        account: AccountId,
        p: u64,
        q: &FillQuery,
    ) -> (Vec<Value>, Option<u64>) {
        let Some(rec) = self.accounts.get(&account) else {
            return (Vec::new(), None);
        };
        let (lo, hi) = rec.fill_bounds(p, q);
        let candidates: Box<dyn Iterator<Item = usize> + '_> = match q.order {
            Some(id) => {
                let list = self
                    .orders
                    .get(&id)
                    .filter(|o| o.account == account)
                    .map_or(&[][..], |o| o.fills.as_slice());
                let from = list.partition_point(|i| *i < lo);
                Box::new(
                    list.get(from..)
                        .unwrap_or_default()
                        .iter()
                        .copied()
                        .take_while(move |i| *i < hi),
                )
            }
            None => Box::new(lo..hi),
        };
        let mut out = Vec::new();
        let mut last = None;
        for index in candidates {
            self.visit();
            let Some(f) = rec.fills.get(index) else {
                continue;
            };
            if f.at.seq > p
                || q.after.is_some_and(|a| f.at.seq <= a)
                || q.order.is_some_and(|o| o != f.order)
                || q.start.is_some_and(|s| f.outcome.time.get() < s)
                || q.end.is_some_and(|e| f.outcome.time.get() >= e)
            {
                continue;
            }
            if out.len() >= q.limit {
                return (out, last);
            }
            out.push(self.fill_json(f));
            last = Some(f.at.seq);
        }
        (out, None)
    }

    /// The seal fields of `GET /v1/markets` as of `p` (spec 1r section 3).
    pub(crate) fn seal_records(&self, p: u64) -> Value {
        let last_seal = self.newest_seal(p);
        let last_outcome = self
            .outcomes
            .values()
            .filter(|o| o.at.seq <= p)
            .max_by_key(|o| o.at.seq)
            .copied();
        let awaiting = last_seal.filter(|s| self.outcome_by(s.at.seq, p).is_none());
        let since = last_seal.map_or(0, |s| s.at.seq);
        let skipped: Vec<Value> = self
            .skipped
            .iter()
            .rev()
            .filter(|s| s.at.seq <= p && s.at.seq > since)
            .take(100)
            .map(|s| {
                json!({"position": at_json(s.at), "scheduled": time_text(s.scheduled), "reason": s.reason})
            })
            .collect();
        let outcome_batch = |o: OutcomeRec| {
            self.outcomes
                .iter()
                .find(|(_, v)| v.at.seq == o.at.seq)
                .and_then(|(seal, _)| self.seals.iter().find(|s| s.at.seq == *seal))
                .map(|s| at_json(s.at))
        };
        json!({
            "awaiting": awaiting.map(|s| at_json(s.at)),
            "last_seal": last_seal.map(|s| json!({"batch": at_json(s.at), "scheduled": time_text(s.scheduled), "time": time_text(s.at.time)})),
            "last_outcome": last_outcome.map(|o| json!({"batch": outcome_batch(o), "position": at_json(o.at), "result": o.result, "time": time_text(o.at.time)})),
            "skipped": skipped,
        })
    }
}

/// An order's records folded by spec 1r section 1, up to the as-of position.
#[derive(Debug, Clone)]
struct Fold {
    cut: u64,
    filled: u64,
    quote: u128,
    fees: u128,
    released: u128,
    status: &'static str,
    ended: Option<(At, &'static str)>,
    replaced_by: Option<u64>,
    requests: Vec<Value>,
    from_all: Vec<u64>,
    fill_count: u64,
    updated: At,
}

/// A modify's price, lots and expected size, or none for a cancel.
type Terms = Option<(u64, u64, Option<u64>)>;

const fn terms_of(request: Req) -> (&'static str, Terms) {
    match request {
        Req::Cancel => ("cancel", None),
        Req::Modify {
            price,
            lots,
            expected,
        } => ("modify", Some((price, lots, expected))),
    }
}

impl Fold {
    const fn new(entry: At) -> Self {
        Self {
            cut: 0,
            filled: 0,
            quote: 0,
            fees: 0,
            released: 0,
            status: "open",
            ended: None,
            replaced_by: None,
            requests: Vec::new(),
            from_all: Vec::new(),
            fill_count: 0,
            updated: entry,
        }
    }

    fn step(&mut self, o: &OrderRec, at: At, ev: Ev) {
        self.updated = at;
        match ev {
            Ev::Modified { lots, queued_at } => {
                let remaining = o.lots.saturating_sub(self.cut).saturating_sub(self.filled);
                self.cut = self.cut.saturating_add(remaining.saturating_sub(lots));
                let terms = Some((o.price, lots, None));
                resolve_or_push(
                    &mut self.requests,
                    queued_at,
                    at,
                    ("modify", terms),
                    "applied",
                    None,
                );
            }
            Ev::Replaced {
                price,
                lots,
                queued_at,
            } => {
                self.status = "replaced";
                self.replaced_by = Some(at.seq);
                self.ended = Some((at, "replace"));
                let terms = Some((price, lots, None));
                resolve_or_push(
                    &mut self.requests,
                    queued_at,
                    at,
                    ("modify", terms),
                    "applied",
                    None,
                );
            }
            Ev::Cancelled { queued_at, all } => {
                self.status = "cancelled";
                let by = if all || queued_at.is_some_and(|q| self.from_all.contains(&q)) {
                    "cancel_all"
                } else {
                    "cancel"
                };
                self.ended = Some((at, by));
                resolve_or_push(
                    &mut self.requests,
                    queued_at,
                    at,
                    ("cancel", None),
                    "applied",
                    None,
                );
            }
            Ev::Expired => {
                self.status = "expired";
                self.ended = Some((at, "expiry"));
            }
            Ev::Fill(_) => {}
            Ev::FeeReleased(x) => self.released = self.released.saturating_add(u128::from(x)),
            Ev::Queued { request, all } => {
                if all {
                    self.from_all.push(at.seq);
                }
                let (kind, terms) = terms_of(request);
                self.requests
                    .push(request_json(at, kind, terms, "queued", None, None));
            }
            Ev::Refused {
                request,
                reason,
                queued_at,
            } => {
                let shown = terms_of(request);
                resolve_or_push(
                    &mut self.requests,
                    queued_at,
                    at,
                    shown,
                    "refused",
                    Some(reason),
                );
            }
        }
    }

    fn fill(&mut self, o: &OrderRec, at: At, f: &FillRec) {
        self.filled = self.filled.saturating_add(f.lots);
        self.quote = self
            .quote
            .saturating_add(u128::from(f.price).saturating_mul(u128::from(f.lots)));
        self.fees = self.fees.saturating_add(u128::from(f.fee));
        self.fill_count = self.fill_count.saturating_add(1);
        if o.lots.saturating_sub(self.cut).saturating_sub(self.filled) == 0 {
            self.status = "filled";
            self.ended = Some((at, "fill"));
        }
    }
}

fn request_json(
    at: At,
    kind: &str,
    terms: Terms,
    state: &str,
    reason: Option<&str>,
    queued_at: Option<u64>,
) -> Value {
    let mut v = json!({
        "kind": kind,
        "position": at_json(at),
        "state": state,
        "reason": reason,
        "queued_at": queued_at,
        "resolved_position": Value::Null,
    });
    if let (Some((price, lots, expected)), Value::Object(map)) = (terms, &mut v) {
        map.insert(
            "terms".to_owned(),
            json!({"price": price, "lots": lots, "expected": expected}),
        );
        if expected.is_none() {
            map.insert("terms_missing".to_owned(), json!(["expected"]));
            map.insert(
                "terms_missing_reason".to_owned(),
                json!("not journaled for an immediate modify"),
            );
        }
    }
    v
}

fn resolve_or_push(
    requests: &mut Vec<Value>,
    queued_at: Option<u64>,
    at: At,
    (kind, terms): (&str, Terms),
    state: &str,
    reason: Option<&str>,
) {
    if let Some(q) = queued_at
        && let Some(r) = requests
            .iter_mut()
            .find(|r| r["position"]["seq"].as_u64() == Some(q) && r["state"] == "queued")
    {
        r["state"] = json!(state);
        r["reason"] = json!(reason);
        r["queued_at"] = json!(q);
        r["resolved_position"] = at_json(at);
        return;
    }
    let mut pushed = request_json(at, kind, terms, state, reason, queued_at);
    pushed["resolved_position"] = at_json(at);
    requests.push(pushed);
}

const fn skip_name(reason: fbx_journal::SkipReason) -> &'static str {
    match reason {
        fbx_journal::SkipReason::Clock => "clock",
        fbx_journal::SkipReason::Records => "records",
        fbx_journal::SkipReason::Outcome => "outcome",
        fbx_journal::SkipReason::Late => "late",
        fbx_journal::SkipReason::Restart => "restart",
    }
}

/// The `status` filter of `GET /v1/orders`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StatusFilter {
    All,
    Open,
    Closed,
}

/// A traversal's filters and position for the order list.
#[derive(Debug, Clone)]
pub(crate) struct OrderQuery {
    pub status: StatusFilter,
    pub client_id: Option<u64>,
    pub start: Option<u64>,
    pub end: Option<u64>,
    pub limit: usize,
    pub after: Option<u64>,
}

/// A traversal's filters and position for the fill list.
#[derive(Debug, Clone)]
pub(crate) struct FillQuery {
    pub order: Option<u64>,
    pub start: Option<u64>,
    pub end: Option<u64>,
    pub limit: usize,
    pub after: Option<u64>,
}

const TOKEN_POSITION: usize = 24;
const TOKEN_CURSOR: usize = 81;
const CURSOR_VERSION: u8 = 1;

fn position_bytes(p: Position) -> [u8; TOKEN_POSITION] {
    let mut out = [0_u8; TOKEN_POSITION];
    let (g, s) = out.split_at_mut(16);
    g.copy_from_slice(&p.generation().get().to_be_bytes());
    s.copy_from_slice(&p.seq().to_be_bytes());
    out
}

fn position_from(bytes: &[u8]) -> Option<Position> {
    let generation = u128::from_be_bytes(bytes.get(..16)?.try_into().ok()?);
    let seq = u64::from_be_bytes(bytes.get(16..TOKEN_POSITION)?.try_into().ok()?);
    Some(Position::new(Generation::new(generation), seq))
}

fn base64url(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn unbase64url(text: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(text)
        .ok()
}

/// A position token: base64url, without padding, of the generation and sequence number.
pub(crate) fn position_token(p: Position) -> String {
    base64url(&position_bytes(p))
}

/// Reads a position token; `None` if it is not one.
pub(crate) fn read_position_token(text: &str) -> Option<Position> {
    let bytes = unbase64url(text)?;
    if bytes.len() != TOKEN_POSITION || base64url(&bytes) != text {
        return None;
    }
    position_from(&bytes)
}

/// The SHA-256 of a traversal's filters, `name=value` joined by `&`, in the spec's order.
pub(crate) fn filters_digest(filters: &[(&str, Option<String>)]) -> [u8; 32] {
    let joined = filters
        .iter()
        .filter_map(|(name, value)| value.as_ref().map(|v| format!("{name}={v}")))
        .collect::<Vec<_>>()
        .join("&");
    Sha256::digest(joined.as_bytes()).into()
}

/// A cursor: its version, the as-of position, the last entry's position and the filters' digest.
pub(crate) fn cursor_token(as_of: Position, after: Position, digest: [u8; 32]) -> String {
    let mut bytes = Vec::with_capacity(TOKEN_CURSOR);
    bytes.push(CURSOR_VERSION);
    bytes.extend_from_slice(&position_bytes(as_of));
    bytes.extend_from_slice(&position_bytes(after));
    bytes.extend_from_slice(&digest);
    base64url(&bytes)
}

/// A cursor read back: `None` if it is malformed.
pub(crate) fn read_cursor_token(text: &str) -> Option<(Position, Position, [u8; 32])> {
    let bytes = unbase64url(text)?;
    if bytes.len() != TOKEN_CURSOR
        || bytes.first() != Some(&CURSOR_VERSION)
        || base64url(&bytes) != text
    {
        return None;
    }
    let as_of = position_from(bytes.get(1..25)?)?;
    let after = position_from(bytes.get(25..49)?)?;
    let digest: [u8; 32] = bytes.get(49..TOKEN_CURSOR)?.try_into().ok()?;
    Some((as_of, after, digest))
}

/// How a position fares against the active chain: on it, after the head in the head's
/// generation, orphaned by a recovery, or of a generation neither the chain nor an orphaned part
/// held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Check {
    On,
    Future,
    Generation,
    Orphaned {
        recovery: Position,
        parent: Position,
    },
}

impl Projection {
    /// Checks a position against the active chain as the projection holds it.
    pub(crate) fn check(&self, p: Position) -> Check {
        let Some(head) = self.head else {
            return Check::Future;
        };
        if self.generation_at(p.seq()) == Some(p.generation()) {
            return Check::On;
        }
        if let Some((recovery, parent)) = self.orphaned_by(p) {
            return Check::Orphaned { recovery, parent };
        }
        if p.seq() > head.position.seq() && p.generation() == head.position.generation() {
            return Check::Future;
        }
        Check::Generation
    }
}

/// Where the projection stands: still scanning, serving, or stopped at a break.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ViewState {
    Building,
    Ready,
    Broken(Break),
}

/// The projection shared between its feeder and the routes, with its state and head.
#[derive(Debug)]
pub(crate) struct Views {
    projection: std::sync::RwLock<Projection>,
    state: tokio::sync::watch::Sender<(ViewState, u64)>,
    #[cfg(feature = "test-util")]
    pub holds: Holds,
}

/// Points a test holds the feeder or a read at.
#[cfg(feature = "test-util")]
#[derive(Debug, Default)]
pub(crate) struct Holds {
    /// The follow step, after it has taken a page and before it publishes its state.
    pub follow: std::sync::Mutex<Option<Hold>>,
    /// A read, after it has waited for the head and before it reads the projection.
    pub read: std::sync::Mutex<Option<Hold>>,
}

/// One hold: told when reached, waits to be released.
#[cfg(feature = "test-util")]
#[derive(Debug)]
pub(crate) struct Hold {
    pub held: tokio::sync::oneshot::Sender<()>,
    pub release: tokio::sync::oneshot::Receiver<()>,
}

/// Waits at `slot` if a test set a hold there.
#[cfg(feature = "test-util")]
pub(crate) async fn pause(slot: &std::sync::Mutex<Option<Hold>>) {
    let hold = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    if let Some(Hold { held, release }) = hold {
        let _ = held.send(());
        let _ = release.await;
    }
}

impl Views {
    pub(crate) fn new(fee: u64) -> Self {
        Self {
            projection: std::sync::RwLock::new(Projection::new(fee)),
            state: tokio::sync::watch::channel((ViewState::Building, 0)).0,
            #[cfg(feature = "test-util")]
            holds: Holds::default(),
        }
    }

    pub(crate) fn subscribe(&self) -> tokio::sync::watch::Receiver<(ViewState, u64)> {
        self.state.subscribe()
    }

    pub(crate) fn state(&self) -> ViewState {
        self.state.borrow().0.clone()
    }

    /// Reads the projection under its lock.
    pub(crate) fn read<T>(&self, f: impl FnOnce(&Projection) -> T) -> T {
        let guard = self
            .projection
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f(&guard)
    }

    fn apply_page(&self, rows: &[Row]) -> Result<u64, Break> {
        let mut guard = self
            .projection
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for row in rows {
            if let Err(b) = guard.apply(&row.record, &row.hash) {
                guard.broken = Some(b.clone());
                return Err(b);
            }
        }
        Ok(guard.head().map_or(0, |h| h.position.seq()))
    }

    /// The head an answer reads at: the last one published whole, or why there is none.
    pub(crate) fn serving(&self) -> Result<Position, ViewState> {
        self.read(|v| match (&v.broken, v.served) {
            (Some(b), _) => Err(ViewState::Broken(b.clone())),
            (None, None) => Err(ViewState::Building),
            (None, Some(p)) => Ok(p),
        })
    }

    /// The break of a journal that ends after `head`, before the acknowledged head.
    fn short(&self, head: u64) -> Break {
        let generation = self.read(|v| {
            v.head()
                .map_or(Generation::new(0), |h| h.position.generation())
        });
        Break::record(
            Position::new(generation, head.saturating_add(1)),
            "the journal ends before the acknowledged head",
        )
    }

    #[cfg(feature = "test-util")]
    pub(crate) fn restart_for_test(&self) {
        self.reset();
        self.publish(ViewState::Building, 0);
    }

    fn reset(&self) {
        let mut guard = self
            .projection
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = Projection::new(guard.fee);
    }

    fn publish(&self, state: ViewState, head: u64) {
        {
            let mut guard = self
                .projection
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match &state {
                ViewState::Building => {
                    guard.served = None;
                    guard.broken = None;
                }
                ViewState::Ready => guard.served = guard.head.map(|h| h.position),
                ViewState::Broken(b) => guard.broken = Some(b.clone()),
            }
        }
        self.state.send_replace((state, head));
    }
}

#[derive(Debug)]
struct Row {
    record: fbx_journal::Record,
    hash: Vec<u8>,
}

const PAGE: i64 = 1_000;
const IN_FLIGHT: usize = 32;

async fn page(
    journal: &tokio_postgres::Client,
    after: u64,
    through: u64,
) -> Result<Result<Vec<Row>, Break>, tokio_postgres::Error> {
    let after_i = i64::try_from(after).unwrap_or(i64::MAX);
    let through_i = i64::try_from(through).unwrap_or(i64::MAX);
    let rows = journal
        .query(
            "SELECT seq, generation, line, hash FROM journal WHERE seq > $1 AND seq <= $2 \
             ORDER BY seq LIMIT $3",
            &[&after_i, &through_i, &PAGE],
        )
        .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let seq = u64::try_from(row.get::<_, i64>(0)).unwrap_or(0);
        let generation_bytes: Vec<u8> = row.get(1);
        let generation = <[u8; 16]>::try_from(generation_bytes.as_slice())
            .map_or(Generation::new(0), |b| {
                Generation::new(u128::from_be_bytes(b))
            });
        let at = Position::new(generation, seq);
        let line: String = row.get(2);
        let record = match fbx_journal::Record::parse_line(&line) {
            Ok(r) => r,
            Err(e) => return Ok(Err(Break::record(at, e.to_string()))),
        };
        if record.position != at {
            return Ok(Err(Break::record(
                at,
                "the record's position is not its row's",
            )));
        }
        out.push(Row {
            record,
            hash: row.get(3),
        });
    }
    Ok(Ok(out))
}

#[derive(Debug, Clone, Copy)]
struct Indexed {
    first: u64,
    last: u64,
    generation: Generation,
}

async fn index(
    journal: &tokio_postgres::Client,
    through: u64,
) -> Result<Vec<Indexed>, tokio_postgres::Error> {
    let through = i64::try_from(through).unwrap_or(i64::MAX);
    let rows = journal
        .query(
            "SELECT first, last, generation FROM segment WHERE last <= $1 ORDER BY first",
            &[&through],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|row| {
            let generation_bytes: Vec<u8> = row.get(2);
            Indexed {
                first: u64::try_from(row.get::<_, i64>(0)).unwrap_or(0),
                last: u64::try_from(row.get::<_, i64>(1)).unwrap_or(0),
                generation: <[u8; 16]>::try_from(generation_bytes.as_slice())
                    .map_or(Generation::new(0), |b| {
                        Generation::new(u128::from_be_bytes(b))
                    }),
            }
        })
        .collect())
}

async fn compare(store: fbx_io::SegmentStore, segment: fbx_journal::Segment) -> Option<Break> {
    let key = segment.key();
    let at = Position::new(key.generation(), key.first());
    let broken = |why: &str| {
        Some(Break {
            at,
            segment: Some(key.to_string()),
            why: why.to_owned(),
        })
    };
    match store.get(key).await {
        Ok(Some(bytes)) if bytes == segment.bytes() => None,
        Ok(Some(_)) => broken("the bucket's segment is not the journal's"),
        Ok(None) => broken("the bucket lacks the segment"),
        Err(e) => broken(&format!("the segment cannot be read: {e}")),
    }
}

struct Checker {
    index: Vec<Indexed>,
    next: usize,
    buffer: Vec<fbx_journal::Record>,
    tasks: tokio::task::JoinSet<Option<Break>>,
    failures: Vec<Break>,
    store: fbx_io::SegmentStore,
}

impl Checker {
    fn take(&mut self, record: &fbx_journal::Record) -> Result<(), Break> {
        let seq = record.position.seq();
        while self.index.get(self.next).is_some_and(|s| s.last < seq) {
            self.next = self.next.saturating_add(1);
            self.buffer.clear();
        }
        let Some(segment) = self.index.get(self.next).copied() else {
            return Ok(());
        };
        if seq < segment.first || segment.generation != record.position.generation() {
            self.buffer.clear();
            return Ok(());
        }
        self.buffer.push(record.clone());
        if seq == segment.last {
            let cut = fbx_journal::Segment::cut(&self.buffer)
                .map_err(|e| Break::record(record.position, e.to_string()))?;
            self.buffer.clear();
            self.next = self.next.saturating_add(1);
            self.tasks.spawn(compare(self.store.clone(), cut));
        }
        Ok(())
    }

    /// The earliest of `found` and every segment failure already seen.
    async fn first(&mut self, found: Break) -> Break {
        self.drain(0).await;
        self.failures
            .drain(..)
            .chain(std::iter::once(found))
            .min_by_key(|b| b.at.seq())
            .unwrap_or_else(|| Break::record(Position::new(Generation::new(0), 0), "no break"))
    }

    async fn drain(&mut self, down_to: usize) {
        while self.tasks.len() > down_to {
            match self.tasks.join_next().await {
                Some(Ok(Some(b))) => self.failures.push(b),
                Some(Ok(None)) | None => {}
                Some(Err(e)) => self.failures.push(Break {
                    at: Position::new(Generation::new(0), 0),
                    segment: None,
                    why: e.to_string(),
                }),
            }
        }
    }
}

/// Builds the projection from the whole active chain through the head acknowledged at start,
/// checking each record and each indexed segment against the bucket, then follows the
/// acknowledged head; stops for good at the first break (spec 1r section 2).
pub(crate) async fn feed(
    views: std::sync::Arc<Views>,
    journal: &tokio_postgres::Client,
    mut acknowledged: tokio::sync::watch::Receiver<Option<Position>>,
    store: fbx_io::SegmentStore,
) {
    let target = acknowledged.borrow_and_update().map_or(0, Position::seq);
    let head = loop {
        match rebuild(&views, journal, &store, target).await {
            Ok(Ok(head)) => break head,
            Ok(Err(b)) => return views.publish(ViewState::Broken(b), 0),
            Err(_) => tokio::time::sleep(fbx_budget::ARCHIVE_EVERY).await,
        }
    };
    views.publish(ViewState::Ready, head);
    let mut head = head;
    loop {
        let target = acknowledged.borrow_and_update().map_or(0, Position::seq);
        if target > head {
            match follow(&views, journal, head, target).await {
                Ok(Ok(h)) => {
                    head = h;
                    views.publish(ViewState::Ready, head);
                    continue;
                }
                Ok(Err(b)) => return views.publish(ViewState::Broken(b), head),
                Err(_) => {
                    tokio::time::sleep(fbx_budget::ARCHIVE_EVERY).await;
                    continue;
                }
            }
        }
        if acknowledged.changed().await.is_err() {
            return;
        }
    }
}

async fn rebuild(
    views: &Views,
    journal: &tokio_postgres::Client,
    store: &fbx_io::SegmentStore,
    target: u64,
) -> Result<Result<u64, Break>, tokio_postgres::Error> {
    views.reset();
    let mut checker = Checker {
        index: index(journal, target).await?,
        next: 0,
        buffer: Vec::new(),
        tasks: tokio::task::JoinSet::new(),
        failures: Vec::new(),
        store: store.clone(),
    };
    let mut head = 0;
    while head < target {
        let rows = match page(journal, head, target).await? {
            Ok(rows) => rows,
            Err(b) => return Ok(Err(b)),
        };
        if rows.is_empty() {
            return Ok(Err(checker.first(views.short(head)).await));
        }
        head = match views.apply_page(&rows) {
            Ok(h) => h,
            Err(b) => return Ok(Err(checker.first(b).await)),
        };
        for row in &rows {
            if let Err(b) = checker.take(&row.record) {
                return Ok(Err(checker.first(b).await));
            }
            checker.drain(IN_FLIGHT).await;
        }
    }
    checker.drain(0).await;
    if let Some(first) = checker.failures.into_iter().min_by_key(|b| b.at.seq()) {
        return Ok(Err(first));
    }
    Ok(Ok(head))
}

async fn follow(
    views: &Views,
    journal: &tokio_postgres::Client,
    mut head: u64,
    target: u64,
) -> Result<Result<u64, Break>, tokio_postgres::Error> {
    while head < target {
        let rows = match page(journal, head, target).await? {
            Ok(rows) => rows,
            Err(b) => return Ok(Err(b)),
        };
        if rows.is_empty() {
            return Ok(Err(views.short(head)));
        }
        let applied = views.apply_page(&rows);
        #[cfg(feature = "test-util")]
        pause(&views.holds.follow).await;
        head = match applied {
            Ok(h) => h,
            Err(b) => return Ok(Err(b)),
        };
    }
    Ok(Ok(head))
}

#[cfg(test)]
mod tests {
    use fbx_core::engine::{QueuedRequest, TimeInForce};
    use fbx_core::{AccountId, Lots, Price, Side};
    use fbx_journal::{Body, Chain, Generation, Position, RecordedOutcome, UtcMicros};

    use super::{FillQuery, OrderQuery, Projection, StatusFilter};

    const A: AccountId = AccountId::new(1);
    const B: AccountId = AccountId::new(2);
    const ORDERS: u64 = 2_000;
    const SLACK: u64 = 2;

    struct Fixture {
        projection: Projection,
        chain: Chain,
        time: u64,
        head: Position,
        last_order: u64,
        last_time: u64,
        busy: u64,
    }

    impl Fixture {
        fn write(&mut self, account: Option<AccountId>, body: Body) -> Position {
            self.time = self.time.checked_add(1).expect("a later time");
            let record = self
                .chain
                .append(UtcMicros::new(self.time), account, body)
                .expect("a record");
            let hash = record.hash().expect("a hash");
            self.projection
                .apply(&record, hash.as_bytes())
                .expect("a record of the chain");
            self.head = record.position;
            record.position
        }

        fn place(&mut self, account: AccountId, client_id: u64, lots: u64) -> u64 {
            self.write(
                Some(account),
                Body::OrderAccepted {
                    client_id,
                    side: Side::Buy,
                    price: Price::new(9_900_000),
                    lots: Lots::new(lots),
                    tif: TimeInForce::GoodTillCancelled,
                    reference: Some(Price::new(10_000_000)),
                },
            )
            .seq()
        }

        fn try_write(&mut self, account: Option<AccountId>, body: Body) -> Result<(), String> {
            self.time = self.time.checked_add(1).expect("a later time");
            let record = self
                .chain
                .append(UtcMicros::new(self.time), account, body)
                .expect("a record");
            let hash = record.hash().expect("a hash");
            self.projection
                .apply(&record, hash.as_bytes())
                .map_err(|b| format!("{:?} {}", b.at, b.why))?;
            self.head = record.position;
            Ok(())
        }

        fn queue(&mut self, account: AccountId, order: u64) {
            self.write(
                Some(account),
                Body::RequestQueued {
                    order,
                    request: QueuedRequest::Cancel,
                },
            );
        }

        fn fill(&mut self, order: u64) {
            let batch = self.head;
            self.write(
                None,
                Body::Outcome {
                    batch,
                    outcome: RecordedOutcome::Clear {
                        price: Price::new(9_900_000),
                        volume: Lots::new(1),
                    },
                    curves: vec![(Price::new(9_900_000), Lots::new(1), Lots::new(1))],
                    clock_error_ns: 0,
                },
            );
            self.write(
                Some(B),
                Body::Fill {
                    order,
                    lots: Lots::new(1),
                    price: Price::new(9_900_000),
                    fee: 0,
                },
            );
        }

        fn orders(&self, q: &OrderQuery) -> (usize, u64) {
            self.projection.take_visits();
            let (page, _) = self
                .projection
                .orders_page(A, self.head.seq(), q, None)
                .expect("a page");
            (page.len(), self.projection.take_visits())
        }

        fn fills(&self, account: AccountId, q: &FillQuery) -> (usize, u64) {
            self.projection.take_visits();
            let (page, _) = self
                .projection
                .fills_page(account, self.head.seq(), q)
                .expect("a page");
            (page.len(), self.projection.take_visits())
        }
    }

    fn empty() -> Fixture {
        let (chain, launch) =
            Chain::launch(Generation::new(7), UtcMicros::new(1), 1).expect("a launch");
        let mut projection = Projection::new(4_000);
        let hash = launch.hash().expect("a hash");
        projection
            .apply(&launch, hash.as_bytes())
            .expect("the launch");
        Fixture {
            projection,
            chain,
            time: 1,
            head: launch.position,
            last_order: 0,
            last_time: 0,
            busy: 0,
        }
    }

    fn fixture() -> Fixture {
        let (chain, launch) =
            Chain::launch(Generation::new(7), UtcMicros::new(1), 1).expect("a launch");
        let mut projection = Projection::new(4_000);
        let hash = launch.hash().expect("a hash");
        projection
            .apply(&launch, hash.as_bytes())
            .expect("the launch");
        let mut f = Fixture {
            projection,
            chain,
            time: 1,
            head: launch.position,
            last_order: 0,
            last_time: 0,
            busy: 0,
        };
        for client_id in 1..=ORDERS {
            let id = f.place(A, client_id, 1);
            if client_id < ORDERS {
                f.write(
                    Some(A),
                    Body::OrderCancelled {
                        order: id,
                        queued_at: None,
                    },
                );
            }
            f.last_order = id;
            f.last_time = f.time;
        }
        f.busy = f.place(B, 1, ORDERS);
        for _ in 0..=fbx_budget::HISTORY_PAGE_MAX {
            f.fill(f.busy);
        }
        f
    }

    fn orders(status: StatusFilter) -> OrderQuery {
        OrderQuery {
            status,
            client_id: None,
            start: None,
            end: None,
            limit: 1,
            after: None,
        }
    }

    #[test]
    fn a_page_visits_about_its_limit_and_nested_lists_are_capped() {
        let f = fixture();
        let cases = [
            ("the one open order", orders(StatusFilter::Open), 1),
            ("no filter", orders(StatusFilter::All), 1),
            ("closed", orders(StatusFilter::Closed), 1),
            (
                "the last client id",
                OrderQuery {
                    client_id: Some(ORDERS),
                    ..orders(StatusFilter::All)
                },
                1,
            ),
            (
                "an unused client id",
                OrderQuery {
                    client_id: Some(ORDERS + 1),
                    ..orders(StatusFilter::All)
                },
                0,
            ),
            (
                "from the last order's time",
                OrderQuery {
                    start: Some(f.last_time),
                    ..orders(StatusFilter::All)
                },
                1,
            ),
            (
                "before the first order's time",
                OrderQuery {
                    end: Some(2),
                    ..orders(StatusFilter::All)
                },
                0,
            ),
            (
                "after the next to last order",
                OrderQuery {
                    after: Some(f.last_order - 2),
                    ..orders(StatusFilter::All)
                },
                1,
            ),
        ];
        for (what, q, found) in cases {
            let (len, visits) = f.orders(&q);
            assert_eq!(len, found, "{what}");
            assert!(visits <= 1 + SLACK, "{what}: visited {visits} entries");
        }
        let one = FillQuery {
            order: Some(f.busy),
            start: None,
            end: None,
            limit: 1,
            after: None,
        };
        let (len, visits) = f.fills(B, &one);
        assert_eq!(len, 1, "one fill of the busy order");
        assert!(visits <= 1 + SLACK, "fills: visited {visits}");
        let (len, visits) = f.fills(A, &FillQuery { order: None, ..one });
        assert_eq!(len, 0, "the account with no fills");
        assert!(visits <= SLACK, "no fills: visited {visits}");
        f.projection.take_visits();
        let view = f
            .projection
            .order_json(f.busy, f.head.seq(), true, None)
            .expect("a view")
            .expect("the busy order");
        let visits = f.projection.take_visits();
        let cap = fbx_budget::HISTORY_PAGE_MAX;
        let shown = view["fills"].as_array().map(Vec::len);
        assert_eq!(
            (
                shown,
                view["fill_count"].as_u64(),
                view["fills_more"].as_str()
            ),
            (
                Some(usize::try_from(cap).expect("a length")),
                Some(cap + 1),
                Some(format!("/v1/fills?order={}", f.busy).as_str())
            ),
            "the first fills, the total and where the rest are"
        );
        assert!(visits <= cap + SLACK, "one order: visited {visits}");
        assert_eq!(
            view["filled_lots"].as_u64(),
            Some(cap + 1),
            "the totals count every fill"
        );
    }

    #[test]
    fn an_old_as_of_folds_less_than_one_checkpoint_span() {
        let mut f = empty();
        let order = f.place(B, 1, 1);
        let records = 5 * fbx_budget::FOLD_CHECKPOINT_EVERY;
        let mut as_of = 0;
        for n in 1..=records {
            f.queue(B, order);
            if n == 4 * fbx_budget::FOLD_CHECKPOINT_EVERY - 1 {
                as_of = f.head.seq();
            }
        }
        let span = u64::try_from(fbx_budget::FOLD_CHECKPOINT_EVERY).expect("a span");
        f.projection.take_visits();
        let view = f
            .projection
            .order_json(order, as_of, false, None)
            .expect("a view")
            .expect("the order");
        let visits = f.projection.take_visits();
        assert_eq!(
            view["request_count"].as_u64(),
            Some(span * 4 - 1),
            "the requests as of the old position"
        );
        assert!(visits < span, "one order: folded {visits} records");
        let q = OrderQuery {
            status: StatusFilter::All,
            client_id: None,
            start: None,
            end: None,
            limit: 1,
            after: None,
        };
        let (page, _) = f
            .projection
            .orders_page(B, as_of, &q, None)
            .expect("a page");
        let visits = f.projection.take_visits();
        assert_eq!(page.len(), 1);
        assert!(visits < span + SLACK, "a page: folded {visits} records");
    }

    #[test]
    fn nested_lists_are_capped_at_none_the_cap_and_one_more() {
        let mut f = empty();
        let cap = fbx_budget::HISTORY_PAGE_MAX;
        let lots = cap.checked_mul(2).expect("lots");
        for (client_id, n) in [(1, 0), (2, cap), (3, cap + 1)] {
            let order = f.place(B, client_id, lots);
            for _ in 0..n {
                f.queue(B, order);
                f.fill(order);
            }
            let view = f
                .projection
                .order_json(order, f.head.seq(), true, None)
                .expect("a view")
                .expect("the order");
            let shown = |name: &str| view[name].as_array().map(Vec::len);
            let more = (n > cap).then(|| format!("/v1/fills?order={order}"));
            let expected = usize::try_from(n.min(cap)).expect("a length");
            assert_eq!(
                (
                    shown("fills"),
                    shown("requests"),
                    view["fill_count"].as_u64(),
                    view["request_count"].as_u64(),
                    view["fills_more"].as_str().map(str::to_owned)
                ),
                (Some(expected), Some(expected), Some(n), Some(n), more),
                "an order with {n} fills and {n} requests"
            );
        }
    }

    #[test]
    fn a_quantity_that_does_not_fit_is_a_break() {
        let mut f = empty();
        let order = f.place(B, 1, 1);
        let batch = f.head;
        f.write(
            None,
            Body::Outcome {
                batch,
                outcome: RecordedOutcome::Clear {
                    price: Price::new(9_900_000),
                    volume: Lots::new(2),
                },
                curves: vec![(Price::new(9_900_000), Lots::new(2), Lots::new(2))],
                clock_error_ns: 0,
            },
        );
        let past = f.try_write(
            Some(B),
            Body::Fill {
                order,
                lots: Lots::new(2),
                price: Price::new(9_900_000),
                fee: 0,
            },
        );
        assert!(past.is_err(), "a fill past the order's remaining lots");
        let mut f = empty();
        let order = f.place(B, 1, 2);
        let cut = f.try_write(
            Some(B),
            Body::OrderModified {
                order,
                lots: Lots::new(3),
                queued_at: None,
            },
        );
        assert!(cut.is_err(), "a size cut past the order's remaining lots");
    }
}
