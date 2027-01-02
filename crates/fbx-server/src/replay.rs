use std::collections::{BTreeMap, BTreeSet, VecDeque};

use fbx_budget::{Op, REPLAY_CHUNK, Threshold};
use fbx_core::engine::{Fills, Place, QueuedRequest, SpotMarket};
use fbx_core::{AccountId, OrderId, Price};
use fbx_io::JournalDb;
use fbx_journal::{
    Body, Chain, CustodyEvent, Generation, Position, Record, RecordFormat, RecordedOutcome,
    SNAPSHOT_FORMAT_2, SNAPSHOT_FORMAT_5, SegmentKey,
};

use crate::book::{Book, Confirmed, RecoveryFinal, Tx};
use crate::error::WriterError;
use crate::ledgers::Landing;
use crate::snapshot;
use crate::writer::{RULE_VERSION, Request};
use fbx_journal::RULE_VERSION_2;

/// Rebuilds the writer from the journal by writing it again.
///
/// Each record that starts a transaction gives the request, seal or outcome that made it; the
/// writer's own code makes it again on a copy of the chain, and the records it writes must equal
/// the journal's, field for field and hash for hash. So the chain is checked from launch, no
/// record can be missing, extra or changed, and a recorded outcome is applied as recorded,
/// never cleared again (spec 1 Records 4).
/// What a replay calls before each bounded step, so its caller can check its lease (spec 1e).
pub(crate) trait Pace {
    /// Runs before `op`; an error stops the replay.
    fn pace(&mut self, op: Op) -> impl Future<Output = Result<(), WriterError>> + Send;
    /// The journal, for the bounded reads a `segment_confirmed` needs; `None` where there is
    /// none to read, so a confirmation cannot be checked and is refused.
    fn journal(&mut self) -> Option<&mut JournalDb>;
}

/// Paces a replay by the journal's lease: a check at the unit threshold, then `op` noted in
/// the trace.
pub(crate) struct Lease<'a>(pub(crate) &'a mut JournalDb);

impl Pace for Lease<'_> {
    async fn pace(&mut self, op: Op) -> Result<(), WriterError> {
        crate::writer::check(self.0, Threshold::Unit).await?;
        self.0.note(op);
        Ok(())
    }

    fn journal(&mut self) -> Option<&mut JournalDb> {
        Some(self.0)
    }
}

/// Paces a replay that holds no lease: each step is only noted in the trace.
struct Unleased<'a>(&'a mut JournalDb);

impl Pace for Unleased<'_> {
    async fn pace(&mut self, op: Op) -> Result<(), WriterError> {
        self.0.note(op);
        Ok(())
    }

    fn journal(&mut self) -> Option<&mut JournalDb> {
        Some(self.0)
    }
}

/// The records a full replay keeps ahead of the next transaction.
///
/// It is four times [`fbx_budget::BOOK_OPEN_MAX`], above the largest transaction a book at that
/// limit writes (an outcome with its fills, rotations and balances). A longer transaction is
/// refused, never taken.
pub const REPLAY_LOOKAHEAD: usize = 40_000;

/// What a full replay read, and the most records it held at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Replayed {
    /// The records replayed, from the launch to the head.
    pub records: u64,
    /// The generations those records belong to.
    pub generations: usize,
    /// The most records the replay held at once.
    pub held_max: usize,
}

/// What a start's replay read (plan 1zzp).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartReplay {
    /// The records replayed: from the launch, or after the record the snapshot covers.
    pub rows: u64,
    /// The most records the replay held at once.
    pub held_max: usize,
    /// The progress lines the start printed, in order.
    pub progress: Vec<String>,
    /// The position the snapshot the start wrote covers, if it wrote one.
    pub snapshot: Option<Position>,
}

/// Replays the whole journal `db` reads from its launch, holding no lease and writing nothing.
///
/// It is [`replay_from_launch_windowed`] with pages of [`fbx_budget::RECORDS_PAGE`] records and
/// a look-ahead of [`REPLAY_LOOKAHEAD`].
///
/// # Errors
///
/// As [`replay_from_launch_windowed`].
pub async fn replay_from_launch(db: &mut JournalDb) -> Result<Replayed, WriterError> {
    replay_from_launch_windowed(db, fbx_budget::RECORDS_PAGE, REPLAY_LOOKAHEAD).await
}

/// Replays the whole journal `db` reads from its launch through a window of records.
///
/// It runs the launch check and the per-transaction step a writer runs at a start from the
/// launch ([`crate::Writer::start_from_launch`]): the check that a release can read a host's
/// journal (plan 1zzc section 8, condition 2). It holds no lease and writes nothing. It reads
/// pages of `page` records and keeps at least `lookahead` records after the next transaction's
/// first, so it never holds more than `lookahead` plus `page` records once past the launch; a
/// transaction longer than that is refused. It uses no snapshot, so every snapshot record is
/// checked against the state it covers.
///
/// # Errors
///
/// Fails with [`WriterError::is_replay`] if the journal holds anything the writer would not
/// write or a transaction longer than the window, if the journal is empty, and on a database
/// error.
pub async fn replay_from_launch_windowed(
    db: &mut JournalDb,
    page: usize,
    lookahead: usize,
) -> Result<Replayed, WriterError> {
    let mut window = Window::new(0, page, lookahead, Hold::Unleased);
    window.fill_to(db, window.want.max(2)).await?;
    let launch: Vec<Record> = window.records.iter().take(2).cloned().collect();
    let (chain, book, used) = launch_state(&launch)?;
    let mut read = Read::default();
    read.took(window.records.drain(..launch.len()), false);
    let mut state = Replaying::after(chain, book, used)?;
    window.replay(db, &mut state, &mut read).await?;
    state.finish();
    Ok(Replayed {
        records: read.records,
        generations: read.generations.len(),
        held_max: window.held_max,
    })
}

/// Replays the journal `db` reads from its launch through the window a start reads under its
/// lease (plan 1zzp), or answers `None` if the journal is empty.
///
/// It is [`replay_from_launch_windowed`]'s replay, paced by the lease and printing its progress.
pub(crate) async fn start_from_launch(
    db: &mut JournalDb,
) -> Result<Option<(Chain, Book, StartReplay)>, WriterError> {
    let mut window = Window::leased(1);
    window.fill_to(db, window.want.max(2)).await?;
    if window.records.is_empty() {
        return Ok(None);
    }
    let launch: Vec<Record> = window.records.iter().take(2).cloned().collect();
    let (chain, book, used) = launch_state(&launch)?;
    let mut read = Read::default();
    read.took(window.records.drain(..launch.len()), true);
    let mut state = Replaying::after(chain, book, used)?;
    window.replay(db, &mut state, &mut read).await?;
    let (chain, book) = state.finish();
    Ok(Some((chain, book, read.start(window.held_max))))
}

/// Replays the records `window` reads after the state `chain` and `book` hold, as a start from
/// a snapshot does (spec 1 Records 6) under its lease, printing its progress (plan 1zzp).
/// `used` holds the generations the journal holds before them.
pub(crate) async fn start_after(
    db: &mut JournalDb,
    mut window: Window,
    chain: Chain,
    book: Book,
    used: BTreeSet<Generation>,
) -> Result<(Chain, Book, StartReplay), WriterError> {
    let mut read = Read::default();
    let mut state = Replaying::after(chain, book, used)?;
    window.replay(db, &mut state, &mut read).await?;
    let (chain, book) = state.finish();
    Ok((chain, book, read.start(window.held_max)))
}

/// How a window holds the journal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hold {
    /// Under the writer's lease: a check before each page and each bounded step.
    Lease,
    /// Under no lease: each step only noted in the trace.
    Unleased,
}

/// The records a windowed replay holds: from the next transaction's first on.
pub(crate) struct Window {
    records: VecDeque<Record>,
    after: u64,
    done: bool,
    page: usize,
    want: usize,
    held_max: usize,
    hold: Hold,
}

