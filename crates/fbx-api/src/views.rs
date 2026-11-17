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
    /// The failing record's position, or the first position of the failing segment; for a
    /// journal that ends early with no known first missing position, the last record taken.
    pub at: Option<Position>,
    /// The failing segment's key, or `None` for a bad record.
    pub segment: Option<String>,
    /// What went wrong, for the log.
    pub why: String,
    /// The acknowledged head, when `at` is the last record taken rather than the failure.
    pub acknowledged: Option<Box<Position>>,
    fails: u64,
}

impl Break {
    pub(crate) fn record(at: Position, why: impl Into<String>) -> Self {
        Self {
            at: Some(at),
            segment: None,
            why: why.into(),
            acknowledged: None,
            fails: at.seq(),
        }
    }

    fn segment(at: Position, key: String, why: impl Into<String>) -> Self {
        Self {
            segment: Some(key),
            ..Self::record(at, why)
        }
    }

    fn unplaced(fails: u64, why: impl Into<String>) -> Self {
        Self {
            at: None,
            segment: None,
            why: why.into(),
            acknowledged: None,
            fails,
        }
    }
}

/// A quantity a read could not compute, which a checked record never yields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Fault(pub &'static str);

const OVER: &str = "a quantity past its integer type";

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
    checkpoints: Vec<Fold>,
}

