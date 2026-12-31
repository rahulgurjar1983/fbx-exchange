use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Duration;

use fbx_budget::{
    OPTION_CUTOFF_BEFORE_EXPIRY, OPTION_DAILY_EXPIRY, OPTION_LISTING_LEAD, OPTION_SAMPLE_PERIOD,
    OPTION_SEAL_PERIOD, RETENTION_DAY,
};
use fbx_core::engine::{Engine, EngineState, Held};
use fbx_core::{
    AccountId, Batch, BatchId, Collar, HoldReason, Ledger as TradingLedger, LedgerAsset, Lots,
    Order, OrderId, Outcome, Price, Rotation, Seq, Side, clear,
};
use fbx_journal::{
    Asset, Body, ExpirySample, Ledger, OptionAsset, OptionCover, OptionEffect, OptionEvent,
    OptionHold, OptionLotAction, OptionOrderChange, OptionOrderRejection, OptionSide,
    OptionSkipReason, OptionSource, OptionTimeInForce, Position, SealedOrder, SealedState,
    SeriesId, UtcMicros, covered_call_payment, ledger_id, option_fixing, option_mark,
};
use serde::{Deserialize, Serialize};

use super::{Book, Tx};
use crate::error::WriterError;

const FEE: u128 = 4_000;
const TICK: u128 = 10_000;
const COVER: u128 = 100_000;
const MAX_TICKS: u128 = 100_000_000_000;
const MAX_OPEN: usize = 16;
const MAX_ACCOUNT_OPEN: usize = 4;
const MAX_PARTICIPANTS: usize = 32;
const MAX_GROSS: u128 = 8;
const MAX_SHORTS: u128 = 32;

type Entry = (Option<AccountId>, OptionEvent);
pub(crate) type OptionMoves = Vec<(Asset, i128)>;

/// A place request for an S1 option book.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionPlace {
    /// The call being traded.
    pub book: SeriesId,
    /// The trading account.
    pub account: AccountId,
    /// The client's idempotency key in this series.
    pub client_id: u64,
    /// The position created or retired by a fill.
    pub effect: OptionEffect,
    /// The cover named by an opening short.
    pub cover: Option<OptionCover>,
    /// The number of contracts.
    pub lots: u128,
    /// The limit premium in ticks.
    pub limit_ticks: u128,
    /// The order's lifetime.
    pub tif: OptionTimeInForce,
}

/// The durable answer to an option request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OptionReply {
    /// An order was accepted at the answer position.
    Accepted,
    /// An order was refused and the first answer was retained.
    Rejected(OptionOrderRejection),
    /// A cancel waits for a sealed outcome.
    Queued,
    /// The applied change or terminal answer.
    Change(OptionOrderChange),
}