impl Window {
    fn new(after: u64, page: usize, lookahead: usize, hold: Hold) -> Self {
        Self {
            records: VecDeque::new(),
            after,
            done: false,
            page: page.max(1),
            want: lookahead.saturating_add(1),
            held_max: 0,
            hold,
        }
    }

    /// The window a start reads from sequence number `first` on under its lease.
    ///
    /// It reads pages of [`fbx_budget::RECORDS_PAGE`] records, each its own statement after a
    /// lease check (plan 1zm slice 2), and keeps a look-ahead of [`REPLAY_LOOKAHEAD`]. While
    /// the writer holds the lease nothing else appends and no row changes or goes, so the pages
    /// are the rows one read from `first` would return, in the same order.
    pub(crate) fn leased(first: u64) -> Self {
        Self::new(
            first.saturating_sub(1),
            fbx_budget::RECORDS_PAGE,
            REPLAY_LOOKAHEAD,
            Hold::Lease,
        )
    }

    /// Reads pages until the window holds `want` records or the journal ends.
    async fn fill_to(&mut self, db: &mut JournalDb, want: usize) -> Result<(), WriterError> {
        while !self.done && self.records.len() < want {
            if self.hold == Hold::Lease {
                crate::writer::check(db, Threshold::Unit).await?;
            }
            let page = db.records_page(self.after, self.page).await?;
            self.done = page.len() < self.page;
            if let Some(last) = page.last() {
                self.after = last.position.seq();
            }
            self.records.extend(page);
            self.held_max = self.held_max.max(self.records.len());
        }
        Ok(())
    }

    /// Reads pages until the window holds its look-ahead or the journal ends.
    pub(crate) async fn fill(&mut self, db: &mut JournalDb) -> Result<(), WriterError> {
        self.fill_to(db, self.want).await
    }

    /// The first record the window holds.
    pub(crate) fn front(&self) -> Option<&Record> {
        self.records.front()
    }

    /// Lets go of the first record the window holds.
    pub(crate) fn skip_front(&mut self) {
        self.records.pop_front();
    }

    /// Writes every record the window reads again after `state`, one transaction a step, and
    /// notes each in `read`.
    async fn replay(
        &mut self,
        db: &mut JournalDb,
        state: &mut Replaying,
        read: &mut Read,
    ) -> Result<(), WriterError> {
        loop {
            self.fill(db).await?;
            if self.records.is_empty() {
                return Ok(());
            }
            let held = self.records.make_contiguous();
            let taken = match self.hold {
                Hold::Lease => state.step(held, 0, &mut Lease(db)).await?,
                Hold::Unleased => state.step(held, 0, &mut Unleased(db)).await?,
            };
            read.took(self.records.drain(..taken), self.hold == Hold::Lease);
        }
    }
}

/// What a windowed replay read.
#[derive(Default)]
struct Read {
    records: u64,
    generations: BTreeSet<Generation>,
    progress: Vec<String>,
}

impl Read {
    /// Notes `records`, replayed; with `progress`, prints a line each time the count passes a
    /// multiple of [`fbx_budget::START_PROGRESS_ROWS`].
    fn took(&mut self, records: impl Iterator<Item = Record>, progress: bool) {
        let before = self.records;
        let mut last = None;
        for r in records {
            self.generations.insert(r.position.generation());
            self.records = self.records.saturating_add(1);
            last = Some(r.position);
        }
        let every = fbx_budget::START_PROGRESS_ROWS;
        if progress
            && let Some(at) = last
            && before / every < self.records / every
        {
            let line = format!("replay: {} records replayed, at {at}", self.records);
            eprintln!("{line}");
            self.progress.push(line);
        }
    }

    fn start(self, held_max: usize) -> StartReplay {
        StartReplay {
            rows: self.records,
            held_max,
            progress: self.progress,
            snapshot: None,
        }
    }
}

#[cfg(test)]
pub(crate) async fn replay(
    records: &[Record],
    pace: &mut impl Pace,
) -> Result<(Chain, Book), WriterError> {
    let (chain, book, used) = launch_state(records)?;
    replay_after(
        chain,
        book,
        records.get(2..).unwrap_or_default(),
        pace,
        used,
    )
    .await
}

/// Checks the journal's first two records, its launch and the book's listing.
///
/// It answers the state after them.
fn launch_state(records: &[Record]) -> Result<(Chain, Book, BTreeSet<Generation>), WriterError> {
    let first = records
        .first()
        .ok_or_else(|| WriterError::unexpected("an empty journal has nothing to replay"))?;
    let Body::Launch {
        rule_version,
        ref custody,
    } = first.body
    else {
        return Err(WriterError::replay(
            first.position,
            "the journal does not start with its launch",
        ));
    };
    let expected = if custody.is_some() {
        RULE_VERSION_2
    } else {
        RULE_VERSION
    };
    if rule_version != expected {
        return Err(WriterError::replay(
            first.position,
            format!("rule version {rule_version}"),
        ));
    }
    let (mut chain, launch) = match custody {
        Some(terms) => Chain::launch_format_2(
            first.position.generation(),
            first.time,
            rule_version,
            terms.clone(),
        )?,
        None => Chain::launch(first.position.generation(), first.time, rule_version)?,
    };
    let listed = chain.append(first.time, None, Body::BookListed)?;
    same(records, 0, &[launch, listed])?;
    let mut book = Book::new();
    if let Some(terms) = custody {
        book.start_custody(terms.clone(), true, first.position)
            .map_err(|e| WriterError::replay(first.position, e))?;
        book.set_pilot_launch_hash(first.hash()?);
    }
    book.launched(first.time);
    Ok((chain, book, BTreeSet::from([first.position.generation()])))
}

/// Writes `records` again after the state `chain` and `book` hold, as [`replay`] does after
/// the launch; a restart from a snapshot (spec 1 Records 6) starts here.
///
/// The work runs in chunks of at most [`REPLAY_CHUNK`] records, each ending at a transaction
/// boundary; `pace` runs with [`Op::ReplayChunk`] before the first record and before every
/// chunk after it, and with [`Op::Decode`] before a snapshot record of the current encoding,
/// whose replay encodes and hashes the whole book again, so the caller can check its lease
/// before each; a snapshot record ends its chunk, so no check is followed by more than one
/// bounded operation (spec 1e). `used` holds the generations the journal holds before
/// `records`; a recovery or upgrade into one of them is refused (record format 2, section 1).
#[cfg(test)]
pub(crate) async fn replay_after(
    chain: Chain,
    book: Book,
    records: &[Record],
    pace: &mut impl Pace,
    used: BTreeSet<Generation>,
) -> Result<(Chain, Book), WriterError> {
    let mut state = Replaying::after(chain, book, used)?;
    let mut i = 0_usize;
    while i < records.len() {
        let taken = state.step(records, i, pace).await?;
        i = i.saturating_add(taken);
    }
    Ok(state.finish())
}

/// What a replay carries from one transaction to the next.
struct Replaying {
    chain: Chain,
    book: Book,
    used: BTreeSet<Generation>,
    in_chunk: usize,
}

impl Replaying {
    fn after(
        chain: Chain,
        mut book: Book,
        mut used: BTreeSet<Generation>,
    ) -> Result<Self, WriterError> {
        used.insert(chain.head().position.generation());
        book.sums = Some(BTreeMap::new());
        book.note_sums(chain.head().position)?;
        Ok(Self {
            chain,
            book,
            used,
            in_chunk: REPLAY_CHUNK,
        })
    }

