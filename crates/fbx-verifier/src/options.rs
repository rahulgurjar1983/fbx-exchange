use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use fbx_budget::{OPTION_SAMPLE_PERIOD, OPTION_SEAL_PERIOD};
use fbx_core::{
    AccountId, Batch, BatchId, Collar, HoldReason, Lots, Order as AuctionOrder, OrderId, Outcome,
    Price, Rotation, Seq, Side, clear,
};
use fbx_journal::{
    Asset, Body, Checkpoint, ExpirySample, Ledger, OptionAsset, OptionEffect, OptionEvent,
    OptionHold, OptionLotAction, OptionMark, OptionOrderChange, OptionSide, OptionTimeInForce,
    Position, Record, RecordFormat, RecordHash, SealedOrder, SealedState, SeriesId, UtcMicros,
    covered_call_payment, ledger_id, option_fixing, option_mark,
};

const COVER: u128 = 100_000;
const TICK: u128 = 10_000;
const FEE: u128 = 4_000;

type Entry = (Option<AccountId>, OptionEvent);
type Available = BTreeMap<(AccountId, Asset), u128>;
type Totals = BTreeMap<(AccountId, Asset), (u128, u128, u128)>;

/// Expiry and publication cuts derived from a journal.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct OptionReplay {
    /// The latest settlement header whose full transaction was verified.
    pub settlement: Option<Position>,
    /// The latest verified settlement whose endpoint was confirmed.
    pub published: Option<Position>,
}

/// The first position whose option history could not be verified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionReplayError {
    position: Position,
    reason: String,
}

impl fmt::Display for OptionReplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.position, self.reason)
    }
}

impl std::error::Error for OptionReplayError {}

#[derive(Debug, Default)]
struct State {
    accounts: BTreeSet<AccountId>,
    house: Option<AccountId>,
    funded: bool,
    balances: Available,
    samples: Vec<ExpirySample>,
    series: Option<Series>,
    end: Option<u64>,
    confirmed: u64,
    result: OptionReplay,
}

#[derive(Debug)]
struct Series {
    book: SeriesId,
    listing: u64,
    cutoff: UtcMicros,
    cohort: Position,
    mark: Option<Mark>,
    frozen: bool,
    fixing: Option<(u64, u128)>,
    orders: BTreeMap<u64, Order>,
    lots: BTreeMap<u64, Lot>,
    seal: Option<Sealed>,
    rotation: Rotation,
    opening: BTreeMap<AccountId, u64>,
    newly_opened: BTreeSet<AccountId>,
}

#[derive(Debug, Clone, Copy)]
struct Mark {
    position: u64,
    slot: UtcMicros,
    index: u128,
    value: OptionMark,
}

#[derive(Debug)]
struct Sealed {
    sequence: u64,
    orders: Vec<u64>,
    outcome: Outcome,
}

#[derive(Debug)]
struct Lot {
    owner: AccountId,
    side: OptionSide,
    ordinals: BTreeMap<u8, Option<u64>>,
}

#[derive(Debug)]
struct Order {
    owner: AccountId,
    cohort: Position,
    effect: OptionEffect,
    remaining: u128,
    limit: u128,
    tif: OptionTimeInForce,
    arriving: bool,
}

impl Order {
    fn side(&self) -> Side {
        match self.effect {
            OptionEffect::OpenLong | OptionEffect::CloseShort => Side::Buy,
            OptionEffect::OpenShort | OptionEffect::CloseLong => Side::Sell,
        }
    }

    fn auction_order(&self, seq: u64) -> Result<SealedOrder, String> {
        Ok(SealedOrder {
            batch: self.cohort,
            order: AuctionOrder {
                account: self.owner,
                id: OrderId::new(u128::from(seq)),
                side: self.side(),
                price: Price::new(u64::try_from(self.limit).map_err(|error| error.to_string())?),
                lots: Lots::new(u64::try_from(self.remaining).map_err(|error| error.to_string())?),
                batch: BatchId::new(self.cohort.seq()),
                seq: Seq::new(seq),
            },
        })
    }

    fn close_side(&self) -> Option<OptionSide> {
        match self.effect {
            OptionEffect::CloseLong => Some(OptionSide::Long),
            OptionEffect::CloseShort => Some(OptionSide::Short),
            OptionEffect::OpenLong | OptionEffect::OpenShort => None,
        }
    }

    fn reserve(&self, book: &SeriesId, order: u64) -> OptionEvent {
        let buy = matches!(
            self.effect,
            OptionEffect::OpenLong | OptionEffect::CloseShort
        );
        OptionEvent::Reserve {
            book: book.clone(),
            order,
            long_lots: if self.effect == OptionEffect::CloseLong {
                self.remaining
            } else {
                0
            },
            short_lots: if self.effect == OptionEffect::CloseShort {
                self.remaining
            } else {
                0
            },
            btc_sats: if self.effect == OptionEffect::OpenShort {
                self.remaining.saturating_mul(COVER)
            } else {
                0
            },
            usdt_micros: if buy {
                self.remaining
                    .saturating_mul(self.limit)
                    .saturating_mul(TICK)
                    .saturating_add(u128::from(self.arriving).saturating_mul(FEE))
            } else {
                0
            },
        }
    }
}

fn event(record: &Record) -> Option<&OptionEvent> {
    match &record.body {
        Body::Option(event) => Some(event),
        _ => None,
    }
}