impl OrderRec {
    /// Whether the order's record at `seq` queued a request, and whether a cancel-all did.
    fn queued(&self, seq: u64) -> Option<bool> {
        self.events
            .binary_search_by_key(&seq, |(at, _)| at.seq)
            .ok()
            .and_then(|i| self.events.get(i))
            .and_then(|(_, ev)| match ev {
                Ev::Queued { all, .. } => Some(*all),
                _ => None,
            })
    }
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
    ends: Vec<Option<u64>>,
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
            self.ends.push(Some(at.seq));
            self.ended.push((at.seq, index));
        } else {
            self.open.insert(index);
            self.ends.push(None);
        }
        index
    }

    fn end(&mut self, index: usize, seq: u64) {
        self.open.remove(&index);
        self.closed.insert(index);
        if let Some(end) = self.ends.get_mut(index) {
            *end = Some(seq);
        }
        self.ended.push((seq, index));
    }

    /// Whether the entry at `index` is open as of `p`, from where it ended.
    fn open_at(&self, index: usize, p: u64) -> bool {
        self.ends
            .get(index)
            .is_some_and(|end| end.is_none_or(|e| e > p))
    }

    fn add_fill(&mut self, fill: FillRec) -> usize {
        if self
            .fills
            .last()
            .is_some_and(|f| f.outcome.time > fill.outcome.time)
        {
            self.fills_fall = true;
        }
        let index = self.fills.len();
        self.fills.push(fill);
        index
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
fn nested_cap() -> Result<usize, Fault> {
    usize::try_from(fbx_budget::HISTORY_PAGE_MAX).map_err(|_too_large| Fault("the list maximum"))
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
    at: Position,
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
    outcome_order: Vec<(u64, u64)>,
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

/// `time` as an answer writes it, or `None` past the year 9999.
pub(crate) fn time_text(time: UtcMicros) -> Option<String> {
    const FORMAT: &[time::format_description::BorrowedFormatItem<'_>] = time::macros::format_description!(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:6]Z"
    );
    i128::from(time.get())
        .checked_mul(1_000)
        .and_then(|n| time::OffsetDateTime::from_unix_timestamp_nanos(n).ok())
        .filter(|t| t.year() <= 9_999)
        .and_then(|t| t.format(FORMAT).ok())
}

/// A record's time as an answer writes it; the journal encodes no time past the year 9999.
fn record_time(time: UtcMicros) -> Result<String, Fault> {
    time_text(time).ok_or(Fault("a record time past the year 9999"))
}

pub(crate) fn position_json(p: Position) -> Value {
    json!({"gen": format!("{:032x}", p.generation().get()), "seq": p.seq()})
}

fn at_json(at: At) -> Value {
    position_json(at.position())
}

/// `quote ÷ lots` in ticks with four places, rounded to nearest, ties to even (spec 1r,
/// "Quantities").
/// It divides before it scales, so it cannot overflow while `quote` is a sum of `lots` parts
/// each priced within a `u64`.
pub(crate) fn average(quote: u128, lots: u64) -> Option<String> {
    let lots = u128::from(lots);
    let whole = quote.checked_div(lots)?;
    let scaled = quote.checked_rem(lots)?.checked_mul(10_000)?;
    let total = whole
        .checked_mul(10_000)?
        .checked_add(scaled.checked_div(lots)?)?;
    let left = scaled.checked_rem(lots)?;
    let half = lots.checked_sub(left)?;
    let up = left > half || (left == half && total.checked_rem(2)? == 1);
    let rounded = if up { total.checked_add(1)? } else { total };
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
            outcome_order: Vec::new(),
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

    fn push(&mut self, id: u64, at: At, ev: Ev, fill: Option<&FillRec>) -> Result<(), String> {
        let Some(o) = self.orders.get_mut(&id) else {
            return Ok(());
        };
        o.events.push((at, ev));
        if let Ev::Fill(i) = ev {
            o.fills.push(i);
        }
        let mut fold = std::mem::replace(&mut o.fold, Fold::new(o.entry, 0));
        let was_open = fold.status == "open";
        fold.step(o, at, ev)?;
        if let Some(f) = fill {
            fold.fill(o, at, f)?;
        }
        let ends = was_open && fold.status != "open";
        if o.events
            .len()
            .checked_rem(fbx_budget::FOLD_CHECKPOINT_EVERY)
            == Some(0)
        {
            o.checkpoints.push(fold.clone());
        }
        o.fold = fold;
        let (account, index) = (o.account, o.index);
        if ends && let Some(rec) = self.accounts.get_mut(&account) {
            rec.end(index, at.seq);
        }
        Ok(())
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
                    fold: Fold::new(at, nested_cap().map_err(|f| f.0.to_owned())?),
                    checkpoints: Vec::new(),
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
                )?;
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
                    fold: Fold::new(at, nested_cap().map_err(|f| f.0.to_owned())?),
                    checkpoints: Vec::new(),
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
                self.push(*order, at, Ev::Fill(index), Some(&fill))?;
                return Ok(true);
            }
            _ => return Ok(false),
        };
        self.owned(order, account, at.seq)?;
        self.push(order, at, ev, None)?;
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
            )?;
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
            )?;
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
                self.outcome_order.push((at.seq, batch.seq()));
                self.run = Some((at, *batch));
            }
            Body::SealSkipped { scheduled, reason } => self.skipped.push(SkipRec {
                at,
                scheduled: *scheduled,
                reason: skip_name(*reason),
            }),
            Body::RegionLossRecovery { parent, orphaned } => self.recoveries.push(Recovery {
                at: at.position(),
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
        self.recoveries
            .iter()
            .rev()
            .find(|r| {
                p.seq() > r.parent.seq()
                    && (r.parent.generation() == p.generation()
                        || r.orphaned.contains(&p.generation()))
            })
            .map(|r| (r.at, r.parent))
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

    fn fill_json(&self, f: &FillRec) -> Result<Value, Fault> {
        let order = self.orders.get(&f.order);
        let joining = order.and_then(|o| self.seal_after(o.entry.seq));
        let liquidity = if joining.is_some_and(|j| j.at.seq == f.batch.seq()) {
            "aggressive"
        } else {
            "passive"
        };
        let quote = u128::from(f.price)
            .checked_mul(u128::from(f.lots))
            .ok_or(Fault(OVER))?;
        Ok(json!({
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
            "time": record_time(f.outcome.time)?,
        }))
    }

    /// The fold of `o` as of `p` when `p` is before its newest record: from the newest kept
    /// fold at or before `p`, folding fewer than `FOLD_CHECKPOINT_EVERY` records.
    fn fold_at(&self, o: &OrderRec, p: u64) -> Result<Option<Fold>, Fault> {
        let n = o.events.partition_point(|(at, _)| at.seq <= p);
        if n == o.events.len() {
            return Ok(None);
        }
        let span = fbx_budget::FOLD_CHECKPOINT_EVERY;
        let kept = n.checked_div(span).ok_or(Fault("the checkpoint span"))?;
        let (mut fold, from) = match kept.checked_sub(1) {
            None => (Fold::new(o.entry, nested_cap()?), 0),
            Some(i) => (
                o.checkpoints.get(i).cloned().ok_or(Fault("a kept fold"))?,
                kept.checked_mul(span).ok_or(Fault(OVER))?,
            ),
        };
        let account = self.accounts.get(&o.account);
        for (at, ev) in o.events.get(from..n).ok_or(Fault("the order's records"))? {
            self.visit();
            fold.step(o, *at, *ev).map_err(Fault)?;
            if let Ev::Fill(i) = ev
                && let Some(f) = account.and_then(|a| a.fills.get(*i))
            {
                fold.fill(o, *at, f).map_err(Fault)?;
            }
        }
        Ok(Some(fold))
    }

    fn nested_json(
        &self,
        o: &OrderRec,
        fold: &Fold,
        p: u64,
        map: &mut serde_json::Map<String, Value>,
    ) -> Result<(), Fault> {
        let cap = nested_cap()?;
        let account = self.accounts.get(&o.account);
        let fills = o
            .fills
            .iter()
            .filter_map(|i| account.and_then(|a| a.fills.get(*i)))
            .take_while(|f| f.at.seq <= p)
            .take(cap)
            .map(|f| {
                self.visit();
                self.fill_json(f)
            })
            .collect::<Result<Vec<Value>, Fault>>()?;
        let more = fold.fill_count > u64::try_from(cap).map_err(|_too_large| Fault(OVER))?;
        map.insert(
            "requests".to_owned(),
            Value::Array(fold.requests.iter().take(cap).cloned().collect()),
        );
        map.insert("fills".to_owned(), Value::Array(fills));
        map.insert(
            "fills_more".to_owned(),
            if more {
                json!(format!("/v1/fills?order={}", o.entry.seq))
            } else {
                Value::Null
            },
        );
        Ok(())
    }

    /// One order as of `p`, with or without its nested lists; `seals_at` is the market's
    /// estimate of the next seal.
    pub(crate) fn order_json(
        &self,
        id: u64,
        p: u64,
        nested: bool,
        seals_at: Option<UtcMicros>,
    ) -> Result<Option<Value>, Fault> {
        let Some(o) = self.orders.get(&id).filter(|o| o.entry.seq <= p) else {
            return Ok(None);
        };
        let folded = self.fold_at(o, p)?;
        let fold = folded.as_ref().unwrap_or(&o.fold);
        let remaining = fold.remaining(o).map_err(Fault)?;
        let ended = match fold.ended {
            Some((at, by)) => {
                json!({"position": at_json(at), "time": record_time(at.time)?, "by": by})
            }
            None => Value::Null,
        };
        let avg_price = if fold.filled == 0 {
            None
        } else {
            Some(average(fold.quote, fold.filled).ok_or(Fault(OVER))?)
        };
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
            "entered_at": record_time(o.entry.time)?,
            "entered_position": at_json(o.entry),
            "status": fold.status,
            "phase": phase,
            "priority_batch": joining.map(|j| at_json(j.at)),
            "seq": o.entry.seq,
            "cut_lots": fold.cut,
            "filled_lots": fold.filled,
            "remaining_lots": remaining,
            "filled_quote": fold.quote.to_string(),
            "avg_price": avg_price,
            "fees_paid": fold.fees.to_string(),
            "fee_reserved": fee_reserved.to_string(),
            "fee_released": fold.released.to_string(),
            "replaces": o.replaces,
            "replaced_by": fold.replaced_by,
            "ended": ended,
            "updated_at": record_time(fold.updated.time)?,
            "updated_position": at_json(fold.updated),
        });
        if let Value::Object(map) = &mut view {
            map.insert("request_count".to_owned(), json!(fold.request_count));
            map.insert("fill_count".to_owned(), json!(fold.fill_count));
            if nested {
                self.nested_json(o, fold, p, map)?;
            }
        }
        Ok(Some(view))
    }

    fn phase_json(&self, entry: u64, p: u64, seals_at: Option<UtcMicros>) -> Value {
        match self.newest_seal(p) {
            Some(s) if s.at.seq > entry && self.outcome_by(s.at.seq, p).is_none() => {
                json!({"state": "sealed", "batch": at_json(s.at)})
            }
            _ => json!({"state": "unsealed", "seals_at": seals_at.and_then(time_text)}),
        }
    }

    fn rejection_json(r: &Rejection) -> Result<Value, Fault> {
        Ok(json!({
            "id": Value::Null,
            "rejection": at_json(r.at),
            "client_id": r.client_id,
            "market": "BTC/USDT",
            "side": side_name(r.side),
            "price": r.price,
            "requested_lots": r.lots,
            "tif": tif_name(r.tif),
            "reason": r.reason,
            "entered_at": record_time(r.at.time)?,
            "status": "rejected",
        }))
    }

    /// The account's orders and rejected placements as of `p`, oldest first, after `after`,
    /// filtered; up to `limit`, with whether more follow.
    pub(crate) fn orders_page(
        &self,
        account: AccountId,
        p: u64,
        q: &OrderQuery,
        seals_at: Option<UtcMicros>,
    ) -> Result<(Vec<Value>, Option<u64>), Fault> {
        let Some(rec) = self.accounts.get(&account) else {
            return Ok((Vec::new(), None));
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
            let (client_id, time) = match entry {
                Entry::Order(id) => match self.orders.get(id) {
                    Some(o) => (o.client_id, o.entry.time),
                    None => continue,
                },
                Entry::Rejected(r) => (r.client_id, r.at.time),
            };
            let wanted = match q.status {
                StatusFilter::All => true,
                StatusFilter::Open => rec.open_at(index, p),
                StatusFilter::Closed => !rec.open_at(index, p),
            };
            if !wanted
                || q.client_id.is_some_and(|c| c != client_id)
                || q.start.is_some_and(|s| time.get() < s)
                || q.end.is_some_and(|e| time.get() >= e)
            {
                continue;
            }
            if out.len() >= q.limit {
                return Ok((out, last));
            }
            let view = match entry {
                Entry::Order(id) => match self.order_json(*id, p, false, seals_at)? {
                    Some(view) => view,
                    None => continue,
                },
                Entry::Rejected(r) => Self::rejection_json(r)?,
            };
            out.push(view);
            last = Some(seq);
        }
        Ok((out, None))
    }

    /// The account's fills as of `p`, oldest first, after `after`, filtered; up to `limit`, with
    /// the last entry's sequence number when more follow.
    pub(crate) fn fills_page(
        &self,
        account: AccountId,
        p: u64,
        q: &FillQuery,
    ) -> Result<(Vec<Value>, Option<u64>), Fault> {
        let Some(rec) = self.accounts.get(&account) else {
            return Ok((Vec::new(), None));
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
                return Ok((out, last));
            }
            out.push(self.fill_json(f)?);
            last = Some(f.at.seq);
        }
        Ok((out, None))
    }

    /// The seal fields of `GET /v1/markets` as of `p` (spec 1r section 3), found by binary
    /// search: at most the 100 newest skips since the last seal are read.
    pub(crate) fn seal_records(&self, p: u64) -> Result<Value, Fault> {
        let last_seal = self.newest_seal(p);
        let last_outcome = self
            .outcome_order
            .partition_point(|(at, _)| *at <= p)
            .checked_sub(1)
            .and_then(|i| self.outcome_order.get(i))
            .and_then(|(_, seal)| self.outcomes.get(seal).map(|o| (*seal, *o)));
        let awaiting = last_seal.filter(|s| self.outcome_by(s.at.seq, p).is_none());
        let since = last_seal.map_or(0, |s| s.at.seq);
        let from = self.skipped.partition_point(|s| s.at.seq <= since);
        let to = self.skipped.partition_point(|s| s.at.seq <= p).max(from);
        let skipped = self
            .skipped
            .get(from..to)
            .unwrap_or_default()
            .iter()
            .rev()
            .take(100)
            .map(|s| {
                self.visit();
                Ok(json!({"position": at_json(s.at), "scheduled": record_time(s.scheduled)?, "reason": s.reason}))
            })
            .collect::<Result<Vec<Value>, Fault>>()?;
        let batch_of = |seal: u64| {
            let i = self.seals.partition_point(|s| s.at.seq < seal);
            self.seals
                .get(i)
                .filter(|s| s.at.seq == seal)
                .map(|s| at_json(s.at))
        };
        let last_seal = match last_seal {
            Some(s) => {
                json!({"batch": at_json(s.at), "scheduled": record_time(s.scheduled)?, "time": record_time(s.at.time)?})
            }
            None => Value::Null,
        };
        let last_outcome = match last_outcome {
            Some((seal, o)) => {
                json!({"batch": batch_of(seal), "position": at_json(o.at), "result": o.result, "time": record_time(o.at.time)?})
            }
            None => Value::Null,
        };
        Ok(json!({
            "awaiting": awaiting.map(|s| at_json(s.at)),
            "last_seal": last_seal,
            "last_outcome": last_outcome,
            "skipped": skipped,
        }))
    }
}