    /// Writes the transaction at `records[i]` again and answers how many records it took.
    ///
    /// The records it writes must equal the journal's from `records[i]` on.
    async fn step(
        &mut self,
        records: &[Record],
        i: usize,
        pace: &mut impl Pace,
    ) -> Result<usize, WriterError> {
        let Some(r) = records.get(i) else {
            return Err(WriterError::unexpected("no record to replay"));
        };
        let starts = matches!(
            r.body,
            Body::FormatUpgrade { .. }
                | Body::OptionsUpgrade { .. }
                | Body::RegionLossRecovery { .. }
        );
        if starts && self.used.contains(&r.position.generation()) {
            return Err(WriterError::replay(
                r.position,
                "a new generation the journal already used",
            ));
        }
        if self.in_chunk >= REPLAY_CHUNK {
            pace.pace(Op::ReplayChunk).await?;
            self.in_chunk = 0;
        }
        if matches!(r.body, Body::Snapshot { format, .. } if format == snapshot::FORMAT || format == SNAPSHOT_FORMAT_2 || format == SNAPSHOT_FORMAT_5 || format == snapshot::OPTIONS_ENCODING)
        {
            pace.pace(Op::Decode).await?;
            self.in_chunk = REPLAY_CHUNK;
        }
        let rest = records.get(i.saturating_add(1)..).unwrap_or_default();
        if let Body::SegmentConfirmed { segment, last, .. } = r.body {
            confirm_again(&mut self.book, &self.chain, r.position, segment, last, pace).await?;
        }
        let tx = again(&mut self.book, &self.chain, r, rest).map_err(|e| {
            if e.is_replay() {
                e
            } else {
                WriterError::replay(r.position, e)
            }
        })?;
        same(records, i, &tx.records)?;
        self.book
            .conserved()
            .map_err(|e| WriterError::replay(r.position, e))?;
        if let Some(last) = tx.records.last() {
            self.book.note_record_time(last.time);
        }
        self.used
            .extend(tx.records.iter().map(|w| w.position.generation()));
        let taken = tx.records.len();
        self.in_chunk = self.in_chunk.saturating_add(taken);
        self.chain = tx.chain;
        self.book.note_sums(self.chain.head().position)?;
        Ok(taken)
    }

    fn finish(mut self) -> (Chain, Book) {
        self.book.sums = None;
        (self.chain, self.book)
    }
}

fn same(journal: &[Record], at: usize, written: &[Record]) -> Result<(), WriterError> {
    let end = at.saturating_add(written.len());
    match journal.get(at..end) {
        Some(held) if !written.is_empty() && held == written => Ok(()),
        _ => {
            let first = journal.get(at).map(|r| r.position);
            let differ = written
                .iter()
                .zip(journal.get(at..).unwrap_or_default())
                .find(|(w, j)| w != j);
            let detail = match differ {
                Some((w, j)) => format!(
                    "at {} the journal holds {:?} but the writer writes {:?}",
                    j.position, j.body, w.body
                ),
                None if written.is_empty() => "the writer writes no record here".to_owned(),
                None => format!(
                    "the journal ends before the writer's {} records",
                    written.len()
                ),
            };
            Err(WriterError::replay(
                first.unwrap_or(fbx_journal::Position::new(
                    fbx_journal::Generation::new(0),
                    0,
                )),
                detail,
            ))
        }
    }
}

fn start_again(book: &mut Book, chain: &Chain, r: &Record) -> Result<Tx, WriterError> {
    let (parent, next) = match &r.body {
        Body::RegionLossRecovery { parent, orphaned } => (
            *parent,
            Chain::recover(
                r.position.generation(),
                *parent,
                chain.format(),
                orphaned.clone(),
                r.time,
                chain.snapshot_encoding(),
            ),
        ),
        Body::FormatUpgrade {
            parent, custody, ..
        } => {
            let opening = crate::ledgers::opening(&book.engine)
                .map_err(|e| WriterError::replay(r.position, e))?;
            book.start_custody(custody.clone(), false, r.position)
                .map_err(|e| WriterError::replay(r.position, e))?;
            (
                *parent,
                chain.upgrade_with(r.position.generation(), r.time, custody.clone(), opening),
            )
        }
        Body::OptionsUpgrade {
            parent,
            settlement_house,
        } => {
            let terms = book
                .ledgers
                .as_ref()
                .ok_or_else(|| {
                    WriterError::replay(r.position, "record format 3 has no inherited terms")
                })?
                .terms();
            if !book.engine.ledger().has_account(*settlement_house) {
                return Err(WriterError::replay(
                    r.position,
                    "record format 3 settlement house is unopened",
                ));
            }
            let next =
                chain.upgrade_options(r.position.generation(), r.time, terms, *settlement_house);
            let mut options = crate::book::options::Options::new(*settlement_house, r.time);
            if let Some(last) = book.confirmed.last {
                options.confirm(last);
            }
            book.options = Some(options);
            (*parent, next)
        }
        Body::Launch { .. }
        | Body::Option(_)
        | Body::EthSpot(_)
        | Body::BookListed
        | Body::Custody(_)
        | Body::CustodyBalance(_)
        | Body::SegmentConfirmed { .. }
        | Body::ClockSample { .. }
        | Body::Seal { .. }
        | Body::SealSkipped { .. }
        | Body::AccountOpened
        | Body::FaucetCredit { .. }
        | Body::OrderAccepted { .. }
        | Body::OrderRejected { .. }
        | Body::OrderCancelled { .. }
        | Body::OrderModified { .. }
        | Body::OrderReplaced { .. }
        | Body::CancelAll { .. }
        | Body::Balance { .. }
        | Body::OrderExpired { .. }
        | Body::FeeReleased { .. }
        | Body::RequestQueued { .. }
        | Body::RequestRefused { .. }
        | Body::Outcome { .. }
        | Body::Fill { .. }
        | Body::Rotation { .. }
        | Body::Snapshot { .. } => {
            return Err(WriterError::unexpected("not a generation's first record"));
        }
    };
    if parent != chain.head() {
        return Err(WriterError::replay(
            r.position,
            "a new generation not from the head",
        ));
    }
    let (started, record) = next?;
    let mut tx = Tx::new(started, r.time);
    tx.records.push(record);
    if matches!(r.body, Body::RegionLossRecovery { .. }) {
        book.recovered(r.time, r.position)
            .map_err(|e| WriterError::replay(r.position, e))?;
    }
    Ok(tx)
}

/// Writes a preparation again, and an R1x recovery preparation only with its final completion,
/// or on Ethereum its final failed execution, in the same transaction (plan 1zs section 2.4;
/// plan 1zzc, recovery form (b)).
fn prepared_again(
    book: &mut Book,
    tx: &mut Tx,
    r: &Record,
    event: &CustodyEvent,
    rest: &[Record],
) -> Result<(), WriterError> {
    if book.recovery_preparation(event, tx.time)? {
        let (id, attempt) = recovery_preparation_target(event)?;
        match recovery_final(rest, r.position, id, attempt)? {
            RecoveryFinal::Completion(landing, None) => {
                book.prepare_recovery(tx, event, landing).map(|_| ())
            }
            RecoveryFinal::Completion(landing, Some(gas)) => book
                .prepare_recovery_with_gas(tx, event, landing, gas)
                .map(|_| ()),
            RecoveryFinal::Execution(landing, gas) => book
                .prepare_recovery_executed(tx, event, landing, gas)
                .map(|_| ()),
        }
    } else {
        book.prepare(tx, event).map(|_| ())
    }
}

/// The withdrawal and attempt a recovery preparation names (plan 1zs R1x).
fn recovery_preparation_target(event: &CustodyEvent) -> Result<(u64, u64), WriterError> {
    let CustodyEvent::Pilot(pilot) = event else {
        return Err(WriterError::refused("not a preparation"));
    };
    let fbx_journal::PilotEvent::Prepared { base, .. } = pilot.as_ref() else {
        return Err(WriterError::refused("not a preparation"));
    };
    let CustodyEvent::WithdrawalPrepared { id, attempt, .. } = base.as_ref() else {
        return Err(WriterError::refused("not a preparation"));
    };
    Ok((*id, *attempt))
}