fn entry(record: &Record, expected: &Entry) -> bool {
    record.account == expected.0 && event(record) == Some(&expected.1)
}

/// Replays option expiry from an active journal starting at launch.
///
/// Inherited balance rows supply spot and custody movements. Opening order holds and the
/// surviving option positions are reconstructed from their causes. The fixing and settlement
/// rows are checked against the recorded observations and the resulting positions and balances.
/// A settlement is published only after confirmation reaches the derived group endpoint.
///
/// # Errors
///
/// Fails at a bad chain link, an invalid option transition, or a mismatched or incomplete group.
pub fn replay_options(records: &[Record]) -> Result<OptionReplay, OptionReplayError> {
    let mut state = State::default();
    let mut prior: Option<(&Record, RecordHash)> = None;
    let mut generations = BTreeSet::new();
    for record in records {
        let error = |reason: String| OptionReplayError {
            position: record.position,
            reason,
        };
        if let Some((previous, hash)) = prior {
            let parent = Checkpoint::new(previous.position, hash);
            if record.prev != hash
                || previous.position.seq().checked_add(1) != Some(record.position.seq())
            {
                return Err(error("record does not follow the active chain".to_owned()));
            }
            let changed = record.position.generation() != previous.position.generation();
            let valid = match &record.body {
                Body::FormatUpgrade { parent: named, .. } => {
                    changed
                        && *named == parent
                        && previous.format == RecordFormat::One
                        && record.format == RecordFormat::Two
                }
                Body::OptionsUpgrade { parent: named, .. } => {
                    changed
                        && *named == parent
                        && previous.format == RecordFormat::Two
                        && record.format == RecordFormat::Three
                }
                Body::RegionLossRecovery { parent: named, .. } => {
                    changed && *named == parent && previous.format == record.format
                }
                Body::Launch { .. } => false,
                _ => !changed && previous.format == record.format,
            };
            if !valid || (changed && !generations.insert(record.position.generation())) {
                return Err(error(
                    "record breaks the active generation ancestry".to_owned(),
                ));
            }
        } else {
            if !matches!(record.body, Body::Launch { .. })
                || record.position.seq() != 1
                || record.prev != RecordHash::ZERO
            {
                return Err(error(
                    "option replay requires the journal from launch".to_owned(),
                ));
            }
            generations.insert(record.position.generation());
        }
        let hash = record.hash().map_err(|why| error(why.to_string()))?;
        prior = Some((record, hash));
    }
    let mut tail = records;
    while let Some((record, rest)) = tail.split_first() {
        let used = state
            .step(record, rest)
            .map_err(|reason| OptionReplayError {
                position: record.position,
                reason,
            })?;
        tail = &rest[used..];
    }
    Ok(state.result)
}