/// An order's records folded by spec 1r section 1, up to the as-of position. It holds the
/// first `cap` requests and counts the rest, so its size is bounded by `cap`.
#[derive(Debug, Clone, PartialEq)]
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
    shown: HashMap<u64, usize>,
    request_count: u64,
    fill_count: u64,
    updated: At,
    cap: usize,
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
    fn new(entry: At, cap: usize) -> Self {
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
            shown: HashMap::new(),
            request_count: 0,
            fill_count: 0,
            updated: entry,
            cap,
        }
    }

    /// The entries the fold's collections hold.
    #[cfg(test)]
    fn retained(&self) -> Option<usize> {
        self.requests.len().checked_add(self.shown.len())
    }

    fn remaining(&self, o: &OrderRec) -> Result<u64, &'static str> {
        o.lots
            .checked_sub(self.cut)
            .and_then(|r| r.checked_sub(self.filled))
            .ok_or("the order's fills and cuts pass its lots")
    }

    fn step(&mut self, o: &OrderRec, at: At, ev: Ev) -> Result<(), &'static str> {
        self.updated = at;
        match ev {
            Ev::Modified { lots, queued_at } => {
                let cut = self
                    .remaining(o)?
                    .checked_sub(lots)
                    .ok_or("a size cut past the order's remaining lots")?;
                self.cut = self.cut.checked_add(cut).ok_or(OVER)?;
                let terms = Some((o.price, lots, None));
                self.resolve_or_push(o, queued_at, at, ("modify", terms), "applied", None)?;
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
                self.resolve_or_push(o, queued_at, at, ("modify", terms), "applied", None)?;
            }
            Ev::Cancelled { queued_at, all } => {
                self.status = "cancelled";
                let by = if all || queued_at.and_then(|q| o.queued(q)) == Some(true) {
                    "cancel_all"
                } else {
                    "cancel"
                };
                self.ended = Some((at, by));
                self.resolve_or_push(o, queued_at, at, ("cancel", None), "applied", None)?;
            }
            Ev::Expired => {
                self.status = "expired";
                self.ended = Some((at, "expiry"));
            }
            Ev::Fill(_) => {}
            Ev::FeeReleased(x) => {
                self.released = self.released.checked_add(u128::from(x)).ok_or(OVER)?;
            }
            Ev::Queued { request, .. } => {
                self.request_count = self.request_count.checked_add(1).ok_or(OVER)?;
                if self.requests.len() < self.cap {
                    let (kind, terms) = terms_of(request);
                    self.shown.insert(at.seq, self.requests.len());
                    self.requests
                        .push(request_json(at, kind, terms, "queued", None, None));
                }
            }
            Ev::Refused {
                request,
                reason,
                queued_at,
            } => {
                let shown = terms_of(request);
                self.resolve_or_push(o, queued_at, at, shown, "refused", Some(reason))?;
            }
        }
        Ok(())
    }

    fn resolve_or_push(
        &mut self,
        o: &OrderRec,
        queued_at: Option<u64>,
        at: At,
        (kind, terms): (&str, Terms),
        state: &str,
        reason: Option<&str>,
    ) -> Result<(), &'static str> {
        if let Some(q) = queued_at {
            if let Some(r) = self.shown.remove(&q).and_then(|i| self.requests.get_mut(i)) {
                r["state"] = json!(state);
                r["reason"] = json!(reason);
                r["queued_at"] = json!(q);
                r["resolved_position"] = at_json(at);
                return Ok(());
            }
            if o.queued(q).is_some() {
                return Ok(());
            }
        }
        self.request_count = self.request_count.checked_add(1).ok_or(OVER)?;
        if self.requests.len() < self.cap {
            let mut pushed = request_json(at, kind, terms, state, reason, queued_at);
            pushed["resolved_position"] = at_json(at);
            self.requests.push(pushed);
        }
        Ok(())
    }

    fn fill(&mut self, o: &OrderRec, at: At, f: &FillRec) -> Result<(), &'static str> {
        self.filled = self.filled.checked_add(f.lots).ok_or(OVER)?;
        let value = u128::from(f.price)
            .checked_mul(u128::from(f.lots))
            .ok_or(OVER)?;
        self.quote = self.quote.checked_add(value).ok_or(OVER)?;
        self.fees = self.fees.checked_add(u128::from(f.fee)).ok_or(OVER)?;
        self.fill_count = self.fill_count.checked_add(1).ok_or(OVER)?;
        if self
            .remaining(o)
            .map_err(|_past| "a fill past the order's remaining lots")?
            == 0
        {
            self.status = "filled";
            self.ended = Some((at, "fill"));
        }
        Ok(())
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
    let (Ok(after_i), Ok(through_i)) = (i64::try_from(after), i64::try_from(through)) else {
        return Ok(Err(Break::unplaced(
            after,
            "a sequence number past the journal's range",
        )));
    };
    let rows = journal
        .query(
            "SELECT seq, generation, line, hash FROM journal WHERE seq > $1 AND seq <= $2 \
             ORDER BY seq LIMIT $3",
            &[&after_i, &through_i, &PAGE],
        )
        .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Ok(seq) = u64::try_from(row.get::<_, i64>(0)) else {
            return Ok(Err(Break::unplaced(
                after,
                "a journal row with a negative sequence number",
            )));
        };
        let generation_bytes: Vec<u8> = row.get(1);
        let Some(generation) = generation_of(&generation_bytes) else {
            return Ok(Err(Break::unplaced(
                seq,
                "a journal row whose generation is not 16 bytes",
            )));
        };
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