/// What a recovery preparation's transaction must hold next (plan 1zs R1x): a
/// `withdrawal_completed` of the same attempt, or, on Ethereum, its `attempt_execution_failed`
/// (plan 1zzc, recovery form (b)), so no reader sees bytes that are not final.
fn recovery_final(
    rest: &[Record],
    at: Position,
    id: u64,
    attempt: u64,
) -> Result<RecoveryFinal, WriterError> {
    let refusal = || WriterError::replay(at, crate::book::RECOVERY_ALONE);
    let Some(Body::Custody(event)) = rest.first().map(|next| &next.body) else {
        return Err(refusal());
    };
    if let Some(zr) =
        crate::ledgers::zr_of(event).filter(|zr| zr.kind() == "attempt_execution_failed")
    {
        let receipt = crate::ledgers::receipt_of(zr).map_err(|_e| refusal())?;
        let gas = receipt.gas.ok_or_else(refusal)?;
        if receipt.id != id || receipt.landing.attempt != attempt {
            return Err(refusal());
        }
        return Ok(RecoveryFinal::Execution(receipt.landing, gas));
    }
    let (completed_id, landing, gas) = if let CustodyEvent::WithdrawalCompleted {
        id,
        attempt,
        block,
        network_fee,
        txid,
        ..
    } = event
    {
        (
            *id,
            Landing {
                attempt: *attempt,
                txid: *txid,
                block: *block,
                network_fee: *network_fee,
            },
            None,
        )
    } else if let Some(zr) =
        crate::ledgers::zr_of(event).filter(|zr| zr.kind() == "withdrawal_completed")
    {
        let receipt = crate::ledgers::receipt_of(zr).map_err(|_e| refusal())?;
        (receipt.id, receipt.landing, receipt.gas)
    } else {
        return Err(refusal());
    };
    if completed_id != id || landing.attempt != attempt {
        return Err(refusal());
    }
    Ok(RecoveryFinal::Completion(landing, gas))
}

/// Writes a pilot record again through the writer's call for it: a mainnet preparation, a
/// signed seat address, a plan 1zr record booked from a receipt (plan 1zr section 4), or any
/// other pilot record.
fn pilot_again(
    book: &mut Book,
    tx: &mut Tx,
    r: &Record,
    event: &CustodyEvent,
    rest: &[Record],
) -> Result<(), WriterError> {
    let again = |e: WriterError| WriterError::replay(r.position, e);
    let zr = crate::ledgers::zr_of(event).map(fbx_journal::ZrEvent::kind);
    if let CustodyEvent::Pilot(pilot) = event
        && matches!(pilot.as_ref(), fbx_journal::PilotEvent::Prepared { .. })
    {
        prepared_again(book, tx, r, event, rest).map_err(again)
    } else if event.kill_switch().is_some() {
        match book.kill_switch(tx, event.clone()).map_err(again)? {
            crate::ledgers::Switched::Written(_) => Ok(()),
            crate::ledgers::Switched::Already(_) => Err(WriterError::replay(
                r.position,
                "a stop of a switch already on: a reassertion writes no record",
            )),
        }
    } else if zr == Some("deposit_address") {
        let account = r
            .account
            .ok_or_else(|| WriterError::replay(r.position, "a deposit_address of no account"))?;
        book.signed_address(tx, account, event.clone())
            .map(|_| ())
            .map_err(again)
    } else if zr.is_some_and(|kind| {
        [
            "withdrawal_completed",
            "withdrawal_paid_twice",
            "withdrawal_failed",
            "attempt_execution_failed",
        ]
        .contains(&kind)
    }) {
        book.receipt(tx, event.clone()).map(|_| ()).map_err(again)
    } else {
        book.pilot_inventory(tx, event.clone())
            .map(|_| ())
            .map_err(again)
    }
}

/// Writes a custody record again through the writer's own call for it (record format 2,
/// section 5), so replay refuses any the writer would not write.
fn custody_again(
    book: &mut Book,
    tx: &mut Tx,
    r: &Record,
    event: &CustodyEvent,
    rest: &[Record],
) -> Result<(), WriterError> {
    let again = |e: WriterError| WriterError::replay(r.position, e);
    match event {
        CustodyEvent::Pilot(_) => pilot_again(book, tx, r, event, rest),
        CustodyEvent::KeyCreated { .. }
        | CustodyEvent::KeyScopesChanged { .. }
        | CustodyEvent::KeyRevoked { .. } => key_again(book, tx, r, event),
        CustodyEvent::HouseAdjusted { .. } => book.adjust_house(tx, event.clone()).map_err(again),
        CustodyEvent::LimitsChanged { .. } => book.change_limits(tx, event.clone()).map_err(again),
        CustodyEvent::CustodyCursor {
            rail,
            feed,
            position,
        } => book
            .cursor(tx, rail, *feed, *position)
            .map(|_| ())
            .map_err(again),
        CustodyEvent::Reconciliation { .. } => book.reconcile_again(tx, event).map_err(again),
        CustodyEvent::DepositAddress { rail, address } => {
            let account = r.account.ok_or_else(|| {
                WriterError::replay(r.position, "a deposit_address of no account")
            })?;
            book.address(tx, account, rail, address)
                .map(|_| ())
                .map_err(again)
        }
        CustodyEvent::HouseAddress { rail, address, .. } => book
            .house_address(tx, rail, address)
            .map(|_| ())
            .map_err(again),
        CustodyEvent::DepositCredited {
            rail,
            block,
            identity,
            ..
        }
        | CustodyEvent::DepositSuspense {
            rail,
            block,
            identity,
            ..
        }
        | CustodyEvent::HouseFunded {
            rail,
            block,
            identity,
            ..
        }
        | CustodyEvent::DepositQuarantined {
            rail,
            block,
            identity,
            ..
        }
        | CustodyEvent::ForeignReceived {
            rail,
            block,
            identity,
            ..
        } => book
            .credit(tx, rail, identity.clone(), *block)
            .map(|_| ())
            .map_err(again),
        CustodyEvent::DepositRemoved {
            identity,
            occurrence,
        } => book
            .remove(tx, identity, *occurrence)
            .map(|_| ())
            .map_err(again),
        CustodyEvent::SuspenseCredited { .. } => suspense_again(book, tx, r, event),
        CustodyEvent::WithdrawalRequested { .. }
        | CustodyEvent::WithdrawalCancelled { .. }
        | CustodyEvent::WithdrawalPrepared { .. }
        | CustodyEvent::WithdrawalSent { .. }
        | CustodyEvent::WithdrawalBroadcast { .. }
        | CustodyEvent::WithdrawalCompleted { .. }
        | CustodyEvent::WithdrawalPaidTwice { .. }
        | CustodyEvent::WithdrawalReopened { .. }
        | CustodyEvent::WithdrawalPaidTwiceReversed { .. }
        | CustodyEvent::WithdrawalFailed { .. }
        | CustodyEvent::WithdrawalFailureReversed { .. } => withdrawal_again(book, tx, r, event),
    }
}

fn suspense_again(
    book: &mut Book,
    tx: &mut Tx,
    r: &Record,
    event: &CustodyEvent,
) -> Result<(), WriterError> {
    let CustodyEvent::SuspenseCredited {
        identity,
        occurrence,
        operator,
        evidence,
    } = event
    else {
        return Err(WriterError::replay(r.position, "not suspense_credited"));
    };
    let account = r
        .account
        .ok_or_else(|| WriterError::replay(r.position, "a suspense_credited of no account"))?;
    book.credit_out(
        tx,
        identity,
        *occurrence,
        account,
        *operator,
        evidence.clone(),
    )
    .map(|_| ())
    .map_err(|e| WriterError::replay(r.position, e))
}

fn key_again(
    book: &mut Book,
    tx: &mut Tx,
    r: &Record,
    event: &CustodyEvent,
) -> Result<(), WriterError> {
    let account = r
        .account
        .ok_or_else(|| WriterError::replay(r.position, "a key record of no account"))?;
    let at = book
        .key_event(tx, account, event.clone())
        .map_err(|e| WriterError::replay(r.position, e))?;
    if at != r.position {
        return Err(WriterError::replay(
            r.position,
            "a reused creation operation id",
        ));
    }
    Ok(())
}