impl State {
    fn step(&mut self, record: &Record, rest: &[Record]) -> Result<usize, String> {
        let seq = record.position.seq();
        match &record.body {
            Body::AccountOpened => {
                if let Some(account) = record.account
                    && self.accounts.insert(account)
                    && let Some(series) = self.series.as_mut()
                {
                    series.newly_opened.insert(account);
                }
            }
            Body::OptionsUpgrade {
                settlement_house, ..
            } => {
                if self.house.is_some() || !self.accounts.contains(settlement_house) {
                    return Err("settlement house must be an opened account".to_owned());
                }
                self.house = Some(*settlement_house);
            }
            Body::FaucetCredit { credits, .. }
                if self.house.is_some() && self.house == record.account =>
            {
                self.funded |= credits.iter().any(|credit| credit.asset == Asset::Usdt);
            }
            Body::CustodyBalance(balance) => {
                if let (Some(account), Ok(available)) =
                    (record.account, u128::try_from(balance.available))
                {
                    self.balances.insert((account, balance.asset), available);
                }
            }
            Body::SegmentConfirmed { segment, last, .. } => {
                if segment.first() <= self.confirmed || last.seq() >= seq {
                    return Err("confirmation is outside the active archive frontier".to_owned());
                }
                self.confirmed = last.seq();
                if self.end.is_some_and(|end| end <= last.seq()) {
                    self.result.published = self.result.settlement;
                }
            }
            Body::Option(option) => {
                if self.house.is_none() {
                    return Err("option event before upgrade".to_owned());
                }
                match option.as_ref() {
                    OptionEvent::Sample { slot, sources, .. } => {
                        let sample = ExpirySample {
                            record: seq,
                            slot: *slot,
                            sources: sources.as_ref().clone(),
                        };
                        sample.check().map_err(|why| why.to_string())?;
                        if sample.dual_index().is_none()
                            && let Some(series) = self.series.as_mut()
                        {
                            series.mark = None;
                        }
                        self.samples.push(sample);
                    }
                    OptionEvent::Listed {
                        book,
                        cutoff,
                        sample,
                        index_cents,
                        ..
                    } => {
                        if !self.funded
                            || self.series.is_some()
                            || !self.samples.last().is_some_and(|row| {
                                row.record == *sample && row.dual_index() == Some(*index_cents)
                            })
                        {
                            return Err(
                                "option listing has no eligible funding or sample".to_owned()
                            );
                        }
                        self.series = Some(Series {
                            book: book.clone(),
                            cutoff: *cutoff,
                            listing: seq,
                            cohort: record.position,
                            mark: None,
                            frozen: false,
                            fixing: None,
                            orders: BTreeMap::new(),
                            lots: BTreeMap::new(),
                            seal: None,
                            rotation: Rotation::new(),
                            opening: BTreeMap::new(),
                            newly_opened: BTreeSet::new(),
                        });
                    }
                    other => return self.series_step(record, rest, other),
                }
            }
            _ => {}
        }
        Ok(0)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "dispatch checks each expiry stage and its prerequisites"
    )]
    fn series_step(
        &mut self,
        record: &Record,
        rest: &[Record],
        option: &OptionEvent,
    ) -> Result<usize, String> {
        let seq = record.position.seq();
        let series = self
            .series
            .as_mut()
            .ok_or("option event without an active series")?;
        if option.series().is_some_and(|book| *book != series.book) {
            return Err("option event belongs to another series".to_owned());
        }
        match option {
            OptionEvent::Order {
                effect,
                lots,
                limit_ticks,
                mark_seq,
                tif,
                ..
            } => {
                let owner = record.account.ok_or("option order without account")?;
                let order = Order {
                    owner,
                    cohort: series.cohort,
                    effect: *effect,
                    remaining: *lots,
                    limit: *limit_ticks,
                    tif: *tif,
                    arriving: true,
                };
                if series.frozen || record.time >= series.cutoff {
                    return Err("option order admitted after cutoff".to_owned());
                }
                let mark = series
                    .current_mark(record.time)
                    .ok_or("option admission lacked a current mark")?;
                if mark.position != *mark_seq
                    || *limit_ticks > mark.index.div_ceil(1_000)
                    || (order.side() == Side::Buy && *limit_ticks > mark.value.band_ticks[1])
                    || (order.side() == Side::Sell && *limit_ticks < mark.value.band_ticks[0])
                {
                    return Err("option order differs from its admission mark".to_owned());
                }
                if order.effect == OptionEffect::OpenShort {
                    let house = self.house.ok_or("missing option settlement house")?;
                    let available = self
                        .balances
                        .get(&(house, Asset::Usdt))
                        .copied()
                        .unwrap_or(0);
                    let needed = series
                        .covered()
                        .saturating_add(*lots)
                        .saturating_mul(mark.index)
                        .saturating_mul(30);
                    if available < needed {
                        return Err("option admission exceeded current house float".to_owned());
                    }
                }
                return series.admit(record, rest, order, &mut self.balances);
            }
            OptionEvent::OrderChange {
                order,
                queued: false,
                change: OptionOrderChange::Cancel | OptionOrderChange::Expire,
                ..
            } => {
                let owner = record.account.ok_or("option cancel without owner")?;
                if series
                    .orders
                    .get(order)
                    .is_none_or(|live| live.owner != owner)
                {
                    return Err("option cancellation does not own the order".to_owned());
                }
                let before = series.totals(&self.balances, [owner]);
                series.remove(*order);
                let reserve = OptionEvent::Reserve {
                    book: series.book.clone(),
                    order: *order,
                    long_lots: 0,
                    short_lots: 0,
                    btc_sats: 0,
                    usdt_micros: 0,
                };
                let mut expected = vec![(record.account, reserve)];
                expected.extend(series.changed_balances(
                    &before,
                    &Available::new(),
                    &Available::new(),
                )?);
                return verify_rows(record, rest, &expected, &mut self.balances);
            }
            OptionEvent::Mark {
                sample,
                index_cents,
                volatility_ppm,
                mark_ticks,
                band_ticks,
                ..
            } => {
                let row = self
                    .samples
                    .last()
                    .filter(|row| row.record == *sample)
                    .ok_or("option mark has no current sample")?;
                let index = row.dual_index().ok_or("option mark has no dual index")?;
                let model = option_mark(
                    series.book.expiry(),
                    row.slot,
                    series.book.strike_cents(),
                    index,
                    &self.samples,
                )
                .ok_or("option mark is outside the model domain")?;
                if series.frozen
                    || row.slot >= series.cutoff
                    || (
                        index,
                        model.volatility_ppm,
                        model.mark_ticks,
                        model.band_ticks,
                    ) != (*index_cents, *volatility_ppm, *mark_ticks, *band_ticks)
                {
                    return Err("option mark differs from model version 1".to_owned());
                }
                series.mark = Some(Mark {
                    position: seq,
                    slot: row.slot,
                    index,
                    value: model,
                });
            }
            OptionEvent::Seal {
                scheduled,
                mark_seq,
                reference_ticks,
                commitment,
                ..
            } => {
                series.seal(record, *scheduled, *mark_seq, *reference_ticks, commitment)?;
            }
            OptionEvent::Outcome {
                batch,
                lots,
                price_ticks,
                hold,
                last_seq,
                ..
            } => {
                let group = group(record, rest, &series.book, *last_seq)?;
                let before = series.totals(
                    &self.balances,
                    series
                        .orders
                        .values()
                        .map(|order| order.owner)
                        .chain([fee_account()]),
                );
                let (credits, debits) =
                    series.outcome(*batch, *lots, *price_ticks, *hold, group)?;
                let expected = series.changed_balances(&before, &credits, &debits)?;
                if !group
                    .iter()
                    .filter(|row| matches!(event(row), Some(OptionEvent::Balance { .. })))
                    .map(|row| (row.account, event(row)))
                    .eq(expected.iter().map(|(owner, body)| (*owner, Some(body))))
                {
                    return Err(
                        "option outcome balances differ from funded fills and fees".to_owned()
                    );
                }
                read_balances(&mut self.balances, group);
                return Ok(group.len());
            }
            OptionEvent::Cutoff {
                cutoff, last_seq, ..
            } => {
                if series.frozen
                    || series.seal.is_some()
                    || *cutoff != series.cutoff
                    || record.time < *cutoff
                {
                    return Err("invalid option cutoff".to_owned());
                }
                let group = group(record, rest, &series.book, *last_seq)?;
                let expired: Vec<_> = group
                    .iter()
                    .filter_map(|item| match event(item) {
                        Some(OptionEvent::OrderChange {
                            order,
                            queued: false,
                            change: OptionOrderChange::Expire,
                            ..
                        }) => Some((*order, item.account)),
                        _ => None,
                    })
                    .collect();
                if !expired.into_iter().eq(series
                    .orders
                    .iter()
                    .map(|(id, order)| (*id, Some(order.owner))))
                {
                    return Err("option cutoff did not expire the outstanding orders".to_owned());
                }
                let before = series.totals(
                    &self.balances,
                    series.orders.values().map(|order| order.owner),
                );
                for id in series.orders.keys().copied().collect::<Vec<_>>() {
                    series.remove(id);
                }
                series.frozen = true;
                let expected =
                    series.changed_balances(&before, &Available::new(), &Available::new())?;
                if !group
                    .iter()
                    .filter(|row| matches!(event(row), Some(OptionEvent::Balance { .. })))
                    .map(|row| (row.account, event(row)))
                    .eq(expected.iter().map(|(owner, body)| (*owner, Some(body))))
                {
                    return Err("option cutoff balances differ from released holds".to_owned());
                }
                read_balances(&mut self.balances, group);
                return Ok(group.len());
            }
            OptionEvent::Fixing {
                expiry,
                evaluated_at,
                step,
                price_cents,
                evidence,
                valid_slots,
                earlier_failures,
            } => {
                let expected = option_fixing(*expiry, series.listing, &self.samples, record.time)
                    .map_err(|why| why.to_string())?
                    .ok_or("no eligible option fixing")?;
                if !series.frozen
                    || series.fixing.is_some()
                    || *expiry != series.book.expiry()
                    || (*evaluated_at, *step, *price_cents, *valid_slots)
                        != (
                            expected.evaluated_at,
                            expected.step,
                            expected.price_cents,
                            expected.valid_slots,
                        )
                    || *evidence != expected.evidence
                    || *earlier_failures != expected.earlier_failures
                {
                    return Err("option fixing differs from the first eligible window".to_owned());
                }
                series.fixing = Some((seq, *price_cents));
            }
            OptionEvent::Settlement {
                fixing,
                payout_micros,
                contracts,
                last_seq,
                ..
            } => {
                let house = self.house.ok_or("settlement house missing")?;
                let (fix_id, fixing_cents) = series.fixing.ok_or("settlement before fixing")?;
                if fix_id != *fixing || self.end.is_some() {
                    return Err("wrong fixing or duplicate option settlement".to_owned());
                }
                let group = group(record, rest, &series.book, *last_seq)?;
                let expected = series.settlement(
                    &self.balances,
                    house,
                    fixing_cents,
                    *payout_micros,
                    *contracts,
                )?;
                if group.len() != expected.len()
                    || !group
                        .iter()
                        .zip(&expected)
                        .all(|(row, expected)| entry(row, expected))
                {
                    return Err("option settlement differs from the ordered exercise, transfer and balance rows".to_owned());
                }
                series.lots.clear();
                read_balances(&mut self.balances, group);
                self.result.settlement = Some(record.position);
                self.end = Some(*last_seq);
                return Ok(group.len());
            }
            OptionEvent::Archived { settlement, .. } => {
                if self.end.is_none_or(|end| end > self.confirmed)
                    || self.result.settlement.map(Position::seq) != Some(*settlement)
                {
                    return Err(
                        "option archive precedes complete settlement confirmation".to_owned()
                    );
                }
                self.series = None;
                self.end = None;
            }
            OptionEvent::OrderChange { .. }
            | OptionEvent::SkipRange { .. }
            | OptionEvent::OrderRejected { .. } => (),
            _ => return Err("orphaned option group member".to_owned()),
        }
        Ok(0)
    }
}

