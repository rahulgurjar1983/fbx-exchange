use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use fbx_budget::{Op, Threshold};
use fbx_core::engine::{Answer, Engine, Place, Reply};
use fbx_core::{AccountId, Lots, OrderId, Price, Seq};
use fbx_io::{
    Archiver, Breach, JournalDb, Published, SegmentDefinitions, SegmentStore, Stopped, WalkMark,
    WalkPage,
};
use fbx_journal::{
    Asset, Block, Body, BroadcastResult, Chain, Checkpoint, Custody, CustodyEvent, Feed,
    Generation, Identity, MAX_JSON_INT, MarketLimits, OperatorKey, OptionSkipReason, OptionSource,
    PilotEvent, PilotKind, Position, ProofAttempt, RULE_VERSION_2, Record, RecordFormat,
    RecordHash, RecordedOutcome, SNAPSHOT_FORMAT_2, SNAPSHOT_FORMAT_5, SegmentKey, SkipReason,
    UtcMicros,
};

use crate::book::options::{
    OptionAnswer, OptionMoves, OptionOpenOrder, OptionPlace, OptionView, Options,
};
use crate::book::{Admission, Book, BookView, Confirmed, Final, Resume, Settled, Tx};
use crate::error::{Reason, WriterError};
use crate::format2_step::{self, Format2Step, FormatStep, Steps};
use crate::ledgers::{
    ChainReading, Cut, DepositView, KeyView, Landing, Ledgers, LimitsUsage, RailState, Watch,
    WithdrawalState, WithdrawalView, rail_asset,
};
use crate::replay::StartReplay;
use crate::snapshot;

use self::stop::Stop;

/// The version of the market rules this writer seals and clears under.
pub const RULE_VERSION: u32 = 1;

/// The open batch's rule version and its book's market limits (record format 2, section 9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Markets {
    /// The open batch's rule version: 1 under record format 1 and until the first seal after
    /// an upgrade, else 2.
    pub rule_version: u32,
    /// The market limits in force; `None` while the open batch is rule version 1.
    pub in_force: Option<MarketLimits>,
    /// The market limits waiting for the next batch to open, when they differ from those in
    /// force.
    pub next: Option<MarketLimits>,
    /// The record that last changed any of the above; `None` while they are format 1's from
    /// the launch on. An answer that shows them is at or after it. After a restore from an
    /// encoding-4 snapshot, which does not hold it, it is the snapshot's position: at or after
    /// the record that changed them, so that rule still holds.
    pub at: Option<Position>,
    /// The live writer's cap on one account's open orders, `FBX_ACCOUNT_OPEN_MAX` (spec 1zu
    /// section 10); not journaled. An account may hold the smaller of it and the limit in force.
    pub account_open_max: Option<AccountOpenMax>,
}

/// A limit on the book's open orders below [`fbx_budget::BOOK_OPEN_MAX`] (spec 1zu section 6):
/// from 1 to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BookOpenMax(usize);

impl BookOpenMax {
    /// The limit of `max` open orders; `None` outside 1 to [`fbx_budget::BOOK_OPEN_MAX`].
    #[must_use]
    pub fn new(max: usize) -> Option<Self> {
        (1..=fbx_budget::BOOK_OPEN_MAX)
            .contains(&max)
            .then_some(Self(max))
    }

    /// The limit.
    #[must_use]
    pub const fn get(self) -> usize {
        self.0
    }
}

/// A limit on the requests waiting for an outcome below [`fbx_budget::QUEUED_MAX`] (spec 1zu
/// section 12): from 1 to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueuedMax(usize);

impl QueuedMax {
    /// The limit of `max` waiting requests; `None` outside 1 to [`fbx_budget::QUEUED_MAX`].
    #[must_use]
    pub fn new(max: usize) -> Option<Self> {
        (1..=fbx_budget::QUEUED_MAX)
            .contains(&max)
            .then_some(Self(max))
    }

    /// The limit.
    #[must_use]
    pub const fn get(self) -> usize {
        self.0
    }
}

/// A cap on one account's open orders that the live writer applies to a new order (spec 1zu
/// section 10): from 1 to [`AccountOpenMax::MOST`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountOpenMax(usize);

impl AccountOpenMax {
    /// The highest cap: the most open orders any market lets one account hold.
    pub const MOST: usize = fbx_core::engine::EngineConfig::spec1().max_open_per_account;

    /// The cap of `max` open orders; `None` outside 1 to [`AccountOpenMax::MOST`].
    #[must_use]
    pub fn new(max: usize) -> Option<Self> {
        (1..=Self::MOST).contains(&max).then_some(Self(max))
    }

    /// The cap.
    #[must_use]
    pub const fn get(self) -> usize {
        self.0
    }
}

/// A request from an account, as the API hands it to the writer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    /// Open an account.
    OpenAccount(AccountId),
    /// Claim the day's test assets.
    Faucet(AccountId, u32),
    /// Place an order.
    Place(Place),
    /// Cancel an order.
    Cancel {
        /// The account.
        account: AccountId,
        /// The order.
        order: OrderId,
    },
    /// Modify an order.
    Modify {
        /// The account.
        account: AccountId,
        /// The order.
        order: OrderId,
        /// The new limit.
        price: Price,
        /// The new size.
        lots: Lots,
        /// The size the request expects the order to have.
        expected: Lots,
    },
    /// Cancel every order of the account.
    CancelAll(AccountId),
}

/// A handled request: its answer and its watermark (spec 1 rule 15).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handled {
    /// The record the request created; for a repeated client order id, the first request's
    /// record; for a request that wrote nothing, the last record when it was answered. The
    /// API replies once the archive has acknowledged it (Records 3). The archive cuts segments
    /// at records, not transactions (`fbx_generation_end`, migration V17), so the transaction's
    /// later records may be in the next segment.
    pub position: Position,
    /// The answer.
    pub answer: Answer,
}

/// The one writer: the engine, the journal database and the bucket in one sequence (spec 1
/// rule 4 and Records 3 and 4).
///
/// Every request, seal and outcome changes the engine and writes its records in one database
/// transaction. A restart replays the journal through the same code and refuses any record it
/// would not write. The writer counts as stopped from the moment it starts changing the engine
/// until the transaction commits, so a failure, or a caller that drops the call, leaves it
/// stopped for good.
pub struct Writer {
    db: JournalDb,
    store: SegmentStore,
    archiver: Archiver,
    chain: Chain,
    book: Box<Book>,
    restored_from: Option<Position>,
    passed_over: Vec<(Position, String)>,
    stop: Stop,
    startup_audit: StartupAudit,
    archive_breach_marker: Option<PathBuf>,
    launched: bool,
    found: Position,
    asks: BTreeMap<String, BTreeSet<AccountId>>,
    pending: Option<Stopped>,
    stamp: Option<Box<Stamp>>,
    book_open_max: usize,
    account_open_max: Option<AccountOpenMax>,
    account_order_max: Option<usize>,
    order_window: u64,
    queued_max: usize,
    compressed_snapshots: bool,
    pruned_snapshots: bool,
    format_switch: FormatSwitch,
    format_step: FormatStep,
    start_replay: StartReplay,
}

enum StartupAudit {
    Pending(Option<Checkpoint>),
    Clean(Generation),
    BreachLatched,
}

fn archive_breach_present(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => path
            .parent()
            .expect("the marker has a data directory")
            .metadata()
            .map(|_| false),
        Err(e) => Err(e),
    }
}

fn latch_archive_breach(path: &Path, generation: Generation, key: SegmentKey) -> io::Result<()> {
    let time = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(io::Error::other)?;
    let written = match File::create_new(path) {
        Ok(mut file) => {
            let written = writeln!(
                file,
                "generation={:032x}\nsegment={key}\ntime_unix_micros={}",
                generation.get(),
                time.as_micros()
            );
            file.sync_all()?;
            written
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => return Err(e),
    };
    File::open(path.parent().expect("the marker has a data directory"))?.sync_all()?;
    written
}

/// A trusted clock reading for a `segment_confirmed`: its time and error, or `None` while the
/// clock is not trusted (spec 1 Records 7).
type Stamp = dyn FnMut() -> Option<(UtcMicros, u64)> + Send;

mod stop {
    use crate::error::WriterError;

    /// Made by [`Stop::latch`] when it sets a stop flag; its field is private to this module, so
    /// nothing else makes one. It does not record which [`Stop`] made it. [`Stop::unlatch`] and
    /// [`Stop::unlatch_refused`] take it by value. Dropping it, as an error or a dropped call
    /// does, leaves the writer stopped (spec 1s section 4).
    #[must_use]
    pub(super) struct Latch(());

    /// The writer's stop flag. The flag is private to this module, so no code outside it writes
    /// the flag directly. A running value comes only from [`Stop::running`].
    #[derive(Debug)]
    pub(super) struct Stop {
        stopped: bool,
    }

    impl Stop {
        /// A flag that is not stopped, for the writer being built.
        pub(super) const fn running() -> Self {
            Self { stopped: false }
        }

        /// Whether the writer has stopped.
        pub(super) const fn is_stopped(&self) -> bool {
            self.stopped
        }

        /// Sets the stop latch: the writer counts as stopped until the latch is cleared. The
        /// only place that sets it.
        pub(super) fn latch(&mut self) -> Latch {
            self.stopped = true;
            Latch(())
        }

        /// Clears the stop latch after success.
        #[expect(
            clippy::needless_pass_by_value,
            reason = "taking the latch by value is what makes a latch cleared at most once"
        )]
        pub(super) fn unlatch(&mut self, latch: Latch) {
            let Latch(()) = latch;
            self.stopped = false;
        }

        /// Clears the stop latch if `e` is a refusal, raised before any change, and returns
        /// `e`; any other error leaves the writer stopped.
        pub(super) fn unlatch_refused(&mut self, latch: Latch, e: WriterError) -> WriterError {
            if e.is_refused() {
                self.unlatch(latch);
            }
            e
        }
    }
}

/// The settlement house of the format switch: the keyless trading account of the 16 bytes
/// `fbx-settle-house`, outside the ledgers' `ff` range (spec 1zzk section 12, rule 55).
pub const SETTLEMENT_HOUSE: AccountId = AccountId::new(u128::from_be_bytes(*b"fbx-settle-house"));

/// What a start did about the record format switch (spec 1zzk section 12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormatSwitch {
    /// The start was not asked to switch.
    Off,
    /// The start was asked to switch and the head generation is already record format 3.
    AlreadyFormat3,
    /// A preflight check failed before any write; the start went on in its own format.
    Refused {
        /// The failed check: `head-format`, `terms`, `pending-seal`, `reader-floor` or
        /// `append-grant`.
        check: &'static str,
        /// Why it failed.
        reason: String,
    },
    /// The start opened the settlement house, appended the `format_upgrade` and snapshotted.
    Switched,
}

impl FormatSwitch {
    /// The one start line the outcome earns, or `None` when nothing was asked.
    #[must_use]
    pub fn line(&self) -> Option<String> {
        match self {
            Self::Off => None,
            Self::AlreadyFormat3 => {
                Some("format switch: the head generation is already record format 3".to_owned())
            }
            Self::Refused { check, reason } => Some(format!(
                "format switch refused: {check}: {reason}; starting on record format 2"
            )),
            Self::Switched => Some(
                "format switch: record format 3 started, settlement house opened, snapshot written"
                    .to_owned(),
            ),
        }
    }
}

fn refused(check: &'static str, reason: &str) -> FormatSwitch {
    FormatSwitch::Refused {
        check,
        reason: reason.to_owned(),
    }
}

/// How a start begins: from snapshots or from the launch, with format 2's custody terms, and
/// with the clock its confirmations are stamped by.
struct Begin {
    use_snapshots: bool,
    custody: Option<Custody>,
    stamp: Option<Box<Stamp>>,
    format_switch: bool,
    format2_step: Option<Result<Format2Step, (&'static str, String)>>,
}

/// The most outcomes one [`Writer::published`] call returns.
pub const PUBLISHED_PAGE: i64 = 100;

/// Why the writer launches no journal that runs under pilot rules until gate G5.
///
/// A Money v0 launch is taken (plan 1zzh V18); a mainnet or rehearsal journal waits for gate G5,
/// the mainnet launch path (plan 1zr section 9, S6 build plan, "Launch scope").
pub const PILOT_LAUNCH_LATER: &str =
    "a pilot-rules journal cannot launch until gate G5, the mainnet launch path";

/// Refuses terms that would launch a journal under pilot rules.
///
/// A declared Money v0 profile is taken. A replay of a journal that already holds its launch
/// does not come here, and a launch record's inferred profile does not authorize a fresh launch.
///
/// # Errors
///
/// Refused with [`PILOT_LAUNCH_LATER`] when `terms` run under pilot rules and are not a declared
/// Money v0 profile.
pub fn pilot_launch_refusal(terms: &Custody) -> Result<(), WriterError> {
    if terms.check_money_v0().is_ok() {
        return Ok(());
    }
    if terms.is_pilot_rules() {
        return Err(WriterError::refused(PILOT_LAUNCH_LATER));
    }
    Ok(())
}

/// The answer to an account's request for its deposit address on a rail (record format 2,
/// section 5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddressAsk {
    /// No address yet: the account waits in the rail's queue for the custody service.
    Queued,
    /// The address bound to the account on the rail.
    Bound(String),
}

impl fmt::Debug for Writer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Writer")
            .field("head", &self.chain.head())
            .field("stopped", &self.stop.is_stopped())
            .finish_non_exhaustive()
    }
}

impl Writer {
    /// Starts under the lease `db` holds: launches the journal as `generation` if it is empty,
    /// else replays it. A sealed batch with no outcome record gets its outcome now, so `now`
    /// must come from a trusted clock (spec 1 Records 7); the server waits for one before it
    /// starts the writer.
    ///
    /// # Errors
    ///
    /// Fails with [`WriterError::is_replay`] if the journal holds anything the writer would not
    /// write, and on a database or storage error.
    pub async fn start(
        db: JournalDb,
        store: SegmentStore,
        generation: Generation,
        now: UtcMicros,
        clock_error_ns: u64,
    ) -> Result<Self, WriterError> {
        Box::pin(Self::begin(
            db,
            store,
            generation,
            now,
            clock_error_ns,
            Begin {
                use_snapshots: true,
                custody: None,
                stamp: None,
                format_switch: false,
                format2_step: None,
            },
        ))
        .await
    }

    /// Starts as [`Writer::start`] does, as a record format 2 writer with the custody terms
    /// `custody` (record format 2, section 1): an empty journal is launched at format 2 as
    /// `generation`; a format-1 journal is replayed and then moved to format 2 by one
    /// `format_upgrade` record, alone in its transaction and before anything else, starting
    /// `generation`, which must be new; a format-2 journal is replayed.
    ///
    /// # Errors
    ///
    /// As [`Writer::start`], and fails if the upgrade cannot be written.
    pub async fn start_format_2(
        db: JournalDb,
        store: SegmentStore,
        generation: Generation,
        now: UtcMicros,
        clock_error_ns: u64,
        custody: Custody,
    ) -> Result<Self, WriterError> {
        Box::pin(Self::begin(
            db,
            store,
            generation,
            now,
            clock_error_ns,
            Begin {
                use_snapshots: true,
                custody: Some(custody),
                stamp: None,
                format_switch: false,
                format2_step: None,
            },
        ))
        .await
    }

    /// [`Writer::start_format_2`] with `stamp`, the server's trusted clock, set before the start
    /// confirms what it must (record format 2, section 2): every archived segment of a format-2
    /// generation that holds an outcome and has no `segment_confirmed`, oldest first, each with
    /// its own fresh reading, before the start commits a restored batch's outcome.
    ///
    /// # Errors
    ///
    /// As [`Writer::start_format_2`], and fails if a segment waits for its confirmation while
    /// `stamp` answers `None`, or if a confirmation names no defined segment or another last
    /// record than its segment's row, naming the segment.
    pub async fn start_format_2_stamped(
        db: JournalDb,
        store: SegmentStore,
        generation: Generation,
        now: UtcMicros,
        clock_error_ns: u64,
        custody: Custody,
        stamp: impl FnMut() -> Option<(UtcMicros, u64)> + Send + 'static,
    ) -> Result<Self, WriterError> {
        Box::pin(Self::begin(
            db,
            store,
            generation,
            now,
            clock_error_ns,
            Begin {
                use_snapshots: true,
                custody: Some(custody),
                stamp: Some(Box::new(stamp)),
                format_switch: false,
                format2_step: None,
            },
        ))
        .await
    }