/// Writes a withdrawal record again through the writer's call for it; a second record of a
/// key, which the call answers with the first and so writes nothing for, is refused as a record
/// the writer did not write.
fn withdrawal_again(
    book: &mut Book,
    tx: &mut Tx,
    r: &Record,
    event: &CustodyEvent,
) -> Result<(), WriterError> {
    let again = |e: WriterError| WriterError::replay(r.position, e);
    match event {
        CustodyEvent::WithdrawalRequested {
            rail,
            to,
            amount,
            client_id,
            ..
        } => {
            let account = r.account.ok_or_else(|| {
                WriterError::replay(r.position, "a withdrawal_requested of no account")
            })?;
            book.request_withdrawal(tx, account, rail, to, *amount, *client_id)
                .map(|_| ())
                .map_err(again)
        }
        CustodyEvent::WithdrawalCancelled { id } => {
            let account = r.account.ok_or_else(|| {
                WriterError::replay(r.position, "a withdrawal_cancelled of no account")
            })?;
            book.cancel_withdrawal(tx, account, *id)
                .map(|_| ())
                .map_err(again)
        }
        CustodyEvent::WithdrawalPrepared { .. } => {
            book.prepare(tx, event).map(|_| ()).map_err(again)
        }
        CustodyEvent::WithdrawalSent { id, attempt, txid } => book
            .send(tx, *id, *attempt, *txid)
            .map(|_| ())
            .map_err(again),
        CustodyEvent::WithdrawalBroadcast {
            id,
            attempt,
            result,
            reason,
        } => book
            .broadcast(tx, *id, *attempt, *result, reason.clone())
            .map(|_| ())
            .map_err(again),
        CustodyEvent::Pilot(_)
        | CustodyEvent::DepositAddress { .. }
        | CustodyEvent::HouseAddress { .. }
        | CustodyEvent::HouseFunded { .. }
        | CustodyEvent::ForeignReceived { .. }
        | CustodyEvent::DepositQuarantined { .. }
        | CustodyEvent::DepositCredited { .. }
        | CustodyEvent::DepositSuspense { .. }
        | CustodyEvent::DepositRemoved { .. }
        | CustodyEvent::SuspenseCredited { .. }
        | CustodyEvent::WithdrawalCompleted { .. }
        | CustodyEvent::WithdrawalReopened { .. }
        | CustodyEvent::WithdrawalPaidTwice { .. }
        | CustodyEvent::WithdrawalPaidTwiceReversed { .. }
        | CustodyEvent::WithdrawalFailed { .. }
        | CustodyEvent::WithdrawalFailureReversed { .. }
        | CustodyEvent::HouseAdjusted { .. }
        | CustodyEvent::LimitsChanged { .. }
        | CustodyEvent::CustodyCursor { .. }
        | CustodyEvent::KeyCreated { .. }
        | CustodyEvent::KeyScopesChanged { .. }
        | CustodyEvent::KeyRevoked { .. }
        | CustodyEvent::Reconciliation { .. } => outcome_again(book, tx, event).map_err(again),
    }
}

/// Writes a completion, paid-twice, reopening or reversal record again through the writer's
/// call for it; the call allocates the occurrence, so a record of another occurrence differs
/// from what the writer writes and is refused.
fn outcome_again(book: &mut Book, tx: &mut Tx, event: &CustodyEvent) -> Result<(), WriterError> {
    match event {
        CustodyEvent::WithdrawalCompleted {
            id,
            attempt,
            block,
            network_fee,
            txid,
            ..
        } => book.complete(
            tx,
            *id,
            Landing {
                attempt: *attempt,
                txid: *txid,
                block: *block,
                network_fee: *network_fee,
            },
        ),
        CustodyEvent::WithdrawalPaidTwice {
            id,
            attempt,
            amount,
            block,
            network_fee,
            txid,
            ..
        } => book.pay_twice(
            tx,
            *id,
            Landing {
                attempt: *attempt,
                txid: *txid,
                block: *block,
                network_fee: *network_fee,
            },
            *amount,
        ),
        CustodyEvent::WithdrawalReopened {
            id,
            attempt,
            occurrence,
        } => book.reopen(tx, *id, *attempt, *occurrence),
        CustodyEvent::WithdrawalPaidTwiceReversed {
            id,
            attempt,
            occurrence,
        } => book.unpay(tx, *id, *attempt, *occurrence),
        CustodyEvent::WithdrawalFailed {
            id,
            network_fee,
            proof,
            ..
        } => book.fail(tx, *id, proof, *network_fee),
        CustodyEvent::WithdrawalFailureReversed { id, occurrence } => {
            book.unfail(tx, *id, *occurrence)
        }
        CustodyEvent::Pilot(_)
        | CustodyEvent::DepositAddress { .. }
        | CustodyEvent::HouseAddress { .. }
        | CustodyEvent::HouseFunded { .. }
        | CustodyEvent::ForeignReceived { .. }
        | CustodyEvent::DepositQuarantined { .. }
        | CustodyEvent::DepositCredited { .. }
        | CustodyEvent::DepositSuspense { .. }
        | CustodyEvent::DepositRemoved { .. }
        | CustodyEvent::SuspenseCredited { .. }
        | CustodyEvent::WithdrawalRequested { .. }
        | CustodyEvent::WithdrawalCancelled { .. }
        | CustodyEvent::WithdrawalPrepared { .. }
        | CustodyEvent::WithdrawalSent { .. }
        | CustodyEvent::WithdrawalBroadcast { .. }
        | CustodyEvent::HouseAdjusted { .. }
        | CustodyEvent::LimitsChanged { .. }
        | CustodyEvent::CustodyCursor { .. }
        | CustodyEvent::KeyCreated { .. }
        | CustodyEvent::KeyScopesChanged { .. }
        | CustodyEvent::KeyRevoked { .. }
        | CustodyEvent::Reconciliation { .. } => {
            Err(WriterError::unexpected("not a withdrawal outcome"))
        }
    }
    .map(|_| ())
}

/// Checks a `segment_confirmed` at `at` against section 4's rules before replay writes it again,
/// and moves `confirmed` on: the range is of one record format 2 generation on the active
/// chain, after the previous confirmed segment and before the confirmation itself, and holds the
/// oldest unconfirmed outcome. Three bounded reads, each paced: the range's first record, its
/// last (a generation is one unbroken run of sequence numbers, so both ends being the key's
/// generation makes every record between them its), and the next unconfirmed outcome below `at`.
async fn confirm_again(
    book: &mut Book,
    chain: &Chain,
    at: Position,
    segment: SegmentKey,
    last: Position,
    pace: &mut impl Pace,
) -> Result<(), WriterError> {
    let refuse = |why: &str| WriterError::replay(at, why.to_owned());
    if chain.format() == RecordFormat::One {
        return Err(refuse("a segment_confirmed outside record format 2"));
    }
    if last.generation() != segment.generation() {
        return Err(refuse(
            "its last is of another generation than its segment's key",
        ));
    }
    if last.seq() < segment.first() {
        return Err(refuse("its last is before its segment's first record"));
    }
    if last.seq() >= at.seq() {
        return Err(refuse("its range reaches the confirmation itself or later"));
    }
    if book
        .confirmed
        .last
        .is_some_and(|previous| segment.first() <= previous.seq())
    {
        return Err(refuse(
            "its segment starts at or before the previous confirmation's last record",
        ));
    }
    let holds_front = book
        .confirmed
        .unconfirmed
        .is_some_and(|o| segment.first() <= o.seq() && o.seq() <= last.seq());
    if !holds_front && chain.format() == RecordFormat::Two {
        return Err(refuse(
            "its range does not hold the oldest unconfirmed outcome: it holds none, or skips one",
        ));
    }
    pace.pace(Op::Statement).await?;
    let db = pace
        .journal()
        .ok_or_else(|| refuse("no journal to check its range against"))?;
    let first = db.record_at(segment.first()).await?;
    if !first.is_some_and(|f| {
        f.position.generation() == segment.generation() && f.format != RecordFormat::One
    }) {
        return Err(refuse(
            "its segment's first record is not of a record format 2 generation on the active chain",
        ));
    }
    pace.pace(Op::Statement).await?;
    let db = pace
        .journal()
        .ok_or_else(|| refuse("no journal to check its range against"))?;
    let end = db.record_at(last.seq()).await?;
    if end.is_none_or(|e| e.position.generation() != segment.generation()) {
        return Err(refuse("its range holds records of another generation"));
    }
    pace.pace(Op::Statement).await?;
    let db = pace
        .journal()
        .ok_or_else(|| refuse("no journal to check its range against"))?;
    let next = db
        .oldest_of_kind("outcome", last.seq(), at.seq().saturating_sub(1))
        .await?
        .map(|r| r.position);
    book.confirmed = Confirmed {
        last: Some(last),
        unconfirmed: next,
    };
    Ok(())
}