fn group<'a>(
    header: &Record,
    rest: &'a [Record],
    book: &SeriesId,
    last: u64,
) -> Result<&'a [Record], String> {
    let count = last
        .checked_sub(header.position.seq())
        .and_then(|n| usize::try_from(n).ok())
        .ok_or("invalid option endpoint")?;
    let group = rest.get(..count).ok_or("incomplete option group")?;
    if !group.iter().all(|row| {
        row.position.generation() == header.position.generation()
            && row.time == header.time
            && event(row).and_then(OptionEvent::series) == Some(book)
    }) {
        return Err("option group crossed its series, generation or writer time".to_owned());
    }
    Ok(group)
}

const fn asset_of(asset: OptionAsset) -> Asset {
    match asset {
        OptionAsset::Btc => Asset::Btc,
        OptionAsset::Usdt => Asset::Usdt,
    }
}

fn post(balance: &mut u128, delta: u128) -> Result<(), String> {
    *balance = balance.checked_add(delta).ok_or("option ledger overflow")?;
    Ok(())
}

fn read_balances(balances: &mut Available, group: &[Record]) {
    for row in group {
        if let (
            Some(owner),
            Some(OptionEvent::Balance {
                asset, available, ..
            }),
        ) = (row.account, event(row))
        {
            balances.insert((owner, asset_of(*asset)), *available);
        }
    }
}