fn generation_of(bytes: &[u8]) -> Option<Generation> {
    <[u8; 16]>::try_from(bytes)
        .ok()
        .map(|b| Generation::new(u128::from_be_bytes(b)))
}

async fn index(
    journal: &tokio_postgres::Client,
    through: u64,
) -> Result<Result<Vec<Indexed>, Break>, tokio_postgres::Error> {
    let Ok(through) = i64::try_from(through) else {
        return Ok(Err(Break::unplaced(
            through,
            "a sequence number past the journal's range",
        )));
    };
    let rows = journal
        .query(
            "SELECT first, last, generation FROM segment WHERE last <= $1 ORDER BY first",
            &[&through],
        )
        .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let generation_bytes: Vec<u8> = row.get(2);
        let (Ok(first), Ok(last), Some(generation)) = (
            u64::try_from(row.get::<_, i64>(0)),
            u64::try_from(row.get::<_, i64>(1)),
            generation_of(&generation_bytes),
        ) else {
            return Ok(Err(Break::unplaced(
                0,
                "a segment row with a negative position or a bad generation",
            )));
        };
        out.push(Indexed {
            first,
            last,
            generation,
        });
    }
    Ok(Ok(out))
}

/// The break of a journal that ends after the projection's head, before `target`: the first
/// missing position, with its generation from the segment index or the target; when neither
/// gives it, the last record taken and the acknowledged head (spec 1r section 2).
async fn missing(
    views: &Views,
    journal: &tokio_postgres::Client,
    target: Position,
) -> Result<Break, tokio_postgres::Error> {
    const WHY: &str = "the journal ends before the acknowledged head";
    let head = views.read(Projection::head);
    let Some(seq) = head.map_or(Some(1), |h| h.position.seq().checked_add(1)) else {
        return Ok(Break::unplaced(
            u64::MAX,
            "the head's sequence number cannot grow",
        ));
    };
    let generation = if seq == target.seq() {
        Some(target.generation())
    } else if let Ok(at) = i64::try_from(seq) {
        journal
            .query_opt(
                "SELECT generation FROM segment WHERE first <= $1 AND last >= $1",
                &[&at],
            )
            .await?
            .and_then(|row| generation_of(&row.get::<_, Vec<u8>>(0)))
    } else {
        None
    };
    Ok(match generation {
        Some(g) => Break::record(Position::new(g, seq), WHY),
        None => Break {
            at: head.map(|h| h.position),
            acknowledged: Some(Box::new(target)),
            ..Break::unplaced(seq, WHY)
        },
    })
}