#[expect(clippy::too_many_lines, reason = "the match lists every variant")]
fn again(book: &mut Book, chain: &Chain, r: &Record, rest: &[Record]) -> Result<Tx, WriterError> {
    let mut tx = Tx::new(chain.clone(), r.time);
    match &r.body {
        Body::Option(event) => book.option_again(&mut tx, r, event)?,
        Body::EthSpot(event) => {
            let listed = book.engine.market(SpotMarket::EthUsdt).is_some();
            if !matches!(event.body(), Body::BookListed) {
                return Err(WriterError::replay(
                    r.position,
                    if listed {
                        "an ETH-USDT auction record, whose replay is not built yet"
                    } else {
                        "a record of ETH-USDT before its listing"
                    },
                ));
            }
            if listed {
                return Err(WriterError::replay(
                    r.position,
                    "ETH-USDT listed a second time",
                ));
            }
            book.engine.enable_eth_spot();
            tx.push(None, r.body.clone())?;
        }
        Body::Launch { .. } | Body::BookListed => {
            return Err(WriterError::replay(
                r.position,
                "a launch or a listing anywhere but the journal's first two records",
            ));
        }
        Body::RegionLossRecovery { .. }
        | Body::FormatUpgrade { .. }
        | Body::OptionsUpgrade { .. } => {
            tx = start_again(book, chain, r)?;
        }
        Body::SegmentConfirmed { last, .. } => {
            if let Some(options) = book.options.as_mut() {
                options.confirm(*last);
            }
            tx.push(None, r.body.clone())?;
        }
        Body::Snapshot { format, .. }
            if chain.format() == RecordFormat::Two
                && *format != SNAPSHOT_FORMAT_2
                && *format != SNAPSHOT_FORMAT_5 =>
        {
            return Err(WriterError::replay(
                r.position,
                format!(
                    "a snapshot record of encoding {format} inside a record format 2 generation"
                ),
            ));
        }
        Body::Snapshot { covers, format, .. } if (1..snapshot::FORMAT).contains(format) => {
            if *covers != chain.head().position {
                return Err(WriterError::replay(
                    r.position,
                    "a snapshot record that does not follow the record it covers",
                ));
            }
            book.snapshotted();
            tx.push(None, r.body.clone())?;
        }
        Body::Snapshot { format, .. } => {
            let head = chain.head();
            let bytes = match *format {
                snapshot::FORMAT => snapshot::encode(head, book)?,
                SNAPSHOT_FORMAT_2 => snapshot::encode_4(head, book)?,
                SNAPSHOT_FORMAT_5 => snapshot::encode_5(head, book)?,
                snapshot::OPTIONS_ENCODING => snapshot::encode_6(head, book)?,
                other => {
                    return Err(WriterError::replay(
                        r.position,
                        format!("no encoder for snapshot format {other}"),
                    ));
                }
            };
            book.snapshotted();
            tx.push(
                None,
                Body::Snapshot {
                    covers: head.position,
                    digest: snapshot::digest(&bytes),
                    format: *format,
                },
            )?;
            if *format == SNAPSHOT_FORMAT_5 {
                book.switch_pruned();
            }
        }
        Body::ClockSample { .. } => {
            tx.push(r.account, r.body.clone())?;
        }
        Body::Custody(event) => custody_again(book, &mut tx, r, event, rest)?,
        Body::SealSkipped { scheduled, reason } => {
            book.check_scheduled(*scheduled)
                .map_err(|_e| WriterError::replay(r.position, "a scheduled time that goes back"))?;
            book.skipped(&mut tx, *scheduled, *reason)?;
        }
        Body::Seal {
            scheduled,
            reference,
            ..
        } => {
            book.check_scheduled(*scheduled)
                .map_err(|_e| WriterError::replay(r.position, "a scheduled time that goes back"))?;
            book.seal(&mut tx, *scheduled, *reference)?;
        }
        Body::Outcome {
            outcome,
            clock_error_ns,
            ..
        } => {
            book.settle(
                &mut tx,
                *outcome,
                recorded_fills(*outcome, rest).as_ref(),
                *clock_error_ns,
            )?;
        }
        Body::CustodyBalance(_)
        | Body::AccountOpened
        | Body::FaucetCredit { .. }
        | Body::OrderAccepted { .. }
        | Body::OrderRejected { .. }
        | Body::OrderCancelled { .. }
        | Body::OrderModified { .. }
        | Body::OrderReplaced { .. }
        | Body::CancelAll { .. }
        | Body::Balance { .. }
        | Body::OrderExpired { .. }
        | Body::FeeReleased { .. }
        | Body::RequestQueued { .. }
        | Body::RequestRefused { .. }
        | Body::Fill { .. }
        | Body::Rotation { .. } => {
            let (request, reference) = request_of(book, r)?;
            book.request(&mut tx, request, reference)?;
        }
    }
    Ok(tx)
}

fn recorded_fills(outcome: RecordedOutcome, rest: &[Record]) -> Option<Fills> {
    let RecordedOutcome::Clear { price, .. } = outcome else {
        return None;
    };
    let mut lots = BTreeMap::new();
    let mut tie_winners = BTreeSet::new();
    for r in rest {
        match (&r.body, r.account) {
            (Body::Fill { order, lots: l, .. }, _) => {
                lots.insert(id(*order), *l);
            }
            (Body::Rotation { .. }, Some(account)) => {
                tie_winners.insert(account);
            }
            _ => break,
        }
    }
    Some(Fills {
        price,
        lots,
        tie_winners,
    })
}

fn id(order: u64) -> OrderId {
    OrderId::new(u128::from(order))
}

fn from_queued(account: AccountId, order: u64, request: QueuedRequest) -> Request {
    match request {
        QueuedRequest::Cancel => Request::Cancel {
            account,
            order: id(order),
        },
        QueuedRequest::Modify {
            price,
            lots,
            expected,
        } => Request::Modify {
            account,
            order: id(order),
            price,
            lots,
            expected,
        },
    }
}