fn fee_account() -> AccountId {
    ledger_id(Ledger::Fees, Asset::Usdt)
}

fn verify_rows(
    header: &Record,
    tail: &[Record],
    expected: &[Entry],
    balances: &mut Available,
) -> Result<usize, String> {
    let rows = tail
        .get(..expected.len())
        .ok_or("incomplete option order transaction")?;
    if !rows.iter().zip(expected).all(|(row, expected)| {
        row.time == header.time
            && row.position.generation() == header.position.generation()
            && entry(row, expected)
    }) {
        return Err("option order was not reserved at admission or released on cancel".to_owned());
    }
    read_balances(balances, rows);
    Ok(rows.len())
}

impl Series {
    fn current_mark(&self, now: UtcMicros) -> Option<Mark> {
        let period = u64::try_from(OPTION_SAMPLE_PERIOD.as_micros()).ok()?;
        self.mark.filter(|mark| {
            now.get()
                .checked_sub(mark.slot.get())
                .is_some_and(|age| age < period)
        })
    }

    fn covered(&self) -> u128 {
        let positions = self
            .lots
            .values()
            .filter(|lot| lot.side == OptionSide::Short)
            .fold(0_u128, |sum, lot| {
                sum.saturating_add(u128::try_from(lot.ordinals.len()).unwrap_or(u128::MAX))
            });
        self.orders
            .values()
            .filter(|order| order.effect == OptionEffect::OpenShort)
            .fold(positions, |sum, order| sum.saturating_add(order.remaining))
    }

    fn seal(
        &mut self,
        record: &Record,
        scheduled: UtcMicros,
        mark_id: Option<u64>,
        reference_ticks: Option<u128>,
        commitment: &str,
    ) -> Result<(), String> {
        let period =
            u64::try_from(OPTION_SEAL_PERIOD.as_micros()).map_err(|why| why.to_string())?;
        if self.seal.is_some()
            || self.frozen
            || self.orders.is_empty()
            || record.time >= self.cutoff
            || scheduled > record.time
            || record.time.get().saturating_sub(scheduled.get()) >= period
            || scheduled.get().checked_rem(period) != Some(0)
        {
            return Err("option seal outside its eligible slot".to_owned());
        }
        for owner in std::mem::take(&mut self.newly_opened) {
            self.opening.insert(owner, record.position.seq());
        }
        let orders = self
            .orders
            .iter()
            .map(|(id, order)| order.auction_order(*id))
            .collect::<Result<Vec<_>, _>>()?;
        let rotation: Rotation = orders
            .iter()
            .map(|held| {
                let owner = held.order.account;
                let number = self.rotation.get(owner).unwrap_or_else(|| {
                    BatchId::new(self.opening.get(&owner).copied().unwrap_or(self.listing))
                });
                (owner, number)
            })
            .collect();
        let current = self.current_mark(record.time);
        if current.map(|mark| mark.position) != mark_id
            || current.map(|mark| mark.value.reference_ticks) != reference_ticks
        {
            return Err("option seal differs from its frozen mark".to_owned());
        }
        let reference = reference_ticks
            .map(u64::try_from)
            .transpose()
            .map_err(|why| why.to_string())?
            .map(Price::new);
        let sealing = SealedState {
            book: self.book.as_str(),
            batch: record.position,
            scheduled,
            rule_version: 1,
            reference,
            rotation: &rotation,
            orders: &orders,
        };
        if sealing
            .commitment()
            .map_err(|why| why.to_string())?
            .to_string()
            != commitment
        {
            return Err("option seal commitment differs from the admitted orders".to_owned());
        }
        let input: Vec<_> = orders.into_iter().map(|held| held.order).collect();
        let mut outcome = clear(&Batch {
            orders: &input,
            current: BatchId::new(self.cohort.seq()),
            reference,
            rotation: &rotation,
            collar: Collar::from_basis_points(u64::MAX),
        })
        .map_err(|why| why.to_string())?;
        if let (Some(mark), Outcome::Clear(result)) = (current, &outcome)
            && !(mark.value.band_ticks[0]..=mark.value.band_ticks[1])
                .contains(&u128::from(result.price.ticks()))
        {
            outcome = Outcome::Hold(HoldReason::Collar);
        }
        self.cohort = record.position;
        self.seal = Some(Sealed {
            sequence: record.position.seq(),
            orders: self.orders.keys().copied().collect(),
            outcome,
        });
        Ok(())
    }

    fn admit(
        &mut self,
        row: &Record,
        tail: &[Record],
        order: Order,
        balances: &mut Available,
    ) -> Result<usize, String> {
        let seq = row.position.seq();
        let before = self.totals(balances, [order.owner]);
        let reserve = order.reserve(&self.book, seq);
        self.lock(seq, &order)?;
        self.orders.insert(seq, order);
        let mut rows = vec![(row.account, reserve)];
        rows.extend(self.changed_balances(&before, &Available::new(), &Available::new())?);
        verify_rows(row, tail, &rows, balances)
    }