/// An option answer and the position that first recorded it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionAnswer {
    /// The journal watermark of the original answer.
    pub position: Position,
    /// The original answer.
    pub reply: OptionReply,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Contract {
    account: AccountId,
    side: OptionSide,
    locked_by: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Lot {
    account: AccountId,
    side: OptionSide,
    #[serde(with = "ordered_map")]
    contracts: BTreeMap<u8, Contract>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct OpenOrder {
    cohort: Position,
    account: AccountId,
    effect: OptionEffect,
    tif: OptionTimeInForce,
    #[serde(with = "decimal")]
    remaining: u128,
    #[serde(with = "decimal")]
    limit: u128,
    arriving: bool,
}

impl OpenOrder {
    fn reserve(&self) -> Reserves {
        Reserves {
            btc: if self.effect == OptionEffect::OpenShort {
                self.remaining.saturating_mul(COVER)
            } else {
                0
            },
            usdt: if side(self.effect) == Side::Buy {
                self.remaining
                    .saturating_mul(self.limit)
                    .saturating_mul(TICK)
                    .saturating_add(if self.arriving { FEE } else { 0 })
            } else {
                0
            },
            long: if self.effect == OptionEffect::CloseLong {
                self.remaining
            } else {
                0
            },
            short: if self.effect == OptionEffect::CloseShort {
                self.remaining
            } else {
                0
            },
        }
    }

    fn sealed_order(&self, seq: u64) -> Result<SealedOrder, WriterError> {
        Ok(SealedOrder {
            batch: self.cohort,
            order: Order {
                account: self.account,
                id: OrderId::new(u128::from(seq)),
                side: side(self.effect),
                price: price(self.limit)?,
                lots: Lots::new(u64::try_from(self.remaining).map_err(WriterError::unexpected)?),
                batch: BatchId::new(self.cohort.seq()),
                seq: Seq::new(seq),
            },
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Reserves {
    btc: u128,
    usdt: u128,
    long: u128,
    short: u128,
}

impl Reserves {
    fn entry(self, book: &SeriesId, order: u64, account: AccountId) -> Entry {
        (
            Some(account),
            OptionEvent::Reserve {
                book: book.clone(),
                order,
                btc_sats: self.btc,
                usdt_micros: self.usdt,
                long_lots: self.long,
                short_lots: self.short,
            },
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct CurrentMark {
    position: Position,
    slot: UtcMicros,
    #[serde(with = "decimal")]
    index: u128,
    #[serde(with = "small_decimal")]
    reference: u64,
    #[serde(with = "small_decimal")]
    low: u64,
    #[serde(with = "small_decimal")]
    high: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Sealed {
    position: Position,
    cohort: Position,
    mark: Option<CurrentMark>,
    orders: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Series {
    book: SeriesId,
    cutoff: UtcMicros,
    listing: Position,
    cohort: Position,
    mark: Option<CurrentMark>,
    #[serde(with = "ordered_map")]
    orders: BTreeMap<u64, OpenOrder>,
    #[serde(with = "ordered_map")]
    gone: BTreeMap<u64, (AccountId, OptionOrderChange)>,
    #[serde(with = "ordered_map")]
    opening: BTreeMap<AccountId, u64>,
    opened_since_seal: BTreeSet<AccountId>,
    #[serde(with = "ordered_map")]
    rotation: BTreeMap<AccountId, u64>,
    #[serde(with = "ordered_map")]
    lots: BTreeMap<u64, Lot>,
    seal: Option<Sealed>,
    queued: VecDeque<(u64, u64)>,
    #[serde(with = "ordered_map")]
    cancel_answers: BTreeMap<u64, OptionAnswer>,
    last_scheduled: Option<UtcMicros>,
    occupied_since: Option<UtcMicros>,
    frozen: bool,
    fixing: Option<(u64, OptionEvent)>,
    settlement: Option<(Position, u64)>,
    outcomes: VecDeque<(Position, u64)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Options {
    house: AccountId,
    upgraded_at: UtcMicros,
    funded: bool,
    samples: Vec<ExpirySample>,
    series: Option<Series>,
    #[serde(with = "ordered_map")]
    answers: BTreeMap<(SeriesId, AccountId, u64), OptionAnswer>,
    #[serde(with = "ordered_map")]
    archived: BTreeMap<SeriesId, Position>,
    confirmed: Option<Position>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Balances {
    btc: u128,
    usdt: u128,
    order_btc: u128,
    order_usdt: u128,
    cover: u128,
}

impl Balances {
    fn asset(self, asset: OptionAsset) -> (u128, u128, u128) {
        match asset {
            OptionAsset::Btc => (self.btc, self.order_btc, self.cover),
            OptionAsset::Usdt => (self.usdt, self.order_usdt, 0),
        }
    }

    fn owned(self, asset: OptionAsset) -> u128 {
        let (available, order, cover) = self.asset(asset);
        available.saturating_add(order).saturating_add(cover)
    }
}

fn side(effect: OptionEffect) -> Side {
    match effect {
        OptionEffect::OpenLong | OptionEffect::CloseShort => Side::Buy,
        OptionEffect::OpenShort | OptionEffect::CloseLong => Side::Sell,
    }
}

fn micros(period: Duration) -> u64 {
    u64::try_from(period.as_micros()).unwrap_or(u64::MAX)
}

fn price(ticks: u128) -> Result<Price, WriterError> {
    Ok(Price::new(
        u64::try_from(ticks).map_err(WriterError::unexpected)?,
    ))
}

fn time_after(at: UtcMicros, duration: Duration) -> UtcMicros {
    UtcMicros::new(at.get().saturating_add(micros(duration)))
}

fn fee_account() -> AccountId {
    ledger_id(Ledger::Fees, Asset::Usdt)
}

fn push(
    tx: &mut Tx,
    account: Option<AccountId>,
    event: OptionEvent,
) -> Result<Position, WriterError> {
    tx.push(account, Body::Option(Box::new(event)))
}

fn append_entries(tx: &mut Tx, entries: Vec<Entry>) -> Result<(), WriterError> {
    for (account, event) in entries {
        push(tx, account, event)?;
    }
    Ok(())
}

fn next_end(tx: &Tx, entries: &[Entry]) -> Result<u64, WriterError> {
    let size = u64::try_from(entries.len()).map_err(WriterError::unexpected)?;
    tx.next()?
        .checked_add(size)
        .ok_or_else(|| WriterError::unexpected("option group endpoint"))
}

impl Options {
    pub(crate) fn house(&self) -> AccountId {
        self.house
    }

    pub(crate) fn confirmed(&self) -> Option<Position> {
        self.confirmed
    }

    /// Whether no sample, series, answer or archive was ever recorded: a generation that has
    /// listed nothing, so there is nothing to recover at a start.
    pub(crate) fn dormant(&self) -> bool {
        self.samples.is_empty()
            && self.series.is_none()
            && self.answers.is_empty()
            && self.archived.is_empty()
    }

    /// Whether this is the state the format-3 upgrade leaves, which a snapshot does not hold
    /// because the chain gives it back: dormant and the house not yet funded.
    pub(crate) fn is_opening(&self) -> bool {
        self.dormant() && !self.funded
    }

    pub(crate) fn check(&self, ledger: &TradingLedger) -> Result<(), String> {
        if !ledger.has_account(self.house) || self.house.get().to_be_bytes()[0] == 0xff {
            return Err("encoding 6 settlement account is not a trading account".to_owned());
        }
        if let Some(series) = &self.series {
            series.check(ledger)?;
        }
        Ok(())
    }

    pub(crate) fn project_spot(&self, engine: &mut EngineState) -> Result<(), String> {
        let mut spot = BTreeMap::<AccountId, (u128, u128)>::new();
        for order in engine.live.values() {
            let (btc, usdt) = spot.entry(order.account).or_default();
            match order.open.held {
                Held::Btc(sats) => *btc = btc.saturating_add(u128::from(sats)),
                Held::Usdt(micros) => {
                    *usdt = usdt
                        .saturating_add(micros)
                        .saturating_add(order.open.fee_reserved);
                }
                Held::Eth(_) => {
                    return Err("an ETH hold in the BTC book's option projection".to_owned());
                }
            }
        }
        for (account, state) in &mut engine.accounts {
            let (btc, usdt) = self.holds(*account);
            let (spot_btc, spot_usdt) = spot.remove(account).unwrap_or_default();
            let funds = &mut state.funds;
            if funds.btc_reserved != spot_btc.saturating_add(btc)
                || funds.usdt_reserved != spot_usdt.saturating_add(usdt)
            {
                return Err("shared reserves do not equal spot and option ownership".to_owned());
            }
            funds.btc_available = funds
                .btc_available
                .checked_add(btc)
                .ok_or("invalid projected BTC balance")?;
            funds.usdt_available = funds
                .usdt_available
                .checked_add(usdt)
                .ok_or("invalid projected USDT balance")?;
            funds.btc_reserved = spot_btc;
            funds.usdt_reserved = spot_usdt;
        }
        if !spot.is_empty() {
            return Err("spot reserve has no account".to_owned());
        }
        Ok(())
    }

    pub(crate) fn restore(&self, engine: &mut Engine) -> Result<(), String> {
        self.check(engine.ledger())?;
        let Some(series) = &self.series else {
            return Ok(());
        };
        let ledger = engine.ledger_mut();
        for account in series.participants() {
            let (btc, usdt) = self.holds(account);
            ledger
                .reserve(account, LedgerAsset::Btc, btc)
                .map_err(|error| format!("{error:?}"))?;
            ledger
                .reserve(account, LedgerAsset::Usdt, usdt)
                .map_err(|error| format!("{error:?}"))?;
        }
        self.project_spot(&mut engine.state())
    }

    fn holds(&self, account: AccountId) -> (u128, u128) {
        let Some(series) = &self.series else {
            return (0, 0);
        };
        let cover = series
            .lots
            .values()
            .filter(|lot| lot.account == account && lot.side == OptionSide::Short)
            .map(|lot| {
                u128::try_from(lot.contracts.len())
                    .unwrap_or(u128::MAX)
                    .saturating_mul(COVER)
            })
            .sum();
        series
            .orders
            .values()
            .filter(|order| order.account == account)
            .fold((cover, 0), |(btc, usdt), order| {
                let reserve = order.reserve();
                (
                    btc.saturating_add(reserve.btc),
                    usdt.saturating_add(reserve.usdt),
                )
            })
    }

    pub(crate) fn new(house: AccountId, upgraded_at: UtcMicros) -> Self {
        Self {
            house,
            upgraded_at,
            funded: false,
            samples: Vec::new(),
            series: None,
            answers: BTreeMap::new(),
            archived: BTreeMap::new(),
            confirmed: None,
        }
    }

    pub(crate) fn mark_account_opened(&mut self, account: AccountId) {
        if let Some(series) = self.series.as_mut() {
            series.opened_since_seal.insert(account);
        }
    }

    pub(crate) fn mark_funded(&mut self, account: AccountId) {
        if account == self.house {
            self.funded = true;
        }
    }

    pub(crate) fn confirm(&mut self, last: Position) {
        self.confirmed = Some(last);
        if let Some(series) = self.series.as_mut() {
            while series
                .outcomes
                .get(1)
                .is_some_and(|(_, end)| *end <= last.seq())
            {
                series.outcomes.pop_front();
            }
        }
    }

    pub(crate) fn next_sample(&self) -> UtcMicros {
        let period = micros(OPTION_SAMPLE_PERIOD);
        let first = self.upgraded_at.get();
        UtcMicros::new(self.samples.last().map_or_else(
            || {
                let floor = first.saturating_sub(first.checked_rem(period).unwrap_or(0));
                let midpoint = floor.saturating_add(period / 2);
                if midpoint < first {
                    midpoint.saturating_add(period)
                } else {
                    midpoint
                }
            },
            |last| last.slot.get().saturating_add(period),
        ))
    }

    pub(crate) fn missed_slots(&self, now: UtcMicros) -> Option<(UtcMicros, UtcMicros)> {
        let series = self.series.as_ref()?;
        let first = series.next_occupied_slot(OPTION_SEAL_PERIOD)?;
        let period = micros(OPTION_SEAL_PERIOD);
        let before = now.min(series.cutoff).get().checked_sub(1)?;
        let last = UtcMicros::new(before.checked_div(period)?.checked_mul(period)?);
        (first <= last).then_some((first, last))
    }

    pub(crate) fn sample(
        &mut self,
        tx: &mut Tx,
        slot: UtcMicros,
        healthy: bool,
        sources: [OptionSource; 2],
    ) -> Result<(), WriterError> {
        if slot != self.next_sample() || slot > tx.time {
            return Err(WriterError::refused(
                "option sample must take the next due slot",
            ));
        }
        let record = push(
            tx,
            None,
            OptionEvent::Sample {
                slot,
                clock_healthy: healthy,
                sources: Box::new(sources.clone()),
            },
        )?;
        let sample = ExpirySample {
            record: record.seq(),
            slot,
            sources,
        };
        sample.check()?;
        let index = sample.dual_index();
        self.samples.push(sample);
        let Some(index) = index else {
            if let Some(series) = self.series.as_mut() {
                series.mark = None;
            }
            return Ok(());
        };
        if self.series.is_none() && self.funded {
            self.list(tx, index, record)?;
        }
        if let Some(series) = self.series.as_mut()
            && slot < series.cutoff
            && !series.frozen
        {
            let mark = option_mark(
                series.book.expiry(),
                slot,
                series.book.strike_cents(),
                index,
                &self.samples,
            )
            .ok_or_else(|| WriterError::unexpected("option mark outside model domain"))?;
            let position = push(
                tx,
                None,
                OptionEvent::Mark {
                    book: series.book.clone(),
                    sample: record.seq(),
                    model_version: 1,
                    index_cents: index,
                    volatility_ppm: mark.volatility_ppm,
                    mark_ticks: mark.mark_ticks,
                    band_ticks: mark.band_ticks,
                },
            )?;
            series.mark = Some(CurrentMark {
                position,
                slot,
                index,
                reference: price(mark.reference_ticks)?.ticks(),
                low: price(mark.band_ticks[0])?.ticks(),
                high: price(mark.band_ticks[1])?.ticks(),
            });
        }
        Ok(())
    }

    fn list(&mut self, tx: &mut Tx, index: u128, sample: Position) -> Result<(), WriterError> {
        let day = micros(RETENTION_DAY);
        let earliest = time_after(tx.time, OPTION_LISTING_LEAD).get();
        let first = earliest
            .saturating_sub(earliest.checked_rem(day).unwrap_or(0))
            .saturating_add(micros(OPTION_DAILY_EXPIRY));
        let expiry = UtcMicros::new(if first < earliest {
            first.saturating_add(day)
        } else {
            first
        });
        let cutoff = UtcMicros::new(
            expiry
                .get()
                .saturating_sub(micros(OPTION_CUTOFF_BEFORE_EXPIRY)),
        );
        let grid = index
            .saturating_add(49_999)
            .checked_div(100_000)
            .unwrap_or(0)
            .max(1);
        let book = SeriesId::call(expiry, grid.saturating_mul(1_000))?;
        let listing = push(
            tx,
            None,
            OptionEvent::Listed {
                book: book.clone(),
                cutoff,
                expiry,
                phase: 0,
                index_cents: index,
                sample: sample.seq(),
            },
        )?;
        self.series = Some(Series {
            book,
            cutoff,
            listing,
            cohort: listing,
            mark: None,
            orders: BTreeMap::new(),
            gone: BTreeMap::new(),
            opening: BTreeMap::new(),
            opened_since_seal: BTreeSet::new(),
            rotation: BTreeMap::new(),
            lots: BTreeMap::new(),
            seal: None,
            queued: VecDeque::new(),
            cancel_answers: BTreeMap::new(),
            last_scheduled: None,
            occupied_since: None,
            frozen: false,
            fixing: None,
            settlement: None,
            outcomes: VecDeque::new(),
        });
        Ok(())
    }

    fn series(&mut self) -> Result<&mut Series, WriterError> {
        self.series
            .as_mut()
            .ok_or_else(|| WriterError::refused("no open option series"))
    }

    pub(crate) fn place(
        &mut self,
        tx: &mut Tx,
        ledger: &mut TradingLedger,
        ask: &OptionPlace,
    ) -> Result<(OptionAnswer, OptionMoves), WriterError> {
        let client = (ask.book.clone(), ask.account, ask.client_id);
        if let Some(answer) = self.answers.get(&client) {
            return Ok((*answer, Vec::new()));
        }
        if self.settlement_due() {
            return Err(WriterError::refused("finish due option settlement first"));
        }
        let house = self.house;
        let series = self.series()?;
        if !ledger.has_account(ask.account) || series.book != ask.book {
            return Err(WriterError::refused(
                "unknown trading account or option series",
            ));
        }
        let mark = series.current_mark(tx.time);
        let refusal = series.refusal(ledger, house, ask, mark, tx.time);
        let (event, reply) = if let Some(reason) = refusal {
            (
                OptionEvent::OrderRejected {
                    book: ask.book.clone(),
                    client_id: ask.client_id,
                    effect: ask.effect,
                    cover: ask.cover,
                    lots: ask.lots,
                    limit_ticks: (ask.limit_ticks <= MAX_TICKS).then_some(ask.limit_ticks),
                    tif: ask.tif,
                    mark_seq: mark.map(|m| m.position.seq()),
                    reason,
                },
                OptionReply::Rejected(reason),
            )
        } else {
            let mark =
                mark.ok_or_else(|| WriterError::unexpected("accepted option without mark"))?;
            (
                OptionEvent::Order {
                    book: ask.book.clone(),
                    client_id: ask.client_id,
                    effect: ask.effect,
                    cover: ask.cover,
                    lots: ask.lots,
                    limit_ticks: ask.limit_ticks,
                    tif: ask.tif,
                    mark_seq: mark.position.seq(),
                },
                OptionReply::Accepted,
            )
        };
        let before = series.balances(ledger, [ask.account]);
        let position = push(tx, Some(ask.account), event)?;
        if reply == OptionReply::Accepted {
            let order = OpenOrder {
                cohort: series.cohort,
                account: ask.account,
                effect: ask.effect,
                tif: ask.tif,
                remaining: ask.lots,
                limit: ask.limit_ticks,
                arriving: true,
            };
            let reserve = order.reserve();
            series.acquire(ledger, position.seq(), &order, reserve)?;
            series.occupied_since.get_or_insert(tx.time);
            series.orders.insert(position.seq(), order);
            let (balances, moves) = series.balance_changes(ledger, &before)?;
            let mut entries = vec![reserve.entry(&ask.book, position.seq(), ask.account)];
            entries.extend(balances);
            append_entries(tx, entries)?;
            if !moves.is_empty() {
                return Err(WriterError::unexpected(
                    "option reservation changed owned funds",
                ));
            }
        }
        let answer = OptionAnswer { position, reply };
        self.answers.insert(client, answer);
        Ok((answer, Vec::new()))
    }
}

impl Series {
    fn check(&self, ledger: &TradingLedger) -> Result<(), String> {
        let invalid = || "encoding 6 option holds have inconsistent owners".to_owned();
        let mut locks = BTreeMap::<u64, u128>::new();
        let mut longs = 0_usize;
        let mut shorts = 0_usize;
        for lot in self.lots.values() {
            if lot.contracts.is_empty() || !ledger.has_account(lot.account) {
                return Err(invalid());
            }
            for (&ordinal, contract) in &lot.contracts {
                if u128::from(ordinal) >= MAX_GROSS
                    || contract.account != lot.account
                    || contract.side != lot.side
                {
                    return Err(invalid());
                }
                match lot.side {
                    OptionSide::Long => longs = longs.saturating_add(1),
                    OptionSide::Short => shorts = shorts.saturating_add(1),
                }
                if let Some(id) = contract.locked_by {
                    if !self.orders.get(&id).is_some_and(|order| {
                        order.account == lot.account && closes(order.effect) == Some(lot.side)
                    }) {
                        return Err(invalid());
                    }
                    let count = locks.entry(id).or_default();
                    *count = count.saturating_add(1);
                }
            }
        }
        if longs != shorts || (self.frozen && !self.orders.is_empty()) {
            return Err(invalid());
        }
        for (id, order) in &self.orders {
            if !ledger.has_account(order.account)
                || !(1..=MAX_GROSS).contains(&order.remaining)
                || !(1..=MAX_TICKS).contains(&order.limit)
                || locks.get(id).copied().unwrap_or(0)
                    != if closes(order.effect).is_some() {
                        order.remaining
                    } else {
                        0
                    }
            {
                return Err(invalid());
            }
        }
        if self.seal.as_ref().is_some_and(|seal| {
            seal.orders.is_empty()
                || !seal.orders.windows(2).all(|ids| ids[0] < ids[1])
                || seal.orders.iter().any(|id| !self.orders.contains_key(id))
        }) || self
            .queued
            .iter()
            .any(|(_, id)| !self.orders.contains_key(id) && !self.gone.contains_key(id))
        {
            return Err(invalid());
        }
        Ok(())
    }

    fn current_mark(&self, now: UtcMicros) -> Option<CurrentMark> {
        self.mark
            .filter(|mark| mark.slot <= now && now < time_after(mark.slot, OPTION_SAMPLE_PERIOD))
    }

    fn participants(&self) -> BTreeSet<AccountId> {
        self.orders
            .values()
            .map(|order| order.account)
            .chain(self.lots.values().map(|lot| lot.account))
            .collect()
    }

    fn gross(&self, account: AccountId) -> u128 {
        let size = self
            .lots
            .values()
            .filter(|lot| lot.account == account)
            .fold(0_u128, |sum, lot| {
                sum.saturating_add(u128::try_from(lot.contracts.len()).unwrap_or(u128::MAX))
            });
        self.orders
            .values()
            .filter(|order| order.account == account && opens(order.effect))
            .fold(size, |sum, order| sum.saturating_add(order.remaining))
    }

    fn covered(&self) -> u128 {
        let live = self
            .lots
            .values()
            .filter(|lot| lot.side == OptionSide::Short)
            .fold(0_u128, |n, lot| {
                n.saturating_add(u128::try_from(lot.contracts.len()).unwrap_or(u128::MAX))
            });
        self.orders
            .values()
            .filter(|order| order.effect == OptionEffect::OpenShort)
            .fold(live, |n, order| n.saturating_add(order.remaining))
    }

    fn unlocked(&self, owner: AccountId, side: OptionSide) -> impl Iterator<Item = (u64, u8)> + '_ {
        self.lots
            .iter()
            .filter(move |(_, lot)| lot.account == owner && lot.side == side)
            .flat_map(|(seq, lot)| {
                lot.contracts
                    .iter()
                    .filter(|(_, contract)| contract.locked_by.is_none())
                    .map(move |(ordinal, _)| (*seq, *ordinal))
            })
    }

    fn refusal(
        &self,
        ledger: &TradingLedger,
        house: AccountId,
        ask: &OptionPlace,
        mark: Option<CurrentMark>,
        now: UtcMicros,
    ) -> Option<OptionOrderRejection> {
        use OptionOrderRejection::{
            Capacity, Collar, Cutoff, HouseFloat, InvalidOrder, NoReference, OverReserve,
            PriceDomain, SelfTrade, StalePosition, Uncovered,
        };

        if ask.limit_ticks > MAX_TICKS {
            return Some(PriceDomain);
        }
        if now >= self.cutoff || self.frozen {
            return Some(Cutoff);
        }
        if ask.lots == 0 || ask.limit_ticks == 0 {
            return Some(InvalidOrder);
        }
        let Some(mark) = mark else {
            return Some(NoReference);
        };
        let side = side(ask.effect);
        let limit = ask.limit_ticks;
        if limit > mark.index.div_ceil(1_000)
            || (side == Side::Buy && limit > u128::from(mark.high))
            || (side == Side::Sell && limit < u128::from(mark.low))
        {
            return Some(Collar);
        }
        let crosses = self.orders.values().any(|order| {
            let opposite = match side {
                Side::Buy => order.limit <= limit,
                Side::Sell => order.limit >= limit,
            };
            order.account == ask.account && self::side(order.effect) != side && opposite
        });
        if crosses {
            return Some(SelfTrade);
        }
        if (ask.effect == OptionEffect::OpenShort) != ask.cover.is_some() {
            return Some(Uncovered);
        }
        if let Some(close) = closes(ask.effect)
            && u128::try_from(self.unlocked(ask.account, close).count()).ok()? < ask.lots
        {
            return Some(StalePosition);
        }
        let participants = self.participants();
        let shorts = self.covered().saturating_add(ask.lots);
        if self.orders.len() >= MAX_OPEN
            || self
                .orders
                .values()
                .filter(|order| order.account == ask.account)
                .count()
                >= MAX_ACCOUNT_OPEN
            || (participants.len() >= MAX_PARTICIPANTS && !participants.contains(&ask.account))
            || (opens(ask.effect) && self.gross(ask.account).saturating_add(ask.lots) > MAX_GROSS)
            || (ask.effect == OptionEffect::OpenShort && shorts > MAX_SHORTS)
        {
            return Some(Capacity);
        }
        let available = ledger.funds(ask.account);
        if (side == Side::Buy
            && available.usdt_available
                < ask
                    .lots
                    .saturating_mul(limit)
                    .saturating_mul(TICK)
                    .saturating_add(FEE))
            || (ask.effect == OptionEffect::OpenShort
                && available.btc_available < ask.lots.saturating_mul(COVER))
        {
            return Some(OverReserve);
        }
        if ask.effect == OptionEffect::OpenShort
            && ledger.funds(house).usdt_available
                < shorts.saturating_mul(mark.index).saturating_mul(30)
        {
            return Some(HouseFloat);
        }
        None
    }

    fn acquire(
        &mut self,
        ledger: &mut TradingLedger,
        seq: u64,
        order: &OpenOrder,
        reserve: Reserves,
    ) -> Result<(), WriterError> {
        if reserve.btc > 0 {
            ledger
                .reserve(order.account, LedgerAsset::Btc, reserve.btc)
                .map_err(WriterError::unexpected)?;
        }
        if reserve.usdt > 0 {
            ledger
                .reserve(order.account, LedgerAsset::Usdt, reserve.usdt)
                .map_err(WriterError::unexpected)?;
        }
        if let Some(close) = closes(order.effect) {
            let count = usize::try_from(order.remaining).map_err(WriterError::unexpected)?;
            let keys: Vec<_> = self.unlocked(order.account, close).take(count).collect();
            for (lot, ordinal) in keys {
                self.lots
                    .get_mut(&lot)
                    .and_then(|lot| lot.contracts.get_mut(&ordinal))
                    .ok_or_else(|| WriterError::unexpected("missing closing lock"))?
                    .locked_by = Some(seq);
            }
        }
        Ok(())
    }

    fn balances(
        &self,
        ledger: &TradingLedger,
        accounts: impl IntoIterator<Item = AccountId>,
    ) -> BTreeMap<AccountId, Balances> {
        accounts
            .into_iter()
            .map(|account| {
                let funds = ledger.funds(account);
                let (order_btc, order_usdt) = self
                    .orders
                    .values()
                    .filter(|order| order.account == account)
                    .map(OpenOrder::reserve)
                    .fold((0_u128, 0_u128), |(btc, usdt), reserve| {
                        (
                            btc.saturating_add(reserve.btc),
                            usdt.saturating_add(reserve.usdt),
                        )
                    });
                let cover = self
                    .lots
                    .values()
                    .filter(|lot| lot.account == account && lot.side == OptionSide::Short)
                    .fold(0_u128, |total, lot| {
                        total.saturating_add(
                            u128::try_from(lot.contracts.len())
                                .unwrap_or(u128::MAX)
                                .saturating_mul(COVER),
                        )
                    });
                (
                    account,
                    Balances {
                        btc: funds.btc_available,
                        usdt: if account == fee_account() {
                            ledger.fee_account()
                        } else {
                            funds.usdt_available
                        },
                        order_btc,
                        order_usdt,
                        cover,
                    },
                )
            })
            .collect()
    }

    fn balance_changes(
        &self,
        ledger: &TradingLedger,
        before: &BTreeMap<AccountId, Balances>,
    ) -> Result<(Vec<Entry>, OptionMoves), WriterError> {
        let mut entries = Vec::new();
        let mut moves = Vec::new();
        for (account, after) in self.balances(ledger, before.keys().copied()) {
            let old = before.get(&account).copied().unwrap_or_default();
            for (asset, accounting_asset) in [
                (OptionAsset::Btc, Asset::Btc),
                (OptionAsset::Usdt, Asset::Usdt),
            ] {
                let (available, order_reserved, position_reserved) = after.asset(asset);
                if old.asset(asset) == after.asset(asset) {
                    continue;
                }
                entries.push((
                    Some(account),
                    OptionEvent::Balance {
                        book: self.book.clone(),
                        asset,
                        available,
                        order_reserved,
                        position_reserved,
                    },
                ));
                if account != fee_account() {
                    let new =
                        i128::try_from(after.owned(asset)).map_err(WriterError::unexpected)?;
                    let old = i128::try_from(old.owned(asset)).map_err(WriterError::unexpected)?;
                    let change = new
                        .checked_sub(old)
                        .ok_or_else(|| WriterError::unexpected("option ledger delta"))?;
                    if change != 0 {
                        moves.push((accounting_asset, change));
                    }
                }
            }
        }
        Ok((entries, moves))
    }
}

fn opens(effect: OptionEffect) -> bool {
    matches!(effect, OptionEffect::OpenLong | OptionEffect::OpenShort)
}

fn closes(effect: OptionEffect) -> Option<OptionSide> {
    match effect {
        OptionEffect::CloseLong => Some(OptionSide::Long),
        OptionEffect::CloseShort => Some(OptionSide::Short),
        OptionEffect::OpenLong | OptionEffect::OpenShort => None,
    }
}

mod ordered_map {
    use std::collections::BTreeMap;

    use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};

    pub(super) fn serialize<K: Serialize, V: Serialize, S: Serializer>(
        map: &BTreeMap<K, V>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(map.iter())
    }

    pub(super) fn deserialize<
        'de,
        K: Deserialize<'de> + Ord,
        V: Deserialize<'de>,
        D: Deserializer<'de>,
    >(
        deserializer: D,
    ) -> Result<BTreeMap<K, V>, D::Error> {
        let pairs = Vec::<(K, V)>::deserialize(deserializer)?;
        if !pairs.windows(2).all(|pair| pair[0].0 < pair[1].0) {
            return Err(D::Error::custom(
                "option snapshot keys are not strictly ordered",
            ));
        }
        Ok(pairs.into_iter().collect())
    }
}

mod small_decimal {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "Serde passes the field by reference"
    )]
    pub(super) fn serialize<S: Serializer>(value: &u64, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(value)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
        let raw = String::deserialize(deserializer)?;
        let value: u64 = raw.parse().map_err(D::Error::custom)?;
        if raw != value.to_string() {
            return Err(D::Error::custom("noncanonical option premium"));
        }
        Ok(value)
    }
}

mod decimal {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub(super) fn serialize<S: Serializer>(value: &u128, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(value)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<u128, D::Error> {
        let raw = String::deserialize(deserializer)?;
        let value: u128 = raw.parse().map_err(D::Error::custom)?;
        if raw != value.to_string() {
            return Err(D::Error::custom("noncanonical option amount"));
        }
        Ok(value)
    }
}

impl Options {
    pub(crate) fn seal(
        &mut self,
        tx: &mut Tx,
        scheduled: UtcMicros,
    ) -> Result<Position, WriterError> {
        let series = self.series()?;
        let period = micros(OPTION_SEAL_PERIOD);
        if series.orders.is_empty()
            || series.seal.is_some()
            || !series.queued.is_empty()
            || scheduled >= series.cutoff
            || tx.time >= series.cutoff
            || scheduled > tx.time
            || tx.time >= time_after(scheduled, OPTION_SEAL_PERIOD)
            || scheduled.get().checked_rem(period) != Some(0)
            || series.last_scheduled.is_some_and(|last| scheduled <= last)
        {
            return Err(WriterError::refused(
                "option seal is outside its eligible slot",
            ));
        }
        let position = Position::new(tx.chain.head().position.generation(), tx.next()?);
        if series.next_occupied_slot(OPTION_SEAL_PERIOD) != Some(scheduled) {
            return Err(WriterError::refused(
                "record occupied skips before the next option seal",
            ));
        }
        for account in std::mem::take(&mut series.opened_since_seal) {
            series.opening.insert(account, position.seq());
        }
        let orders: Vec<_> = series
            .orders
            .iter()
            .map(|(seq, order)| order.sealed_order(*seq))
            .collect::<Result<_, _>>()?;
        let rotation = series.rotation_for(orders.iter().map(|order| order.order.account));
        let mark = series.current_mark(tx.time);
        let state = SealedState {
            book: series.book.as_str(),
            batch: position,
            scheduled,
            rule_version: 1,
            reference: mark.map(|m| Price::new(m.reference)),
            rotation: &rotation,
            orders: &orders,
        };
        let commitment = state.commitment().map_err(WriterError::unexpected)?;
        push(
            tx,
            None,
            OptionEvent::Seal {
                book: series.book.clone(),
                scheduled,
                model_version: 1,
                mark_seq: mark.map(|m| m.position.seq()),
                reference_ticks: mark.map(|m| u128::from(m.reference)),
                commitment: commitment.to_string(),
            },
        )?;
        series.seal = Some(Sealed {
            position,
            cohort: series.cohort,
            mark,
            orders: series.orders.keys().copied().collect(),
        });
        series.cohort = position;
        series.last_scheduled = Some(scheduled);
        Ok(position)
    }

    pub(crate) fn skip(
        &mut self,
        tx: &mut Tx,
        first: UtcMicros,
        last: UtcMicros,
        reason: OptionSkipReason,
    ) -> Result<Position, WriterError> {
        let series = self.series()?;
        let period = micros(OPTION_SEAL_PERIOD);
        if series.next_occupied_slot(OPTION_SEAL_PERIOD) != Some(first)
            || last < first
            || last >= series.cutoff
            || last > tx.time
            || last.get().checked_rem(period) != Some(0)
        {
            return Err(WriterError::refused(
                "option skip range is outside the occupied slots",
            ));
        }
        let position = push(
            tx,
            None,
            OptionEvent::SkipRange {
                book: series.book.clone(),
                first,
                last,
                reason,
            },
        )?;
        series.last_scheduled = Some(last);
        Ok(position)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the outcome groups fills, expiries and balances in journal order"
    )]
    pub(crate) fn complete(
        &mut self,
        tx: &mut Tx,
        ledger: &mut TradingLedger,
    ) -> Result<(Position, OptionMoves), WriterError> {
        let series = self.series()?;
        let seal = series
            .seal
            .take()
            .ok_or_else(|| WriterError::refused("no sealed option batch"))?;
        let candidate = series.clear(&seal)?;
        let before = series.balances(
            ledger,
            seal.orders
                .iter()
                .filter_map(|id| series.orders.get(id).map(|order| order.account))
                .chain([fee_account()]),
        );
        let held: BTreeMap<_, _> = seal
            .orders
            .iter()
            .filter_map(|id| {
                series
                    .orders
                    .get(id)
                    .map(|order| (*id, (order.account, order.reserve())))
            })
            .collect();
        let mut entries = Vec::new();
        let mut ticks = None;
        let mut lots = 0;
        let mut outcome_hold = None;
        match candidate {
            Outcome::NoTrade => {}
            Outcome::Hold(reason) => {
                outcome_hold = Some(match reason {
                    HoldReason::Collar => OptionHold::Collar,
                    HoldReason::NoReference => OptionHold::NoReference,
                });
            }
            Outcome::Clear(clear) => {
                ticks = Some(u128::from(clear.price.ticks()));
                lots = u128::from(clear.volume.get());
                for (id, filled) in clear.fills {
                    let order = u64::try_from(id.get()).map_err(WriterError::unexpected)?;
                    let fill = Fill {
                        batch: seal.position.seq(),
                        order,
                        lots: u128::from(filled.get()),
                        ticks: u128::from(clear.price.ticks()),
                        header: tx.next()?,
                    };
                    series.fill(ledger, fill, &mut entries)?;
                }
                for account in clear.tie_winners {
                    series.rotation.insert(account, seal.position.seq());
                    entries.push((
                        Some(account),
                        OptionEvent::Rotation {
                            book: series.book.clone(),
                            batch: seal.position.seq(),
                            rotation: seal.position.seq(),
                        },
                    ));
                }
            }
        }
        for id in &seal.orders {
            let Some(order) = series.orders.get_mut(id) else {
                continue;
            };
            if order.arriving && side(order.effect) == Side::Buy {
                spend(ledger, order.account, LedgerAsset::Usdt, FEE, FEE)?;
            }
            order.arriving = false;
            if order.tif == OptionTimeInForce::Ioc {
                let account = order.account;
                series.remove(ledger, *id, OptionOrderChange::AlreadyExpired)?;
                entries.push((
                    Some(account),
                    series.order_change(*id, false, None, None, OptionOrderChange::Expire),
                ));
            }
        }
        for (id, (account, reserve)) in held {
            let after = series
                .orders
                .get(&id)
                .map_or_else(Reserves::default, OpenOrder::reserve);
            if after != reserve {
                entries.push(after.entry(&series.book, id, account));
            }
        }
        if series.orders.is_empty() {
            series.occupied_since = None;
        }
        let (balances, moves) = series.balance_changes(ledger, &before)?;
        entries.extend(balances);
        let end = next_end(tx, &entries)?;
        let outcome = push(
            tx,
            None,
            OptionEvent::Outcome {
                book: series.book.clone(),
                batch: seal.position.seq(),
                price_ticks: ticks,
                lots,
                hold: outcome_hold,
                last_seq: end,
            },
        )?;
        append_entries(tx, entries)?;
        series.outcomes.push_back((outcome, end));
        Ok((outcome, moves))
    }

    pub(crate) fn cancel(
        &mut self,
        tx: &mut Tx,
        ledger: &mut TradingLedger,
        account: AccountId,
        order: u64,
    ) -> Result<OptionAnswer, WriterError> {
        self.series()?
            .cancel(tx, ledger, account, order, None, None)
    }

    pub(crate) fn cancel_all(
        &mut self,
        tx: &mut Tx,
        ledger: &mut TradingLedger,
        account: AccountId,
        origin: u64,
    ) -> Result<(), WriterError> {
        let Some(series) = self.series.as_mut() else {
            return Ok(());
        };
        let orders: Vec<_> = series
            .orders
            .iter()
            .filter_map(|(id, order)| (order.account == account).then_some(*id))
            .collect();
        for id in orders {
            series.cancel(tx, ledger, account, id, Some(origin), None)?;
        }
        Ok(())
    }

    pub(crate) fn drain_one(
        &mut self,
        tx: &mut Tx,
        ledger: &mut TradingLedger,
    ) -> Result<bool, WriterError> {
        let series = self.series()?;
        if series.seal.is_some() {
            return Ok(false);
        }
        let Some((queued, target)) = series.queued.pop_front() else {
            return Ok(false);
        };
        let account = series
            .orders
            .get(&target)
            .map(|order| order.account)
            .or_else(|| series.gone.get(&target).map(|gone| gone.0))
            .ok_or_else(|| WriterError::unexpected("queued option cancel lost its order"))?;
        series.cancel(tx, ledger, account, target, None, Some(queued))?;
        Ok(true)
    }

    pub(crate) fn cutoff(
        &mut self,
        tx: &mut Tx,
        ledger: &mut TradingLedger,
    ) -> Result<Position, WriterError> {
        let series = self.series()?;
        if series.seal.is_some()
            || !series.queued.is_empty()
            || series.frozen
            || tx.time < series.cutoff
            || series
                .next_occupied_slot(OPTION_SEAL_PERIOD)
                .is_some_and(|slot| slot < series.cutoff)
        {
            return Err(WriterError::refused("option cutoff is not ready"));
        }
        let before = series.balances(ledger, series.orders.values().map(|order| order.account));
        let expired: Vec<_> = series
            .orders
            .iter()
            .map(|(id, order)| (*id, order.account))
            .collect();
        let mut entries = Vec::new();
        for (order, account) in &expired {
            series.remove(ledger, *order, OptionOrderChange::AlreadyExpired)?;
            entries.push((
                Some(*account),
                series.order_change(*order, false, None, None, OptionOrderChange::Expire),
            ));
        }
        entries.extend(
            expired
                .into_iter()
                .map(|(id, account)| Reserves::default().entry(&series.book, id, account)),
        );
        let (balances, moves) = series.balance_changes(ledger, &before)?;
        if !moves.is_empty() {
            return Err(WriterError::unexpected("option cutoff changed owned funds"));
        }
        entries.extend(balances);
        let end = next_end(tx, &entries)?;
        let at = push(
            tx,
            None,
            OptionEvent::Cutoff {
                book: series.book.clone(),
                cutoff: series.cutoff,
                last_seq: end,
            },
        )?;
        append_entries(tx, entries)?;
        series.frozen = true;
        Ok(at)
    }

    pub(crate) fn fix(&mut self, tx: &mut Tx) -> Result<Option<Position>, WriterError> {
        let Some(series) = self.series.as_mut() else {
            return Ok(None);
        };
        if !series.frozen || series.fixing.is_some() {
            return Ok(None);
        }
        let expiry = series.book.expiry();
        let Some(fix) = option_fixing(expiry, series.listing.seq(), &self.samples, tx.time)? else {
            return Ok(None);
        };
        let event = OptionEvent::Fixing {
            expiry,
            evaluated_at: fix.evaluated_at,
            price_cents: fix.price_cents,
            step: fix.step,
            evidence: fix.evidence,
            valid_slots: fix.valid_slots,
            earlier_failures: fix.earlier_failures,
        };
        let at = push(tx, None, event.clone())?;
        series.fixing = Some((at.seq(), event));
        Ok(Some(at))
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the settlement writes exercises, transfers and balances in order"
    )]
    pub(crate) fn settle(
        &mut self,
        tx: &mut Tx,
        ledger: &mut TradingLedger,
    ) -> Result<(Position, OptionMoves), WriterError> {
        let house = self.house;
        let series = self.series()?;
        let Some((fixing, OptionEvent::Fixing { price_cents, .. })) = series.fixing.as_ref() else {
            return Err(WriterError::refused(
                "option settlement needs its committed fixing",
            ));
        };
        if !series.frozen || series.settlement.is_some() {
            return Err(WriterError::refused(
                "option positions are not ready to settle",
            ));
        }
        let (fixing, price_cents) = (*fixing, *price_cents);
        let strike = series.book.strike_cents();
        let before = series.balances(
            ledger,
            series.lots.values().map(|lot| lot.account).chain([house]),
        );
        let longs = series.contracts(OptionSide::Long);
        let shorts = series.contracts(OptionSide::Short);
        if longs.len() != shorts.len() {
            return Err(WriterError::unexpected("unpaired option positions"));
        }
        let payout = covered_call_payment(strike, price_cents, 0)
            .ok_or_else(|| WriterError::unexpected("option settlement price domain"))?
            .payout_micros;
        let count = u128::try_from(longs.len()).map_err(WriterError::unexpected)?;
        let mut entries = Vec::new();
        for (opening, lot) in &series.lots {
            let contracts = u128::try_from(lot.contracts.len()).map_err(WriterError::unexpected)?;
            entries.push((
                Some(lot.account),
                OptionEvent::Exercise {
                    book: series.book.clone(),
                    lot: *opening,
                    side: lot.side,
                    contracts,
                    payout_micros: payout
                        .checked_mul(contracts)
                        .ok_or_else(|| WriterError::unexpected("option exercise size"))?,
                },
            ));
        }
        let mut cash = ledger.funds(house).usdt_available;
        for ((long_lot, long_ordinal, long), (lot, ordinal, short)) in longs.into_iter().zip(shorts)
        {
            let legs = covered_call_payment(strike, price_cents, cash)
                .ok_or_else(|| WriterError::unexpected("option settlement price domain"))?;
            cash = cash.saturating_sub(legs.long_cash);
            spend(ledger, short, LedgerAsset::Btc, COVER, legs.release_sats)?;
            if payout == 0 {
                continue;
            }
            if house != long && legs.long_cash > 0 {
                let taken = ledger
                    .take(house, LedgerAsset::Usdt, legs.long_cash)
                    .map_err(WriterError::unexpected)?;
                if taken != legs.long_cash {
                    return Err(WriterError::unexpected("settlement spent unowned cash"));
                }
                ledger
                    .credit(long, LedgerAsset::Usdt, taken)
                    .map_err(WriterError::unexpected)?;
            }
            ledger
                .credit(house, LedgerAsset::Btc, legs.house_sats)
                .map_err(WriterError::unexpected)?;
            ledger
                .credit(long, LedgerAsset::Btc, legs.long_sats)
                .map_err(WriterError::unexpected)?;
            entries.push((
                Some(short),
                OptionEvent::Conversion {
                    book: series.book.clone(),
                    lot,
                    ordinal,
                    long_lot,
                    long_ordinal,
                    sats: legs.house_sats,
                    usdt_micros: legs.long_cash,
                    in_kind_sats: legs.long_sats,
                },
            ));
        }
        series.lots.clear();
        let (balances, moves) = series.balance_changes(ledger, &before)?;
        entries.extend(balances);
        let end = next_end(tx, &entries)?;
        let settlement = push(
            tx,
            None,
            OptionEvent::Settlement {
                book: series.book.clone(),
                fixing,
                payout_micros: payout,
                contracts: count,
                last_seq: end,
            },
        )?;
        append_entries(tx, entries)?;
        series.settlement = Some((settlement, end));
        Ok((settlement, moves))
    }

    pub(crate) fn archive(&mut self, tx: &mut Tx) -> Result<Option<Position>, WriterError> {
        let Some(series) = self.series.as_ref() else {
            return Ok(None);
        };
        let Some((settlement, end)) = series.settlement else {
            return Ok(None);
        };
        if self.confirmed.is_none_or(|last| last.seq() < end) {
            return Ok(None);
        }
        let book = series.book.clone();
        let archived = push(
            tx,
            None,
            OptionEvent::Archived {
                book: book.clone(),
                settlement: settlement.seq(),
            },
        )?;
        self.archived.insert(book, archived);
        self.series = None;
        if let Some(last) = self.samples.last() {
            let window = last.slot.get().saturating_sub(micros(RETENTION_DAY));
            let start = self
                .samples
                .partition_point(|sample| sample.slot.get() < window);
            self.samples.drain(..start);
        }
        Ok(Some(archived))
    }

    pub(crate) fn settlement_due(&self) -> bool {
        self.series
            .as_ref()
            .is_some_and(|series| series.fixing.is_some() && series.settlement.is_none())
    }

    pub(crate) fn open_orders(&self, owner: AccountId) -> Vec<OptionOpenOrder> {
        self.series.as_ref().map_or_else(Vec::new, |series| {
            series
                .orders
                .iter()
                .filter(|(_, order)| order.account == owner)
                .map(|(id, order)| OptionOpenOrder {
                    order: *id,
                    effect: order.effect,
                    limit_ticks: order.limit,
                    remaining: order.remaining,
                })
                .collect()
        })
    }

    pub(crate) fn pending_seal(&self) -> bool {
        self.series
            .as_ref()
            .is_some_and(|series| series.seal.is_some())
    }

    pub(crate) fn completed_by(&self, first: u64, last: u64) -> bool {
        self.series.as_ref().is_some_and(|series| {
            series
                .outcomes
                .iter()
                .chain(series.settlement.iter())
                .any(|(_, end)| (first..=last).contains(end))
        })
    }

    pub(crate) fn draining(&self) -> bool {
        self.series
            .as_ref()
            .is_some_and(|series| series.seal.is_none() && !series.queued.is_empty())
    }

    pub(crate) fn view(&self) -> Option<OptionView> {
        let series = self.series.as_ref()?;
        let confirmed = self.confirmed.map_or(0, Position::seq);
        Some(OptionView {
            book: series.book.clone(),
            cutoff: series.cutoff,
            last_outcome: series
                .outcomes
                .iter()
                .rev()
                .find(|(_, end)| *end <= confirmed)
                .map(|(at, _)| *at),
            settlement: series
                .settlement
                .filter(|(_, end)| *end <= confirmed)
                .map(|(at, _)| at),
            settlement_pending: series.settlement.is_some_and(|(_, end)| end > confirmed),
        })
    }
}

impl Book {
    pub(crate) fn option_moves(&mut self, moves: OptionMoves) -> Result<(), WriterError> {
        let ledgers = self
            .ledgers
            .as_mut()
            .ok_or_else(|| WriterError::unexpected("option transaction without common ledgers"))?;
        for (asset, change) in moves {
            ledgers.moved(asset, change)?;
        }
        Ok(())
    }
}

/// A trader's active option order in the listed series.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionOpenOrder {
    /// The sequence number assigned on acceptance.
    pub order: u64,
    /// The position effect chosen on admission.
    pub effect: OptionEffect,
    /// The whole premium ticks per contract.
    pub limit_ticks: u128,
    /// The number of contracts still resting or sealed.
    pub remaining: u128,
}

/// The option series and its whole-outcome publication cut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionView {
    /// The active series.
    pub book: SeriesId,
    /// The time at which admission ends.
    pub cutoff: UtcMicros,
    /// Latest outcome whose full group is confirmed.
    pub last_outcome: Option<Position>,
    /// Settlement after its full group is confirmed.
    pub settlement: Option<Position>,
    /// A committed settlement still waiting for its last record to be confirmed.
    pub settlement_pending: bool,
}

#[derive(Debug, Clone, Copy)]
struct Fill {
    batch: u64,
    order: u64,
    lots: u128,
    ticks: u128,
    header: u64,
}

fn spend(
    ledger: &mut TradingLedger,
    account: AccountId,
    asset: LedgerAsset,
    amount: u128,
    refund: u128,
) -> Result<(), WriterError> {
    ledger
        .spend_reserved(account, asset, amount, refund)
        .ok_or_else(|| WriterError::unexpected("option transaction spent unowned reserve"))
}

impl Series {
    fn next_occupied_slot(&self, period: Duration) -> Option<UtcMicros> {
        let occupied = self.occupied_since?.get();
        let period = micros(period);
        let first = occupied
            .checked_div(period)?
            .checked_add(1)?
            .checked_mul(period)?;
        self.last_scheduled.map_or_else(
            || Some(UtcMicros::new(first)),
            |last| {
                last.get()
                    .checked_add(period)
                    .map(|next| UtcMicros::new(next.max(first)))
            },
        )
    }

    fn rotation_for(&self, accounts: impl IntoIterator<Item = AccountId>) -> Rotation {
        accounts
            .into_iter()
            .map(|account| {
                let number = self
                    .rotation
                    .get(&account)
                    .or_else(|| self.opening.get(&account))
                    .copied()
                    .unwrap_or(self.listing.seq());
                (account, BatchId::new(number))
            })
            .collect()
    }

    fn clear(&self, seal: &Sealed) -> Result<Outcome, WriterError> {
        let orders: Vec<_> = seal
            .orders
            .iter()
            .map(|seq| {
                self.orders
                    .get(seq)
                    .ok_or_else(|| WriterError::unexpected("sealed option order disappeared"))?
                    .sealed_order(*seq)
                    .map(|sealed| sealed.order)
            })
            .collect::<Result<_, _>>()?;
        let rotation = self.rotation_for(orders.iter().map(|order| order.account));
        let candidate = clear(&Batch {
            orders: &orders,
            current: BatchId::new(seal.cohort.seq()),
            reference: seal.mark.map(|m| Price::new(m.reference)),
            rotation: &rotation,
            collar: Collar::from_basis_points(u64::MAX),
        })
        .map_err(WriterError::unexpected)?;
        if let (Some(mark), Outcome::Clear(cleared)) = (seal.mark, &candidate)
            && !(mark.low..=mark.high).contains(&cleared.price.ticks())
        {
            return Ok(Outcome::Hold(HoldReason::Collar));
        }
        Ok(candidate)
    }

    fn fill(
        &mut self,
        ledger: &mut TradingLedger,
        fill: Fill,
        entries: &mut Vec<Entry>,
    ) -> Result<(), WriterError> {
        let mut order = self
            .orders
            .remove(&fill.order)
            .ok_or_else(|| WriterError::unexpected("unknown option fill"))?;
        let premium = fill
            .ticks
            .checked_mul(fill.lots)
            .and_then(|x| x.checked_mul(TICK))
            .ok_or_else(|| WriterError::unexpected("option premium overflow"))?;
        let fee = if order.arriving { FEE.min(premium) } else { 0 };
        match side(order.effect) {
            Side::Buy => {
                let at_limit = order
                    .limit
                    .checked_mul(fill.lots)
                    .and_then(|x| x.checked_mul(TICK))
                    .ok_or_else(|| WriterError::unexpected("option limit overflow"))?;
                let refund = at_limit
                    .checked_sub(premium)
                    .ok_or_else(|| WriterError::unexpected("option buy above limit"))?;
                spend(ledger, order.account, LedgerAsset::Usdt, at_limit, refund)?;
            }
            Side::Sell => ledger
                .credit(order.account, LedgerAsset::Usdt, premium)
                .map_err(WriterError::unexpected)?,
        }
        if fee > 0 {
            ledger
                .pay_fee(order.account, side(order.effect), fee)
                .ok_or_else(|| WriterError::unexpected("option fee was not funded"))?;
        }
        order.arriving = false;
        order.remaining = order
            .remaining
            .checked_sub(fill.lots)
            .ok_or_else(|| WriterError::unexpected("option overfill"))?;
        entries.push((
            Some(order.account),
            OptionEvent::Fill {
                book: self.book.clone(),
                batch: fill.batch,
                order: fill.order,
                lots: fill.lots,
                price_ticks: fill.ticks,
                fee_micros: fee,
            },
        ));
        if let Some(ended) = closes(order.effect) {
            self.close_at_fill(ledger, &order, fill, ended, entries)?;
        } else {
            self.open_at_fill(&order, fill, entries)?;
        }
        if order.remaining == 0 {
            self.gone.insert(
                fill.order,
                (order.account, OptionOrderChange::AlreadyFilled),
            );
        } else {
            self.orders.insert(fill.order, order);
        }
        Ok(())
    }

    fn open_at_fill(
        &mut self,
        order: &OpenOrder,
        fill: Fill,
        entries: &mut Vec<Entry>,
    ) -> Result<(), WriterError> {
        let length = u64::try_from(entries.len()).map_err(WriterError::unexpected)?;
        let position = fill
            .header
            .checked_add(1)
            .and_then(|first| first.checked_add(length))
            .ok_or_else(|| WriterError::unexpected("option opening position sequence"))?;
        let side = if order.effect == OptionEffect::OpenLong {
            OptionSide::Long
        } else {
            OptionSide::Short
        };
        let count = u8::try_from(fill.lots).map_err(WriterError::unexpected)?;
        let contracts = (0..count)
            .map(|ordinal| {
                (
                    ordinal,
                    Contract {
                        account: order.account,
                        side,
                        locked_by: None,
                    },
                )
            })
            .collect();
        self.lots.insert(
            position,
            Lot {
                account: order.account,
                side,
                contracts,
            },
        );
        entries.push((
            Some(order.account),
            OptionEvent::Position {
                book: self.book.clone(),
                lot: position,
                order: fill.order,
                side,
                contracts: fill.lots,
                action: OptionLotAction::Open,
            },
        ));
        Ok(())
    }

    fn close_at_fill(
        &mut self,
        ledger: &mut TradingLedger,
        order: &OpenOrder,
        fill: Fill,
        side: OptionSide,
        entries: &mut Vec<Entry>,
    ) -> Result<(), WriterError> {
        let count = usize::try_from(fill.lots).map_err(WriterError::unexpected)?;
        let keys: Vec<_> = self
            .lots
            .iter()
            .filter(|(_, lot)| lot.account == order.account && lot.side == side)
            .flat_map(|(seq, lot)| {
                lot.contracts
                    .iter()
                    .filter(|(_, contract)| contract.locked_by == Some(fill.order))
                    .map(move |(ordinal, _)| (*seq, *ordinal))
            })
            .take(count)
            .collect();
        if keys.len() != count {
            return Err(WriterError::unexpected("fill exceeded its close locks"));
        }
        let mut lots = BTreeMap::<u64, u128>::new();
        for (seq, ordinal) in keys {
            let lot = self
                .lots
                .get_mut(&seq)
                .ok_or_else(|| WriterError::unexpected("close lot missing"))?;
            lot.contracts.remove(&ordinal);
            if lot.contracts.is_empty() {
                self.lots.remove(&seq);
            }
            let closed = lots.entry(seq).or_default();
            *closed = closed.saturating_add(1);
        }
        if side == OptionSide::Short {
            let cover = fill.lots.saturating_mul(COVER);
            spend(ledger, order.account, LedgerAsset::Btc, cover, cover)?;
        }
        entries.extend(lots.into_iter().map(|(lot, contracts)| {
            (
                Some(order.account),
                OptionEvent::Position {
                    book: self.book.clone(),
                    lot,
                    order: fill.order,
                    side,
                    contracts,
                    action: OptionLotAction::Close,
                },
            )
        }));
        Ok(())
    }

    fn order_change(
        &self,
        order: u64,
        queued: bool,
        queued_at: Option<u64>,
        cancel_all: Option<u64>,
        change: OptionOrderChange,
    ) -> OptionEvent {
        OptionEvent::OrderChange {
            book: self.book.clone(),
            order,
            queued,
            queued_at,
            cancel_all,
            change,
        }
    }

    fn cancel(
        &mut self,
        tx: &mut Tx,
        ledger: &mut TradingLedger,
        account: AccountId,
        order: u64,
        cancel_all: Option<u64>,
        queued_at: Option<u64>,
    ) -> Result<OptionAnswer, WriterError> {
        let live = self.orders.get(&order).filter(|o| o.account == account);
        let (queued, changed) = if live.is_some() {
            let queued = self
                .seal
                .as_ref()
                .is_some_and(|seal| seal.orders.binary_search(&order).is_ok());
            (queued, OptionOrderChange::Cancel)
        } else {
            let change = self
                .gone
                .get(&order)
                .filter(|(owner, _)| *owner == account)
                .map(|(_, reason)| *reason)
                .ok_or_else(|| WriterError::refused("unknown option order"))?;
            (false, change)
        };
        let position = push(
            tx,
            Some(account),
            self.order_change(order, queued, queued_at, cancel_all, changed),
        )?;
        if queued {
            self.queued.push_back((position.seq(), order));
        } else if changed == OptionOrderChange::Cancel {
            let before = self.balances(ledger, [account]);
            self.remove(ledger, order, OptionOrderChange::AlreadyCancelled)?;
            let (balances, moves) = self.balance_changes(ledger, &before)?;
            if !moves.is_empty() {
                return Err(WriterError::unexpected("option cancel changed owned funds"));
            }
            let mut entries = vec![Reserves::default().entry(&self.book, order, account)];
            entries.extend(balances);
            append_entries(tx, entries)?;
        }
        let answer = OptionAnswer {
            position,
            reply: if queued {
                OptionReply::Queued
            } else {
                OptionReply::Change(changed)
            },
        };
        if let Some(request) = queued_at {
            self.cancel_answers.insert(request, answer);
        }
        Ok(answer)
    }

    fn remove(
        &mut self,
        ledger: &mut TradingLedger,
        order: u64,
        reason: OptionOrderChange,
    ) -> Result<(), WriterError> {
        let removed = self
            .orders
            .remove(&order)
            .ok_or_else(|| WriterError::unexpected("option order already gone"))?;
        let reserve = removed.reserve();
        spend(
            ledger,
            removed.account,
            LedgerAsset::Btc,
            reserve.btc,
            reserve.btc,
        )?;
        spend(
            ledger,
            removed.account,
            LedgerAsset::Usdt,
            reserve.usdt,
            reserve.usdt,
        )?;
        if closes(removed.effect).is_some() {
            for lot in self
                .lots
                .values_mut()
                .filter(|lot| lot.account == removed.account)
            {
                for contract in lot
                    .contracts
                    .values_mut()
                    .filter(|contract| contract.locked_by == Some(order))
                {
                    contract.locked_by = None;
                }
            }
        }
        if self.orders.is_empty() {
            self.occupied_since = None;
        }
        self.gone.insert(order, (removed.account, reason));
        Ok(())
    }

    fn contracts(&self, side: OptionSide) -> Vec<(u64, u8, AccountId)> {
        self.lots
            .iter()
            .filter(|(_, lot)| lot.side == side)
            .flat_map(|(lot, held)| {
                held.contracts
                    .keys()
                    .map(|ordinal| (*lot, *ordinal, held.account))
            })
            .collect()
    }
}

impl Book {
    pub(crate) fn option_seal_ready(&self, scheduled: UtcMicros) -> bool {
        !self.is_sealed()
            && (self.engine.open_count() == 0
                || self.last_scheduled().is_some_and(|at| at >= scheduled))
    }

    #[expect(
        clippy::too_many_lines,
        reason = "replay dispatch checks each option record kind"
    )]
    pub(crate) fn option_again(
        &mut self,
        tx: &mut Tx,
        record: &fbx_journal::Record,
        event: &OptionEvent,
    ) -> Result<(), WriterError> {
        if let OptionEvent::Seal { scheduled, .. } = event
            && !self.option_seal_ready(*scheduled)
        {
            return Err(WriterError::unexpected("option seal passed due spot work"));
        }
        let options = self
            .options
            .as_mut()
            .ok_or_else(|| WriterError::unexpected("an option record before format 3"))?;
        let account = || {
            record
                .account
                .ok_or_else(|| WriterError::unexpected("an option request names no account"))
        };
        let ledger = self.engine.ledger_mut();
        let moves = match event {
            OptionEvent::Sample {
                slot,
                sources,
                clock_healthy,
            } => {
                options.sample(tx, *slot, *clock_healthy, *sources.clone())?;
                Vec::new()
            }
            OptionEvent::Order {
                book,
                client_id,
                effect,
                cover,
                lots,
                limit_ticks,
                tif,
                ..
            } => {
                let ask = OptionPlace {
                    book: book.clone(),
                    account: account()?,
                    client_id: *client_id,
                    effect: *effect,
                    cover: *cover,
                    lots: *lots,
                    limit_ticks: *limit_ticks,
                    tif: *tif,
                };
                options.place(tx, ledger, &ask)?.1
            }
            OptionEvent::OrderRejected {
                book,
                client_id,
                effect,
                cover,
                lots,
                limit_ticks,
                tif,
                ..
            } => {
                let ask = OptionPlace {
                    book: book.clone(),
                    account: account()?,
                    client_id: *client_id,
                    effect: *effect,
                    cover: *cover,
                    lots: *lots,
                    limit_ticks: limit_ticks.unwrap_or(MAX_TICKS.saturating_add(1)),
                    tif: *tif,
                };
                options.place(tx, ledger, &ask)?.1
            }
            OptionEvent::Seal { scheduled, .. } => {
                options.seal(tx, *scheduled)?;
                Vec::new()
            }
            OptionEvent::Outcome { .. } => options.complete(tx, ledger)?.1,
            OptionEvent::SkipRange {
                first,
                last,
                reason,
                ..
            } => {
                options.skip(tx, *first, *last, *reason)?;
                Vec::new()
            }
            OptionEvent::OrderChange {
                queued_at: Some(_), ..
            } => {
                options.drain_one(tx, ledger)?;
                Vec::new()
            }
            OptionEvent::OrderChange {
                order,
                cancel_all: None,
                change,
                ..
            } if *change != OptionOrderChange::Expire => {
                options.cancel(tx, ledger, account()?, *order)?;
                Vec::new()
            }
            OptionEvent::Cutoff { .. } => {
                options.cutoff(tx, ledger)?;
                Vec::new()
            }
            OptionEvent::Fixing { .. } => {
                options.fix(tx)?;
                Vec::new()
            }
            OptionEvent::Settlement { .. } => options.settle(tx, ledger)?.1,
            OptionEvent::Archived { .. } => {
                options.archive(tx)?;
                Vec::new()
            }
            OptionEvent::Listed { .. }
            | OptionEvent::Mark { .. }
            | OptionEvent::OrderChange { .. }
            | OptionEvent::Reserve { .. }
            | OptionEvent::Fill { .. }
            | OptionEvent::Rotation { .. }
            | OptionEvent::Position { .. }
            | OptionEvent::Balance { .. }
            | OptionEvent::Exercise { .. }
            | OptionEvent::Conversion { .. } => {
                return Err(WriterError::unexpected(
                    "option group member without its initiating record",
                ));
            }
        };
        if tx.records.is_empty() {
            return Err(WriterError::unexpected(
                "option transition wrote no initiating record",
            ));
        }
        self.option_moves(moves)
    }
}