async fn compare(store: fbx_io::SegmentStore, segment: fbx_journal::Segment) -> Option<Break> {
    let key = segment.key();
    let at = Position::new(key.generation(), key.first());
    let broken = |why: &str| Some(Break::segment(at, key.to_string(), why));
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
    spawned: HashMap<tokio::task::Id, (Position, String)>,
    failures: Vec<Break>,
    store: fbx_io::SegmentStore,
}

impl Checker {
    fn take(&mut self, record: &fbx_journal::Record) -> Result<(), Break> {
        let seq = record.position.seq();
        let overflow = || Break::record(record.position, "the segment index cannot grow");
        while self.index.get(self.next).is_some_and(|s| s.last < seq) {
            self.next = self.next.checked_add(1).ok_or_else(overflow)?;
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
            self.next = self.next.checked_add(1).ok_or_else(overflow)?;
            let key = cut.key();
            let first = Position::new(key.generation(), key.first());
            let task = self.tasks.spawn(compare(self.store.clone(), cut));
            self.spawned.insert(task.id(), (first, key.to_string()));
        }
        Ok(())
    }

    /// The earliest of `found` and every segment failure already seen.
    async fn first(&mut self, found: Break) -> Break {
        self.drain(0).await;
        self.failures
            .drain(..)
            .fold(found, |a, b| if b.fails < a.fails { b } else { a })
    }