    fn reserves(&self, owner: AccountId, asset: Asset) -> (u128, u128) {
        let holds = self
            .orders
            .values()
            .filter(|order| order.owner == owner)
            .fold(0_u128, |total, order| {
                let value = match (asset, order.effect) {
                    (Asset::Btc, OptionEffect::OpenShort) => order.remaining.saturating_mul(COVER),
                    (Asset::Usdt, OptionEffect::OpenLong | OptionEffect::CloseShort) => order
                        .remaining
                        .saturating_mul(order.limit)
                        .saturating_mul(TICK)
                        .saturating_add(if order.arriving { FEE } else { 0 }),
                    _ => 0,
                };
                total.saturating_add(value)
            });
        let covered = if asset == Asset::Btc {
            self.lots
                .values()
                .filter(|lot| lot.owner == owner && lot.side == OptionSide::Short)
                .fold(0_u128, |total, lot| {
                    total.saturating_add(
                        u128::try_from(lot.ordinals.len())
                            .unwrap_or(u128::MAX)
                            .saturating_mul(COVER),
                    )
                })
        } else {
            0
        };
        (holds, covered)
    }

    fn totals(&self, balances: &Available, owners: impl IntoIterator<Item = AccountId>) -> Totals {
        owners
            .into_iter()
            .flat_map(|owner| {
                [Asset::Btc, Asset::Usdt].map(|asset| {
                    let key = (owner, asset);
                    let available = balances.get(&key).copied().unwrap_or(0);
                    let (order, position) = self.reserves(owner, asset);
                    (key, (available, order, position))
                })
            })
            .collect()
    }

    fn changed_balances(
        &self,
        before: &Totals,
        credits: &Available,
        debits: &Available,
    ) -> Result<Vec<Entry>, String> {
        let mut rows = Vec::new();
        let mut keys: Vec<_> = before.keys().copied().collect();
        keys.sort_by_key(|&(owner, asset)| (owner, asset == Asset::Usdt));
        for key in keys {
            let Some(&(previous, old_order, old_position)) = before.get(&key) else {
                continue;
            };
            let (owner, asset) = key;
            let (order_reserved, position_reserved) = self.reserves(owner, asset);
            let available = previous
                .checked_add(old_order)
                .and_then(|total| total.checked_add(old_position))
                .and_then(|total| total.checked_add(credits.get(&key).copied().unwrap_or(0)))
                .and_then(|total| total.checked_sub(debits.get(&key).copied().unwrap_or(0)))
                .and_then(|total| total.checked_sub(order_reserved))
                .and_then(|total| total.checked_sub(position_reserved))
                .ok_or("option order attempted to spend funds it did not hold")?;
            if (available, order_reserved, position_reserved) != (previous, old_order, old_position)
            {
                let asset = if asset == Asset::Btc {
                    OptionAsset::Btc
                } else {
                    OptionAsset::Usdt
                };
                rows.push((
                    Some(owner),
                    OptionEvent::Balance {
                        book: self.book.clone(),
                        asset,
                        available,
                        order_reserved,
                        position_reserved,
                    },
                ));
            }
        }
        Ok(rows)
    }

    fn lock(&mut self, id: u64, order: &Order) -> Result<(), String> {
        let Some(side) = order.close_side() else {
            return Ok(());
        };
        let count = usize::try_from(order.remaining).map_err(|why| why.to_string())?;
        let mut locked = 0_usize;
        for lock in self
            .lots
            .values_mut()
            .filter(|lot| lot.owner == order.owner && lot.side == side)
            .flat_map(|lot| lot.ordinals.values_mut())
            .filter(|lock| lock.is_none())
            .take(count)
        {
            *lock = Some(id);
            locked = locked.saturating_add(1);
        }
        if locked == count {
            Ok(())
        } else {
            Err("close order lacks its owned lots".to_owned())
        }
    }