    /// Starts as [`Writer::start`] does but replays the whole journal from the launch, using no
    /// snapshot, so every snapshot record is checked against the state it covers. The weekly
    /// restore drill runs this (spec 1 Records 6).
    ///
    /// # Errors
    ///
    /// Fails with [`WriterError::is_replay`] if the journal, or a snapshot it names, is not
    /// what the writer would write, and on a database or storage error.
    pub async fn start_from_launch(
        db: JournalDb,
        store: SegmentStore,
        generation: Generation,
        now: UtcMicros,
        clock_error_ns: u64,
    ) -> Result<Self, WriterError> {
        Box::pin(Self::begin(
            db,
            store,
            generation,
            now,
            clock_error_ns,
            Begin {
                use_snapshots: false,
                custody: None,
                stamp: None,
                format_switch: false,
                format2_step: None,
            },
        ))
        .await
    }

    /// [`Writer::start`] with `stamp`, the server's trusted clock, so a start over a journal that
    /// holds a segment put but unconfirmed confirms it first, as
    /// [`Writer::start_format_2_stamped`] does.
    ///
    /// # Errors
    ///
    /// As [`Writer::start`], and as [`Writer::start_format_2_stamped`] for a confirmation.
    pub async fn start_stamped(
        db: JournalDb,
        store: SegmentStore,
        generation: Generation,
        now: UtcMicros,
        clock_error_ns: u64,
        stamp: impl FnMut() -> Option<(UtcMicros, u64)> + Send + 'static,
    ) -> Result<Self, WriterError> {
        Box::pin(Self::begin(
            db,
            store,
            generation,
            now,
            clock_error_ns,
            Begin {
                use_snapshots: true,
                custody: None,
                stamp: Some(Box::new(stamp)),
                format_switch: false,
                format2_step: None,
            },
        ))
        .await
    }

    /// [`Writer::start_from_launch`] with `stamp`, the server's trusted clock, so the restore
    /// drill can confirm a segment the journal holds put but unconfirmed, as
    /// [`Writer::start_format_2_stamped`] does.
    ///
    /// # Errors
    ///
    /// As [`Writer::start_from_launch`], and as [`Writer::start_format_2_stamped`] for a
    /// confirmation.
    pub async fn start_from_launch_stamped(
        db: JournalDb,
        store: SegmentStore,
        generation: Generation,
        now: UtcMicros,
        clock_error_ns: u64,
        stamp: impl FnMut() -> Option<(UtcMicros, u64)> + Send + 'static,
    ) -> Result<Self, WriterError> {
        Box::pin(Self::begin(
            db,
            store,
            generation,
            now,
            clock_error_ns,
            Begin {
                use_snapshots: false,
                custody: None,
                stamp: Some(Box::new(stamp)),
                format_switch: false,
                format2_step: None,
            },
        ))
        .await
    }

    /// [`Writer::start_stamped`] with the format switch asked for (spec 1zzk section 12): a start
    /// that finds a record format 2 head, rail-free USDT-faucet terms, no batch pending its
    /// outcome, a database reader floor above 27 and the format-3 append grant, opens the
    /// settlement house, appends the `format_upgrade` alone in its own transaction as `generation`
    /// and writes an encoding-6 snapshot. Any failed check leaves the journal as it was, starts in
    /// format 2 and says so in [`Writer::format_switch`]. A format 3 head starts as it is.
    ///
    /// # Errors
    ///
    /// As [`Writer::start_stamped`], and on a failure after the preflight passed.
    pub async fn start_switching_stamped(
        db: JournalDb,
        store: SegmentStore,
        generation: Generation,
        now: UtcMicros,
        clock_error_ns: u64,
        stamp: impl FnMut() -> Option<(UtcMicros, u64)> + Send + 'static,
    ) -> Result<Self, WriterError> {
        Box::pin(Self::begin(
            db,
            store,
            generation,
            now,
            clock_error_ns,
            Begin {
                use_snapshots: true,
                custody: None,
                stamp: Some(Box::new(stamp)),
                format_switch: true,
                format2_step: None,
            },
        ))
        .await
    }

    /// [`Writer::start_stamped`] with what `steps` asks beyond a replay: the format-2 step (spec
    /// 1zzk section 13), then the format switch (section 12), each after any sealed batch is
    /// completed. On a format-1 head that passes the step's preflight, the start appends the
    /// `format_upgrade` alone in its own transaction as `generation`, writes each funding
    /// `house_adjusted` as [`Writer::adjust_house`] does and takes a snapshot. A failed check
    /// writes nothing and the start goes on in its own format, saying why in
    /// [`Writer::format_step`]. On a format-2 head it writes only the funding records whose nonce
    /// the journal has not used; on a format-3 head nothing. A start that began format 2 leaves
    /// the switch to the next start.
    ///
    /// # Errors
    ///
    /// As [`Writer::start_stamped`], and on a failure after a preflight passed.
    pub async fn start_with_steps_stamped(
        db: JournalDb,
        store: SegmentStore,
        generation: Generation,
        now: UtcMicros,
        clock_error_ns: u64,
        stamp: impl FnMut() -> Option<(UtcMicros, u64)> + Send + 'static,
        steps: Steps,
    ) -> Result<Self, WriterError> {
        Box::pin(Self::begin(
            db,
            store,
            generation,
            now,
            clock_error_ns,
            Begin {
                use_snapshots: true,
                custody: None,
                stamp: Some(Box::new(stamp)),
                format_switch: steps.format3,
                format2_step: steps.format2,
            },
        ))
        .await
    }

    /// What this start did about the format switch.
    #[must_use]
    pub const fn format_switch(&self) -> &FormatSwitch {
        &self.format_switch
    }

    /// What this start did about the format-2 step.
    #[must_use]
    pub const fn format_step(&self) -> &FormatStep {
        &self.format_step
    }