/// The request that wrote `r` first in its transaction, and the reference it was checked
/// against.
#[expect(clippy::too_many_lines, reason = "the match lists every variant")]
fn request_of(book: &Book, r: &Record) -> Result<(Request, Option<Price>), WriterError> {
    let fail = |detail: &str| WriterError::replay(r.position, detail);
    let account = r
        .account
        .ok_or_else(|| fail("a request record with no account"))?;
    let open = |order: u64| {
        book.open(account, id(order))
            .ok_or_else(|| fail("a change to an order that is not open"))
    };
    Ok(match &r.body {
        Body::AccountOpened => (Request::OpenAccount(account), None),
        Body::FaucetCredit { day, .. } => (Request::Faucet(account, *day), None),
        Body::OrderAccepted {
            client_id,
            side,
            price,
            lots,
            tif,
            reference,
        }
        | Body::OrderRejected {
            client_id,
            side,
            price,
            lots,
            tif,
            reference,
            ..
        } => (
            Request::Place(Place {
                account,
                client_id: *client_id,
                side: *side,
                price: *price,
                lots: *lots,
                tif: *tif,
            }),
            *reference,
        ),
        Body::OrderCancelled {
            order,
            queued_at: None,
        } => (from_queued(account, *order, QueuedRequest::Cancel), None),
        Body::OrderModified {
            order,
            lots,
            queued_at: None,
        } => {
            let o = open(*order)?;
            (
                from_queued(
                    account,
                    *order,
                    QueuedRequest::Modify {
                        price: o.price,
                        lots: *lots,
                        expected: o.lots,
                    },
                ),
                None,
            )
        }
        Body::OrderReplaced {
            order,
            price,
            lots,
            reference,
            queued_at: None,
        } => {
            let o = open(*order)?;
            (
                from_queued(
                    account,
                    *order,
                    QueuedRequest::Modify {
                        price: *price,
                        lots: *lots,
                        expected: o.lots,
                    },
                ),
                *reference,
            )
        }
        Body::CancelAll { .. } => (Request::CancelAll(account), None),
        Body::RequestQueued { order, request } => (from_queued(account, *order, *request), None),
        Body::RequestRefused {
            order,
            request,
            queued_at: None,
            reference,
            ..
        } => (from_queued(account, *order, *request), *reference),
        Body::Launch { .. }
        | Body::FormatUpgrade { .. }
        | Body::OptionsUpgrade { .. }
        | Body::Option(_)
        | Body::EthSpot(_)
        | Body::BookListed
        | Body::Custody(_)
        | Body::CustodyBalance(_)
        | Body::SegmentConfirmed { .. }
        | Body::ClockSample { .. }
        | Body::Seal { .. }
        | Body::SealSkipped { .. }
        | Body::RegionLossRecovery { .. }
        | Body::OrderCancelled { .. }
        | Body::OrderModified { .. }
        | Body::OrderReplaced { .. }
        | Body::Balance { .. }
        | Body::OrderExpired { .. }
        | Body::FeeReleased { .. }
        | Body::RequestRefused { .. }
        | Body::Outcome { .. }
        | Body::Fill { .. }
        | Body::Rotation { .. }
        | Body::Snapshot { .. } => {
            return Err(fail("a record the writer writes only inside a transaction"));
        }
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{Pace, replay, replay_after};
    use crate::book::{Book, Tx};
    use crate::writer::Request;
    use fbx_core::engine::{Place, Reply, TimeInForce};
    use fbx_core::{AccountId, Lots, Price, Side};
    use fbx_journal::{
        Body, Chain, Custody, Generation, OperatorKey, Rail, Record, RecordFormat, RecordedOutcome,
        UtcMicros,
    };

    struct Free;

    #[tokio::test]
    async fn replay_after_a_snapshot_refuses_a_generation_used_before_it() {
        let time = UtcMicros::new(1_793_836_800_000_000);
        let (mut chain, _) = Chain::launch(Generation::new(1), time, 1).expect("launch");
        chain.append(time, None, Body::BookListed).expect("listing");
        let (recovered, _) = Chain::recover(
            Generation::new(2),
            chain.head(),
            RecordFormat::One,
            vec![],
            time,
            None,
        )
        .expect("recover");
        let (_, back) = Chain::recover(
            Generation::new(1),
            recovered.head(),
            RecordFormat::One,
            vec![],
            time,
            None,
        )
        .expect("recover");
        let book = || {
            let mut book = Book::new();
            book.launched(time);
            book
        };
        let before_the_snapshot = BTreeSet::from([Generation::new(1), Generation::new(2)]);
        let err = replay_after(
            recovered.clone(),
            book(),
            std::slice::from_ref(&back),
            &mut Free,
            before_the_snapshot,
        )
        .await
        .expect_err("a recovery into a generation used before the snapshot");
        assert!(err.is_replay(), "{err}");
        replay_after(
            recovered,
            book(),
            &[back],
            &mut Free,
            BTreeSet::from([Generation::new(2)]),
        )
        .await
        .expect("knowing only the head's generation, the replay could not tell");
    }

    #[tokio::test]
    async fn a_recovery_into_a_generation_already_used_is_refused_on_replay() {
        let time = UtcMicros::new(1_793_836_800_000_000);
        let (mut chain, launch) = Chain::launch(Generation::new(1), time, 1).expect("launch");
        let listed = chain.append(time, None, Body::BookListed).expect("listing");
        let (recovered, recovery) = Chain::recover(
            Generation::new(2),
            chain.head(),
            RecordFormat::One,
            vec![],
            time,
            None,
        )
        .expect("recover");
        let (_, back) = Chain::recover(
            Generation::new(1),
            recovered.head(),
            RecordFormat::One,
            vec![],
            time,
            None,
        )
        .expect("the chain alone cannot know the generation was used");
        let err = replay(&[launch, listed, recovery, back], &mut Free)
            .await
            .expect_err("a recovery into the launch's generation");
        assert!(err.is_replay(), "{err}");
    }

    #[tokio::test]
    async fn an_upgrade_into_a_generation_already_used_is_refused_on_replay() {
        let time = UtcMicros::new(1_793_836_800_000_000);
        let custody = Custody::new(
            vec![Rail {
                id: "BTC/bitcoin-regtest".to_owned(),
                minimum: 10_000,
                token: None,
            }],
            [
                OperatorKey::from_bytes([1; 32]),
                OperatorKey::from_bytes([3; 32]),
            ],
        )
        .expect("custody terms");
        let (mut chain, launch) = Chain::launch(Generation::new(1), time, 1).expect("launch");
        let listed = chain.append(time, None, Body::BookListed).expect("listing");
        let (recovered, recovery) = Chain::recover(
            Generation::new(2),
            chain.head(),
            RecordFormat::One,
            vec![],
            time,
            None,
        )
        .expect("recover");
        let (_, into_used) = recovered
            .upgrade(Generation::new(1), time, custody.clone())
            .expect("the chain alone cannot know the generation was used");
        let err = replay(
            &[launch.clone(), listed.clone(), recovery.clone(), into_used],
            &mut Free,
        )
        .await
        .expect_err("an upgrade into the launch's generation");
        assert!(err.is_replay(), "{err}");
        let (_, into_new) = recovered
            .upgrade(Generation::new(3), time, custody)
            .expect("upgrade");
        replay(&[launch, listed, recovery, into_new], &mut Free)
            .await
            .expect("an upgrade into a new generation replays");
    }

    impl Pace for Free {
        async fn pace(&mut self, _op: fbx_budget::Op) -> Result<(), crate::error::WriterError> {
            Ok(())
        }

        fn journal(&mut self) -> Option<&mut fbx_io::JournalDb> {
            None
        }
    }

    fn no_trade_journal(with_order: bool) -> Vec<Record> {
        let time = UtcMicros::new(1_793_836_800_000_000);
        let (mut chain, launch) = Chain::launch(Generation::new(1), time, 1).expect("launch");
        let listed = chain.append(time, None, Body::BookListed).expect("listing");
        let mut records = vec![launch, listed];
        let mut book = Book::new();
        book.launched(time);
        if with_order {
            let account = AccountId::new(1);
            for request in [
                Request::OpenAccount(account),
                Request::Faucet(account, 0),
                Request::Place(Place {
                    account,
                    client_id: 1,
                    side: Side::Buy,
                    price: Price::new(10_000_000),
                    lots: Lots::new(1),
                    tif: TimeInForce::GoodTillCancelled,
                }),
            ] {
                let mut tx = Tx::new(chain, time);
                let answer = book
                    .request(&mut tx, request, Some(Price::new(10_000_000)))
                    .expect("request");
                assert!(!matches!(answer.reply, Reply::Rejected(_)));
                chain = tx.chain;
                records.extend(tx.records);
            }
        }
        let mut tx = Tx::new(chain, time);
        book.seal(
            &mut tx,
            UtcMicros::new(time.get().saturating_add(60_000_000)),
            Some(Price::new(10_000_000)),
        )
        .expect("seal");
        chain = tx.chain;
        records.extend(tx.records);
        let (outcome, fills) = book.compute().expect("compute");
        assert_eq!(outcome, RecordedOutcome::NoTrade);
        let mut tx = Tx::new(chain, time);
        book.settle(&mut tx, outcome, fills.as_ref(), 0)
            .expect("settle");
        records.extend(tx.records);
        records
    }

    fn journal_of_open_orders(orders: usize) -> Vec<Record> {
        let time = UtcMicros::new(1_793_836_800_000_000);
        let reference = Some(Price::new(10_000_000));
        let (mut chain, launch) = Chain::launch(Generation::new(1), time, 1).expect("launch");
        let listed = chain.append(time, None, Body::BookListed).expect("listing");
        let mut records = vec![launch, listed];
        let mut book = Book::new();
        book.launched(time);
        let per_account = 200;
        for index in 0..orders {
            let account = AccountId::new(
                u128::try_from(index / per_account)
                    .expect("a count")
                    .checked_add(1)
                    .expect("an id"),
            );
            let mut requests = Vec::new();
            if index % per_account == 0 {
                requests.push(Request::OpenAccount(account));
                requests.push(Request::Faucet(account, 0));
            }
            requests.push(Request::Place(Place {
                account,
                client_id: u64::try_from(index % per_account)
                    .expect("a count")
                    .checked_add(1)
                    .expect("an id"),
                side: Side::Buy,
                price: Price::new(
                    9_000_000_u64
                        .checked_add(u64::try_from(index).expect("a count"))
                        .expect("a price"),
                ),
                lots: Lots::new(1),
                tif: TimeInForce::GoodTillCancelled,
            }));
            for request in requests {
                let mut tx = Tx::new(chain, time);
                let answer = book.request(&mut tx, request, reference).expect("request");
                assert!(!matches!(answer.reply, Reply::Rejected(_)), "{answer:?}");
                chain = tx.chain;
                records.extend(tx.records);
            }
        }
        let mut tx = Tx::new(chain, time);
        book.seal(
            &mut tx,
            UtcMicros::new(time.get().saturating_add(60_000_000)),
            reference,
        )
        .expect("seal");
        chain = tx.chain;
        records.extend(tx.records);
        let (outcome, fills) = book.compute().expect("compute");
        let mut tx = Tx::new(chain, time);
        book.settle(&mut tx, outcome, fills.as_ref(), 0)
            .expect("settle");
        records.extend(tx.records);
        records
    }

    #[tokio::test]
    async fn a_journal_with_more_open_orders_than_the_book_limit_replays_unchanged() {
        let past = fbx_budget::BOOK_OPEN_MAX + 1;
        let records = journal_of_open_orders(past);
        let (_, book) = replay(&records, &mut Free)
            .await
            .expect("orders admitted before the limit replay");
        let open: usize = (1..=past.div_ceil(200))
            .map(|n| {
                book.engine
                    .open_orders(AccountId::new(u128::try_from(n).expect("a count")))
                    .len()
            })
            .sum();
        assert_eq!(open, past);
    }

    #[tokio::test]
    async fn a_nonempty_batch_cannot_replay_a_no_trade_with_its_curve_removed() {
        let mut records = no_trade_journal(true);
        replay(&records, &mut Free)
            .await
            .expect("the original journal replays");
        let outcome = records
            .iter_mut()
            .find(|r| matches!(r.body, Body::Outcome { .. }))
            .expect("outcome");
        let Body::Outcome { curves, .. } = &mut outcome.body else {
            unreachable!()
        };
        assert!(!curves.is_empty());
        curves.clear();
        outcome
            .to_line()
            .expect("the altered outcome is valid in isolation");
        assert!(
            replay(&records, &mut Free)
                .await
                .expect_err("the sealed batch has a curve")
                .is_replay()
        );
    }

    #[tokio::test]
    async fn an_empty_batch_replays_a_no_trade_with_no_curve() {
        let records = no_trade_journal(false);
        let outcome = records
            .iter()
            .find(|r| matches!(r.body, Body::Outcome { .. }))
            .expect("outcome");
        assert!(
            matches!(&outcome.body, Body::Outcome { outcome: RecordedOutcome::NoTrade, curves, .. } if curves.is_empty())
        );
        replay(&records, &mut Free)
            .await
            .expect("the empty batch replays");
    }

    const HOUSE: AccountId = AccountId::new(3);

    fn format_3_prefix() -> (Vec<Record>, Chain, UtcMicros) {
        let time = UtcMicros::new(1_793_836_800_000_000);
        let terms = Custody::new(
            Vec::new(),
            [
                OperatorKey::from_bytes([1; 32]),
                OperatorKey::from_bytes([3; 32]),
            ],
        )
        .expect("rail-free terms")
        .with_faucet_assets(vec![fbx_journal::Asset::Btc, fbx_journal::Asset::Usdt])
        .expect("faucet");
        let (mut chain, launch) = Chain::launch_format_2(
            Generation::new(1),
            time,
            fbx_journal::RULE_VERSION_2,
            terms.clone(),
        )
        .expect("launch");
        let listed = chain.append(time, None, Body::BookListed).expect("listing");
        let opened = chain
            .append(time, Some(HOUSE), Body::AccountOpened)
            .expect("the settlement account");
        let (chain, upgrade) = chain
            .upgrade_options(Generation::new(2), time, &terms, HOUSE)
            .expect("the one start record");
        (vec![launch, listed, opened, upgrade], chain, time)
    }

    fn eth_listing() -> Body {
        Body::EthSpot(
            fbx_journal::EthSpotRecord::new(Body::BookListed, None).expect("the ETH listing"),
        )
    }

    #[tokio::test]
    async fn the_eth_listing_replays_inside_the_format_3_generation_and_lists_the_book() {
        let (mut records, mut chain, time) = format_3_prefix();
        let (_, book) = replay(&records, &mut Free).await.expect("no book listed");
        assert!(
            book.engine
                .market(fbx_core::engine::SpotMarket::EthUsdt)
                .is_none()
        );
        records.push(chain.append(time, None, eth_listing()).expect("listing"));
        let (_, book) = replay(&records, &mut Free)
            .await
            .expect("the listing replays");
        assert!(
            book.engine
                .market(fbx_core::engine::SpotMarket::EthUsdt)
                .is_some()
        );
    }

    #[tokio::test]
    async fn a_second_eth_listing_is_refused_on_replay() {
        let (mut records, mut chain, time) = format_3_prefix();
        for _ in 0..2 {
            records.push(chain.append(time, None, eth_listing()).expect("listing"));
        }
        let err = replay(&records, &mut Free)
            .await
            .expect_err("a book listed twice");
        assert!(err.is_replay(), "{err}");
    }

    #[tokio::test]
    async fn an_eth_record_before_its_listing_is_refused_on_replay() {
        let (mut records, mut chain, time) = format_3_prefix();
        let seal = Body::Seal {
            scheduled: time,
            rule_version: fbx_journal::RULE_VERSION_3,
            reference: None,
            commitment: fbx_journal::Commitment::from_bytes([7; 32]),
        };
        let eth = fbx_journal::EthSpotRecord::new(seal, None).expect("an ETH seal");
        records.push(chain.append(time, None, Body::EthSpot(eth)).expect("seal"));
        let err = replay(&records, &mut Free)
            .await
            .expect_err("a record of a book not yet listed");
        assert!(err.is_replay(), "{err}");
        assert!(err.to_string().contains("listing"), "{err}");
    }
}