    fn remove(&mut self, id: u64) {
        self.orders.remove(&id);
        for lock in self
            .lots
            .values_mut()
            .flat_map(|lot| lot.ordinals.values_mut())
        {
            if *lock == Some(id) {
                *lock = None;
            }
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "replay checks the complete ordered outcome and its flows"
    )]
    fn outcome(
        &mut self,
        batch: u64,
        lots: u128,
        price: Option<u128>,
        hold: Option<OptionHold>,
        group: &[Record],
    ) -> Result<(Available, Available), String> {
        let sealed = self.seal.take().ok_or("option outcome without seal")?;
        if batch != sealed.sequence {
            return Err("option outcome names the wrong seal".to_owned());
        }
        let (expected_price, expected_lots, expected_hold, mut fills, mut rotation) =
            match sealed.outcome {
                Outcome::Clear(clear) => (
                    Some(u128::from(clear.price.ticks())),
                    u128::from(clear.volume.get()),
                    None,
                    clear.fills,
                    clear.tie_winners,
                ),
                Outcome::Hold(reason) => (
                    None,
                    0,
                    Some(match reason {
                        HoldReason::Collar => OptionHold::Collar,
                        HoldReason::NoReference => OptionHold::NoReference,
                    }),
                    BTreeMap::new(),
                    BTreeSet::new(),
                ),
                Outcome::NoTrade => (None, 0, None, BTreeMap::new(), BTreeSet::new()),
            };
        if (price, lots, hold) != (expected_price, expected_lots, expected_hold) {
            return Err("option outcome differs from the sealed allocation".to_owned());
        }
        let orders = sealed.orders;
        let mut credits = Available::new();
        let mut debits = Available::new();
        let mut previous = 0;
        let mut bought = 0_u128;
        let mut sold = 0_u128;
        let mut tail = group;
        while let Some((row, rest)) = tail.split_first() {
            tail = rest;
            match event(row) {
                Some(OptionEvent::Fill {
                    batch: fill_batch,
                    order,
                    lots,
                    price_ticks,
                    fee_micros,
                    ..
                }) => {
                    if *fill_batch != batch
                        || Some(*price_ticks) != price
                        || *order <= previous
                        || orders.binary_search(order).is_err()
                        || fills
                            .remove(&OrderId::new(u128::from(*order)))
                            .map(|lots| u128::from(lots.get()))
                            != Some(*lots)
                    {
                        return Err(
                            "option fill differs from its sealed order or clearing price"
                                .to_owned(),
                        );
                    }
                    previous = *order;
                    let live = self
                        .orders
                        .get_mut(order)
                        .ok_or("option fill without admission")?;
                    let is_buy = matches!(
                        live.effect,
                        OptionEffect::OpenLong | OptionEffect::CloseShort
                    );
                    let fee = if live.arriving {
                        FEE.min(lots.saturating_mul(*price_ticks).saturating_mul(TICK))
                    } else {
                        0
                    };
                    if row.account != Some(live.owner)
                        || *fee_micros != fee
                        || (is_buy && *price_ticks > live.limit)
                        || (!is_buy && *price_ticks < live.limit)
                    {
                        return Err("option fill has the wrong account, fee or limit".to_owned());
                    }
                    live.remaining = live
                        .remaining
                        .checked_sub(*lots)
                        .ok_or("option order overfilled")?;
                    let owner = live.owner;
                    let gross = lots
                        .checked_mul(*price_ticks)
                        .and_then(|value| value.checked_mul(TICK))
                        .ok_or("option fill premium overflow")?;
                    if is_buy {
                        post(
                            debits.entry((owner, Asset::Usdt)).or_default(),
                            gross.checked_add(fee).ok_or("option debit overflow")?,
                        )?;
                    } else {
                        post(
                            credits.entry((owner, Asset::Usdt)).or_default(),
                            gross.checked_sub(fee).ok_or("option credit underflow")?,
                        )?;
                    }
                    post(
                        credits.entry((fee_account(), Asset::Usdt)).or_default(),
                        fee,
                    )?;
                    let effect = live.effect;
                    let close = live.close_side();
                    let total = if is_buy { &mut bought } else { &mut sold };
                    *total = total
                        .checked_add(*lots)
                        .ok_or("option fill volume overflow")?;
                    tail = self.positions(tail, *order, owner, effect, close, *lots)?;
                }
                Some(OptionEvent::OrderChange {
                    order,
                    queued: false,
                    change: OptionOrderChange::Expire,
                    ..
                }) => {
                    if orders.binary_search(order).is_err()
                        || !self.orders.get(order).is_some_and(|live| {
                            live.tif == OptionTimeInForce::Ioc
                                && live.remaining > 0
                                && Some(live.owner) == row.account
                        })
                    {
                        return Err("option outcome expired an ineligible order".to_owned());
                    }
                    self.remove(*order);
                }
                Some(OptionEvent::Rotation {
                    batch: named,
                    rotation: next,
                    ..
                }) => {
                    let owner = row.account.ok_or("option rotation without an account")?;
                    if *named != batch || *next != batch || !rotation.remove(&owner) {
                        return Err("option rotation differs from the tie allocation".to_owned());
                    }
                    self.rotation
                        .record_winners(&BTreeSet::from([owner]), BatchId::new(batch));
                }
                Some(OptionEvent::Reserve { .. } | OptionEvent::Balance { .. }) => (),
                _ => return Err("unexpected member of an option outcome".to_owned()),
            }
        }
        for id in orders {
            if let Some(order) = self.orders.get_mut(&id) {
                if order.remaining == 0 {
                    self.remove(id);
                } else if order.tif == OptionTimeInForce::Ioc {
                    return Err("option outcome retained an unfilled IOC".to_owned());
                } else {
                    order.arriving = false;
                }
            }
        }
        if bought == lots && sold == lots && fills.is_empty() && rotation.is_empty() {
            Ok((credits, debits))
        } else {
            Err("unbalanced option fill volume".to_owned())
        }
    }