    async fn step_if_asked(
        &mut self,
        asked: Option<Result<Format2Step, (&'static str, String)>>,
        generation: Generation,
        now: UtcMicros,
    ) -> Result<(), WriterError> {
        if let Some(input) = asked {
            self.format_step = self.step_format_2(input, generation, now).await?;
            if let Some(line) = self.format_step.line() {
                eprintln!("{line}");
            }
        }
        Ok(())
    }

    async fn step_format_2(
        &mut self,
        input: Result<Format2Step, (&'static str, String)>,
        generation: Generation,
        now: UtcMicros,
    ) -> Result<FormatStep, WriterError> {
        match self.chain.format() {
            RecordFormat::Three => return Ok(FormatStep::AlreadyFormat3),
            RecordFormat::Two => return self.top_up(input, now).await,
            RecordFormat::One => {}
        }
        let step = match input {
            Ok(step) => step,
            Err((check, reason)) => return Ok(format2_step::refused(check, reason, 1)),
        };
        if let Err((check, reason)) = format2_step::preflight(&step, &self.book.engine, generation)
        {
            return Ok(format2_step::refused(check, reason, 1));
        }
        if self.launched {
            return Ok(format2_step::refused(
                "new-journal",
                "this start launched the journal at record format 1; the step waits for the next start",
                1,
            ));
        }
        let opening = crate::ledgers::opening(&self.book.engine)?;
        let (upgraded, record) =
            self.chain
                .upgrade_with(generation, now, step.terms().clone(), opening)?;
        check(&mut self.db, Threshold::Commit).await?;
        let latch = self.stop.latch();
        self.db.append(std::slice::from_ref(&record)).await?;
        self.book
            .start_custody(step.terms().clone(), false, record.position)?;
        self.book.note_record_time(record.time);
        self.chain = upgraded;
        self.stop.unlatch(latch);
        for event in step.funding() {
            self.adjust_house(event.clone(), now).await?;
        }
        self.snapshot(now).await?;
        Ok(FormatStep::Stepped {
            funded: step.funding().len(),
        })
    }

    async fn top_up(
        &mut self,
        input: Result<Format2Step, (&'static str, String)>,
        now: UtcMicros,
    ) -> Result<FormatStep, WriterError> {
        let step = match input {
            Ok(step) => step,
            Err((check, reason)) => return Ok(format2_step::refused(check, reason, 2)),
        };
        let Some(ledgers) = self.book.ledgers.as_ref() else {
            return Err(WriterError::unexpected(
                "a record format 2 head holds no custody state",
            ));
        };
        if ledgers.terms() != step.terms() {
            return Ok(format2_step::refused(
                "terms",
                "the file's terms are not the journal's",
                2,
            ));
        }
        let new: Vec<CustodyEvent> = step
            .funding()
            .iter()
            .filter(|event| {
                !matches!(event, CustodyEvent::HouseAdjusted { nonce, .. } if ledgers.nonce_used(*nonce))
            })
            .cloned()
            .collect();
        let mut trial = ledgers.clone();
        if let Err((check, reason)) =
            format2_step::fund(&mut trial, &new, self.chain.head().position.generation())
        {
            return Ok(format2_step::refused(check, reason, 2));
        }
        for event in &new {
            self.adjust_house(event.clone(), now).await?;
        }
        Ok(FormatStep::AlreadyFormat2 { funded: new.len() })
    }

    /// Whether the journal's terms list no asset for the faucet, which closes it (plan 1zb
    /// section 16, slice FA). A journal with no custody terms keeps its faucet open.
    #[must_use]
    pub fn faucet_closed(&self) -> bool {
        self.book
            .ledgers
            .as_ref()
            .is_some_and(Ledgers::faucet_closed)
    }

    async fn switch_if_asked(
        &mut self,
        asked: bool,
        generation: Generation,
        now: UtcMicros,
    ) -> Result<(), WriterError> {
        if asked {
            self.format_switch = self.switch_format(generation, now).await?;
            if let Some(line) = self.format_switch.line() {
                eprintln!("{line}");
            }
        }
        Ok(())
    }

    async fn switch_format(
        &mut self,
        generation: Generation,
        now: UtcMicros,
    ) -> Result<FormatSwitch, WriterError> {
        match self.chain.format() {
            RecordFormat::Three => return Ok(FormatSwitch::AlreadyFormat3),
            RecordFormat::Two => {}
            RecordFormat::One => {
                return Ok(refused(
                    "head-format",
                    "the head generation is record format 1",
                ));
            }
        }
        let Some(terms) = self.book.ledgers.as_ref().map(|l| l.terms().clone()) else {
            return Ok(refused("terms", "the exchange holds no custody terms"));
        };
        if !terms.rails().is_empty() {
            return Ok(refused("terms", "the terms name a rail"));
        }
        if !terms
            .faucet_assets()
            .is_some_and(|assets| assets.contains(&Asset::Usdt))
        {
            return Ok(refused("terms", "the terms do not enable the USDT faucet"));
        }
        if self.book.is_sealed() {
            return Ok(refused(
                "pending-seal",
                "a sealed batch waits for its outcome",
            ));
        }
        if let Some((check, reason)) = self.db.format_3_gap().await? {
            return Ok(refused(check, reason));
        }
        if !self.engine().has_account(SETTLEMENT_HOUSE) {
            let opened = self
                .handle(Request::OpenAccount(SETTLEMENT_HOUSE), now, None)
                .await?;
            if opened.answer.reply != Reply::Done {
                return Err(WriterError::unexpected(
                    "the settlement house could not be opened",
                ));
            }
        }
        let (chain, record) =
            self.chain
                .upgrade_options(generation, now, &terms, SETTLEMENT_HOUSE)?;
        let mut options = Options::new(SETTLEMENT_HOUSE, record.time);
        if let Some(last) = self.book.confirmed.last {
            options.confirm(last);
        }
        check(&mut self.db, Threshold::Commit).await?;
        let latch = self.stop.latch();
        self.db.append(std::slice::from_ref(&record)).await?;
        self.book.note_record_time(record.time);
        self.book.options = Some(options);
        self.chain = chain;
        self.stop.unlatch(latch);
        self.snapshot(now).await?;
        Ok(FormatSwitch::Switched)
    }

    #[expect(clippy::too_many_lines, reason = "one start-up sequence")]
    async fn begin(
        mut db: JournalDb,
        store: SegmentStore,
        generation: Generation,
        now: UtcMicros,
        clock_error_ns: u64,
        options: Begin,
    ) -> Result<Self, WriterError> {
        let Begin {
            use_snapshots,
            custody,
            stamp,
            format_switch,
            format2_step,
        } = options;
        db.renew().await?;
        let restored = if use_snapshots {
            Box::pin(snapshot::restore(&mut db, &store)).await?
        } else {
            snapshot::Restored {
                from: None,
                passed_over: Vec::new(),
            }
        };
        let passed_over = restored.passed_over;
        let mut launched = false;
        let (restored_from, chain, book, read) = if let Some((at, chain, book, read)) =
            restored.from
        {
            (Some(at), chain, book, read)
        } else {
            let replayed = crate::replay::start_from_launch(&mut db)
                .await
                .map_err(|e| e.noting(&passed(&passed_over)))?;
            if let Some((chain, book, read)) = replayed {
                (None, chain, book, read)
            } else {
                if let Some(terms) = &custody {
                    pilot_launch_refusal(terms)?;
                }
                let (mut chain, launch) = match custody.clone() {
                    Some(terms) => Chain::launch_format_2(generation, now, RULE_VERSION_2, terms)?,
                    None => Chain::launch(generation, now, RULE_VERSION)?,
                };
                let listed = chain.append(now, None, Body::BookListed)?;
                let mut book = Book::new();
                if let Some(terms) = custody.clone() {
                    book.start_custody(terms, true, launch.position)?;
                    book.set_pilot_launch_hash(launch.hash()?);
                }
                check(&mut db, Threshold::Unit).await?;
                db.append(&[launch.clone(), listed]).await?;
                launched = true;
                book.launched(launch.time);
                (None, chain, book, StartReplay::default())
            }
        };
        let mut book = book;
        let chain = match custody {
            Some(terms) if chain.format() == RecordFormat::One => {
                let opening = crate::ledgers::opening(&book.engine)?;
                let (upgraded, record) =
                    chain.upgrade_with(generation, now, terms.clone(), opening)?;
                book.start_custody(terms, false, record.position)?;
                check(&mut db, Threshold::Unit).await?;
                db.append(&[record]).await?;
                upgraded
            }
            _ => chain,
        };
        db.renew().await?;
        let archiver = Archiver::reconcile(&mut db, &store, now).await?;
        let mut writer = Self {
            db,
            store,
            archiver,
            chain,
            book: Box::new(book),
            restored_from,
            passed_over,
            stop: Stop::running(),
            startup_audit: StartupAudit::Pending(None),
            archive_breach_marker: None,
            launched,
            found: Position::new(generation, 0),
            asks: BTreeMap::new(),
            pending: None,
            stamp,
            book_open_max: fbx_budget::BOOK_OPEN_MAX,
            account_open_max: None,
            account_order_max: None,
            order_window: fbx_budget::ORDER_WINDOW,
            queued_max: fbx_budget::QUEUED_MAX,
            compressed_snapshots: false,
            pruned_snapshots: false,
            format_switch: FormatSwitch::Off,
            format_step: FormatStep::Off,
            start_replay: read,
        };
        writer.renew_now().await?;
        writer.found = writer.head();
        if writer.chain.format() != RecordFormat::One {
            writer.check_confirmations().await?;
            writer.catch_up().await?;
        }
        if writer.book.is_sealed() {
            writer.outcome(now, clock_error_ns).await?;
        }
        writer.step_if_asked(format2_step, generation, now).await?;
        if format_switch && matches!(writer.format_step, FormatStep::Stepped { .. }) {
            writer.format_switch = FormatSwitch::Refused {
                check: "head-format",
                reason: "this start began record format 2; the switch waits for the next start"
                    .to_owned(),
            };
            if let Some(line) = writer.format_switch.line() {
                eprintln!("{line}");
            }
        } else {
            writer
                .switch_if_asked(format_switch, generation, now)
                .await?;
        }
        writer.recover_options(now).await?;
        Ok(writer)
    }

    /// Writes a snapshot at `now` after a start that replayed more than
    /// [`fbx_budget::START_SNAPSHOT_ROWS`] records, so the next start replays a short tail.
    ///
    /// The exchange calls it once it has set the snapshot settings and before it serves, so the
    /// object is written as the hourly snapshot's is: compressed with
    /// [`Writer::set_compressed_snapshots`] (plan 1zzp). It does nothing after a shorter start,
    /// after a start whose format-2 step or format switch wrote one, or a second time. A storage
    /// error leaves the writer running and changes nothing: it prints why and answers `Ok`, and
    /// the hourly snapshot tries again.
    ///
    /// # Errors
    ///
    /// Fails, with the writer stopped, on any failure but a storage error.
    pub async fn snapshot_after_a_long_start(&mut self, now: UtcMicros) -> Result<(), WriterError> {
        let rows = self.start_replay.rows;
        let wrote = matches!(self.format_step, FormatStep::Stepped { .. })
            || matches!(self.format_switch, FormatSwitch::Switched);
        if rows <= fbx_budget::START_SNAPSHOT_ROWS || wrote || self.start_replay.snapshot.is_some()
        {
            return Ok(());
        }
        match self.snapshot(now).await {
            Ok(at) => {
                eprintln!("replay: snapshot at {at} after {rows} records");
                self.start_replay.snapshot = Some(at);
                Ok(())
            }
            Err(e) if !self.stop.is_stopped() => {
                eprintln!(
                    "replay: no snapshot after {rows} records: {e}; the hourly snapshot tries again"
                );
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    /// What this start replayed, the most records it held at once, the progress lines it
    /// printed and the snapshot it wrote after a long replay (plan 1zzp).
    #[must_use]
    pub const fn start_replay(&self) -> &StartReplay {
        &self.start_replay
    }

    /// Writes every later snapshot compressed at its `.z` key, or at the old key without
    /// compression (plan 1zz S1b). The journal's snapshot record, and the digest it names of the
    /// uncompressed bytes, are the same either way, and a start reads either form, so the
    /// setting can change at any restart. A start writes the old key; the exchange calls this
    /// with `FBX_COMPRESSED_SNAPSHOTS`.
    pub const fn set_compressed_snapshots(&mut self, compressed: bool) {
        self.compressed_snapshots = compressed;
    }

    /// Whether this writer writes its snapshots compressed.
    #[must_use]
    pub const fn compressed_snapshots(&self) -> bool {
        self.compressed_snapshots
    }

    /// Makes the switch at the next snapshot of a record format 2 book not yet pruned: that
    /// snapshot is encoding 5, and once its record commits the book keeps only K's batches
    /// (spec 001zz section 5, S2b). Off, a writer writes encoding 5 only once its journal holds
    /// the switch (S2a). A pruned book stays pruned whatever the setting; the exchange calls this
    /// with `FBX_PRUNED_SNAPSHOTS`.
    pub const fn set_pruned_snapshots(&mut self, pruned: bool) {
        self.pruned_snapshots = pruned;
    }

    /// Whether this writer makes the switch.
    #[must_use]
    pub const fn pruned_snapshots(&self) -> bool {
        self.pruned_snapshots
    }

    /// The batch entries the book holds: every batch before the switch, K's after it.
    #[must_use]
    pub fn batches_held(&self) -> usize {
        self.book.batches_held()
    }

    /// Uses the exchange's persistent data directory for the archive breach marker.
    /// A marker present at startup keeps rail resumes blocked for the life of this writer.
    ///
    /// # Errors
    /// Fails if the marker's presence cannot be determined.
    pub fn with_archive_breach_marker(mut self, data_dir: &Path) -> Result<Self, WriterError> {
        let path = data_dir.join("archive-breach");
        if archive_breach_present(&path).map_err(|e| {
            WriterError::unexpected(format!(
                "checking archive breach marker {}: {e}",
                path.display()
            ))
        })? {
            self.startup_audit = StartupAudit::BreachLatched;
            eprintln!(
                "The exchange will refuse rail resumes while the archive breach marker at {} is present. Follow the recovery steps in docs/pilot-runbook.md.",
                path.display()
            );
        }
        self.archive_breach_marker = Some(path);
        Ok(self)
    }

    /// Lowers the most open orders the book may hold before the writer refuses a new order with
    /// [`crate::Reason::BookFull`]; a start sets [`fbx_budget::BOOK_OPEN_MAX`], and no value
    /// can raise it past that or refuse every order. Replay never checks it, so orders admitted
    /// before it stay open. The exchange calls it with `FBX_BOOK_OPEN_MAX` (spec 1zu section 13);
    /// tests fill a book with it.
    pub const fn set_book_open_max(&mut self, max: BookOpenMax) {
        self.book_open_max = max.get();
    }

    /// Caps the open orders one account may hold: a new order of an account that already holds
    /// `max` is refused [`crate::Reason::TooManyOpen`], writing nothing, when `max` is below
    /// the limit in force (spec 1zu section 10). A start sets no cap. Replay never checks it, so
    /// a journal in which an account holds more replays unchanged.
    pub const fn set_account_open_max(&mut self, max: Option<AccountOpenMax>) {
        self.account_open_max = max;
    }

    /// Caps the accepted places one account may have within [`Writer::set_order_window`] (plan
    /// 1zz R).
    ///
    /// A new order of an account that already has `max` accepted places in the window is
    /// refused [`crate::Reason::TooManyOrders`], writing nothing. The count is book state, so a
    /// restart from a snapshot gives the same count. A start sets
    /// [`fbx_budget::ACCOUNT_ORDER_MAX`]; the exchange calls it with `FBX_ACCOUNT_ORDER_MAX`.
    pub const fn set_account_order_max(&mut self, max: Option<usize>) {
        self.account_order_max = max;
    }

    /// Sets the records within which an accepted place counts against the account's order cap
    /// (plan 1zz R).
    ///
    /// A start sets [`fbx_budget::ORDER_WINDOW`], and the exchange calls it with
    /// `FBX_ORDER_WINDOW`.
    pub const fn set_order_window(&mut self, window: u64) {
        self.order_window = window;
    }

    /// Lowers the most requests that may wait for a sealed batch's outcome before the writer
    /// refuses one that would queue with [`crate::Reason::QueueFull`]; a start sets
    /// [`fbx_budget::QUEUED_MAX`]. Replay and a start's own outcome never check it, so requests
    /// already queued stay queued. The exchange never calls it; tests fill a queue with it.
    pub const fn set_queued_max(&mut self, max: QueuedMax) {
        self.queued_max = max.get();
    }

    /// Handles one request at `now`, checked against `reference`.
    ///
    /// # Errors
    ///
    /// Fails with [`WriterError::is_input`], changing nothing, if a number in the request is
    /// above 2^53 - 1, and with [`WriterError::is_refused`], changing nothing, if it opens an
    /// account starting with `ff`, the ledgers' prefix, that no account holds, under record
    /// format 2, or if a mainnet journal refuses it, or if it is a new order the live limits do
    /// not take ([`crate::Reason::TooManyOpen`], [`crate::Reason::BookFull`],
    /// [`crate::Reason::TooManyOrders`], spec 1zu and plan 1zz R), or if it would queue past the
    /// waiting requests' limit ([`crate::Reason::QueueFull`], spec 1zu section 12), with its
    /// [`WriterError::reason`]. A new order the engine itself would refuse is answered with its
    /// [`Reply::Rejected`] reason and writes no record and remembers no answer (plan 1zz R).
    /// Any other failure stops the writer.
    pub async fn handle(
        &mut self,
        request: Request,
        now: UtcMicros,
        reference: Option<Price>,
    ) -> Result<Handled, WriterError> {
        self.handle_with_open_cap(request, now, reference, None)
            .await
    }

    /// Handles a request with an additional live open-order cap, under the same checks as
    /// [`Writer::handle`].
    ///
    /// # Errors
    /// Returns the same errors as [`Writer::handle`].
    pub async fn handle_with_open_cap(
        &mut self,
        request: Request,
        now: UtcMicros,
        reference: Option<Price>,
        open_cap: Option<usize>,
    ) -> Result<Handled, WriterError> {
        self.running()?;
        in_range(&request, reference)?;
        if let Request::OpenAccount(account) = request
            && self.chain.format() != RecordFormat::One
            && fbx_journal::is_ledger(account)
            && !self.engine().has_account(account)
        {
            return Err(WriterError::refused(
                "an account starting with ff, the ledgers' prefix, under record format 2",
            ));
        }
        if let Request::Place(place) = request {
            let at = Seq::new(self.chain.head().position.seq().saturating_add(1));
            let refused = self.book.admit(
                &place,
                Admission {
                    book_open_max: self.book_open_max,
                    account_open_max: self
                        .account_open_max
                        .map(AccountOpenMax::get)
                        .into_iter()
                        .chain(open_cap)
                        .min(),
                    account_order_max: self.account_order_max,
                    order_window: self.order_window,
                },
                reference,
                at,
            )?;
            if let Some(reject) = refused {
                return Ok(Handled {
                    position: self.chain.head().position,
                    answer: Answer {
                        reply: Reply::Rejected(reject),
                        batch: None,
                    },
                });
            }
        }
        self.book.admit_queued(&request, self.queued_max)?;
        let latch = self.stop.latch();
        let mut tx = Tx::new(self.chain.clone(), now);
        let answer = match self.book.request(&mut tx, request, reference) {
            Ok(answer) => answer,
            Err(e) => return Err(self.stop.unlatch_refused(latch, e)),
        };
        let cached = match request {
            Request::Place(p) => self.book.cached(p.account, p.client_id).map(|(_, at)| at),
            Request::OpenAccount(_)
            | Request::Faucet(..)
            | Request::Cancel { .. }
            | Request::Modify { .. }
            | Request::CancelAll(_) => None,
        };
        let position = tx.first().or(cached).unwrap_or(self.chain.head().position);
        self.commit(tx).await?;
        self.stop.unlatch(latch);
        Ok(Handled { position, answer })
    }

    /// Seals the open batch for the `scheduled` time at `now`, with the frozen `reference`,
    /// and journals the commitment `C`. Returns the batch id.
    ///
    /// # Errors
    ///
    /// Fails, changing nothing, if a batch is already sealed or the reference is above
    /// 2^53 - 1. Any other failure stops the writer.
    pub async fn seal(
        &mut self,
        scheduled: UtcMicros,
        now: UtcMicros,
        reference: Option<Price>,
    ) -> Result<Position, WriterError> {
        self.running()?;
        price_in_range(reference, "the reference")?;
        if self.book.is_sealed() {
            return Err(WriterError::unexpected("a batch is already sealed"));
        }
        self.book.check_scheduled(scheduled)?;
        let latch = self.stop.latch();
        let mut tx = Tx::new(self.chain.clone(), now);
        let batch = match self.book.seal(&mut tx, scheduled, reference) {
            Ok(batch) => batch,
            Err(error) => return Err(self.stop.unlatch_refused(latch, error)),
        };
        self.commit(tx).await?;
        self.stop.unlatch(latch);
        Ok(batch)
    }

    /// Clears the sealed batch and journals the outcome transaction (Records 4). Returns the
    /// outcome record and the final answers to the queued requests; like any reply, they go
    /// out once the archive has acknowledged their records.
    ///
    /// # Errors
    ///
    /// Fails, changing nothing, if no batch is sealed. Any other failure stops the writer.
    pub async fn outcome(
        &mut self,
        now: UtcMicros,
        clock_error_ns: u64,
    ) -> Result<Settled, WriterError> {
        self.running()?;
        if !self.book.is_sealed() {
            return Err(WriterError::unexpected("no batch is sealed"));
        }
        let latch = self.stop.latch();
        let (recorded, fills) = self.book.compute()?;
        let mut tx = Tx::new(self.chain.clone(), now);
        let settled = self
            .book
            .settle(&mut tx, recorded, fills.as_ref(), clock_error_ns)?;
        self.commit(tx).await?;
        self.stop.unlatch(latch);
        Ok(settled)
    }

    async fn recover_options(&mut self, now: UtcMicros) -> Result<(), WriterError> {
        if self.book.options.as_ref().is_none_or(Options::dormant) {
            return Ok(());
        }
        if self
            .book
            .options
            .as_ref()
            .is_some_and(Options::pending_seal)
        {
            self.option_complete(now).await?;
        } else {
            self.drain_option_cancels(now).await?;
        }
        if let Some((first, last)) = self
            .book
            .options
            .as_ref()
            .and_then(|options| options.missed_slots(now))
        {
            self.option_skip(first, last, OptionSkipReason::Restart, now)
                .await?;
        }
        while self
            .book
            .options
            .as_ref()
            .is_some_and(|options| options.next_sample() < now)
        {
            self.option_transaction(now, |options, tx, _| {
                for _ in 0..fbx_budget::RECORDS_PAGE {
                    let slot = options.next_sample();
                    if slot >= now {
                        break;
                    }
                    options.sample(
                        tx,
                        slot,
                        true,
                        [OptionSource::Missing, OptionSource::Missing],
                    )?;
                }
                Ok(((), Vec::new()))
            })
            .await?;
        }
        Ok(())
    }

    /// Records a scheduled option midpoint and any listing and mark derived from it.
    ///
    /// # Errors
    ///
    /// Fails if the slot is wrong, the observations are malformed or the writer cannot commit.
    pub async fn option_sample(
        &mut self,
        slot: UtcMicros,
        now: UtcMicros,
        healthy: bool,
        sources: [OptionSource; 2],
    ) -> Result<(), WriterError> {
        self.option_transaction(now, |options, tx, _| {
            options.sample(tx, slot, healthy, sources)?;
            Ok(((), Vec::new()))
        })
        .await
    }

    /// Places an option order, taking its hold from the common ledger.
    ///
    /// # Errors
    ///
    /// Fails if there is no option generation, the account or series is unknown, or the writer
    /// cannot commit.
    pub async fn option_place(
        &mut self,
        ask: OptionPlace,
        now: UtcMicros,
    ) -> Result<OptionAnswer, WriterError> {
        self.option_transaction(now, |options, tx, ledger| options.place(tx, ledger, &ask))
            .await
    }

    /// Seals the option book after the writer's older durable work and due spot work.
    ///
    /// # Errors
    ///
    /// Fails if spot has a pending outcome, the option seal is ineligible, or the writer cannot commit.
    pub async fn option_seal(
        &mut self,
        scheduled: UtcMicros,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        if !self.book.option_seal_ready(scheduled) {
            return Err(WriterError::refused(
                "finish due spot work before the option seal",
            ));
        }
        self.option_transaction(now, |options, tx, _| {
            Ok((options.seal(tx, scheduled)?, Vec::new()))
        })
        .await
    }

    /// Records a consecutive range of occupied option slots missed for the same reason.
    ///
    /// # Errors
    ///
    /// Fails if the range is outside the next occupied slots or cannot be committed.
    pub async fn option_skip(
        &mut self,
        first: UtcMicros,
        last: UtcMicros,
        reason: OptionSkipReason,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.option_transaction(now, |options, tx, _| {
            Ok((options.skip(tx, first, last, reason)?, Vec::new()))
        })
        .await
    }

    /// Completes the option outcome and applies its queued cancels in writer order.
    ///
    /// # Errors
    ///
    /// Fails if no option batch is sealed or the writer cannot finish its durable work.
    pub async fn option_complete(&mut self, now: UtcMicros) -> Result<Position, WriterError> {
        let at = self.option_transaction(now, Options::complete).await?;
        self.drain_option_cancels(now).await?;
        Ok(at)
    }

    async fn drain_option_cancels(&mut self, now: UtcMicros) -> Result<(), WriterError> {
        while self.book.options.as_ref().is_some_and(Options::draining) {
            self.option_transaction(now, |options, tx, ledger| {
                Ok((options.drain_one(tx, ledger)?, Vec::new()))
            })
            .await?;
        }
        Ok(())
    }

    /// Cancels an owned option order immediately or queues it behind its seal.
    ///
    /// # Errors
    ///
    /// Fails for an unknown or foreign order, or if the writer cannot commit.
    pub async fn option_cancel(
        &mut self,
        account: AccountId,
        order: u64,
        now: UtcMicros,
    ) -> Result<OptionAnswer, WriterError> {
        self.option_transaction(now, |options, tx, ledger| {
            Ok((options.cancel(tx, ledger, account, order)?, Vec::new()))
        })
        .await
    }

    /// Expires option order holds at cutoff and freezes surviving positions.
    ///
    /// # Errors
    ///
    /// Fails before cutoff, while a sealed option result waits, or when the writer cannot commit.
    pub async fn option_cutoff(&mut self, now: UtcMicros) -> Result<Position, WriterError> {
        self.option_transaction(now, |options, tx, ledger| {
            Ok((options.cutoff(tx, ledger)?, Vec::new()))
        })
        .await
    }

    /// Commits the first eligible fixing from already committed sample evidence.
    ///
    /// # Errors
    ///
    /// Fails when the writer cannot commit.
    pub async fn option_fix(&mut self, now: UtcMicros) -> Result<Option<Position>, WriterError> {
        self.option_transaction(now, |options, tx, _| Ok((options.fix(tx)?, Vec::new())))
            .await
    }

    /// Commits all covered call exercise, conversion and release rows together.
    ///
    /// # Errors
    ///
    /// Fails if the series still awaits its freeze or fixing, or the writer cannot commit.
    pub async fn option_settle(&mut self, now: UtcMicros) -> Result<Position, WriterError> {
        if self.book.is_sealed() {
            return Err(WriterError::refused(
                "finish durable spot work before option settlement",
            ));
        }
        self.option_transaction(now, Options::settle).await
    }

    /// Archives a settled option series after its whole group has been confirmed.
    ///
    /// # Errors
    ///
    /// Fails when the writer cannot commit.
    pub async fn option_archive(
        &mut self,
        now: UtcMicros,
    ) -> Result<Option<Position>, WriterError> {
        self.option_transaction(now, |options, tx, _| Ok((options.archive(tx)?, Vec::new())))
            .await
    }

    /// Returns the option publication cut, if the writer holds a listed series.
    #[must_use]
    pub fn option_view(&self) -> Option<OptionView> {
        self.book.options.as_ref().and_then(Options::view)
    }

    /// Returns the active option orders owned by the specified trading account.
    #[must_use]
    pub fn option_orders(&self, account: AccountId) -> Vec<OptionOpenOrder> {
        self.book
            .options
            .as_ref()
            .map_or_else(Vec::new, |options| options.open_orders(account))
    }

    async fn option_transaction<T>(
        &mut self,
        now: UtcMicros,
        work: impl FnOnce(
            &mut Options,
            &mut Tx,
            &mut fbx_core::Ledger,
        ) -> Result<(T, OptionMoves), WriterError>,
    ) -> Result<T, WriterError> {
        self.running()?;
        let options = self
            .book
            .options
            .as_mut()
            .ok_or_else(|| WriterError::refused("options are not active"))?;
        let latch = self.stop.latch();
        let mut tx = Tx::new(self.chain.clone(), now);
        let (answer, moves) = match work(options, &mut tx, self.book.engine.ledger_mut()) {
            Ok(answer) => answer,
            Err(error) => return Err(self.stop.unlatch_refused(latch, error)),
        };
        self.book.option_moves(moves)?;
        self.commit(tx).await?;
        self.stop.unlatch(latch);
        Ok(answer)
    }

    /// Puts the records not yet in the bucket there and returns the last acknowledged one. A
    /// put that fails is retried with the same bytes on the next call.
    ///
    /// # Errors
    ///
    /// Fails on a database or storage error; losing the lease or an integrity breach also
    /// stops the writer. The lease is checked after the upload, so a writer that lost it
    /// reports no acknowledgement.
    pub async fn archive(&mut self) -> Result<Option<Checkpoint>, WriterError> {
        self.archive_noting(|_| {}).await
    }

    /// [`Writer::archive`], calling `acked` with the last sequence each put brings into the
    /// unbroken run, as soon as that put succeeds and before the lease is checked.
    ///
    /// # Errors
    ///
    /// As [`Writer::archive`].
    pub async fn archive_noting(
        &mut self,
        mut acked: impl FnMut(u64) + Send,
    ) -> Result<Option<Checkpoint>, WriterError> {
        self.running()?;
        if let Some(pending) = self.pending {
            self.confirm(pending).await?;
        }
        loop {
            let options = self.book.options.as_ref();
            let mut stops = |built: &fbx_io::Built| {
                built.holds_outcome()
                    || options.is_some_and(|options| {
                        options.completed_by(built.segment().key().first(), built.segment().last())
                    })
            };
            let result = self
                .archiver
                .step_until(&mut self.db, &self.store, &mut stops, &mut acked)
                .await;
            let result = match result {
                Err(e) if e.is_fenced() || e.is_transaction_timeout() => {
                    let _ = self.stop.latch();
                    Err(e)
                }
                Err(e) if e.is_integrity_breach() => {
                    let _ = self.stop.latch();
                    match self.note_archive_breach(e.to_string()).await {
                        Ok(()) => Err(e),
                        Err(why) => Err(e.not_recorded(why)),
                    }
                }
                other => other,
            };
            let Some(stopped) = result? else { break };
            self.pending = Some(stopped);
            self.confirm(stopped).await?;
        }
        let latch = self.stop.latch();
        self.renew_now().await?;
        self.stop.unlatch(latch);
        Ok(self.archiver.acknowledged())
    }

    /// Records one page of the background archive walk under the lease (plan 1j section 4.2):
    /// how far the walk has compared the bucket with the rows, and any breach it found there. A
    /// page with a breach writes the local marker before attempting the database record, and
    /// stops the writer. The database breach refuses later starts and the marker independently
    /// blocks rail resumes. A clean page also advances this writer's audit from genesis toward
    /// letting operators resume a paused rail.
    ///
    /// # Errors
    ///
    /// Fails with [`WriterError::is_integrity_breach`] on a page with a breach, recorded or not
    /// (the error then says it could not be recorded, and why), and with
    /// [`WriterError::is_fenced`] on a lost lease or [`WriterError::is_transaction_timeout`] on
    /// a timed-out transaction. These errors stop the writer. Other database errors recording
    /// a clean page leave the writer trading, so the walk tries the page again.
    pub async fn note_walk(&mut self, page: &WalkPage) -> Result<(), WriterError> {
        let marker_error =
            if let (Some(breach), Some(path)) = (&page.breach, &self.archive_breach_marker) {
                latch_archive_breach(path, self.head().generation(), breach.key)
                    .err()
                    .map(|e| format!("writing archive breach marker {}: {e}", path.display()))
            } else {
                None
            };
        self.running()?;
        let latch = self.stop.latch();
        let noted = self.record_walk(page).await;
        match (&page.breach, noted) {
            (Some(breach), noted) => {
                let mut error = breach.to_error();
                if let Err(e) = noted {
                    error = error.not_recorded(e);
                }
                if let Some(e) = marker_error {
                    error = error.not_recorded(e);
                }
                Err(error.into())
            }
            (None, Err(e)) if e.is_fenced() || e.is_transaction_timeout() => Err(e),
            (None, noted) => {
                self.stop.unlatch(latch);
                noted?;
                self.note_cached_walk(page)
            }
        }
    }

    /// Notes a clean walk page this process walked that the database's reporting mark already
    /// covers: nothing is written to the database. The page advances this writer's startup audit
    /// exactly as a recorded page does, when it continues the audit from where it stands and
    /// reaches the end of the generation's archive. The database's mark alone never advances the
    /// audit; only pages this process walks do.
    ///
    /// # Errors
    ///
    /// Refuses a stopped writer or a page with a breach, which must go through [`Self::note_walk`].
    pub fn note_cached_walk(&mut self, page: &WalkPage) -> Result<(), WriterError> {
        self.running()?;
        if page.breach.is_some() {
            return Err(WriterError::refused(
                "a breach must be recorded by the writer",
            ));
        }
        if let StartupAudit::Pending(through) = &mut self.startup_audit {
            if page.from().is_none() {
                *through = None;
            }
            if page.expired != 0 {
                *through = None;
            } else if page.from() == *through && page.checked > 0 {
                *through = page.through;
                if page.done
                    && page.through == page.upto()
                    && let Some(end) = page.through
                    && end.position.generation() == self.head().generation()
                {
                    self.startup_audit = StartupAudit::Clean(end.position.generation());
                }
            }
        }
        Ok(())
    }

    async fn record_walk(&mut self, page: &WalkPage) -> Result<(), WriterError> {
        check(&mut self.db, Threshold::Unit).await?;
        let noted = self
            .db
            .note_walk(&WalkMark {
                through: page.through,
                breach: page.breach.clone(),
            })
            .await;
        match (noted, &page.breach) {
            (Err(e), Some(breach)) if e.is_chain_break() => {
                self.db.latch_archive_breach(breach).await?;
            }
            (result, _) => result?,
        }
        Ok(())
    }

    async fn note_archive_breach(&mut self, why: String) -> Result<(), String> {
        let first = self
            .archiver
            .acknowledged()
            .map_or(Some(1), |c| c.position.seq().checked_add(1))
            .ok_or("the breached segment's first record is past the last sequence")?;
        check(&mut self.db, Threshold::Unit)
            .await
            .map_err(|e| format!("the lease check: {e}"))?;
        let (generation, _) = self
            .db
            .segment_row(first)
            .await
            .map_err(|e| format!("reading segment {first}'s row: {e}"))?
            .ok_or_else(|| format!("no segment is defined at {first}"))?;
        check(&mut self.db, Threshold::Unit)
            .await
            .map_err(|e| format!("the lease check: {e}"))?;
        let mark = self
            .db
            .walk_mark()
            .await
            .map_err(|e| format!("reading the walk mark: {e}"))?;
        check(&mut self.db, Threshold::Unit)
            .await
            .map_err(|e| format!("the lease check: {e}"))?;
        self.db
            .note_walk(&WalkMark {
                through: mark.through,
                breach: Some(Breach {
                    key: SegmentKey::new(generation, first),
                    why,
                }),
            })
            .await
            .map_err(|e| format!("writing the breach row: {e}"))
    }

    /// Sets where confirmations get their trusted readings (record format 2, section 2): the
    /// server's clock. Until one is set, or while it answers `None`, an outcome's segment is put
    /// but not confirmed, and no further segment is defined.
    pub fn set_stamp(&mut self, stamp: impl FnMut() -> Option<(UtcMicros, u64)> + Send + 'static) {
        self.stamp = Some(Box::new(stamp));
    }

    /// Checks every `segment_confirmed` on the active chain against its segment's row, a page at
    /// a time with a lease check before each read (record format 2, section 2): one that names
    /// no defined segment, or another last record than the row's, refuses the start, naming the
    /// segment.
    async fn check_confirmations(&mut self) -> Result<(), WriterError> {
        let through = self.chain.head().position.seq();
        let mut after = 0;
        loop {
            check(&mut self.db, Threshold::Unit).await?;
            let page = self
                .db
                .kind_page("segment_confirmed", after, through)
                .await?;
            let Some(newest) = page.last() else {
                return Ok(());
            };
            after = newest.position.seq();
            for r in &page {
                let Body::SegmentConfirmed { segment, last, .. } = r.body else {
                    continue;
                };
                check(&mut self.db, Threshold::Unit).await?;
                let row = self.db.segment_row(segment.first()).await?;
                if row != Some((segment.generation(), last.seq())) {
                    return Err(WriterError::unexpected(format!(
                        "the segment_confirmed at {} names segment {segment} ending at {last}, which is not its row's",
                        r.position
                    )));
                }
            }
        }
    }

    /// Confirms every archived segment of a format-2 generation that holds an outcome and has
    /// no confirmation, oldest first, each in its own transaction with its own fresh reading:
    /// only segments inside the unbroken run the bucket holds, so a segment defined but not put
    /// is never confirmed (record format 2, section 2).
    async fn catch_up(&mut self) -> Result<(), WriterError> {
        let Some(acknowledged) = self.archiver.acknowledged().map(|c| c.position.seq()) else {
            return Ok(());
        };
        let mut from = self
            .book
            .confirmed
            .last
            .map_or(1, |last| last.seq().saturating_add(1));
        loop {
            check(&mut self.db, Threshold::Unit).await?;
            let keys = self.db.segments_page(from).await?;
            if keys.is_empty() {
                return Ok(());
            }
            for key in keys {
                if key.first() > acknowledged {
                    return Ok(());
                }
                check(&mut self.db, Threshold::Unit).await?;
                let Some((_, last)) = self.db.segment_row(key.first()).await? else {
                    return Err(WriterError::unexpected(format!(
                        "segment {key} is listed but has no row"
                    )));
                };
                if last > acknowledged {
                    return Ok(());
                }
                check(&mut self.db, Threshold::Unit).await?;
                let outcome = self
                    .db
                    .oldest_of_kind("outcome", key.first().saturating_sub(1), last)
                    .await?;
                let option = if self.book.options.is_some() && outcome.is_none() {
                    check(&mut self.db, Threshold::Unit).await?;
                    let first = key.first().saturating_sub(1);
                    let outcome = self
                        .db
                        .oldest_of_kind("option_outcome", first, last)
                        .await?;
                    check(&mut self.db, Threshold::Unit).await?;
                    let settlement = self
                        .db
                        .oldest_of_kind("option_settlement", first, last)
                        .await?;
                    outcome.is_some()
                        || settlement.is_some()
                        || self
                            .book
                            .options
                            .as_ref()
                            .is_some_and(|options| options.completed_by(key.first(), last))
                } else {
                    false
                };
                if outcome.is_some_and(|r| r.format != RecordFormat::One) || option {
                    let segment = Stopped {
                        key,
                        last: Position::new(key.generation(), last),
                    };
                    self.pending = Some(segment);
                    self.confirm(segment).await?;
                }
                from = last.saturating_add(1);
            }
        }
    }

    /// Journals `segment_confirmed` for the segment just put, alone in its own transaction,
    /// stamped by a trusted reading taken right before it. Without one it changes nothing and
    /// keeps the confirmation pending; a failed commit stops the writer, and the next start
    /// confirms the segment.
    async fn confirm(&mut self, segment: Stopped) -> Result<(), WriterError> {
        let latch = self.stop.latch();
        self.db.renew().await?;
        self.db.note(Op::ChronyRead);
        let read = std::time::Instant::now();
        let Some((now, clock_error_ns)) = self.stamp.as_mut().and_then(|stamp| stamp()) else {
            return Err(self.stop.unlatch_refused(
                latch,
                WriterError::refused(
                    "the clock is not trusted, so the archived outcome waits for its confirmation",
                ),
            ));
        };
        let mut tx = Tx::new(self.chain.clone(), now);
        tx.push(
            None,
            Body::SegmentConfirmed {
                segment: segment.key,
                last: segment.last,
                clock_error_ns,
            },
        )?;
        self.book.conserved()?;
        check(&mut self.db, Threshold::Commit).await?;
        let stale = || {
            WriterError::refused(
                "the stamp aged past its bound before its commit, so the confirmation waits for a fresh one",
            )
        };
        if read.elapsed() > fbx_budget::CHRONY_READ_BOUND {
            return Err(self.stop.unlatch_refused(latch, stale()));
        }
        let Some(deadline) = read.checked_add(fbx_budget::CONFIRMED_WITHIN) else {
            return Err(self.stop.unlatch_refused(latch, stale()));
        };
        if !self
            .db
            .append_by(&tx.records, deadline, fbx_budget::COMMIT_MARGIN)
            .await?
        {
            return Err(self.stop.unlatch_refused(latch, stale()));
        }
        if let Some(last) = tx.records.last() {
            self.book.note_record_time(last.time);
        }
        self.chain = tx.chain;
        check(&mut self.db, Threshold::Unit).await?;
        let tail = self.chain.head().position.seq();
        let next = self
            .db
            .oldest_of_kind("outcome", segment.last.seq(), tail)
            .await?
            .map(|r| r.position);
        self.book.confirmed = Confirmed {
            last: Some(segment.last),
            unconfirmed: next,
        };
        if let Some(options) = self.book.options.as_mut() {
            options.confirm(segment.last);
        }
        self.pending = None;
        self.stop.unlatch(latch);
        Ok(())
    }

    /// Time elapsed since this writer acquired its lease.
    #[must_use]
    pub fn lease_acquired_elapsed(&self) -> std::time::Duration {
        self.db.acquired_elapsed()
    }

    /// Reads, grants, or renews the persisted custody lease under this writer's lease.
    ///
    /// # Errors
    ///
    /// A database failure stops the writer.
    pub async fn custody_lease(
        &mut self,
        holder: Option<u128>,
        grant: bool,
    ) -> Result<(i64, Option<u128>), WriterError> {
        self.running()?;
        self.check_at(Threshold::Commit).await?;
        let latch = self.stop.latch();
        let row = self.db.custody_lease(holder, grant).await?;
        self.stop.unlatch(latch);
        Ok(row)
    }

    /// Extends the lease.
    ///
    /// # Errors
    ///
    /// A failure stops the writer.
    pub async fn renew(&mut self) -> Result<(), WriterError> {
        self.running()?;
        let latch = self.stop.latch();
        self.renew_now().await?;
        self.stop.unlatch(latch);
        Ok(())
    }

    /// Gives the lease back on a clean stop, so the next writer starts at once (spec 1s section
    /// 1). A stopped writer keeps its lease until it lapses.
    ///
    /// # Errors
    ///
    /// Fails with [`WriterError::is_stopped`] if the writer has stopped, and as
    /// [`JournalDb::release`] otherwise.
    pub async fn release(self) -> Result<(), WriterError> {
        self.running()?;
        self.db.release().await?;
        Ok(())
    }

    /// Every record in the journal, in order.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn records(&self) -> Result<Vec<Record>, WriterError> {
        Ok(self.db.records(1).await?)
    }

    /// One bounded page of the active chain's segment definitions (spec 1n section 3): the
    /// database statement fixes the active generation and the head, and the page rises from
    /// `after`, whose segment ends the walk has already read.
    ///
    /// # Errors
    ///
    /// As [`JournalDb::segment_definitions`].
    pub async fn segment_definitions(
        &mut self,
        generation: Option<Generation>,
        after: u64,
        through: Option<u64>,
        limit: i64,
    ) -> Result<SegmentDefinitions, WriterError> {
        Ok(self
            .db
            .segment_definitions(generation, after, through, limit)
            .await?)
    }

    /// The clears inside spec 1 rule 3's window, oldest first, each with its outcome record's
    /// position and time (plan 1zj section 4.1): the outcome records read from the journal's
    /// tail, newest first, down to the newest clear `public` accepts, or to the first outcome
    /// [`fbx_budget::LAST_CLEAR_AGE`] or more older than the newest outcome, which rule 3 never
    /// uses once the clock is past the newest outcome. Each read is one bounded statement after a
    /// lease check, so it makes at most the outcomes in the window plus one: 1,201 at the fastest
    /// seal interval, [`fbx_budget::MIN_SEAL_INTERVAL`], however long the journal is.
    ///
    /// # Errors
    ///
    /// Fails on a database error; losing the lease stops the writer.
    pub async fn recent_clears(
        &mut self,
        public: impl Fn(Position) -> bool,
    ) -> Result<Vec<(Position, (Price, UtcMicros))>, WriterError> {
        self.running()?;
        let mut clears = Vec::new();
        let mut through = self.head().seq();
        let mut newest = None;
        while through > 0 {
            self.check_at(Threshold::Unit).await?;
            let Some(record) = self.db.newest_of_kind("outcome", 0, through).await? else {
                break;
            };
            let newest = *newest.get_or_insert(record.time);
            let age = Duration::from_micros(newest.get().saturating_sub(record.time.get()));
            if age >= fbx_budget::LAST_CLEAR_AGE {
                break;
            }
            if let Body::Outcome {
                outcome: RecordedOutcome::Clear { price, .. },
                ..
            } = record.body
            {
                clears.push((record.position, (price, record.time)));
                if public(record.position) {
                    break;
                }
            }
            through = record.position.seq().saturating_sub(1);
        }
        clears.reverse();
        Ok(clears)
    }

    /// The outcomes made public by their segment's confirmation, after `after` (a confirmation's
    /// and an outcome's sequence numbers), at most [`PUBLISHED_PAGE`]: what spec 1 part 2's
    /// `batches` and `trades` rows serve under record format 2 (section 2).
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn published(&self, after: (u64, u64)) -> Result<Vec<Published>, WriterError> {
        self.published_page(after, PUBLISHED_PAGE).await
    }

    /// The last record of the newest confirmed segment and the oldest outcome of a format-2
    /// generation after it, the unconfirmed front (record format 2, section 2).
    #[must_use]
    pub const fn confirmed(&self) -> (Option<Position>, Option<Position>) {
        (self.book.confirmed.last, self.book.confirmed.unconfirmed)
    }

    /// [`Writer::published`] with at most `limit` outcomes, from 1 to [`PUBLISHED_PAGE`].
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn published_page(
        &self,
        after: (u64, u64),
        limit: i64,
    ) -> Result<Vec<Published>, WriterError> {
        if !(1..=PUBLISHED_PAGE).contains(&limit) {
            return Err(WriterError::input("a published page's size"));
        }
        Ok(self.db.published_page(after, limit).await?)
    }

    /// The final answers to queued requests recorded from sequence number `first` on that the
    /// bucket has acknowledged, after checking the lease. After a restart the API sends again
    /// those it may not have delivered; a client tells a repeat by the request's sequence
    /// number (at least once, spec 1 rule 4). Answers not yet in the bucket come back from a
    /// later call, after [`Writer::archive`].
    ///
    /// # Errors
    ///
    /// Fails on a database error; losing the lease stops the writer.
    pub async fn finals_since(&mut self, first: u64) -> Result<Vec<Final>, WriterError> {
        self.running()?;
        let acknowledged = self.archiver.acknowledged().map_or(0, |c| c.position.seq());
        self.check_at(Threshold::Commit).await?;
        let finals = self
            .db
            .records(first)
            .await?
            .iter()
            .filter(|r| r.position.seq() <= acknowledged)
            .filter_map(Final::from_record)
            .collect();
        let latch = self.stop.latch();
        self.renew_now().await?;
        self.stop.unlatch(latch);
        Ok(finals)
    }

    /// Writes a snapshot of the whole state at the last record to the bucket, create-only, then
    /// journals a snapshot record naming it by digest, at `now`, and returns the position it
    /// covers (spec 1 Records 6). The same state always gives the same bytes. With
    /// [`Writer::set_compressed_snapshots`] the object is those bytes compressed, at the `.z`
    /// key; the record names the digest of the uncompressed bytes either way (plan 1zz S1b).
    ///
    /// # Errors
    ///
    /// Fails on a storage error, changing nothing; other bytes already at that position are an
    /// integrity breach, and any failure after the put, stop the writer.
    pub async fn snapshot(&mut self, now: UtcMicros) -> Result<Position, WriterError> {
        self.snapshot_with(now, &mut || {}).await
    }

    /// [`Writer::snapshot`] with `halfway`, the hook the switch's sweep calls once half of the
    /// batches outside K are gone, after the switch's record committed. [`Writer::snapshot`]
    /// passes a hook that does nothing; a test passes one that ends the writer there (plan 1zz
    /// S2b row 8).
    ///
    /// # Errors
    ///
    /// As [`Writer::snapshot`].
    pub async fn snapshot_with(
        &mut self,
        now: UtcMicros,
        halfway: &mut (dyn FnMut() + Send),
    ) -> Result<Position, WriterError> {
        self.running()?;
        let head = self.chain.head();
        let switch = self.chain.format() == RecordFormat::Two
            && self.book.ledgers.is_some()
            && !self.book.pruned
            && self.pruned_snapshots;
        let (bytes, format) = if self.chain.format() == RecordFormat::Three {
            (
                snapshot::encode_6(head, &self.book)?,
                snapshot::OPTIONS_ENCODING,
            )
        } else if self.book.ledgers.is_some() {
            if self.book.pruned || switch {
                (snapshot::encode_5(head, &self.book)?, SNAPSHOT_FORMAT_5)
            } else {
                (snapshot::encode_4(head, &self.book)?, SNAPSHOT_FORMAT_2)
            }
        } else {
            (snapshot::encode(head, &self.book)?, snapshot::FORMAT)
        };
        let mut tx = Tx::new(self.chain.clone(), now);
        tx.push(
            None,
            Body::Snapshot {
                covers: head.position,
                digest: snapshot::digest(&bytes),
                format,
            },
        )?;
        self.check_at(Threshold::Unit).await?;
        let last = self
            .db
            .record_at(head.position.seq())
            .await?
            .ok_or_else(|| WriterError::unexpected("snapshot head is missing"))?;
        let packed = if self.compressed_snapshots {
            Some(snapshot::compress(&bytes)?)
        } else {
            None
        };
        self.check_at(Threshold::Unit).await?;
        let put = match &packed {
            Some(packed) => {
                self.store
                    .put_compressed_snapshot(head.position, packed, last.time)
                    .await
            }
            None => {
                self.store
                    .put_snapshot(head.position, &bytes, last.time)
                    .await
            }
        };
        if let Err(e) = put {
            if e.is_integrity_breach() {
                let _ = self.stop.latch();
            }
            return Err(e.into());
        }
        let latch = self.stop.latch();
        self.commit(tx).await?;
        self.book.snapshotted();
        if switch {
            self.book.switch_pruned_with(halfway);
        }
        self.stop.unlatch(latch);
        Ok(head.position)
    }

    /// Reads every snapshot the journal names and returns those whose object is missing,
    /// unreadable, or not the bytes the journal names, with the reason (spec 1 Records 6,
    /// "Drill"). Whether each named digest is the state it covers is checked by replay, so a
    /// drill runs this after [`Writer::start_from_launch`].
    ///
    /// # Errors
    ///
    /// Fails on a database or storage error.
    pub async fn check_snapshots(&self) -> Result<Vec<(Position, String)>, WriterError> {
        snapshot::check(&self.db, &self.store).await
    }

    /// The journal-named snapshots this writer's start passed over, newest first, with the
    /// reason; each is a page for the on-call.
    #[must_use]
    pub fn passed_over(&self) -> &[(Position, String)] {
        &self.passed_over
    }

    /// The snapshot this writer started from, or `None` if it replayed from the launch.
    #[must_use]
    pub const fn restored_from(&self) -> Option<Position> {
        self.restored_from
    }

    /// Journals a clock sample (spec 1 Records 7): the clock's offset from UTC and its own
    /// error estimate, in nanoseconds.
    ///
    /// # Errors
    ///
    /// Fails, changing nothing, if either number is beyond 2^53 - 1. Any other failure stops
    /// the writer.
    pub async fn clock_sample(
        &mut self,
        now: UtcMicros,
        offset_ns: i64,
        error_ns: u64,
    ) -> Result<Position, WriterError> {
        check_number(offset_ns.unsigned_abs(), "the clock offset")?;
        check_number(error_ns, "the clock error")?;
        self.journal(
            now,
            Body::ClockSample {
                offset_ns,
                error_ns,
            },
        )
        .await
    }

    /// Journals that the seal `scheduled` for a time did not happen, and why (spec 1 Records 3
    /// and 7).
    ///
    /// # Errors
    ///
    /// A failure stops the writer.
    pub async fn seal_skipped(
        &mut self,
        now: UtcMicros,
        scheduled: UtcMicros,
        reason: SkipReason,
    ) -> Result<Position, WriterError> {
        self.seals_skipped(now, &[scheduled], reason).await
    }

    /// Journals that the seals `scheduled` for each time did not happen, all for one reason, in
    /// order, in transactions of at most [`fbx_budget::SKIPS_PER_TRANSACTION`] records, each
    /// fenced by the lease, so a long outage's backlog never outlasts the writer's transaction
    /// bound (plan 1zm slice 2). A stop between two leaves the earlier times journaled, which a
    /// restart resumes after. Returns the last record.
    ///
    /// # Errors
    ///
    /// Fails, changing nothing, if `scheduled` is empty. Any other failure stops the writer.
    pub async fn seals_skipped(
        &mut self,
        now: UtcMicros,
        scheduled: &[UtcMicros],
        reason: SkipReason,
    ) -> Result<Position, WriterError> {
        self.running()?;
        if scheduled.is_empty() {
            return Err(WriterError::unexpected("no scheduled time to skip"));
        }
        if scheduled.windows(2).any(|w| w[1] <= w[0]) {
            return Err(WriterError::out_of_order("scheduled times out of order"));
        }
        if let Some(first) = scheduled.first() {
            self.book.check_scheduled(*first)?;
        }
        let mut position = self.chain.head().position;
        for chunk in scheduled.chunks(fbx_budget::SKIPS_PER_TRANSACTION) {
            let latch = self.stop.latch();
            let mut tx = Tx::new(self.chain.clone(), now);
            for time in chunk {
                self.book.skipped(&mut tx, *time, reason)?;
            }
            position = tx.chain.head().position;
            self.commit(tx).await?;
            self.stop.unlatch(latch);
        }
        Ok(position)
    }

    /// Where the schedule picks up: after the last scheduled time the journal shows, or, once a
    /// region-loss recovery came after it, from the recovery's time.
    #[must_use]
    pub const fn resume(&self) -> Resume {
        self.book.resume()
    }

    /// The last scheduled time the journal shows sealed or skipped.
    #[must_use]
    pub const fn last_scheduled(&self) -> Option<UtcMicros> {
        self.book.last_scheduled()
    }

    /// Extends the lease once a third of it has passed since it was last extended, so a writer
    /// that writes nothing for a while, as in a records outage, keeps it.
    ///
    /// # Errors
    ///
    /// A failure stops the writer.
    pub async fn keep_lease(&mut self) -> Result<(), WriterError> {
        self.check_lease().await
    }

    /// Checks the lease at a third of its length before an operation the writer does not run
    /// itself, such as the chrony read before a seal (fbx-exchange spec 2).
    ///
    /// # Errors
    ///
    /// A failure stops the writer.
    pub async fn check_lease(&mut self) -> Result<(), WriterError> {
        self.running()?;
        self.check_at(Threshold::Commit).await
    }

    async fn check_at(&mut self, kind: Threshold) -> Result<(), WriterError> {
        let latch = self.stop.latch();
        check(&mut self.db, kind).await?;
        self.stop.unlatch(latch);
        Ok(())
    }

    async fn journal(&mut self, now: UtcMicros, body: Body) -> Result<Position, WriterError> {
        self.running()?;
        let mut tx = Tx::new(self.chain.clone(), now);
        let position = tx.push(None, body)?;
        let latch = self.stop.latch();
        self.commit(tx).await?;
        self.stop.unlatch(latch);
        Ok(position)
    }

    /// Whether this writer still surely holds its lease: it renewed it less than one lease length
    /// ago and has not stopped. An answer that reflects records goes out only while this holds
    /// (spec 1 Records 3, "A writer also checks its lease before each reply").
    #[must_use]
    pub fn lease_valid(&self) -> bool {
        !self.stop.is_stopped() && self.db.renewed().elapsed() < self.db.ttl()
    }

    /// How long the lease surely holds from now: the rest of the lease since the last renewal,
    /// or nothing once the writer has stopped or the lease may have lapsed.
    #[must_use]
    pub fn lease_remaining(&self) -> Duration {
        if self.stop.is_stopped() {
            return Duration::ZERO;
        }
        self.db.ttl().saturating_sub(self.db.renewed().elapsed())
    }

    /// Whether the writer has stopped after a failure and takes no more requests.
    #[must_use]
    pub const fn is_stopped(&self) -> bool {
        self.stop.is_stopped()
    }

    /// Whether this writer launched the journal: it found it empty and wrote the launch record.
    #[must_use]
    pub const fn launched(&self) -> bool {
        self.launched
    }

    /// The last record the journal held when this writer started, before any record of its
    /// own (the launch, or a recovered batch's outcome). A record at or before it not yet in the
    /// bucket was left there by an earlier writer.
    #[must_use]
    pub const fn found(&self) -> Position {
        self.found
    }

    /// The last record written.
    #[must_use]
    pub const fn head(&self) -> Position {
        self.chain.head().position
    }

    /// The bucket this writer archives to.
    #[must_use]
    pub fn bucket(&self) -> &str {
        self.store.bucket()
    }

    /// The last record the bucket has acknowledged, as of the last archive step.
    #[must_use]
    pub const fn acknowledged(&self) -> Option<Checkpoint> {
        self.archiver.acknowledged()
    }

    /// The last clearing price and the time of its outcome, which the reference uses for 10
    /// minutes (spec 1 rule 3).
    #[must_use]
    pub const fn last_clear(&self) -> Option<(Price, UtcMicros)> {
        self.book.last_clear()
    }

    /// The engine.
    #[must_use]
    pub const fn engine(&self) -> &Engine {
        &self.book.engine
    }

    /// The open batch's rule version and the market limits in force and next (record format
    /// 2, section 9).
    #[must_use]
    pub fn markets(&self) -> Markets {
        Markets {
            account_open_max: self.account_open_max,
            ..self.book.markets()
        }
    }

    /// The resting book after the last public batch outcome (spec 1 rule 13): the newest
    /// outcome whose record the bucket holds and which no unconfirmed outcome follows.
    #[must_use]
    pub fn public_book(&self) -> Option<BookView> {
        let acknowledged = self
            .archiver
            .acknowledged()
            .map_or(0, |checkpoint| checkpoint.position.seq());
        let waiting = self
            .book
            .confirmed
            .unconfirmed
            .map_or(u64::MAX, |outcome| outcome.seq().saturating_sub(1));
        let limit = acknowledged.min(waiting);
        self.book
            .views
            .iter()
            .rev()
            .find(|view| view.outcome.seq() <= limit)
            .cloned()
    }

    fn running(&self) -> Result<(), WriterError> {
        if self.stop.is_stopped() {
            Err(WriterError::stopped())
        } else {
            Ok(())
        }
    }

    async fn renew_now(&mut self) -> Result<(), WriterError> {
        self.db.renew().await?;
        Ok(())
    }

    /// An account asks for its deposit address on a rail. Bound, the answer is the address;
    /// otherwise the account is queued once for the custody service. Nothing is journaled, and
    /// a restart empties the queue (record format 2, section 5, `address_requests`).
    ///
    /// # Errors
    ///
    /// Fails with [`WriterError::is_refused`] for an unknown account, a rail outside the
    /// journal's, a gas asset's rail, or a journal not yet at record format 2.
    pub fn request_address(
        &mut self,
        account: AccountId,
        rail: &str,
    ) -> Result<AddressAsk, WriterError> {
        if !self.book.engine.has_account(account) {
            return Err(WriterError::refused("no such account"));
        }
        let ledgers = self
            .book
            .ledgers
            .as_ref()
            .ok_or_else(|| WriterError::refused("deposit addresses before record format 2"))?;
        ledgers.rail(rail)?;
        if !matches!(rail_asset(rail), Some(Asset::Btc | Asset::Usdt)) {
            return Err(WriterError::refused(
                "a gas asset's rail takes no deposit address",
            ));
        }
        if let Some((address, _)) = ledgers.bound(account, rail) {
            return Ok(AddressAsk::Bound(address.clone()));
        }
        self.asks
            .entry(rail.to_owned())
            .or_default()
            .insert(account);
        Ok(AddressAsk::Queued)
    }

    /// The SHA-256 of the line of the journal's record at `seq` 1, read from the journal: the
    /// value the record at `seq` 2 names as `prev`, which every generation keeps, and a mainnet
    /// journal's launch hash (spec 1o section 3, `journal`).
    ///
    /// # Errors
    ///
    /// Fails if the writer has stopped, its lease is lost, the database cannot be read or holds
    /// no record at `seq` 1.
    pub async fn launch_hash(&mut self) -> Result<RecordHash, WriterError> {
        self.running()?;
        check(&mut self.db, Threshold::Unit).await?;
        Ok(self
            .db
            .record_at(1)
            .await?
            .ok_or_else(|| WriterError::unexpected("the journal holds no record at seq 1"))?
            .hash()?)
    }

    /// Whether the journal's rails are mainnet rails (spec 1m section 1, "One kind per journal").
    #[must_use]
    pub fn mainnet(&self) -> bool {
        self.book
            .ledgers
            .as_ref()
            .is_some_and(Ledgers::is_pilot_rules)
    }

    /// Whether a faucet claim would be paid: a journal with no custody terms pays from the
    /// engine's baseline; a custody journal pays from its houses when they cover the assets the
    /// terms list (plan 1zb section 16, slice FA). The route must also be mounted and the journal
    /// not mainnet, which `GET /v1/markets` decides.
    #[must_use]
    pub fn faucet_payable(&self) -> bool {
        self.book
            .ledgers
            .as_ref()
            .is_none_or(Ledgers::faucet_payable)
    }

    /// The rail's flags, the causes of its pause, its first house address and its owner
    /// inventory (spec 1o section 3, `rail_state`). A journal with no custody terms has none.
    #[must_use]
    pub fn rail_state(&self, rail: &str) -> RailState {
        self.book.ledgers.as_ref().map_or_else(
            || RailState {
                paused: Vec::new(),
                closing: false,
                funding_stop: false,
                house: None,
                wallets: Vec::new(),
            },
            |l| l.rail_state(rail),
        )
    }

    /// Journals a `rail_paused` the custody service causes, with `cause`, the exchange's
    /// `nonce` and no signature, unless `cause` is live in the rail's current pause: then it
    /// answers that cause's record and writes nothing (spec 1o section 3, `rail_pause`). The
    /// check and the write are this one call.
    ///
    /// # Errors
    ///
    /// Fails with [`WriterError::is_refused`], changing nothing, on a journal that is not
    /// mainnet, for a rail outside the journal's, a cause the record's grammar refuses or a
    /// nonce used before. Any other failure stops the writer.
    pub async fn rail_pause(
        &mut self,
        rail: &str,
        cause: &str,
        nonce: u128,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.running()?;
        if let Some(at) = self
            .book
            .ledgers
            .as_ref()
            .and_then(|l| l.live_pause(rail, cause))
        {
            return Ok(at);
        }
        let event = CustodyEvent::Pilot(Box::new(PilotEvent::Kind(PilotKind::RailPaused {
            cause: cause.to_owned(),
            nonce: format!("{nonce:032x}"),
            operators: Vec::new(),
            rail: rail.to_owned(),
        })));
        self.pilot_inventory(event, now).await
    }

    /// Journals `funding_stop {on, rail}` (spec 1m section 5; spec 1o section 3,
    /// `funding_stop`).
    ///
    /// # Errors
    ///
    /// Fails with [`WriterError::is_refused`], changing nothing, on a journal that is not
    /// mainnet, for a rail outside the journal's, and when `on` does not change the rail's flag.
    /// Any other failure stops the writer.
    pub async fn funding_stop(
        &mut self,
        rail: &str,
        on: bool,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        let event = CustodyEvent::Pilot(Box::new(PilotEvent::Kind(PilotKind::FundingStop {
            on,
            rail: rail.to_owned(),
        })));
        self.pilot_inventory(event, now).await
    }

    /// The generation's custody terms: its launch's, or its `format_upgrade`'s. A signed
    /// `limits_changed` and a recovery leave them as they are; none at record format 1.
    #[must_use]
    pub fn custody_terms(&self) -> Option<&fbx_journal::Custody> {
        self.book.ledgers.as_ref().map(Ledgers::terms)
    }

    /// The immutable custody rails for the current journal.
    #[must_use]
    pub fn custody_rails(&self) -> Vec<fbx_journal::Rail> {
        self.book
            .ledgers
            .as_ref()
            .map_or_else(Vec::new, |l| l.terms().rails().to_vec())
    }

    /// The accounts waiting for a deposit address on the rail, by id.
    #[must_use]
    pub fn address_requests(&self, rail: &str) -> Vec<AccountId> {
        self.asks
            .get(rail)
            .map(|s| s.iter().copied().collect())
            .unwrap_or_default()
    }

    /// Writes `deposit_address` for an account waiting on the rail, after the custody
    /// backend made its address, and takes it off the queue. A repeat answers the first record.
    ///
    /// # Errors
    ///
    /// Fails with [`WriterError::is_refused`], changing nothing, for an account not queued, a
    /// second address for the account on the rail, or an address another account or the house
    /// holds on the network. Any other failure stops the writer.
    pub async fn address(
        &mut self,
        account: AccountId,
        rail: &str,
        address: String,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        let queued = self.asks.get(rail).is_some_and(|s| s.contains(&account));
        let bound = self
            .book
            .ledgers
            .as_ref()
            .and_then(|l| l.bound(account, rail))
            .is_some();
        if !queued && !bound {
            return Err(WriterError::refused("an address for an account not queued"));
        }
        let position = self
            .custody_call(now, |book, tx| book.address(tx, account, rail, &address))
            .await?;
        if let Some(waiting) = self.asks.get_mut(rail) {
            waiting.remove(&account);
        }
        Ok(position)
    }

    /// The index the next seat address on `rail` takes in a pilot-rules journal: `Some(None)` on
    /// a Bitcoin rail; `None` in any other journal (plan 1zr section 6, `address_requests`).
    #[must_use]
    pub fn next_seat_index(&self, rail: &str) -> Option<Option<u64>> {
        self.book
            .ledgers
            .as_ref()
            .filter(|l| l.is_pilot_rules())
            .map(|l| l.next_seat_index(rail))
    }

    /// Writes a pilot-rules `deposit_address`, the seat's address with its index and both
    /// operators' signatures, for an account waiting on the rail (plan 1zr section 4, "Address
    /// bindings"; section 6). A call whose body equals the bound record's answers it.
    ///
    /// # Errors
    ///
    /// Fails with [`WriterError::is_refused`], changing nothing, for an account neither queued
    /// nor bound, another body for a bound account, a stale index, a signature that is not both
    /// operators', a used nonce, and every refusal of [`Writer::address`]. Any other failure
    /// stops the writer.
    pub async fn signed_address(
        &mut self,
        account: AccountId,
        event: CustodyEvent,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.running()?;
        let zr = crate::ledgers::zr_of(&event)
            .filter(|zr| zr.kind() == "deposit_address")
            .ok_or_else(|| WriterError::refused("not a pilot-rules deposit address"))?;
        let (rail, _, _) = crate::ledgers::zr_address(zr)?;
        let queued = self.asks.get(&rail).is_some_and(|s| s.contains(&account));
        let bound = self
            .book
            .ledgers
            .as_ref()
            .and_then(|l| l.bound(account, &rail))
            .map(|(_, position)| *position);
        if let Some(position) = bound {
            check(&mut self.db, Threshold::Unit).await?;
            let record = self
                .db
                .record_at(position.seq())
                .await?
                .ok_or_else(|| WriterError::unexpected("a binding without its record"))?;
            let same = record.account == Some(account)
                && matches!(&record.body, Body::Custody(journaled)
                    if journaled.body_value().ok() == event.body_value().ok());
            return if same {
                Ok(position)
            } else {
                Err(WriterError::refused("a second address for (account, rail)"))
            };
        }
        if !queued {
            return Err(WriterError::refused("an address for an account not queued"));
        }
        let position = self
            .custody_call(now, |book, tx| book.signed_address(tx, account, event))
            .await?;
        if let Some(waiting) = self.asks.get_mut(&rail) {
            waiting.remove(&account);
        }
        Ok(position)
    }

    /// Writes a custody `sweep_requested` or `top_up_requested` (plan 1zr section 6): a journaled
    /// request with its `client_id` and the same values answers its record, checked and written
    /// in this one call.
    ///
    /// # Errors
    ///
    /// Fails with [`WriterError::is_refused`], changing nothing, for a `client_id` a journaled
    /// house operation holds with other values, and every refusal of plan 1zr's checks 1 and 2.
    /// Any other failure stops the writer.
    pub async fn house_request(
        &mut self,
        event: CustodyEvent,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.custody_call(now, |book, tx| book.house_request(tx, event))
            .await
    }

    /// Writes a custody `completed` with its receipt gas (plan 1zr section 6). A repeat of the
    /// live completion answers it.
    ///
    /// # Errors
    ///
    /// Fails with [`WriterError::is_refused`], changing nothing, for gas outside the attempt's
    /// prepared terms, a network fee other than its product, and every refusal of
    /// [`Writer::completed`]. Any other failure stops the writer.
    pub async fn completed_with_gas(
        &mut self,
        id: u64,
        landing: Landing,
        gas: crate::ledgers::Gas,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.custody_call(now, |book, tx| book.complete_with_gas(tx, id, landing, gas))
            .await
    }

    /// Writes a custody `paid_twice` with its receipt gas (plan 1zr section 6). A repeat of the
    /// attempt's live paid-twice record answers it.
    ///
    /// # Errors
    ///
    /// Fails with [`WriterError::is_refused`], changing nothing, for gas outside the attempt's
    /// prepared terms and every refusal of [`Writer::paid_twice`]. Any other failure stops the
    /// writer.
    pub async fn paid_twice_with_gas(
        &mut self,
        id: u64,
        landing: Landing,
        amount: u128,
        gas: crate::ledgers::Gas,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.custody_call(now, |book, tx| {
            book.pay_twice_with_gas(tx, id, landing, amount, gas)
        })
        .await
    }

    /// Writes a custody `execution_failed` (plan 1zr section 4, check 7; section 6), answering
    /// the attempt's live failed execution to a repeat.
    ///
    /// # Errors
    ///
    /// Fails with [`WriterError::is_refused`], changing nothing, on a paused rail unless the
    /// operation is `ambiguous` (plan 1zzc), outside a pilot-rules journal's Ethereum rail, for an
    /// attempt that is not a prepared send or bump of an operation `sending`, `in_flight` or
    /// `ambiguous`, and for gas outside its terms. Any other failure stops the writer.
    pub async fn execution_failed(
        &mut self,
        id: u64,
        attempt: u64,
        txid: [u8; 32],
        block: Block,
        gas: crate::ledgers::Gas,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.custody_call(now, |book, tx| {
            book.execution_failed(tx, id, attempt, txid, block, gas)
        })
        .await
    }

    /// Writes a custody `failed` whose proof's spenders carry their gas (plan 1zr section 6). A
    /// repeat of the live failure answers it.
    ///
    /// # Errors
    ///
    /// Fails with [`WriterError::is_refused`], changing nothing, for a proof or gas plan 1zr's
    /// failure checks refuse. Any other failure stops the writer.
    pub async fn failed_with_gas(
        &mut self,
        id: u64,
        proof: &serde_json::Value,
        network_fee: u128,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.custody_call(now, |book, tx| {
            book.fail_with_gas(tx, id, proof, network_fee)
        })
        .await
    }

    /// Writes `house_address`, an operator's address for the rail's asset's house (record
    /// format 2, section 5). A repeat answers the first record.
    ///
    /// # Errors
    ///
    /// Fails with [`WriterError::is_refused`], changing nothing, for a rail outside the
    /// journal's or an address an account holds. Any other failure stops the writer.
    pub async fn house_address(
        &mut self,
        rail: &str,
        address: String,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.custody_call(now, |book, tx| book.house_address(tx, rail, &address))
            .await
    }

    /// Journals where a transfer the custody service saw on the rail went: credited, held in
    /// suspense, the house's or foreign, allocating its occurrence (record format 2, section 5,
    /// `credit`). A repeat answers the first record.
    ///
    /// # Errors
    ///
    /// Fails with [`WriterError::is_refused`], changing nothing, for a transfer whose network
    /// is not the rail's, one with a live disposition in another block, or one of another
    /// rail's asset (step 4b). Any other failure stops the writer.
    pub async fn credit(
        &mut self,
        rail: &str,
        identity: Identity,
        block: Block,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.custody_call(now, |book, tx| book.credit(tx, rail, identity, block))
            .await
    }

    /// Journals where a transfer on a mainnet rail went, as [`Writer::credit`] does, with the
    /// transfer's `origin` on a `deposit_credited` or `deposit_suspense` (record format 2, section
    /// 4, "Origin"). A repeat answers the live record.
    ///
    /// # Errors
    ///
    /// Fails with [`WriterError::is_refused`], changing nothing, on a test journal, for an
    /// origin outside its grammar, and as [`Writer::credit`] does. Any other failure stops the
    /// writer.
    pub async fn credit_from(
        &mut self,
        rail: &str,
        identity: Identity,
        block: Block,
        origin: Vec<Option<String>>,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.custody_call(now, |book, tx| {
            book.credit_from(tx, rail, identity, block, &origin)
        })
        .await
    }

    /// Journals an `attempt_authorized` for the custody service, unless one with its `id` and
    /// `attempt` is journaled: then the same terms answer that record and its own fence, whatever
    /// the new record's fence (spec 1o section 3, `authorize`). The check and the write are this
    /// one call. Answers the record's position and fence.
    ///
    /// # Errors
    ///
    /// Fails with [`WriterError::is_refused`], changing nothing, for anything but an
    /// `attempt_authorized`, other terms for a journaled `(id, attempt)`, on a journal that is not
    /// mainnet, and for every refusal of record format 2's "Authorization" and "Fencing". Any
    /// other failure stops the writer.
    pub async fn authorize(
        &mut self,
        authorization: PilotKind,
        now: UtcMicros,
    ) -> Result<(Position, u64), WriterError> {
        self.running()?;
        let PilotKind::AttemptAuthorized {
            amount,
            attempt,
            destination,
            fence,
            id,
            inputs_or_nonce,
            kind,
        } = &authorization
        else {
            return Err(WriterError::refused("not an attempt_authorized"));
        };
        let fence = *fence;
        if let Some(ledgers) = self.book.ledgers.as_ref()
            && let Some(first) = ledgers.authorized_repeat(
                *id,
                *attempt,
                (kind, destination, amount, inputs_or_nonce),
            )?
        {
            return Ok(first);
        }
        let event = CustodyEvent::Pilot(Box::new(PilotEvent::Kind(authorization)));
        let position = self.pilot_inventory(event, now).await?;
        Ok((position, fence))
    }

    /// Writes `suspense_credited`: an operator credits a suspense entry to `account`, with the
    /// evidence that the transfer was theirs (record format 2, section 4).
    ///
    /// # Errors
    ///
    /// Refused for an entry that is not live, already credited out, a `wrong_asset`, of a gas
    /// asset, or for an account that is not a user's; any other failure stops the writer.
    pub async fn suspense_credited(
        &mut self,
        identity: Identity,
        occurrence: u64,
        account: AccountId,
        operator: OperatorKey,
        evidence: String,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.custody_call(now, |book, tx| {
            book.credit_out(tx, &identity, occurrence, account, operator, evidence)
        })
        .await
    }

    /// Writes `withdrawal_requested` and the account's balance with the hold (record format
    /// 2, section 4; spec 3's `POST /v1/withdrawals`). The withdrawal's id is the returned
    /// position's sequence number; a `client_id` the account used before with the same `rail`,
    /// `to` and `amount` answers the first record and writes nothing, whatever the state is now
    /// (spec 1o section 2, "Request").
    ///
    /// # Errors
    ///
    /// Refused, writing nothing, in this order, with the [`crate::Reason`] named: a `client_id` the
    /// account used with other terms (`ClientId`); withdrawals of the asset paused (`Paused`); a
    /// `client_id` past 2^53 - 1, a rail that is not the journal's or carries a gas asset; a
    /// frozen account (`Frozen`); an amount below the rail's minimum; one above the account's
    /// `available`, or an account that holds nothing yet (`Insufficient`); one that would pass
    /// the asset's gross-flow bound (`Limit`); a UTC day before the asset's newest request's
    /// (`Clock`); or a sum for the UTC day past the account's `day` in force, else the
    /// exchange's (`Limit`). Any other failure stops the writer.
    pub async fn request_withdrawal(
        &mut self,
        account: AccountId,
        rail: &str,
        to: String,
        amount: u128,
        client_id: u64,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.custody_call(now, |book, tx| {
            book.ask_withdrawal(tx, account, rail, &to, amount, client_id)
        })
        .await
    }

    /// Writes `withdrawal_cancelled` for the account's withdrawal `id` and the account's
    /// balance with the hold returned (record format 2, section 4; spec 3's `DELETE
    /// /v1/withdrawals/{id}`); a repeat answers the first cancel and writes nothing.
    ///
    /// # Errors
    ///
    /// Refused, writing nothing, for an id that is not a withdrawal of the account, another
    /// account's included ([`crate::Reason::NoWithdrawal`]), or one no longer `requested`
    /// ([`crate::Reason::NotRequested`]); any other failure stops the writer.
    pub async fn cancel_withdrawal(
        &mut self,
        account: AccountId,
        id: u64,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.custody_call(now, |book, tx| book.cancel_withdrawal(tx, account, id))
            .await
    }

    /// Writes `withdrawal_prepared`, a signed attempt of a withdrawal (record format 2, section 5,
    /// `prepared`); a repeat of its (id, attempt) answers the first record and writes nothing.
    ///
    /// # Errors
    ///
    /// Refused, writing nothing, for no such withdrawal, an attempt that is not one past its
    /// last, or one its state does not take (section 4); any other failure stops the writer.
    pub async fn prepared(
        &mut self,
        event: CustodyEvent,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.custody_call(now, |book, tx| book.prepare(tx, &event))
            .await
    }

    /// Writes a recovery preparation and its final completion together (plan 1zs R1x): an
    /// expired send or bump read from the chain while its rail is paused, taken only with the
    /// completion that ends the withdrawal, so its bytes can never be broadcast. A repeat whose
    /// preparation the journal holds with the same terms, and whose completion is the attempt's
    /// live one with the same fields, answers the preparation's record (plan 1zzc section 15).
    ///
    /// # Errors
    ///
    /// Refused, writing nothing, unless `event` is a recovery preparation R1x takes and
    /// `landing` is that attempt's final completion, or the call is such a repeat; any other
    /// failure stops the writer.
    pub async fn recovery_prepared(
        &mut self,
        event: CustodyEvent,
        landing: Landing,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.custody_call(now, |book, tx| {
            book.recover(
                tx,
                &event,
                crate::book::RecoveryFinal::Completion(landing, None),
            )
        })
        .await
    }

    /// Writes a recovery preparation and its final completion with its receipt gas together, on
    /// an Ethereum rail of a pilot-rules journal, as an ordinary completion there carries it (plan
    /// 1zzc, recovery form (a) on Ethereum).
    ///
    /// # Errors
    ///
    /// Refused, writing nothing, unless `event` is a recovery preparation R1x takes and
    /// `landing` with `gas` is that attempt's final completion, or the call repeats a journaled
    /// one as [`Writer::recovery_prepared`] answers it; any other failure stops the writer.
    pub async fn recovery_prepared_with_gas(
        &mut self,
        event: CustodyEvent,
        landing: Landing,
        gas: crate::ledgers::Gas,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.custody_call(now, |book, tx| {
            book.recover(
                tx,
                &event,
                crate::book::RecoveryFinal::Completion(landing, Some(gas)),
            )
        })
        .await
    }

    /// Writes a recovery preparation of an `ambiguous` Ethereum withdrawal and its final failed
    /// execution together (plan 1zzc, recovery form (b)): the attempt's signature was mined and
    /// reverted, so its nonce is consumed, the ETH house pays the gas once and the withdrawal
    /// stays `ambiguous` until a failure that relates.
    ///
    /// # Errors
    ///
    /// Refused, writing nothing, unless the withdrawal is `ambiguous`, `event` is a recovery
    /// preparation R1x takes and `landing` with `gas` is that attempt's failed execution, or the
    /// call repeats a journaled one whose live failed execution has the same fields and gas,
    /// which answers the preparation's record; any other failure stops the writer.
    pub async fn recovery_executed(
        &mut self,
        event: CustodyEvent,
        landing: Landing,
        gas: crate::ledgers::Gas,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.custody_call(now, |book, tx| {
            book.recover(
                tx,
                &event,
                crate::book::RecoveryFinal::Execution(landing, gas),
            )
        })
        .await
    }

    /// Writes `withdrawal_broadcast`: what one broadcast of a prepared attempt returned (record
    /// format 2, section 5, `broadcast`). On mainnet a repeat of the newest result answers the
    /// first record and writes nothing; on the test rails every broadcast is its own record.
    ///
    /// # Errors
    ///
    /// Refused, writing nothing, for an attempt never prepared, or a reason with any result but
    /// `refused`; any other failure stops the writer.
    pub async fn broadcast(
        &mut self,
        id: u64,
        attempt: u64,
        result: BroadcastResult,
        reason: Option<String>,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.custody_call(now, |book, tx| {
            book.broadcast(tx, id, attempt, result, reason)
        })
        .await
    }

    /// Writes `withdrawal_sent`, marking the newest prepared attempt the one in flight (record
    /// format 2, section 5, `sent`); a repeat answers the first record and writes nothing.
    ///
    /// # Errors
    ///
    /// Refused, writing nothing, unless the withdrawal is `sending` and `attempt` is its newest
    /// prepared attempt not yet sent, with that `txid`; any other failure stops the writer.
    pub async fn sent(
        &mut self,
        id: u64,
        attempt: u64,
        txid: [u8; 32],
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.custody_call(now, |book, tx| book.send(tx, id, attempt, txid))
            .await
    }

    /// Writes `withdrawal_completed` for an attempt final on chain, allocating the occurrence
    /// (record format 2, section 5, `completed`): the hold leaves the account and the fee coin's
    /// house pays the network fee. A call repeating the live completion answers its record.
    ///
    /// # Errors
    ///
    /// Refused, writing nothing, when another completion is live (a repeat needs its fields;
    /// another attempt is a `paid_twice`), from a state other than `sending` or `in_flight`, for
    /// an attempt that is not a prepared send or bump with this txid and network fee, or one a
    /// live paid-twice record names; any other failure stops the writer.
    pub async fn completed(
        &mut self,
        id: u64,
        landing: Landing,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.custody_call(now, |book, tx| book.complete(tx, id, landing))
            .await
    }

    /// Writes `withdrawal_paid_twice` for a second attempt final after the live completion
    /// (record format 2, section 5, `paid_twice`): the amount leaves the account again, into
    /// debt if need be, and the house pays the network fee. A call repeating the attempt's live
    /// paid-twice record answers it.
    ///
    /// # Errors
    ///
    /// Refused, writing nothing, for the attempt holding the live completion or with no live
    /// completion of another attempt, other fields while its paid-twice record is live, an
    /// attempt that is not a prepared send or bump with this txid and network fee, or an amount
    /// other than the withdrawal's; any other failure stops the writer.
    pub async fn paid_twice(
        &mut self,
        id: u64,
        landing: Landing,
        amount: u128,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.custody_call(now, |book, tx| book.pay_twice(tx, id, landing, amount))
            .await
    }

    /// Writes `withdrawal_reopened` for a live completion whose block left the chain (record
    /// format 2, section 5, `reopened`), with the reversal and completion of another attempt's
    /// live paid-twice record when there is one. A call whose key a reopening holds answers it.
    ///
    /// # Errors
    ///
    /// Refused, writing nothing, for no live completion of that attempt and occurrence; any
    /// other failure stops the writer.
    pub async fn reopened(
        &mut self,
        id: u64,
        attempt: u64,
        occurrence: u64,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.custody_call(now, |book, tx| book.reopen(tx, id, attempt, occurrence))
            .await
    }

    /// Writes `withdrawal_paid_twice_reversed` for a live paid-twice record whose block left the
    /// chain (record format 2, section 5, `paid_twice_reversed`). A call whose key a reversal
    /// holds answers it.
    ///
    /// # Errors
    ///
    /// Refused, writing nothing, for no paid-twice record of that attempt and occurrence; any
    /// other failure stops the writer.
    pub async fn paid_twice_reversed(
        &mut self,
        id: u64,
        attempt: u64,
        occurrence: u64,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.custody_call(now, |book, tx| book.unpay(tx, id, attempt, occurrence))
            .await
    }

    /// The live completion's occurrence of `attempt`, if the withdrawal has one.
    ///
    /// # Errors
    ///
    /// Refused when no withdrawal has that id.
    pub fn completion_occurrence(&self, id: u64, attempt: u64) -> Result<Option<u64>, WriterError> {
        self.book.ledgers.as_ref().map_or(Ok(None), |ledgers| {
            ledgers.completion_occurrence(id, attempt)
        })
    }

    /// The live paid-twice record's occurrence of `attempt`, if the withdrawal has one.
    ///
    /// # Errors
    ///
    /// Refused when no withdrawal has that id.
    pub fn paid_twice_occurrence(&self, id: u64, attempt: u64) -> Result<Option<u64>, WriterError> {
        self.book.ledgers.as_ref().map_or(Ok(None), |ledgers| {
            ledgers.paid_twice_occurrence(id, attempt)
        })
    }

    /// The occurrence of `attempt`'s live failed execution, if it has one.
    ///
    /// # Errors
    ///
    /// Refused when no operation has that id.
    pub fn execution_occurrence(&self, id: u64, attempt: u64) -> Result<Option<u64>, WriterError> {
        self.book.ledgers.as_ref().map_or(Ok(None), |ledgers| {
            ledgers.execution_occurrence(id, attempt)
        })
    }

    /// The live failure's occurrence of the withdrawal, if it has one.
    ///
    /// # Errors
    ///
    /// Refused when no withdrawal has that id.
    pub fn failure_occurrence(&self, id: u64) -> Result<Option<u64>, WriterError> {
        self.book
            .ledgers
            .as_ref()
            .map_or(Ok(None), |ledgers| ledgers.failure_occurrence(id))
    }

    /// How many records the journaled reopening of (attempt, occurrence) wrote, if any.
    #[must_use]
    pub fn reopened_records(&self, id: u64, attempt: u64, occurrence: u64) -> Option<u64> {
        self.book
            .ledgers
            .as_ref()
            .and_then(|ledgers| ledgers.reopened_records(id, attempt, occurrence))
    }

    /// Every journaled key and its current scopes, in key id order.
    #[must_use]
    pub fn keys(&self) -> Vec<KeyView> {
        self.book
            .ledgers
            .as_ref()
            .map_or_else(Vec::new, Ledgers::keys)
    }

    /// Every withdrawal on the rail that is `requested`, `sending` or `in_flight`, by id, with
    /// its request, its attempts and whether a new attempt may be prepared (record format 2,
    /// section 5, `withdrawals`).
    #[must_use]
    pub fn withdrawals(&self, rail: &str) -> Vec<WithdrawalView> {
        self.book.ledgers.as_ref().map_or_else(Vec::new, |l| {
            l.views(
                rail,
                &[
                    WithdrawalState::Requested,
                    WithdrawalState::Sending,
                    WithdrawalState::InFlight,
                ],
            )
        })
    }

    /// Every withdrawal of the account in any state, highest id first, each with its rail, its
    /// `client_id` and its attempts (spec 1o section 2, "Withdrawals").
    #[must_use]
    pub fn account_withdrawals(&self, account: AccountId) -> Vec<WithdrawalView> {
        self.book
            .ledgers
            .as_ref()
            .map_or_else(Vec::new, |l| l.account_views(account))
    }

    /// The account's deposit list (spec 1o section 2, "Deposits"): the latest occurrence of
    /// every transfer credited to it, held in suspense at an address bound to it, or credited
    /// out of suspense to it, removed ones included; by block height, highest first, then by
    /// the identity's canonical JSON. The house's, foreign and quarantined transfers are never
    /// listed.
    #[must_use]
    pub fn deposits(&self, account: AccountId) -> Vec<DepositView> {
        self.book
            .ledgers
            .as_ref()
            .map_or_else(Vec::new, |l| l.deposits(account))
    }

    /// The address bound to the account on the rail and its `deposit_address` record's position
    /// on the active chain, if one is bound (spec 1o section 2, "Deposit address").
    #[must_use]
    pub fn deposit_address(&self, account: AccountId, rail: &str) -> Option<(String, Position)> {
        self.book
            .ledgers
            .as_ref()
            .and_then(|l| l.bound(account, rail).cloned())
    }

    /// The account the address is bound to on the network, if a user's (record format 2,
    /// section 4, "Keys").
    #[must_use]
    pub fn address_account(&self, network: &str, address: &str) -> Option<AccountId> {
        self.book
            .ledgers
            .as_ref()
            .and_then(|l| l.address_account(network, address))
    }

    /// Whether the transfer's latest journaled disposition is live.
    #[must_use]
    pub fn live_disposition(&self, identity: &Identity) -> bool {
        self.book
            .ledgers
            .as_ref()
            .is_some_and(|l| l.live_disposition(identity))
    }

    /// What the account holds for its withdrawals in the asset (record format 2, section 3,
    /// "Holds").
    #[must_use]
    pub fn held(&self, account: AccountId, asset: Asset) -> u128 {
        self.book
            .ledgers
            .as_ref()
            .map_or(0, |l| l.held(account, asset))
    }

    /// What `account` can still withdraw of `asset` on UTC `day`: its own day limit's remainder
    /// and the exchange's (`None` when the exchange has no day limit). `None` on a journal with no
    /// custody terms.
    #[must_use]
    pub fn day_left(
        &self,
        account: AccountId,
        asset: Asset,
        day: u64,
    ) -> Option<(u128, Option<u128>)> {
        self.book
            .ledgers
            .as_ref()
            .map(|l| l.day_left(account, asset, day))
    }

    /// The asset's business limits in force (record format 2, section 2): the launch's, or the
    /// latest `limits_changed`. `None` on a journal with no custody terms.
    #[must_use]
    pub fn asset_limits(&self, asset: Asset) -> Option<fbx_journal::AssetLimits> {
        self.book.ledgers.as_ref().map(|l| l.limits().get(asset))
    }

    /// The writer's cap usage for `account` and `asset` on UTC `day` (plan 1zb section 16.2, gap
    /// 4). `None` on a journal with no custody terms.
    #[must_use]
    pub fn limits_usage(&self, account: AccountId, asset: Asset, day: u64) -> Option<LimitsUsage> {
        self.book
            .ledgers
            .as_ref()
            .map(|l| l.limits_usage(account, asset, day))
    }

    /// Whether withdrawals and credits of the asset are paused: its latest reconciliation
    /// showed a shortage (record format 2, section 4, "Pause and page").
    #[must_use]
    pub fn paused(&self, asset: Asset) -> bool {
        self.book.ledgers.as_ref().is_some_and(|l| l.paused(asset))
    }

    /// Everything the custody service watches on the rail (record format 2, section 5, `watch`):
    /// the latest disposition of every transfer on it and every withdrawal on it, each with its
    /// liveness, its attempts, outcomes and failures. Nothing is left out for its height or age.
    #[must_use]
    pub fn watch(&self, rail: &str) -> Watch {
        self.book.ledgers.as_ref().map_or_else(
            || Watch {
                dispositions: Vec::new(),
                withdrawals: Vec::new(),
            },
            |l| l.watch(rail),
        )
    }

    /// Every feed's newest cursor on the rail (record format 2, section 5, `cursors`).
    #[must_use]
    pub fn cursors(&self, rail: &str) -> Vec<(Feed, Block)> {
        self.book
            .ledgers
            .as_ref()
            .map_or_else(Vec::new, |ledgers| ledgers.cursors(rail))
    }

    /// The difference the asset's latest reconciliation recorded, if it named `cut`.
    #[must_use]
    pub fn reconciliation_difference(&self, asset: Asset, cut: Position) -> Option<i128> {
        self.book
            .ledgers
            .as_ref()
            .and_then(|ledgers| ledgers.reconciliation_difference(asset, cut))
    }

    /// Writes `withdrawal_failed`: every attempt is dead, the hold returns and the fee coin's
    /// house pays our attempts' network fee among the spenders (record format 2, section 5,
    /// `failed`). A call repeating the live failure answers it.
    ///
    /// # Errors
    ///
    /// Refused, writing nothing, while another failure is live with other fields, from a state
    /// other than `sending` or `in_flight`, for a proof that does not name every prepared send
    /// and bump, or a network fee other than our attempts' among the spenders; any other failure
    /// stops the writer.
    pub async fn failed(
        &mut self,
        id: u64,
        proof: Vec<ProofAttempt>,
        network_fee: u128,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.custody_call(now, |book, tx| book.fail(tx, id, &proof, network_fee))
            .await
    }

    /// Writes `withdrawal_failure_reversed` for a live failure whose proof a reorg undid (record
    /// format 2, section 5, `failure_reversed`). A call whose key a reversal holds answers it.
    ///
    /// # Errors
    ///
    /// Refused, writing nothing, for no live failure of that occurrence; any other failure stops
    /// the writer.
    pub async fn failure_reversed(
        &mut self,
        id: u64,
        occurrence: u64,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.custody_call(now, |book, tx| book.unfail(tx, id, occurrence))
            .await
    }

    /// Writes `deposit_removed` for a transfer whose block left the chain, reversing its live
    /// disposition of `occurrence` (record format 2, section 5, `removed`). A transfer with no
    /// such live disposition is refused, writing nothing, and the writer runs on.
    ///
    /// # Errors
    ///
    /// Refused for a transfer with no live disposition of `occurrence`; any other failure
    /// stops the writer.
    pub async fn removed(
        &mut self,
        identity: Identity,
        occurrence: u64,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.custody_call(now, |book, tx| book.remove(tx, &identity, occurrence))
            .await
    }

    /// Writes `custody_cursor`: how far the custody service has read the rail's feed (record
    /// format 2, section 5, `cursor`). The same block again answers the first record and writes
    /// nothing.
    ///
    /// # Errors
    ///
    /// Refused, writing nothing, for a rail that is not the journal's, a height below the last
    /// one, or the last height with another hash; any other failure stops the writer.
    pub async fn cursor(
        &mut self,
        rail: &str,
        feed: Feed,
        position: Block,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.custody_call(now, |book, tx| book.cursor(tx, rail, feed, position))
            .await
    }

    /// Allocates the asset's cut (record format 2, section 5, `cut`): W, the head's position, and
    /// what the journal owes in the asset there, kept as the asset's outstanding cut until a
    /// `reconciliation` names it or another cut replaces it. It writes no record.
    ///
    /// # Errors
    ///
    /// Refused before record format 2; fails when the writer has stopped.
    pub fn cut(&mut self, asset: Asset) -> Result<Cut, WriterError> {
        self.running()?;
        self.book.cut(asset, self.chain.head().position)
    }

    /// Writes `reconciliation`: what the chain holds against what the journal owes at the
    /// asset's outstanding cut, `owed` from the cut and the difference computed (record format 2,
    /// section 5, `reconcile`). A shortage pauses the asset's credits and attempts until a later
    /// reconciliation shows none.
    ///
    /// # Errors
    ///
    /// Refused `no_cut`, writing nothing, when no cut is outstanding for the asset; refused for a
    /// cut other than the outstanding one, `heights` that do not name every rail of the asset
    /// once, or an out entry section 4 refuses. Any other failure stops the writer.
    pub async fn reconcile(
        &mut self,
        asset: Asset,
        cut: Position,
        reading: ChainReading,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.custody_call(now, |book, tx| book.reconcile(tx, asset, cut, reading))
            .await
    }

    /// Writes a signed enrollment, inventory wallet, or mainnet house address record.
    ///
    /// # Errors
    ///
    /// Refuses invalid signatures, reused nonces, conflicts and invalid state transitions.
    /// A rail resume also requires this writer's clean startup archive audit and no archive
    /// breach marker.
    pub async fn pilot_inventory(
        &mut self,
        event: CustodyEvent,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.running()?;
        if let CustodyEvent::Pilot(pilot) = &event
            && let PilotEvent::Kind(PilotKind::RailResumed { rail, .. }) = pilot.as_ref()
        {
            if let Some(path) = &self.archive_breach_marker
                && archive_breach_present(path).unwrap_or(true)
            {
                self.startup_audit = StartupAudit::BreachLatched;
            }
            if matches!(self.startup_audit, StartupAudit::BreachLatched) {
                return Err(WriterError::refused_as(
                    Reason::ArchiveAuditPending,
                    "the rail stays paused because the exchange has an archive breach marker",
                ));
            }
            if !matches!(
                self.startup_audit,
                StartupAudit::Clean(generation) if generation == self.head().generation()
            ) {
                if let Some(ledgers) = &self.book.ledgers
                    && ledgers.is_pilot_rules()
                {
                    ledgers.rail(rail)?;
                }
                return Err(WriterError::refused_as(
                    Reason::ArchiveAuditPending,
                    "the rail stays paused until this exchange finishes checking the archive from the beginning",
                ));
            }
        }
        self.custody_call(now, |book, tx| book.pilot_inventory(tx, event))
            .await
    }

    /// Whether an owner wallet is active at the given record time.
    #[must_use]
    pub fn owner_wallet_active(&self, rail: &str, address: &str, now: UtcMicros) -> bool {
        self.book.owner_wallet_active(rail, address, now)
    }

    /// Creates a production key, or returns the first creation for the operation.
    ///
    /// # Errors
    /// Refuses invalid fields, conflicting operations and duplicate key identifiers.
    pub async fn create_key(
        &mut self,
        account: AccountId,
        key_id: [u8; 16],
        operation_id: [u8; 16],
        permissions: Vec<String>,
        ip_ranges: Vec<String>,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.custody_call(now, |book, tx| {
            book.key_event(
                tx,
                account,
                CustodyEvent::KeyCreated {
                    key_id,
                    operation_id,
                    permissions,
                    ip_ranges,
                },
            )
        })
        .await
    }

    /// Replaces a production key's scopes.
    ///
    /// # Errors
    /// Refuses invalid fields, unknown keys and invalid transitions.
    pub async fn change_key_scopes(
        &mut self,
        account: AccountId,
        key_id: [u8; 16],
        permissions: Vec<String>,
        ip_ranges: Vec<String>,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.custody_call(now, |book, tx| {
            book.key_event(
                tx,
                account,
                CustodyEvent::KeyScopesChanged {
                    key_id,
                    permissions,
                    ip_ranges,
                },
            )
        })
        .await
    }

    /// Revokes a production key.
    ///
    /// # Errors
    /// Refuses unknown keys and invalid transitions.
    pub async fn revoke_key(
        &mut self,
        account: AccountId,
        key_id: [u8; 16],
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.custody_call(now, |book, tx| {
            book.key_event(tx, account, CustodyEvent::KeyRevoked { key_id })
        })
        .await
    }

    async fn custody_call(
        &mut self,
        now: UtcMicros,
        call: impl FnOnce(&mut Book, &mut Tx) -> Result<Position, WriterError>,
    ) -> Result<Position, WriterError> {
        self.running()?;
        let mut tx = Tx::new(self.chain.clone(), now);
        let latch = self.stop.latch();
        let position = match call(&mut self.book, &mut tx) {
            Ok(position) => position,
            Err(e) => return Err(self.stop.unlatch_refused(latch, e)),
        };
        if !tx.records.is_empty() {
            self.commit(tx).await?;
        }
        self.stop.unlatch(latch);
        Ok(position)
    }

    /// Writes `house_adjusted`, the operators' adjustment of a house, and the house's balance
    /// (record format 2, sections 4 and 5).
    ///
    /// # Errors
    ///
    /// Fails with [`WriterError::is_refused`], changing nothing, if the journal is not record
    /// format 2, a signature is not one of the generation's operator keys' or does not verify,
    /// the nonce was used before, or the reason does not allow the amount's sign. Any other
    /// failure stops the writer.
    pub async fn adjust_house(
        &mut self,
        event: CustodyEvent,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.running()?;
        let mut tx = Tx::new(self.chain.clone(), now);
        let latch = self.stop.latch();
        if let Err(e) = self.book.adjust_house(&mut tx, event) {
            return Err(self.stop.unlatch_refused(latch, e));
        }
        let position = tx
            .first()
            .ok_or_else(|| WriterError::unexpected("an adjustment wrote nothing"))?;
        self.commit(tx).await?;
        self.stop.unlatch(latch);
        Ok(position)
    }

    /// Writes `limits_changed`, the operators' change of the limits in force (record format 2,
    /// sections 4 and 5), alone in its transaction.
    ///
    /// # Errors
    ///
    /// Fails with [`WriterError::is_refused`], changing nothing, if the journal is not record
    /// format 2, a signature is not one of the generation's operator keys' or does not verify,
    /// the nonce was used by either signed kind, or the limits break section 2 or equal those in
    /// force. Any other failure stops the writer.
    pub async fn change_limits(
        &mut self,
        event: CustodyEvent,
        now: UtcMicros,
    ) -> Result<Position, WriterError> {
        self.running()?;
        let mut tx = Tx::new(self.chain.clone(), now);
        let latch = self.stop.latch();
        if let Err(e) = self.book.change_limits(&mut tx, event) {
            return Err(self.stop.unlatch_refused(latch, e));
        }
        let position = tx
            .first()
            .ok_or_else(|| WriterError::unexpected("a limits change wrote nothing"))?;
        self.commit(tx).await?;
        self.stop.unlatch(latch);
        Ok(position)
    }

    async fn commit(&mut self, tx: Tx) -> Result<(), WriterError> {
        self.book.conserved()?;
        if tx.records.is_empty() {
            return self.renew_now().await;
        }
        check(&mut self.db, Threshold::Commit).await?;
        self.db.append(&tx.records).await?;
        if let Some(last) = tx.records.last() {
            self.book.note_record_time(last.time);
        }
        self.chain = tx.chain;
        Ok(())
    }
}

/// The snapshots a start passed over and why, for the page a failed replay raises.
fn passed(passed_over: &[(Position, String)]) -> String {
    if passed_over.is_empty() {
        return "no snapshot was passed over".to_owned();
    }
    let each: Vec<String> = passed_over
        .iter()
        .map(|(at, why)| format!("{at}: {why}"))
        .collect();
    format!("snapshots passed over: {}", each.join("; "))
}

pub(crate) async fn check(db: &mut JournalDb, kind: Threshold) -> Result<(), WriterError> {
    db.check(fbx_budget::threshold(kind, db.ttl())).await?;
    Ok(())
}

fn check_number(n: u64, what: &'static str) -> Result<(), WriterError> {
    if n > MAX_JSON_INT {
        Err(WriterError::input(what))
    } else {
        Ok(())
    }
}

fn price_in_range(price: Option<Price>, what: &'static str) -> Result<(), WriterError> {
    price.map_or(Ok(()), |p| check_number(p.ticks(), what))
}

fn in_range(request: &Request, reference: Option<Price>) -> Result<(), WriterError> {
    price_in_range(reference, "the reference")?;
    let order_in_range = |order: OrderId| {
        u64::try_from(order.get())
            .map_err(|_e| WriterError::input("the order id"))
            .and_then(|n| check_number(n, "the order id"))
    };
    match request {
        Request::OpenAccount(_) | Request::Faucet(..) | Request::CancelAll(_) => Ok(()),
        Request::Place(p) => {
            check_number(p.client_id, "the client order id")?;
            check_number(p.price.ticks(), "the price")?;
            check_number(p.lots.get(), "the size")
        }
        Request::Cancel { order, .. } => order_in_range(*order),
        Request::Modify {
            order,
            price,
            lots,
            expected,
            ..
        } => {
            order_in_range(*order)?;
            check_number(price.ticks(), "the price")?;
            check_number(lots.get(), "the size")?;
            check_number(expected.get(), "the expected size")
        }
    }
}

/// Whether `segment` holds an `outcome` of record format 2: the segments that get a
/// `segment_confirmed` (record format 2, section 2).
#[cfg(test)]
mod tests {
    use super::stop::Stop;
    use crate::error::WriterError;

    #[test]
    fn only_a_refusal_through_the_guard_clears_the_stop() {
        let mut stop = Stop::running();
        let latch = stop.latch();
        assert!(stop.is_stopped(), "the latch stops it");
        let e = stop.unlatch_refused(latch, WriterError::refused("a refusal before any change"));
        assert!(e.is_refused(), "{e}");
        assert!(!stop.is_stopped(), "a refusal leaves it running");

        let latch = stop.latch();
        let e = stop.unlatch_refused(latch, WriterError::unexpected("a failure after a change"));
        assert!(!e.is_refused(), "{e}");
        assert!(stop.is_stopped(), "an unexpected error leaves it stopped");

        let mut stop = Stop::running();
        let latch = stop.latch();
        let e = stop.unlatch_refused(latch, WriterError::stopped());
        assert!(e.is_stopped(), "{e}");
        assert!(stop.is_stopped(), "a stopped error leaves it stopped");
    }
}