    async fn drain(&mut self, down_to: usize) {
        while self.tasks.len() > down_to {
            match self.tasks.join_next_with_id().await {
                Some(Ok((_, Some(b)))) => self.failures.push(b),
                Some(Ok((_, None))) | None => {}
                Some(Err(e)) => self.failures.push(match self.spawned.get(&e.id()) {
                    Some((first, key)) => Break::segment(*first, key.clone(), e.to_string()),
                    None => Break::unplaced(0, e.to_string()),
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
    let target = *acknowledged.borrow_and_update();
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
        let target = *acknowledged.borrow_and_update();
        if let Some(target) = target.filter(|t| t.seq() > head) {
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
    target: Option<Position>,
) -> Result<Result<u64, Break>, tokio_postgres::Error> {
    views.reset();
    let through = target.map_or(0, Position::seq);
    let index = match index(journal, through).await? {
        Ok(index) => index,
        Err(b) => return Ok(Err(b)),
    };
    let mut checker = Checker {
        index,
        next: 0,
        buffer: Vec::new(),
        tasks: tokio::task::JoinSet::new(),
        spawned: HashMap::new(),
        failures: Vec::new(),
        store: store.clone(),
    };
    let mut head = 0;
    while let Some(target) = target.filter(|t| t.seq() > head) {
        let rows = match page(journal, head, target.seq()).await? {
            Ok(rows) => rows,
            Err(b) => return Ok(Err(b)),
        };
        if rows.is_empty() {
            let short = missing(views, journal, target).await?;
            return Ok(Err(checker.first(short).await));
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
    if let Some(first) = checker.failures.into_iter().min_by_key(|b| b.fails) {
        return Ok(Err(first));
    }
    Ok(Ok(head))
}

async fn follow(
    views: &Views,
    journal: &tokio_postgres::Client,
    mut head: u64,
    target: Position,
) -> Result<Result<u64, Break>, tokio_postgres::Error> {
    while head < target.seq() {
        let rows = match page(journal, head, target.seq()).await? {
            Ok(rows) => rows,
            Err(b) => return Ok(Err(b)),
        };
        if rows.is_empty() {
            return Ok(Err(missing(views, journal, target).await?));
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
    use fbx_core::engine::{QueuedRequest, Reject, TimeInForce};
    use fbx_core::{AccountId, Lots, Price, Side};
    use fbx_journal::{
        Body, Chain, Checkpoint, Commitment, Generation, Position, RecordFormat, RecordHash,
        RecordedOutcome, SegmentKey, SkipReason, UtcMicros,
    };

    use super::{Ev, FillQuery, Fold, OrderQuery, Projection, StatusFilter, nested_cap};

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
        hash: Option<RecordHash>,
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
            self.hash = Some(hash);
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
            hash: Some(hash),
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
            hash: Some(hash),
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

    fn queue_on(f: &mut Fixture, order: u64, rounds: usize) {
        for _ in 0..rounds {
            f.queue(B, order);
        }
    }

    #[test]
    fn a_page_folds_only_the_orders_it_shows() {
        let mut f = empty();
        let span = fbx_budget::FOLD_CHECKPOINT_EVERY;
        let orders: Vec<u64> = (1..=3).map(|c| f.place(B, c, 1)).collect();
        for order in &orders {
            queue_on(&mut f, *order, span + span - 1);
        }
        let as_of = f.head.seq();
        for order in &orders {
            f.queue(B, *order);
        }
        let span = u64::try_from(span).expect("a span");
        for limit in [1, 2] {
            let q = OrderQuery {
                status: StatusFilter::All,
                client_id: None,
                start: None,
                end: None,
                limit,
                after: None,
            };
            f.projection.take_visits();
            let (page, next) = f
                .projection
                .orders_page(B, as_of, &q, None)
                .expect("a page");
            let visits = f.projection.take_visits();
            let shown = u64::try_from(limit).expect("a limit");
            assert_eq!((page.len(), next.is_some()), (limit, true), "limit {limit}");
            assert!(
                visits < shown * span + SLACK,
                "limit {limit}: folded {visits} records"
            );
        }
    }

    /// Every entry a fold holds: each scalar field counts one, each collection its length and
    /// the entries of each value it holds. The pattern binds every field, so a new field must
    /// be counted here before the tests build.
    fn retained(fold: &Fold) -> usize {
        let Fold {
            cut,
            filled,
            quote,
            fees,
            released,
            status,
            ended,
            replaced_by,
            requests,
            shown,
            request_count,
            fill_count,
            updated,
            cap,
        } = fold;
        let scalars: [&dyn std::fmt::Debug; 12] = [
            cut,
            filled,
            quote,
            fees,
            released,
            status,
            ended,
            replaced_by,
            request_count,
            fill_count,
            updated,
            cap,
        ];
        let scalars = scalars.len();
        let nested = requests
            .iter()
            .map(entries)
            .try_fold(0_usize, usize::checked_add)
            .expect("a count");
        [scalars, requests.len(), nested, shown.len()]
            .into_iter()
            .try_fold(0_usize, usize::checked_add)
            .expect("a count")
    }

    fn entries(v: &serde_json::Value) -> usize {
        let inner: Vec<usize> = match v {
            serde_json::Value::Array(a) => a.iter().map(entries).collect(),
            serde_json::Value::Object(m) => m.values().map(entries).collect(),
            _ => Vec::new(),
        };
        inner
            .into_iter()
            .try_fold(1_usize, usize::checked_add)
            .expect("a count")
    }

    /// A shown cancel request holds 9 entries, plus its row and its queued position; a fold
    /// has 12 scalars.
    #[test]
    fn a_kept_fold_has_a_bounded_size() {
        let mut f = empty();
        let order = f.place(B, 1, 1);
        for _ in 0..5_000 {
            f.write(
                Some(B),
                Body::CancelAll {
                    cancelled: Vec::new(),
                    queued: vec![order],
                },
            );
        }
        let o = f.projection.orders.get(&order).expect("the order");
        let per_request = 11;
        let scalars = 12;
        let bound = nested_cap()
            .expect("a cap")
            .checked_mul(per_request)
            .and_then(|n| n.checked_add(scalars))
            .expect("a bound");
        assert_eq!(o.fold.request_count, 5_000, "every request is counted");
        for (i, fold) in std::iter::once(&o.fold).chain(&o.checkpoints).enumerate() {
            let held = retained(fold);
            assert!(held <= bound, "fold {i} retains {held} entries");
        }
    }

    fn less(n: u64) -> u64 {
        n.checked_sub(1).expect("lots left")
    }

    struct Mix {
        state: u64,
    }

    impl Mix {
        fn next(&mut self, below: u64) -> u64 {
            self.state ^= self.state << 13;
            self.state ^= self.state >> 7;
            self.state ^= self.state << 17;
            self.state.checked_rem(below).expect("a nonzero bound")
        }
    }

    struct Live {
        id: u64,
        remaining: u64,
        pending: Vec<(u64, QueuedRequest)>,
        events: usize,
        last: usize,
        ending: &'static str,
    }

    fn step(f: &mut Fixture, mix: &mut Mix, o: &mut Live) {
        let price = Price::new(9_900_000);
        match mix.next(7) {
            0 | 1 => {
                let request = if mix.next(2) == 0 {
                    QueuedRequest::Cancel
                } else {
                    QueuedRequest::Modify {
                        price,
                        lots: Lots::new(less(o.remaining)),
                        expected: Lots::new(o.remaining),
                    }
                };
                let at = f.write(
                    Some(B),
                    Body::RequestQueued {
                        order: o.id,
                        request,
                    },
                );
                o.pending.push((at.seq(), request));
            }
            2 => {
                let queued = if mix.next(2) == 0 {
                    o.pending.pop()
                } else {
                    None
                };
                o.remaining = less(o.remaining);
                f.write(
                    Some(B),
                    Body::OrderModified {
                        order: o.id,
                        lots: Lots::new(o.remaining),
                        queued_at: queued.map(|(q, _)| q),
                    },
                );
            }
            3 => {
                let at = f.write(
                    Some(B),
                    Body::CancelAll {
                        cancelled: Vec::new(),
                        queued: vec![o.id],
                    },
                );
                o.pending.push((at.seq(), QueuedRequest::Cancel));
            }
            4 => {
                let (queued_at, request) = o
                    .pending
                    .pop()
                    .map_or((None, QueuedRequest::Cancel), |(q, r)| (Some(q), r));
                f.write(
                    Some(B),
                    Body::RequestRefused {
                        order: o.id,
                        request,
                        reason: Reject::OutcomePending,
                        queued_at,
                        reference: None,
                    },
                );
            }
            5 => {
                o.remaining = less(o.remaining);
                f.fill(o.id);
            }
            _ => {
                f.write(
                    Some(B),
                    Body::FeeReleased {
                        order: o.id,
                        released: 5,
                    },
                );
            }
        }
        o.events = o.events.checked_add(1).expect("a count");
    }

    fn end(f: &mut Fixture, o: &mut Live) {
        match o.ending {
            "cancel" => {
                let queued_at = o.pending.first().map(|(q, _)| *q);
                f.write(
                    Some(B),
                    Body::OrderCancelled {
                        order: o.id,
                        queued_at,
                    },
                );
            }
            "replace" => {
                f.write(
                    Some(B),
                    Body::OrderReplaced {
                        order: o.id,
                        price: Price::new(9_800_000),
                        lots: Lots::new(1),
                        reference: Some(Price::new(10_000_000)),
                        queued_at: None,
                    },
                );
            }
            _ => f.queue(B, o.id),
        }
        o.events = o.events.checked_add(1).expect("a count");
    }

    fn orphan_a_suffix(f: &mut Fixture) {
        let parent = f.head;
        for _ in 0..3 {
            f.time = f.time.checked_add(1).expect("a later time");
            f.chain
                .append(UtcMicros::new(f.time), None, Body::AccountOpened)
                .expect("an orphan");
        }
        f.time = f.time.checked_add(1).expect("a later time");
        let checkpoint = Checkpoint::new(parent, f.hash.expect("the parent's hash"));
        let orphaned = vec![SegmentKey::new(
            parent.generation(),
            parent.seq().checked_add(1).expect("a seq"),
        )];
        let (chain, recovery) = Chain::recover(
            Generation::new(8),
            checkpoint,
            RecordFormat::One,
            orphaned,
            UtcMicros::new(f.time),
        )
        .expect("a recovery");
        let hash = recovery.hash().expect("a hash");
        f.projection
            .apply(&recovery, hash.as_bytes())
            .expect("the recovery");
        f.chain = chain;
        f.head = recovery.position;
        f.hash = Some(hash);
    }

    fn full_fold(p: &Projection, id: u64, as_of: u64) -> Fold {
        let o = p.orders.get(&id).expect("the order");
        let account = p.accounts.get(&o.account).expect("the account");
        let mut fold = Fold::new(o.entry, nested_cap().expect("a cap"));
        for (at, ev) in o.events.iter().take_while(|(at, _)| at.seq <= as_of) {
            fold.step(o, *at, *ev).expect("a step");
            if let Ev::Fill(i) = ev {
                fold.fill(o, *at, &account.fills[*i]).expect("a fill");
            }
        }
        fold
    }

    #[test]
    fn a_fold_from_a_checkpoint_equals_a_full_fold() {
        let mut f = empty();
        let span = fbx_budget::FOLD_CHECKPOINT_EVERY;
        let mut live: Vec<Live> = [
            (1, 2 * span + 1, "cancel"),
            (2, 3 * span + 1, "replace"),
            (3, 3 * span + 2, "open"),
        ]
        .into_iter()
        .map(|(c, last, ending)| Live {
            id: f.place(B, c, 1_000_000),
            remaining: 1_000_000,
            pending: Vec::new(),
            events: 0,
            last,
            ending,
        })
        .collect();
        let mut mix = Mix {
            state: 0x9e37_79b9_7f4a_7c15,
        };
        let mut steps = 0;
        while live.iter().any(|o| o.events < o.last) {
            let pick = usize::try_from(mix.next(3)).expect("an index");
            let o = &mut live[pick];
            if o.events >= o.last {
                continue;
            }
            if o.events + 1 == o.last {
                end(&mut f, o);
            } else {
                step(&mut f, &mut mix, o);
            }
            steps += 1;
            if steps == 4_000 {
                orphan_a_suffix(&mut f);
            }
        }
        assert!(
            f.head.generation() == Generation::new(8),
            "the run crossed the recovery"
        );
        for o in &live {
            let rec = f.projection.orders.get(&o.id).expect("the order");
            let mut counts = Vec::new();
            for k in 1..=3 {
                for c in [k * span - 1, k * span, k * span + 1] {
                    counts.push(c);
                }
            }
            counts.push(rec.events.len());
            for count in counts.into_iter().filter(|c| *c <= rec.events.len()) {
                let as_of = rec.events[count - 1].0.seq;
                let kept = f
                    .projection
                    .fold_at(rec, as_of)
                    .expect("a fold")
                    .unwrap_or_else(|| rec.fold.clone());
                assert_eq!(
                    kept,
                    full_fold(&f.projection, o.id, as_of),
                    "order {} ({}) after {count} records",
                    o.id,
                    o.ending
                );
            }
        }
    }

    #[test]
    fn seal_state_reads_a_bounded_part_of_history() {
        let mut f = empty();
        for n in 0..5_000_u64 {
            let batch = f.write(
                None,
                Body::Seal {
                    scheduled: UtcMicros::new(n + 1),
                    rule_version: 1,
                    reference: Some(Price::new(10_000_000)),
                    commitment: Commitment::from_bytes([0; 32]),
                },
            );
            f.write(
                None,
                Body::Outcome {
                    batch,
                    outcome: RecordedOutcome::NoTrade,
                    curves: Vec::new(),
                    clock_error_ns: 0,
                },
            );
            f.write(
                None,
                Body::SealSkipped {
                    scheduled: UtcMicros::new(n + 2),
                    reason: SkipReason::Clock,
                },
            );
        }
        let middle = f.head.seq() / 2;
        for p in [f.head.seq(), middle] {
            f.projection.take_visits();
            let fields = f.projection.seal_records(p).expect("the seal fields");
            let visits = f.projection.take_visits();
            assert!(fields["last_outcome"].is_object(), "{fields}");
            assert!(visits <= 200, "as of {p}: read {visits} records");
        }
    }

    #[test]
    fn the_seal_state_lists_the_newest_skips() {
        let shown = fbx_budget::SEAL_SKIPS_SHOWN;
        for skips in [shown, shown + 1] {
            let mut f = empty();
            let seal = f.write(
                None,
                Body::Seal {
                    scheduled: UtcMicros::new(2),
                    rule_version: 1,
                    reference: Some(Price::new(10_000_000)),
                    commitment: Commitment::from_bytes([0; 32]),
                },
            );
            let mut positions = Vec::new();
            for n in 0..skips {
                let at = f.write(
                    None,
                    Body::SealSkipped {
                        scheduled: UtcMicros::new(u64::try_from(n).expect("n") + 3),
                        reason: SkipReason::Clock,
                    },
                );
                positions.push(at.seq());
            }
            let listed = |p: u64| -> Vec<u64> {
                let fields = f.projection.seal_records(p).expect("the seal fields");
                assert_eq!(
                    fields["last_seal"]["batch"]["seq"].as_u64(),
                    Some(seal.seq()),
                    "{fields}"
                );
                fields["skipped"]
                    .as_array()
                    .expect("a list")
                    .iter()
                    .map(|s| s["position"]["seq"].as_u64().expect("a position"))
                    .collect()
            };
            let newest: Vec<u64> = positions.iter().rev().take(shown).copied().collect();
            assert_eq!(
                listed(f.head.seq()),
                newest,
                "{skips} skips, as of the head"
            );
            let before = positions[skips - 2];
            let older: Vec<u64> = positions[..skips - 1]
                .iter()
                .rev()
                .take(shown)
                .copied()
                .collect();
            assert_eq!(
                listed(before),
                older,
                "{skips} skips, as of the one before the last"
            );
        }
    }
}