    fn positions<'a>(
        &mut self,
        mut rows: &'a [Record],
        order: u64,
        owner: AccountId,
        effect: OptionEffect,
        close: Option<OptionSide>,
        count: u128,
    ) -> Result<&'a [Record], String> {
        let mut changes = Vec::new();
        if let Some(side) = close {
            let mut remaining = count;
            for (&id, lot) in &mut self.lots {
                let mut closed = 0_u128;
                lot.ordinals.retain(|_, lock| {
                    if *lock == Some(order) && remaining > 0 {
                        remaining = remaining.saturating_sub(1);
                        closed = closed.saturating_add(1);
                        false
                    } else {
                        true
                    }
                });
                if closed != 0 {
                    changes.push((id, side, closed, OptionLotAction::Close));
                }
            }
            if remaining != 0 {
                return Err("close fill lacks owned contracts".to_owned());
            }
            self.lots.retain(|_, lot| !lot.ordinals.is_empty());
        } else {
            let id = rows
                .first()
                .ok_or("opening fill lacks a position")?
                .position
                .seq();
            let side = if effect == OptionEffect::OpenLong {
                OptionSide::Long
            } else {
                OptionSide::Short
            };
            let ordinals = (0..u8::try_from(count).map_err(|why| why.to_string())?)
                .map(|n| (n, None))
                .collect();
            self.lots.insert(
                id,
                Lot {
                    owner,
                    side,
                    ordinals,
                },
            );
            changes.push((id, side, count, OptionLotAction::Open));
        }
        for (lot, side, contracts, action) in changes {
            let (row, rest) = rows
                .split_first()
                .ok_or("fill lacks its option position changes")?;
            if !entry(
                row,
                &(
                    Some(owner),
                    OptionEvent::Position {
                        book: self.book.clone(),
                        lot,
                        order,
                        side,
                        contracts,
                        action,
                    },
                ),
            ) {
                return Err("option position differs from the fill or its locks".to_owned());
            }
            rows = rest;
        }
        Ok(rows)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "exercises, ranked pair transfers and final balances are checked in wire order"
    )]
    fn settlement(
        &self,
        balances: &Available,
        house: AccountId,
        fixing: u128,
        payout: u128,
        contracts: u128,
    ) -> Result<Vec<Entry>, String> {
        let strike = self.book.strike_cents();
        let expected = covered_call_payment(strike, fixing, 0).ok_or("invalid settlement price")?;
        let survivors = |side| {
            self.lots
                .iter()
                .filter(move |(_, lot)| lot.side == side)
                .flat_map(|(id, lot)| {
                    lot.ordinals
                        .keys()
                        .map(|ordinal| (*id, *ordinal, lot.owner))
                })
        };
        let longs = survivors(OptionSide::Long);
        let shorts = survivors(OptionSide::Short);
        let count = usize::try_from(contracts).map_err(|why| why.to_string())?;
        if payout != expected.payout_micros
            || longs.clone().count() != count
            || shorts.clone().count() != count
        {
            return Err(
                "option obligation or contract count differs from surviving positions".to_owned(),
            );
        }

        let available = |owner, asset| balances.get(&(owner, asset)).copied().unwrap_or(0);
        let mut cash = available(house, Asset::Usdt);
        let mut credits = BTreeMap::<(AccountId, Asset), u128>::new();
        let mut debits = BTreeMap::<(AccountId, Asset), u128>::new();
        let mut rows = Vec::new();
        for (&id, lot) in &self.lots {
            let contracts = u128::try_from(lot.ordinals.len()).map_err(|why| why.to_string())?;
            rows.push((
                Some(lot.owner),
                OptionEvent::Exercise {
                    book: self.book.clone(),
                    lot: id,
                    side: lot.side,
                    contracts,
                    payout_micros: payout
                        .checked_mul(contracts)
                        .ok_or("option obligation overflow")?,
                },
            ));
        }
        for ((long_lot, long_ordinal, long), (lot, ordinal, short)) in longs.zip(shorts) {
            let result =
                covered_call_payment(strike, fixing, cash).ok_or("invalid covered settlement")?;
            cash = cash
                .checked_sub(result.long_cash)
                .ok_or("insufficient settlement cash")?;
            post(
                credits.entry((short, Asset::Btc)).or_default(),
                result.release_sats,
            )?;
            if payout == 0 {
                continue;
            }
            post(
                debits.entry((house, Asset::Usdt)).or_default(),
                result.long_cash,
            )?;
            post(
                credits.entry((long, Asset::Usdt)).or_default(),
                result.long_cash,
            )?;
            post(
                credits.entry((house, Asset::Btc)).or_default(),
                result.house_sats,
            )?;
            post(
                credits.entry((long, Asset::Btc)).or_default(),
                result.long_sats,
            )?;
            rows.push((
                Some(short),
                OptionEvent::Conversion {
                    book: self.book.clone(),
                    lot,
                    ordinal,
                    long_lot,
                    long_ordinal,
                    sats: result.house_sats,
                    usdt_micros: result.long_cash,
                    in_kind_sats: result.long_sats,
                },
            ));
        }
        let accounts: BTreeSet<_> = self
            .lots
            .values()
            .map(|lot| lot.owner)
            .chain([house])
            .collect();
        for owner in accounts {
            for asset in [OptionAsset::Btc, OptionAsset::Usdt] {
                let key = (owner, asset_of(asset));
                let previous = available(owner, key.1);
                let new = previous
                    .checked_add(credits.get(&key).copied().unwrap_or(0))
                    .and_then(|balance| balance.checked_sub(debits.get(&key).copied().unwrap_or(0)))
                    .ok_or("option settlement exceeded shared funds")?;
                let released = asset == OptionAsset::Btc
                    && self
                        .lots
                        .values()
                        .any(|lot| lot.side == OptionSide::Short && lot.owner == owner);
                if new != previous || released {
                    rows.push((
                        Some(owner),
                        OptionEvent::Balance {
                            book: self.book.clone(),
                            asset,
                            available: new,
                            order_reserved: 0,
                            position_reserved: 0,
                        },
                    ));
                }
            }
        }
        Ok(rows)
    }
}
