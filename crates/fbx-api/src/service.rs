use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use fbx_core::Price;
use fbx_journal::{
    Block, BroadcastResult, CustodyEvent, Generation, Identity, MAX_JSON_INT, Position, SkipReason,
    UtcMicros,
};
use fbx_server::{
    DispositionView, Handled, Landing, Request, Resume, Writer, WriterError, identity_json,
};
use rand::RngExt;

use crate::clock::{Clock, ClockHealth};
use crate::feed::Feed;
use crate::reference::{custody_price, reference};

const ARCHIVE_EVERY: Duration = fbx_budget::ARCHIVE_EVERY;
const OUTAGE_AFTER: Duration = fbx_budget::RECORDS_OUTAGE;
const PENDING_MAX_AGE: Duration = fbx_budget::PENDING_REPORT_MAX_AGE;
const SAMPLE_EVERY: Duration = fbx_budget::SAMPLE_EVERY;
const SNAPSHOT_RETRY: Duration = fbx_budget::SNAPSHOT_RETRY;
const SKIPS_PER_STEP: usize = fbx_budget::SKIPS_PER_STEP;

/// The service's settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServiceConfig {
    /// The seal interval (spec 1 rule 1): seals fall on its multiples of UTC time.
    pub seal_interval: Duration,
    /// The custody lease duration.
    pub custody_lease: Duration,
}

impl ServiceConfig {
    /// Checks the interval against spec 1 rule 1: from 500 ms to an hour, dividing an hour.
    ///
    /// # Errors
    ///
    /// Says why an interval is not allowed.
    pub fn check(&self) -> Result<(), String> {
        if self.custody_lease.is_zero() || self.custody_lease.as_millis() > u128::from(u64::MAX) {
            return Err("invalid custody lease duration".to_owned());
        }
        let nanos = self.seal_interval.as_nanos();
        let hour = fbx_budget::MAX_SEAL_INTERVAL.as_nanos();
        if !(fbx_budget::MIN_SEAL_INTERVAL..=fbx_budget::MAX_SEAL_INTERVAL)
            .contains(&self.seal_interval)
        {
            return Err(format!(
                "{:?} is outside 500 ms to 1 hour",
                self.seal_interval
            ));
        }
        if nanos.checked_rem(1_000) != Some(0) {
            return Err(format!(
                "{:?} is not a whole number of microseconds",
                self.seal_interval
            ));
        }
        if hour.checked_rem(nanos) != Some(0) {
            return Err(format!("{:?} does not divide an hour", self.seal_interval));
        }
        Ok(())
    }
}

/// A custody lease refusal or writer failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CustodyError {
    /// Another holder has a live lease.
    Held,
    /// The supplied lease is stale or expired.
    Lease,
    /// No verified backup position is inside the freshness bound (spec 1o section 1).
    Backup,
    /// The clock cannot be trusted, so no position can be judged fresh (spec 1o section 1).
    Clock,
    /// The walk's generation is no longer the active one (spec 1n section 3).
    Generation,
    /// The page request is not a valid cursor, bound or limit (spec 1n section 3).
    Malformed,
    /// The writer refused the request without writing.
    Refused(String),
    /// The writer failed.
    Failed(String),
}

fn fence_of(token: i64) -> Result<u64, CustodyError> {
    u64::try_from(token).ok().ok_or(CustodyError::Lease)
}

/// A pilot-rules `withdrawal_prepared` with the call's token as its `fence` (spec 1o section 3,
/// "`prepared`'s fence").
fn fenced_preparation(prepared: CustodyEvent, token: i64) -> Result<CustodyEvent, CustodyError> {
    Ok(CustodyEvent::Pilot(Box::new(
        fbx_journal::PilotEvent::Prepared {
            base: Box::new(prepared),
            fence: fence_of(token)?,
        },
    )))
}

/// The live record whose occurrence a plan 1zr custody call answers.
enum Live {
    Execution(u64, u64),
    Completion(u64, u64),
    PaidTwice(u64, u64),
    Failure(u64),
}

/// A custody call of plan 1zr's routes (plan 1zr section 6), as the service writes it.
#[derive(Debug)]
pub enum ZrCall {
    /// A `sweep` or `top_up`: its rail and its record.
    HouseRequest {
        /// The request's rail.
        rail: String,
        /// The `sweep_requested` or `top_up_requested` record.
        event: CustodyEvent,
    },
    /// A pilot-rules `address`: the seat, its rail and the signed `deposit_address`.
    SignedAddress {
        /// The seat.
        account: fbx_core::AccountId,
        /// The address's rail.
        rail: String,
        /// The signed `deposit_address` record.
        event: CustodyEvent,
    },
    /// An `execution_failed`.
    ExecutionFailed {
        /// The operation.
        id: u64,
        /// The attempt.
        attempt: u64,
        /// The attempt's txid.
        txid: [u8; 32],
        /// The block whose receipt has status 0.
        block: Block,
        /// The receipt's gas.
        gas: fbx_server::Gas,
    },
    /// A `completed` whose `gas` field is present: its receipt gas, `None` for a null `gas`.
    Completed {
        /// The operation.
        id: u64,
        /// Where the attempt landed.
        landing: Landing,
        /// The receipt's gas.
        gas: Option<fbx_server::Gas>,
    },
    /// A `paid_twice` whose `gas` field is present: its receipt gas, `None` for a null `gas`.
    PaidTwice {
        /// The operation.
        id: u64,
        /// Where the attempt landed.
        landing: Landing,
        /// The amount it moved.
        amount: u128,
        /// The receipt's gas.
        gas: Option<fbx_server::Gas>,
    },
    /// A `failed` whose spenders carry their gas.
    Failed {
        /// The operation.
        id: u64,
        /// The proof as sent.
        proof: serde_json::Value,
        /// The network fee.
        network_fee: u128,
    },
    /// A `recovered` (plan 1zzc section 15, form (a)): a recovery preparation and its final
    /// completion.
    Recovered {
        /// The operation.
        id: u64,
        /// The `withdrawal_prepared` without its fence, which is the call's token.
        prepared: CustodyEvent,
        /// Where the attempt landed.
        landing: Landing,
        /// The receipt's gas on an Ethereum rail, `None` on a Bitcoin one.
        gas: Option<fbx_server::Gas>,
    },
    /// A `recovered_executed` (plan 1zzc section 15, form (b)): a recovery preparation and its
    /// final failed execution.
    RecoveredExecuted {
        /// The operation.
        id: u64,
        /// The `withdrawal_prepared` without its fence, which is the call's token.
        prepared: CustodyEvent,
        /// The attempt.
        attempt: u64,
        /// The attempt's txid.
        txid: [u8; 32],
        /// The block whose receipt has status 0.
        block: Block,
        /// The receipt's gas.
        gas: fbx_server::Gas,
    },
}

fn custody_failure(error: &WriterError) -> CustodyError {
    if let Some(reason) = error.refusal_detail() {
        CustodyError::Refused(reason.to_owned())
    } else {
        CustodyError::Failed(error.to_string())
    }
}

#[derive(Clone)]
struct Report(Arc<dyn Fn(&str) + Send + Sync>);

impl std::fmt::Debug for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Report")
    }
}

fn report_change(
    report: &(dyn Fn(&str) + Send + Sync),
    what: &str,
    before: Option<&str>,
    now: Option<&str>,
) {
    match (before, now) {
        (_, Some(error)) if before != Some(error) => {
            report(&format!("records {what} failed: {error}"));
        }
        (Some(_), None) => report(&format!("records {what} works again")),
        _ => {}
    }
}

/// What the on-call needs to see: the last archive and snapshot failures, each cleared by the
/// next success (spec 1 Records 3).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Status {
    /// Why the last archive step failed, if it did.
    pub archive_error: Option<String>,
    /// Why the last snapshot failed, if it did.
    pub snapshot_error: Option<String>,
}

/// Why the service refused a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The clock cannot be trusted, so new orders and modifies are refused (spec 1 Records 7).
    Clock,
    /// Records cannot be archived, so every new request is refused (spec 1 Records 3).
    RecordsUnavailable,
    /// The service is still journaling the scheduled times it missed, so no request may join
    /// a batch yet.
    Opening,
    /// The request held a number the journal cannot record.
    Invalid,
    /// The request opened an account whose id starts with `ff`, the ledgers' prefix, under
    /// record format 2 (spec 1c section 3).
    LedgerId,
    /// A request or withdrawal call the writer refused, with the typed reason the route answers
    /// by (spec 1o section 2; spec 1s section 4).
    Typed(fbx_server::Reason),
    /// The writer failed and has stopped.
    Failed(String),
}

#[derive(Debug, Clone, Copy)]
struct Reading {
    wall: UtcMicros,
    mono: Duration,
    health: ClockHealth,
}

impl Reading {
    fn fault(&self) -> bool {
        self.health.is_fault()
    }
}

#[derive(Debug, Clone, Copy)]
struct Span {
    reason: SkipReason,
    from: i128,
    to: Option<i128>,
}

impl Span {
    fn holds(&self, at: i128) -> bool {
        self.from <= at && self.to.is_none_or(|to| at < to)
    }
}

enum Progress {
    Idle,
    Done(Reading),
    Behind,
}

/// Where the verified run's position comes from, fixed when the service starts (spec 1o
/// section 1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackupSource {
    /// No position source yet.
    None,
    /// The archive's acknowledged checkpoint.
    Primary,
    /// A verifier's checkpoint naming this bucket.
    Verifier(String),
}

/// One transfer a custody service reports as pending (spec 1o section 3, `pending`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingDeposit {
    /// The transfer's identity.
    pub identity: Identity,
    /// The confirmations the rail reported.
    pub confirmations: u64,
}

/// One withdrawal attempt a custody service reports as pending (spec 1o section 3, `pending`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PendingAttempt {
    /// The withdrawal's id.
    pub id: u64,
    /// The attempt.
    pub attempt: u64,
    /// The confirmations the rail reported.
    pub confirmations: u64,
}

/// A pending transfer as an account's deposit list shows it (spec 1o section 2, "Pending").
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingRow {
    /// The rail whose report named the transfer.
    pub rail: String,
    /// The transfer's identity.
    pub identity: Identity,
    /// The confirmations the rail reported.
    pub confirmations: u64,
}

type PendingReport = (Duration, Vec<PendingDeposit>, Vec<PendingAttempt>);

/// The writer driven on its own clock (spec 1 part 2, "The server loop").
///
/// It seals on the UTC schedule with the outcome right after, puts records in the bucket every
/// 250 ms, journals a clock sample every minute and on every change, refuses work in a clock
/// fault or a records outage, and snapshots every hour. Every scheduled time is sealed or
/// journaled as skipped, with the reason that held when the time fell: the writer was not
/// running, the clock was in a fault, records were out, or the loop was late. Times are placed
/// on the monotonic clock from the last trusted reading, so a clock that jumps cannot make or
/// skip times that did not pass, and nothing is scheduled before the clock is first trusted. Each
/// seal decides on a reading of the clock taken for it, when the clock can take one.
#[derive(Debug)]
pub struct Service<C, F> {
    writer: Writer,
    backup: Option<crate::VerifiedRun>,
    primary_backup: bool,
    clock: Arc<C>,
    feed: F,
    config: ServiceConfig,
    started: Duration,
    custody_grace: Duration,
    custody: Option<(u128, i64, Duration)>,
    pending: BTreeMap<String, PendingReport>,
    observed: Duration,
    trusted: Option<(u64, Duration)>,
    next_seal: Option<u64>,
    spans: Vec<Span>,
    status: Status,
    report: Report,
    next_snapshot: Option<u64>,
    snapshot_retry: Option<Duration>,
    next_sample: Option<Duration>,
    fault: Option<bool>,
    last_archive: Option<Duration>,
    unarchived: VecDeque<(u64, Duration)>,
    inherited: Option<u64>,
    last_stamp: UtcMicros,
    last_stamp_health: ClockHealth,
    clears: VecDeque<(Position, (Price, UtcMicros))>,
}

impl<C: Clock + 'static, F: Feed> Service<C, F> {
    /// Takes over a started writer. The first time to seal or skip is the next on the schedule
    /// after the last one the journal shows; after a region-loss recovery it is the first at or
    /// after the recovery's time, and never at or before that last one; on a new journal it is
    /// the first at or after the start, which is placed once the clock is trusted. Before any
    /// time is scheduled, a launch's starting point later than the first trusted reading (a
    /// launch stamped on a clock running ahead) gives way to that reading; a recovery's never
    /// does, since nothing before it may be scheduled. Every record
    /// the service writes in one step or request is stamped no earlier than the one before it.
    ///
    /// # Panics
    ///
    /// Panics if the seal interval is not one spec 1 rule 1 allows ([`ServiceConfig::check`]).
    #[must_use]
    pub fn new(mut writer: Writer, clock: C, feed: F, config: ServiceConfig) -> Self {
        if let Err(why) = config.check() {
            panic!("seal interval: {why}");
        }
        let interval = interval_micros(config);
        let clock = Arc::new(clock);
        let stamps = Arc::clone(&clock);
        writer.set_stamp(move || {
            let (now, health) = stamps.reading();
            health.synced.then_some((now, health.error_ns))
        });
        let mono = clock.monotonic();
        let remaining = config
            .custody_lease
            .saturating_sub(writer.lease_acquired_elapsed());
        let custody_grace = mono.checked_add(remaining).expect("custody grace in range");
        let mut unarchived = VecDeque::new();
        let mut inherited = None;
        if !acknowledges(&writer, writer.head()) {
            unarchived.push_back((writer.head().seq(), mono));
            if !writer.launched() && !acknowledges(&writer, writer.found()) {
                inherited = Some(writer.found().seq());
            }
        }
        let after_last = writer
            .last_scheduled()
            .map(|last| ceil_multiple(last.get().saturating_add(1), interval));
        let next_seal = match writer.resume() {
            _ if writer.launched() => None,
            Resume::Fresh => None,
            Resume::After(_) => after_last,
            Resume::Recovered(at) | Resume::Launched(at) => {
                Some(ceil_multiple(at.get(), interval).max(after_last.unwrap_or_default()))
            }
        };
        Self {
            writer,
            backup: None,
            primary_backup: false,
            clock,
            feed,
            config,
            started: mono,
            custody_grace,
            custody: None,
            pending: BTreeMap::new(),
            observed: mono,
            trusted: None,
            next_seal,
            spans: Vec::new(),
            status: Status::default(),
            report: Report(Arc::new(|line: &str| eprintln!("fbx-exchange: {line}"))),
            next_snapshot: None,
            snapshot_retry: None,
            next_sample: None,
            fault: None,
            last_archive: None,
            unarchived,
            inherited,
            last_stamp: UtcMicros::new(0),
            last_stamp_health: ClockHealth {
                offset_ns: 0,
                error_ns: u64::MAX,
                synced: false,
            },
            clears: VecDeque::new(),
        }
    }

    /// Rebuilds the clears `/v1/markets` chooses from after a start (plan 1zj section 4.1): every
    /// clear inside spec 1 rule 3's window from the newest public one on, each with its own
    /// outcome's position and time, read from the journal's tail ([`Writer::recent_clears`]), so
    /// [`Self::public_reference_at`] gives what it gave before the restart.
    ///
    /// # Errors
    ///
    /// Fails on a database error; losing the lease stops the writer.
    pub async fn restore_clears(&mut self) -> Result<(), WriterError> {
        let acknowledged = self.writer.acknowledged().map(|c| c.position.seq());
        let waiting = self.writer.confirmed().1;
        let clears = self
            .writer
            .recent_clears(|at| public_at(acknowledged, waiting, at))
            .await?;
        self.clears = clears.into();
        Ok(())
    }

    /// Grants or renews the custody lease under the writer's lease.
    ///
    /// # Errors
    /// Refuses a competing holder or a failed writer.
    pub async fn custody_lease(&mut self, holder: u128) -> Result<i64, CustodyError> {
        let now = self.clock.monotonic();
        let (token, persisted) = self
            .writer
            .custody_lease(None, false)
            .await
            .map_err(|e| CustodyError::Failed(e.to_string()))?;
        let expiry = self
            .custody
            .map_or(self.custody_grace, |(_, _, expiry)| expiry);
        if persisted != Some(holder) && persisted.is_some() && now < expiry {
            return Err(CustodyError::Held);
        }
        let grant = persisted != Some(holder);
        let deadline = now
            .checked_add(self.config.custody_lease)
            .ok_or_else(|| CustodyError::Failed("custody expiry overflow".to_owned()))?;
        let (updated, actual) = self
            .writer
            .custody_lease(Some(holder), grant)
            .await
            .map_err(|e| CustodyError::Failed(e.to_string()))?;
        if actual != Some(holder) || (!grant && updated != token) {
            return Err(CustodyError::Failed("custody row changed".to_owned()));
        }
        self.custody = Some((holder, updated, deadline));
        Ok(updated)
    }

    /// Checks the holder, token and monotonic expiry of a custody write.
    ///
    /// # Errors
    /// Refuses a stale or expired lease.
    pub fn check_custody(&self, holder: u128, token: i64) -> Result<(), CustodyError> {
        if self.custody.is_some_and(|(h, t, expiry)| {
            h == holder && t == token && self.clock.monotonic() < expiry
        }) {
            Ok(())
        } else {
            Err(CustodyError::Lease)
        }
    }

    /// Checks the custody lease against the service's memory and the persisted row.
    ///
    /// # Errors
    /// Refuses a stale lease, a changed row or a failed writer.
    async fn check_custody_row(&mut self, holder: u128, token: i64) -> Result<(), CustodyError> {
        self.check_custody(holder, token)?;
        let (persisted_token, persisted) = self
            .writer
            .custody_lease(None, false)
            .await
            .map_err(|e| CustodyError::Failed(e.to_string()))?;
        if persisted != Some(holder) || persisted_token != token {
            return Err(CustodyError::Lease);
        }
        Ok(())
    }

    /// Checks a custody lease and replaces a rail's display-only pending report in one service
    /// turn.
    ///
    /// # Errors
    /// Refuses a stale lease.
    pub(crate) async fn custody_pending(
        &mut self,
        holder: u128,
        token: i64,
        rail: &str,
        deposits: Vec<PendingDeposit>,
        mut attempts: Vec<PendingAttempt>,
    ) -> Result<(), CustodyError> {
        self.journal_rail(rail)?;
        self.check_custody_row(holder, token).await?;
        self.prune_pending();
        attempts
            .sort_unstable_by_key(|attempt| (attempt.id, attempt.attempt, attempt.confirmations));
        let at = self.clock.monotonic();
        self.pending
            .insert(rail.to_owned(), (at, deposits, attempts));
        Ok(())
    }

    fn prune_pending(&mut self) {
        let now = self.clock.monotonic();
        self.pending
            .retain(|_, (at, _, _)| now.saturating_sub(*at) < PENDING_MAX_AGE);
    }

    /// The confirmations each rail's unexpired report gives its attempts, by rail, withdrawal id
    /// and attempt (spec 1o section 2, "Withdrawals").
    pub(crate) fn attempt_confirmations(&self) -> BTreeMap<(String, u64, u64), u64> {
        let now = self.clock.monotonic();
        self.pending
            .iter()
            .filter(|(_, (at, _, _))| now.saturating_sub(*at) < PENDING_MAX_AGE)
            .flat_map(|(rail, (_, _, attempts))| {
                attempts.iter().map(move |attempt| {
                    (
                        (rail.clone(), attempt.id, attempt.attempt),
                        attempt.confirmations,
                    )
                })
            })
            .collect()
    }

    /// The pending transfers an account's deposit list shows, fewest confirmations first and
    /// then by the identity's canonical JSON (spec 1o section 2, "Pending").
    pub(crate) fn pending_rows(&self, account: fbx_core::AccountId) -> Vec<PendingRow> {
        let now = self.clock.monotonic();
        let rails = self.writer.custody_rails();
        let mut rows: Vec<(String, PendingRow)> = Vec::new();
        for (rail_id, (at, deposits, _)) in &self.pending {
            if now.saturating_sub(*at) >= PENDING_MAX_AGE {
                continue;
            }
            let Some(rail) = rails.iter().find(|rail| rail.id == *rail_id) else {
                continue;
            };
            for deposit in deposits {
                let identity = &deposit.identity;
                if identity.network != rail.network()
                    || identity.token != rail.token
                    || self.writer.address_account(rail.network(), &identity.to) != Some(account)
                    || self.writer.live_disposition(identity)
                {
                    continue;
                }
                let Ok(key) = identity_json(identity) else {
                    continue;
                };
                rows.push((
                    key,
                    PendingRow {
                        rail: rail_id.clone(),
                        identity: identity.clone(),
                        confirmations: deposit.confirmations,
                    },
                ));
            }
        }
        rows.sort_by(|(key_a, a), (key_b, b)| {
            a.confirmations
                .cmp(&b.confirmations)
                .then_with(|| key_a.cmp(key_b))
        });
        rows.into_iter().map(|(_, row)| row).collect()
    }

    /// Checks a custody lease and writes an address in one service turn.
    ///
    /// # Errors
    /// Refuses a stale lease or a failed write.
    pub async fn custody_address(
        &mut self,
        holder: u128,
        token: i64,
        account: fbx_core::AccountId,
        rail: &str,
        address: String,
    ) -> Result<Position, CustodyError> {
        self.journal_rail(rail)?;
        self.check_custody(holder, token)?;
        self.custody_address_checked(account, rail, address).await
    }

    pub(crate) async fn custody_address_checked(
        &mut self,
        account: fbx_core::AccountId,
        rail: &str,
        address: String,
    ) -> Result<Position, CustodyError> {
        let reading = self.read();
        let (now, _) = self.stamp(&reading);
        let position = self
            .writer
            .address(account, rail, address, now)
            .await
            .map_err(|e| custody_failure(&e))?;
        self.wrote();
        Ok(position)
    }

    /// Checks a custody lease and credits a transfer in one service turn, answering the
    /// disposition the writer watched. `origin` is a field of a mainnet journal's credit only
    /// (spec 1o section 3, "`credit`'s `origin`").
    ///
    /// # Errors
    /// Refuses a rail outside the journal's and an origin on a test journal as malformed, then a
    /// stale lease or a failed write.
    pub async fn custody_credit(
        &mut self,
        holder: u128,
        token: i64,
        rail: &str,
        identity: Identity,
        block: Block,
        origin: Option<Vec<Option<String>>>,
    ) -> Result<(Position, DispositionView), CustodyError> {
        self.journal_rail(rail)?;
        if origin.is_some() && !self.writer.mainnet() {
            return Err(CustodyError::Malformed);
        }
        self.check_custody(holder, token)?;
        self.custody_credit_checked(rail, identity, block, origin)
            .await
    }

    pub(crate) async fn custody_credit_checked(
        &mut self,
        rail: &str,
        identity: Identity,
        block: Block,
        origin: Option<Vec<Option<String>>>,
    ) -> Result<(Position, DispositionView), CustodyError> {
        let reading = self.read();
        let (now, _) = self.stamp(&reading);
        let written = match origin {
            Some(origin) => {
                self.writer
                    .credit_from(rail, identity.clone(), block, origin, now)
                    .await
            }
            None => self.writer.credit(rail, identity.clone(), block, now).await,
        };
        let position = written.map_err(|e| custody_failure(&e))?;
        self.wrote();
        let view = self
            .writer
            .watch(rail)
            .dispositions
            .into_iter()
            .find(|view| view.identity == identity)
            .ok_or_else(|| CustodyError::Failed("a credit without its disposition".to_owned()))?;
        Ok((position, view))
    }

    /// Checks a custody lease and removes a live disposition in one service turn.
    ///
    /// # Errors
    /// Refuses a stale lease or a failed write.
    pub async fn custody_removed(
        &mut self,
        holder: u128,
        token: i64,
        identity: Identity,
        occurrence: u64,
    ) -> Result<Position, CustodyError> {
        self.check_custody(holder, token)?;
        self.custody_removed_checked(identity, occurrence).await
    }

    pub(crate) async fn custody_removed_checked(
        &mut self,
        identity: Identity,
        occurrence: u64,
    ) -> Result<Position, CustodyError> {
        let reading = self.read();
        let (now, _) = self.stamp(&reading);
        let position = self
            .writer
            .removed(identity, occurrence, now)
            .await
            .map_err(|e| custody_failure(&e))?;
        self.wrote();
        Ok(position)
    }

    /// Checks a custody lease and writes a withdrawal preparation in one service turn. On a
    /// mainnet journal the record's `fence` is the call's token (spec 1o section 3, "`prepared`'s
    /// fence").
    ///
    /// # Errors
    /// Refuses a stale lease or a failed write.
    pub async fn custody_prepared(
        &mut self,
        holder: u128,
        token: i64,
        event: CustodyEvent,
    ) -> Result<Position, CustodyError> {
        self.check_custody(holder, token)?;
        let event = if self.writer.mainnet() {
            CustodyEvent::Pilot(Box::new(fbx_journal::PilotEvent::Prepared {
                base: Box::new(event),
                fence: fence_of(token)?,
            }))
        } else {
            event
        };
        let reading = self.read();
        let (now, _) = self.stamp(&reading);
        let position = self
            .writer
            .prepared(event, now)
            .await
            .map_err(|e| custody_failure(&e))?;
        self.wrote();
        Ok(position)
    }

    /// Checks a custody lease and authorizes an attempt's exact terms in one service turn, with
    /// the call's token as the record's `fence`; a journaled `(id, attempt)` answers its record
    /// and its own fence when the terms are the same (spec 1o section 3, `authorize`).
    ///
    /// # Errors
    /// Refuses a stale lease or a failed write.
    pub async fn custody_authorize(
        &mut self,
        request: crate::internal_protocol::Authorize,
    ) -> Result<(Position, u64), CustodyError> {
        self.check_custody(request.holder.0, request.token)?;
        let fence = fence_of(request.token)?;
        let authorization = request.record(fence);
        let reading = self.read();
        let (now, _) = self.stamp(&reading);
        let answer = self
            .writer
            .authorize(authorization, now)
            .await
            .map_err(|e| custody_failure(&e))?;
        self.wrote();
        Ok(answer)
    }

    /// Checks a custody lease and writes one broadcast's result in one service turn.
    ///
    /// # Errors
    /// Refuses a stale lease or a failed write.
    pub async fn custody_broadcast(
        &mut self,
        holder: u128,
        token: i64,
        id: u64,
        attempt: u64,
        result: BroadcastResult,
        reason: Option<String>,
    ) -> Result<Position, CustodyError> {
        self.check_custody(holder, token)?;
        let reading = self.read();
        let (now, _) = self.stamp(&reading);
        let position = self
            .writer
            .broadcast(id, attempt, result, reason, now)
            .await
            .map_err(|e| custody_failure(&e))?;
        self.wrote();
        Ok(position)
    }

    /// Checks a custody lease and marks a prepared attempt in flight in one service turn.
    ///
    /// # Errors
    /// Refuses a stale lease or a failed write.
    pub async fn custody_sent(
        &mut self,
        holder: u128,
        token: i64,
        id: u64,
        attempt: u64,
        txid: [u8; 32],
    ) -> Result<Position, CustodyError> {
        self.check_custody(holder, token)?;
        let reading = self.read();
        let (now, _) = self.stamp(&reading);
        let position = self
            .writer
            .sent(id, attempt, txid, now)
            .await
            .map_err(|e| custody_failure(&e))?;
        self.wrote();
        Ok(position)
    }

    /// Checks a custody lease and writes a completion in one service turn, answering its live
    /// occurrence.
    ///
    /// # Errors
    /// Refuses a stale lease or a failed write.
    pub async fn custody_completed(
        &mut self,
        holder: u128,
        token: i64,
        id: u64,
        landing: Landing,
    ) -> Result<(Position, u64), CustodyError> {
        self.check_custody(holder, token)?;
        let reading = self.read();
        let (now, _) = self.stamp(&reading);
        let position = self
            .writer
            .completed(id, landing, now)
            .await
            .map_err(|e| custody_failure(&e))?;
        self.wrote();
        let occurrence = self
            .writer
            .completion_occurrence(id, landing.attempt)
            .map_err(|e| custody_failure(&e))?
            .ok_or_else(|| {
                CustodyError::Failed("a completion without its live record".to_owned())
            })?;
        Ok((position, occurrence))
    }

    /// Checks a custody lease and writes a reopening in one service turn, answering how many
    /// records it wrote.
    ///
    /// # Errors
    /// Refuses a stale lease or a failed write.
    pub async fn custody_reopened(
        &mut self,
        holder: u128,
        token: i64,
        id: u64,
        attempt: u64,
        occurrence: u64,
    ) -> Result<(Position, u64), CustodyError> {
        self.check_custody(holder, token)?;
        let reading = self.read();
        let (now, _) = self.stamp(&reading);
        let position = self
            .writer
            .reopened(id, attempt, occurrence, now)
            .await
            .map_err(|e| custody_failure(&e))?;
        self.wrote();
        let records = self
            .writer
            .reopened_records(id, attempt, occurrence)
            .ok_or_else(|| {
                CustodyError::Failed("a reopening without its record count".to_owned())
            })?;
        Ok((position, records))
    }

    /// Checks a custody lease and writes a paid-twice record in one service turn, answering its
    /// live occurrence.
    ///
    /// # Errors
    /// Refuses a stale lease or a failed write.
    pub async fn custody_paid_twice(
        &mut self,
        holder: u128,
        token: i64,
        id: u64,
        landing: Landing,
        amount: u128,
    ) -> Result<(Position, u64), CustodyError> {
        self.check_custody(holder, token)?;
        let reading = self.read();
        let (now, _) = self.stamp(&reading);
        let position = self
            .writer
            .paid_twice(id, landing, amount, now)
            .await
            .map_err(|e| custody_failure(&e))?;
        self.wrote();
        let occurrence = self
            .writer
            .paid_twice_occurrence(id, landing.attempt)
            .map_err(|e| custody_failure(&e))?
            .ok_or_else(|| {
                CustodyError::Failed("a paid-twice without its live record".to_owned())
            })?;
        Ok((position, occurrence))
    }

    /// Checks a custody lease and writes a paid-twice reversal in one service turn.
    ///
    /// # Errors
    /// Refuses a stale lease or a failed write.
    pub async fn custody_paid_twice_reversed(
        &mut self,
        holder: u128,
        token: i64,
        id: u64,
        attempt: u64,
        occurrence: u64,
    ) -> Result<Position, CustodyError> {
        self.check_custody(holder, token)?;
        let reading = self.read();
        let (now, _) = self.stamp(&reading);
        let position = self
            .writer
            .paid_twice_reversed(id, attempt, occurrence, now)
            .await
            .map_err(|e| custody_failure(&e))?;
        self.wrote();
        Ok(position)
    }

    /// Checks a custody lease and writes a failure in one service turn, answering its live
    /// occurrence.
    ///
    /// # Errors
    /// Refuses a stale lease or a failed write.
    pub async fn custody_failed(
        &mut self,
        holder: u128,
        token: i64,
        id: u64,
        proof: Vec<fbx_journal::ProofAttempt>,
        network_fee: u128,
    ) -> Result<(Position, u64), CustodyError> {
        self.check_custody(holder, token)?;
        let reading = self.read();
        let (now, _) = self.stamp(&reading);
        let position = self
            .writer
            .failed(id, proof, network_fee, now)
            .await
            .map_err(|e| custody_failure(&e))?;
        self.wrote();
        let occurrence = self
            .writer
            .failure_occurrence(id)
            .map_err(|e| custody_failure(&e))?
            .ok_or_else(|| CustodyError::Failed("a failure without its live record".to_owned()))?;
        Ok((position, occurrence))
    }

    /// Checks a custody lease and writes a failure's reversal in one service turn.
    ///
    /// # Errors
    /// Refuses a stale lease or a failed write.
    pub async fn custody_failure_reversed(
        &mut self,
        holder: u128,
        token: i64,
        id: u64,
        occurrence: u64,
    ) -> Result<Position, CustodyError> {
        self.check_custody(holder, token)?;
        let reading = self.read();
        let (now, _) = self.stamp(&reading);
        let position = self
            .writer
            .failure_reversed(id, occurrence, now)
            .await
            .map_err(|e| custody_failure(&e))?;
        self.wrote();
        Ok(position)
    }

    /// Checks a custody call of plan 1zr's routes and writes its record in one service turn
    /// (plan 1zr section 6): a rail outside the journal's first, then, on a journal without pilot
    /// rules, a call that is not one of its fields, then the custody lease. Answers the record's
    /// position and, for a receipt or a failure, its live occurrence.
    ///
    /// # Errors
    /// Refuses a rail outside the journal's or a field the journal's calls lack as malformed, a
    /// stale lease, or a failed write.
    pub async fn custody_zr(
        &mut self,
        holder: u128,
        token: i64,
        call: ZrCall,
    ) -> Result<(Position, Option<u64>), CustodyError> {
        if let ZrCall::HouseRequest { rail, .. } | ZrCall::SignedAddress { rail, .. } = &call {
            self.journal_rail(rail)?;
        }
        if !self.writer.mainnet()
            && !matches!(
                call,
                ZrCall::HouseRequest { .. }
                    | ZrCall::ExecutionFailed { .. }
                    | ZrCall::Recovered { .. }
                    | ZrCall::RecoveredExecuted { .. }
            )
        {
            return Err(CustodyError::Malformed);
        }
        self.check_custody(holder, token)?;
        let reading = self.read();
        let (now, _) = self.stamp(&reading);
        let written = match call {
            ZrCall::HouseRequest { event, .. } => self
                .writer
                .house_request(event, now)
                .await
                .map(|position| (position, None)),
            ZrCall::SignedAddress { account, event, .. } => self
                .writer
                .signed_address(account, event, now)
                .await
                .map(|position| (position, None)),
            ZrCall::ExecutionFailed {
                id,
                attempt,
                txid,
                block,
                gas,
            } => self
                .writer
                .execution_failed(id, attempt, txid, block, gas, now)
                .await
                .map(|position| (position, Some(Live::Execution(id, attempt)))),
            ZrCall::Completed { id, landing, gas } => match gas {
                Some(gas) => self.writer.completed_with_gas(id, landing, gas, now).await,
                None => self.writer.completed(id, landing, now).await,
            }
            .map(|position| (position, Some(Live::Completion(id, landing.attempt)))),
            ZrCall::PaidTwice {
                id,
                landing,
                amount,
                gas,
            } => match gas {
                Some(gas) => {
                    self.writer
                        .paid_twice_with_gas(id, landing, amount, gas, now)
                        .await
                }
                None => self.writer.paid_twice(id, landing, amount, now).await,
            }
            .map(|position| (position, Some(Live::PaidTwice(id, landing.attempt)))),
            ZrCall::Failed {
                id,
                proof,
                network_fee,
            } => self
                .writer
                .failed_with_gas(id, &proof, network_fee, now)
                .await
                .map(|position| (position, Some(Live::Failure(id)))),
            call @ (ZrCall::Recovered { .. } | ZrCall::RecoveredExecuted { .. }) => {
                self.recovery_written(call, token, now).await?
            }
        };
        let (position, live) = written.map_err(|e| custody_failure(&e))?;
        self.wrote();
        let occurrence = match live {
            None => None,
            Some(live) => Some(
                match live {
                    Live::Execution(id, attempt) => self.writer.execution_occurrence(id, attempt),
                    Live::Completion(id, attempt) => self.writer.completion_occurrence(id, attempt),
                    Live::PaidTwice(id, attempt) => self.writer.paid_twice_occurrence(id, attempt),
                    Live::Failure(id) => self.writer.failure_occurrence(id),
                }
                .map_err(|e| custody_failure(&e))?
                .ok_or_else(|| {
                    CustodyError::Failed("a record without its live occurrence".to_owned())
                })?,
            ),
        };
        Ok((position, occurrence))
    }

    /// Writes a `recovered` or `recovered_executed` call (plan 1zzc section 15), its preparation
    /// fenced by the call's token: the writer's answer and the live record whose occurrence the
    /// call answers.
    async fn recovery_written(
        &mut self,
        call: ZrCall,
        token: i64,
        now: UtcMicros,
    ) -> Result<Result<(Position, Option<Live>), WriterError>, CustodyError> {
        Ok(match call {
            ZrCall::Recovered {
                id,
                prepared,
                landing,
                gas,
            } => {
                let event = fenced_preparation(prepared, token)?;
                match gas {
                    Some(gas) => {
                        self.writer
                            .recovery_prepared_with_gas(event, landing, gas, now)
                            .await
                    }
                    None => self.writer.recovery_prepared(event, landing, now).await,
                }
                .map(|position| (position, Some(Live::Completion(id, landing.attempt))))
            }
            ZrCall::RecoveredExecuted {
                id,
                prepared,
                attempt,
                txid,
                block,
                gas,
            } => {
                let event = fenced_preparation(prepared, token)?;
                let network_fee = gas.used.checked_mul(gas.price).ok_or_else(|| {
                    CustodyError::Refused("a failed execution's gas out of range".to_owned())
                })?;
                let landing = Landing {
                    attempt,
                    txid,
                    block,
                    network_fee,
                };
                self.writer
                    .recovery_executed(event, landing, gas, now)
                    .await
                    .map(|position| (position, Some(Live::Execution(id, attempt))))
            }
            ZrCall::HouseRequest { .. }
            | ZrCall::SignedAddress { .. }
            | ZrCall::ExecutionFailed { .. }
            | ZrCall::Completed { .. }
            | ZrCall::PaidTwice { .. }
            | ZrCall::Failed { .. } => return Err(CustodyError::Malformed),
        })
    }

    /// Checks a custody lease and writes a cursor in one service turn.
    ///
    /// # Errors
    /// Refuses a stale lease or a failed write.
    pub async fn custody_cursor(
        &mut self,
        holder: u128,
        token: i64,
        rail: &str,
        feed: fbx_journal::Feed,
        position: Block,
    ) -> Result<Position, CustodyError> {
        self.journal_rail(rail)?;
        self.check_custody(holder, token)?;
        let reading = self.read();
        let (now, _) = self.stamp(&reading);
        let position = self
            .writer
            .cursor(rail, feed, position, now)
            .await
            .map_err(|e| custody_failure(&e))?;
        self.wrote();
        Ok(position)
    }

    /// The hash of the journal's record at `seq` 1, read from the journal (spec 1o section 3,
    /// `journal`).
    ///
    /// # Errors
    /// Fails if the writer cannot read the journal.
    pub async fn launch_hash(&mut self) -> Result<fbx_journal::RecordHash, CustodyError> {
        self.writer
            .launch_hash()
            .await
            .map_err(|e| CustodyError::Failed(e.to_string()))
    }

    /// Checks a custody lease and pauses the rail for `cause` in one service turn: the writer
    /// answers the cause's record while it is live and otherwise journals a `rail_paused` with a
    /// nonce of 128 random bits (spec 1o section 3, `rail_pause`).
    ///
    /// # Errors
    /// Refuses a rail outside the journal's, a stale lease or a failed write.
    pub async fn custody_rail_pause(
        &mut self,
        holder: u128,
        token: i64,
        rail: &str,
        cause: &str,
    ) -> Result<Position, CustodyError> {
        self.journal_rail(rail)?;
        self.check_custody(holder, token)?;
        let reading = self.read();
        let (now, _) = self.stamp(&reading);
        let nonce: u128 = rand::rng().random();
        let position = self
            .writer
            .rail_pause(rail, cause, nonce, now)
            .await
            .map_err(|e| custody_failure(&e))?;
        self.wrote();
        Ok(position)
    }

    /// Checks a custody lease and journals the rail's funding stop in one service turn (spec 1o
    /// section 3, `funding_stop`).
    ///
    /// # Errors
    /// Refuses a rail outside the journal's, a stale lease or a failed write.
    pub async fn custody_funding_stop(
        &mut self,
        holder: u128,
        token: i64,
        rail: &str,
        on: bool,
    ) -> Result<Position, CustodyError> {
        self.journal_rail(rail)?;
        self.check_custody(holder, token)?;
        let reading = self.read();
        let (now, _) = self.stamp(&reading);
        let position = self
            .writer
            .funding_stop(rail, on, now)
            .await
            .map_err(|e| custody_failure(&e))?;
        self.wrote();
        Ok(position)
    }

    /// Checks a custody lease and allocates the asset's cut in one service turn. The call writes
    /// no record.
    ///
    /// # Errors
    /// Refuses a stale lease or a failed writer.
    pub async fn custody_cut(
        &mut self,
        holder: u128,
        token: i64,
        asset: fbx_journal::Asset,
    ) -> Result<fbx_server::Cut, CustodyError> {
        self.check_custody_row(holder, token).await?;
        self.writer.cut(asset).map_err(|e| custody_failure(&e))
    }

    /// Checks a custody lease and writes a reconciliation in one service turn, answering its
    /// recorded difference and the record's journal time.
    ///
    /// # Errors
    /// Refuses a stale lease or a failed write.
    pub async fn custody_reconcile(
        &mut self,
        holder: u128,
        token: i64,
        asset: fbx_journal::Asset,
        cut: Position,
        reading: fbx_server::ChainReading,
    ) -> Result<(Position, i128, UtcMicros), CustodyError> {
        for height in &reading.heights {
            self.journal_rail(&height.rail)?;
        }
        self.check_custody(holder, token)?;
        let live = self.read();
        let (now, _) = self.stamp(&live);
        let position = self
            .writer
            .reconcile(asset, cut, reading, now)
            .await
            .map_err(|e| custody_failure(&e))?;
        self.wrote();
        let difference = self
            .writer
            .reconciliation_difference(asset, cut)
            .ok_or_else(|| {
                CustodyError::Failed("a reconciliation without its difference".to_owned())
            })?;
        Ok((position, difference, now))
    }

    /// Writes an operator's house address in one service turn.
    ///
    /// # Errors
    /// Refuses a rejected write or a failed writer.
    pub async fn house_address(
        &mut self,
        rail: &str,
        address: String,
    ) -> Result<Position, CustodyError> {
        self.journal_rail(rail)?;
        let reading = self.read();
        let (now, _) = self.stamp(&reading);
        let position = self
            .writer
            .house_address(rail, address, now)
            .await
            .map_err(|e| custody_failure(&e))?;
        self.wrote();
        Ok(position)
    }

    /// Writes an operator's suspense credit in one service turn.
    ///
    /// # Errors
    /// Refuses a rejected write or a failed writer.
    pub async fn suspense_credit(
        &mut self,
        identity: Identity,
        occurrence: u64,
        account: fbx_core::AccountId,
        operator: fbx_journal::OperatorKey,
        evidence: String,
    ) -> Result<Position, CustodyError> {
        let reading = self.read();
        let (now, _) = self.stamp(&reading);
        let position = self
            .writer
            .suspense_credited(identity, occurrence, account, operator, evidence, now)
            .await
            .map_err(|e| custody_failure(&e))?;
        self.wrote();
        Ok(position)
    }

    /// Writes the operators' house adjustment in one service turn.
    ///
    /// # Errors
    /// Refuses a rejected write or a failed writer.
    pub async fn house_adjust(&mut self, event: CustodyEvent) -> Result<Position, CustodyError> {
        let reading = self.read();
        let (now, _) = self.stamp(&reading);
        let position = self
            .writer
            .adjust_house(event, now)
            .await
            .map_err(|e| custody_failure(&e))?;
        self.wrote();
        Ok(position)
    }

    /// Writes an operator-signed pilot record in one service turn (plan 1zq).
    ///
    /// # Errors
    /// Refuses a rejected write or a failed writer.
    pub async fn pilot_record(&mut self, event: CustodyEvent) -> Result<Position, CustodyError> {
        let reading = self.read();
        let (now, _) = self.stamp(&reading);
        let position = self
            .writer
            .pilot_inventory(event, now)
            .await
            .map_err(|e| custody_failure(&e))?;
        self.wrote();
        Ok(position)
    }

    /// The journal an operator signs for: its launch hash, the generation records are written
    /// in now, whether it is mainnet, and its operator keys (plan 1zq, `identity`).
    ///
    /// # Errors
    /// Refuses a journal before record format 2 or a failed read of its launch.
    pub async fn operator_identity(&mut self) -> Result<serde_json::Value, CustodyError> {
        let operators = self
            .writer
            .custody_terms()
            .map(|t| t.operators().map(|k| k.to_string()))
            .ok_or_else(|| {
                CustodyError::Refused("no operators before record format 2".to_owned())
            })?;
        let launch = self
            .writer
            .launch_hash()
            .await
            .map_err(|e| custody_failure(&e))?;
        Ok(serde_json::json!({
            "launch_hash": launch.to_string(),
            "generation": format!("{:032x}", self.writer.head().generation().get()),
            "mainnet": self.writer.mainnet(),
            "operators": operators,
        }))
    }

    /// Writes the operators' limits change in one service turn.
    ///
    /// # Errors
    /// Refuses a rejected write or a failed writer.
    pub async fn limits_change(&mut self, event: CustodyEvent) -> Result<Position, CustodyError> {
        let reading = self.read();
        let (now, _) = self.stamp(&reading);
        let position = self
            .writer
            .change_limits(event, now)
            .await
            .map_err(|e| custody_failure(&e))?;
        self.wrote();
        Ok(position)
    }

    /// Does whatever is due now: the clock check, the times due (at most a thousand missed ones
    /// a step), a snapshot, the archive step and the lease.
    ///
    /// # Errors
    ///
    /// Fails if the writer fails and stops; a bucket that cannot be reached is not an error
    /// here, it becomes a records outage.
    pub async fn step(&mut self) -> Result<(), WriterError> {
        self.step_with_recovery_gate(true).await
    }

    pub(crate) async fn step_with_recovery_gate(&mut self, open: bool) -> Result<(), WriterError> {
        self.last_stamp = UtcMicros::new(0);
        self.prune_pending();
        let r = self.read();
        self.observe(&r);
        let (sealed, r) = if open {
            self.sample(&r, true).await?;
            let (sealed, r) = match self.seal(&r, true).await? {
                Progress::Done(now) => (true, now),
                Progress::Idle | Progress::Behind => (false, r),
            };
            self.snapshot(&r).await?;
            (sealed, r)
        } else {
            (false, r)
        };
        let due = self
            .last_archive
            .is_none_or(|at| r.mono.saturating_sub(at) >= ARCHIVE_EVERY);
        if (sealed || due) && !acknowledges(&self.writer, self.writer.head()) {
            if due {
                self.last_archive = Some(self.clock.monotonic());
            }
            self.archive().await?;
        }
        self.writer.keep_lease().await
    }

    /// Makes one request at the current time against the current reference.
    ///
    /// # Errors
    ///
    /// Refuses every request in a records outage, new orders and modifies while the clock is in
    /// a fault (read now, not at the last step), every request but a cancel or cancel-all while
    /// missed times are still being journaled, numbers the journal cannot hold, and anything once the writer has
    /// stopped. A scheduled time already passed is sealed first, so a request never joins a
    /// batch whose time has gone, and its outcome is put in the bucket at once; if that put
    /// outlasts the next scheduled time, the request waits for the next seal as `Opening` does; the reading taken
    /// after that seal then decides the request, so
    /// a fault or outage that began during it refuses the request and the price it cleared at is
    /// the reference. A faucet claim is for the UTC day of its record's time, whatever day it
    /// names.
    pub async fn handle(&mut self, request: Request) -> Result<Handled, Refusal> {
        self.handle_with_open_cap(request, None).await
    }

    pub(crate) async fn handle_with_open_cap(
        &mut self,
        request: Request,
        open_cap: Option<usize>,
    ) -> Result<Handled, Refusal> {
        let failed = |e: WriterError| Refusal::Failed(e.to_string());
        self.last_stamp = UtcMicros::new(0);
        let r = self.read();
        self.observe(&r);
        self.sample(&r, false).await.map_err(failed)?;
        if self.outage_at(r.mono) {
            return Err(Refusal::RecordsUnavailable);
        }
        if r.fault() && matches!(request, Request::Place(_) | Request::Modify { .. }) {
            return Err(Refusal::Clock);
        }
        let cancel = matches!(request, Request::Cancel { .. } | Request::CancelAll(_));
        let mut passed = false;
        let now = match self.seal(&r, false).await.map_err(failed)? {
            Progress::Done(now) => {
                if acknowledges(&self.writer, self.writer.head()) {
                    now
                } else {
                    self.archive().await.map_err(failed)?;
                    let fresh = self.read();
                    self.observe(&fresh);
                    self.sample(&fresh, false).await.map_err(failed)?;
                    passed = self
                        .wall_now(fresh.mono)
                        .zip(self.next_seal)
                        .is_some_and(|(due, next)| due >= next);
                    fresh
                }
            }
            Progress::Behind if !cancel => return Err(Refusal::Opening),
            Progress::Behind | Progress::Idle => r,
        };
        if self.outage_at(now.mono) {
            return Err(Refusal::RecordsUnavailable);
        }
        if now.fault() && matches!(request, Request::Place(_) | Request::Modify { .. }) {
            return Err(Refusal::Clock);
        }
        if passed && !cancel {
            return Err(Refusal::Opening);
        }
        let (at, _) = self.stamp(&now);
        let request = match request {
            Request::Faucet(account, _) => Request::Faucet(
                account,
                u32::try_from(fbx_server::utc_day(at)).unwrap_or(u32::MAX),
            ),
            other => other,
        };
        let reference = reference(self.writer.last_clear(), self.feed.latest(), at);
        match self
            .writer
            .handle_with_open_cap(request, at, reference, open_cap)
            .await
        {
            Ok(handled) => {
                self.wrote();
                Ok(handled)
            }
            Err(e) if e.is_input() => Err(Refusal::Invalid),
            Err(e) if e.is_refused() => Err(e.reason().map_or(Refusal::LedgerId, Refusal::Typed)),
            Err(e) => Err(failed(e)),
        }
    }

    /// Submits a withdrawal in the service task's serialized writer turn.
    ///
    /// # Errors
    /// Returns the writer's typed refusal or a service failure.
    pub async fn withdrawal(
        &mut self,
        account: fbx_core::AccountId,
        rail: &str,
        to: String,
        amount: u128,
        client_id: u64,
    ) -> Result<(Position, Position, bool), Refusal> {
        let failed = |e: WriterError| Refusal::Failed(e.to_string());
        self.last_stamp = UtcMicros::new(0);
        let reading = self.read();
        self.observe(&reading);
        self.sample(&reading, false).await.map_err(failed)?;
        if self.outage_at(reading.mono) {
            return Err(Refusal::RecordsUnavailable);
        }
        if reading.fault() {
            return Err(Refusal::Clock);
        }
        let mut passed = false;
        let now = match self.seal(&reading, false).await.map_err(failed)? {
            Progress::Done(now) => {
                if acknowledges(&self.writer, self.writer.head()) {
                    now
                } else {
                    self.archive().await.map_err(failed)?;
                    let fresh = self.read();
                    self.observe(&fresh);
                    self.sample(&fresh, false).await.map_err(failed)?;
                    passed = self
                        .wall_now(fresh.mono)
                        .zip(self.next_seal)
                        .is_some_and(|(due, next)| due >= next);
                    fresh
                }
            }
            Progress::Behind => return Err(Refusal::Opening),
            Progress::Idle => reading,
        };
        if self.outage_at(now.mono) {
            return Err(Refusal::RecordsUnavailable);
        }
        if now.fault() {
            return Err(Refusal::Clock);
        }
        if passed {
            return Err(Refusal::Opening);
        }
        let (at, _) = self.stamp(&now);
        let before = self.writer.head();
        match self
            .writer
            .request_withdrawal(account, rail, to, amount, client_id, at)
            .await
        {
            Ok(id) => {
                let head = self.writer.head();
                self.wrote();
                Ok((id, head, before != head))
            }
            Err(e) => match e.reason() {
                Some(reason) => Err(Refusal::Typed(reason)),
                None => Err(failed(e)),
            },
        }
    }

    /// Cancels a withdrawal in the service task's serialized writer turn.
    ///
    /// # Errors
    /// Returns the writer's typed refusal or a service failure.
    pub async fn cancel_withdrawal(
        &mut self,
        account: fbx_core::AccountId,
        id: u64,
    ) -> Result<(Position, Position, bool), Refusal> {
        let failed = |e: WriterError| Refusal::Failed(e.to_string());
        self.last_stamp = UtcMicros::new(0);
        let reading = self.read();
        self.observe(&reading);
        self.sample(&reading, false).await.map_err(failed)?;
        if self.outage_at(reading.mono) {
            return Err(Refusal::RecordsUnavailable);
        }
        if reading.fault() {
            return Err(Refusal::Clock);
        }
        let mut passed = false;
        let now = match self.seal(&reading, false).await.map_err(failed)? {
            Progress::Done(now) => {
                if acknowledges(&self.writer, self.writer.head()) {
                    now
                } else {
                    self.archive().await.map_err(failed)?;
                    let fresh = self.read();
                    self.observe(&fresh);
                    self.sample(&fresh, false).await.map_err(failed)?;
                    passed = self
                        .wall_now(fresh.mono)
                        .zip(self.next_seal)
                        .is_some_and(|(due, next)| due >= next);
                    fresh
                }
            }
            Progress::Behind => return Err(Refusal::Opening),
            Progress::Idle => reading,
        };
        if self.outage_at(now.mono) {
            return Err(Refusal::RecordsUnavailable);
        }
        if now.fault() {
            return Err(Refusal::Clock);
        }
        if passed {
            return Err(Refusal::Opening);
        }
        let (at, _) = self.stamp(&now);
        let before = self.writer.head();
        match self.writer.cancel_withdrawal(account, id, at).await {
            Ok(id) => {
                let head = self.writer.head();
                self.wrote();
                Ok((id, head, before != head))
            }
            Err(e) => match e.reason() {
                Some(reason) => Err(Refusal::Typed(reason)),
                None => Err(failed(e)),
            },
        }
    }

    /// Journals a production key creation and returns its first position.
    ///
    /// # Errors
    /// Fails if the writer refuses the creation or stops.
    pub async fn create_key(
        &mut self,
        creation: crate::keys::PendingCreation,
    ) -> Result<Position, WriterError> {
        let reading = self.read();
        let (now, _) = self.stamp(&reading);
        let position = self
            .writer
            .create_key(
                creation.account,
                creation.id,
                creation.operation_id,
                creation.permissions,
                creation.ranges,
                now,
            )
            .await?;
        self.wrote();
        Ok(position)
    }

    /// Journals a revocation, returning a position that includes it.
    ///
    /// # Errors
    /// Fails if the writer refuses the revocation or stops.
    pub async fn revoke_key(
        &mut self,
        account: fbx_core::AccountId,
        id: [u8; 16],
    ) -> Result<Position, WriterError> {
        let reading = self.read();
        let (now, _) = self.stamp(&reading);
        match self.writer.revoke_key(account, id, now).await {
            Ok(position) => {
                self.wrote();
                Ok(position)
            }
            Err(error) if error.to_string() == "refused: a second key revocation" => {
                Ok(self.writer.head())
            }
            Err(error) => Err(error),
        }
    }

    /// Journals a scope change.
    ///
    /// # Errors
    /// Fails if the writer refuses the change.
    pub async fn change_key_scopes(
        &mut self,
        change: crate::keys::PendingChange,
    ) -> Result<Position, WriterError> {
        let reading = self.read();
        let (now, _) = self.stamp(&reading);
        let position = self
            .writer
            .change_key_scopes(
                change.account,
                change.id,
                change.permissions,
                change.ranges,
                now,
            )
            .await?;
        self.wrote();
        Ok(position)
    }

    /// The next scheduled time to seal or skip, once the clock has placed the schedule.
    #[must_use]
    pub fn next_seal(&self) -> Option<UtcMicros> {
        self.next_seal.map(UtcMicros::new)
    }

    /// The trusted wall time now, if the clock has been trusted since the start.
    #[must_use]
    pub fn trusted_now(&self) -> Option<UtcMicros> {
        self.wall_now(self.clock.monotonic()).map(UtcMicros::new)
    }

    /// Whether scheduled times passed while the writer could not seal them are still being
    /// journaled, so a request other than a cancel is refused `Opening` (plan 1zg, `resuming`).
    #[must_use]
    pub fn behind(&self) -> bool {
        let interval = interval_micros(self.config);
        self.wall_now(self.clock.monotonic())
            .zip(self.next_seal)
            .is_some_and(|(due, next)| next < last_multiple(due, interval))
    }

    /// Whether the bucket has acknowledged `position`, so an answer that reflects it may go out
    /// (spec 1 Records 3).
    #[must_use]
    pub fn is_acknowledged(&self, position: Position) -> bool {
        self.writer.lease_valid() && acknowledges(&self.writer, position)
    }

    /// Whether records are out: the oldest record not in the bucket is more than 5 seconds old
    /// by the monotonic clock.
    #[must_use]
    pub fn outage(&self) -> bool {
        self.outage_at(self.clock.monotonic())
    }

    /// Whether the clock is in a fault now, as the service's own readings judge it: a clock
    /// that reports a time no record can hold is in a fault, whatever its health says.
    #[must_use]
    pub fn clock_fault(&self) -> bool {
        self.read().fault()
    }

    /// The reference price now (spec 1 rule 3). While the clock is in a fault, "now" is the
    /// time the service places from its last trusted reading, not the faulty clock's; with no
    /// trusted reading there is none.
    #[must_use]
    pub fn reference(&self) -> Option<Price> {
        self.reference_at().map(|(price, _)| price)
    }

    /// The reference price now, as [`Self::reference`] finds it, with the time it is from.
    #[must_use]
    pub fn reference_at(&self) -> Option<(Price, UtcMicros)> {
        self.reference_from(self.writer.last_clear())
    }

    /// The reference price now as the public may see it (spec 1 rule 13, plan 1zj section
    /// 4.1): [`Self::reference_at`]'s rule over the newest clear whose outcome is public, in the
    /// bucket and with no outcome at or before it waiting for its `segment_confirmed`, else the
    /// feed. While a newer clear waits, the engine's reference can differ from this one.
    #[must_use]
    pub fn public_reference_at(&self) -> Option<(Price, UtcMicros)> {
        let clear = self
            .clears
            .iter()
            .rev()
            .find(|(at, _)| public(&self.writer, *at))
            .map(|(_, clear)| *clear);
        self.reference_from(clear)
    }

    /// The feed's latest quote as the feed holds it, fresh or not, whether or not a clear is the
    /// reference (plan 1zl E2); `/v1/markets` judges it by spec 1 rule 3 when it answers.
    #[must_use]
    pub fn outside_quote(&self) -> Option<crate::feed::Quote> {
        self.feed.latest()
    }

    /// The service clock's wall time with whether it is in a fault, read each time the answer is
    /// called, so `/v1/markets` judges the outside quote when it answers (plan 1zl E2).
    pub(crate) fn wall(&self) -> crate::http::Wall {
        let clock = Arc::clone(&self.clock);
        Arc::new(move || {
            let (now, health) = clock.reading();
            (now, health.is_fault())
        })
    }

    fn reference_from(&self, clear: Option<(Price, UtcMicros)>) -> Option<(Price, UtcMicros)> {
        let r = self.read();
        let now = if r.fault() {
            UtcMicros::new(self.wall_now(r.mono)?)
        } else {
            r.wall
        };
        crate::reference::reference_at(clear, self.feed.latest(), now)
    }

    /// The custody service's price now (spec 1o section 3, `reference_price`): the highest
    /// exchange price at most 5 minutes old, with its age. While the clock is in a fault there
    /// is none.
    #[must_use]
    pub fn custody_price(&self) -> Option<(Price, Duration)> {
        let r = self.read();
        if r.fault() {
            return None;
        }
        custody_price(self.writer.last_clear(), self.feed.latest(), r.wall)
    }

    /// The last archive and snapshot failures.
    #[must_use]
    pub fn status(&self) -> Status {
        self.status.clone()
    }

    /// Sends each status line to `report` instead of stderr: a failing archive or snapshot once
    /// when it starts failing or its error changes, with the error, and once when it works again
    /// (spec 1n).
    pub fn set_report(&mut self, report: impl Fn(&str) + Send + Sync + 'static) {
        self.report = Report(Arc::new(report));
    }

    /// Checks that `rail` is one of the journal's rails: a request names only those (record
    /// format 2, section 4, "Rail id"; spec 1o section 3, "Shape"). A journal with no rails, a
    /// format-1 one or a format-2 one whose `rails` is empty (the local faucet journal), has no
    /// rail to hold a request to: there the writer refuses a record write, `pending` stores its
    /// report, and a read answers nothing.
    ///
    /// # Errors
    /// A rail outside a journal's rails is malformed.
    pub fn journal_rail(&self, rail: &str) -> Result<(), CustodyError> {
        let rails = self.writer.custody_rails();
        if rails.is_empty() || rails.iter().any(|r| r.id == rail) {
            Ok(())
        } else {
            Err(CustodyError::Malformed)
        }
    }

    /// As [`Writer::note_walk`]: records a page of the background archive walk under the
    /// lease, and stops the writer on a breach (plan 1j section 4.2).
    ///
    /// # Errors
    ///
    /// As [`Writer::note_walk`].
    pub async fn note_walk(&mut self, page: &fbx_io::WalkPage) -> Result<(), WriterError> {
        self.writer.note_walk(page).await
    }

    /// As [`Writer::note_cached_walk`], observes a page already covered by the reporting mark.
    ///
    /// # Errors
    ///
    /// As [`Writer::note_cached_walk`].
    pub fn note_cached_walk(&mut self, page: &fbx_io::WalkPage) -> Result<(), WriterError> {
        self.writer.note_cached_walk(page)
    }

    /// The writer.
    #[must_use]
    pub const fn writer(&self) -> &Writer {
        &self.writer
    }

    /// Gives the writer's lease back on a clean stop, so the next writer starts at once (spec 1s
    /// section 1).
    ///
    /// # Errors
    ///
    /// As [`Writer::release`]: a stopped writer keeps its lease until it lapses.
    pub async fn release(self) -> Result<(), WriterError> {
        self.writer.release().await
    }

    #[cfg(feature = "test-util")]
    pub(crate) fn replace_writer_for_test(&mut self, mut writer: Writer) {
        let clock = Arc::clone(&self.clock);
        writer.set_stamp(move || {
            let (now, health) = clock.reading();
            health.synced.then_some((now, health.error_ns))
        });
        self.writer = writer;
    }

    pub(crate) fn configure_backup(&mut self, bucket: String) {
        self.backup = Some(crate::VerifiedRun::new(bucket));
        self.primary_backup = false;
    }

    pub(crate) fn configure_primary(&mut self) {
        self.backup = None;
        self.primary_backup = true;
    }

    pub(crate) fn configure(&mut self, source: BackupSource) {
        match source {
            BackupSource::None => {}
            BackupSource::Primary => self.configure_primary(),
            BackupSource::Verifier(bucket) => self.configure_backup(bucket),
        }
    }

    pub(crate) fn verified_run(
        &mut self,
        position: crate::BackupPosition,
        hash: Option<fbx_journal::RecordHash>,
    ) -> bool {
        let active = self.writer.head().generation();
        let reading = self.read();
        let now = (!reading.fault()).then_some(reading.wall);
        self.backup
            .as_mut()
            .is_some_and(|holder| holder.accept(position, active, now, |_| hash))
    }

    pub(crate) fn publish_verified_run(
        &mut self,
        position: crate::BackupPosition,
        hash: Option<fbx_journal::RecordHash>,
    ) -> Result<(), CustodyError> {
        let active = self.writer.head().generation();
        let reading = self.read();
        if reading.fault() {
            return Err(CustodyError::Failed("the clock is not trusted".to_owned()));
        }
        let Some(holder) = self.backup.as_mut() else {
            return Err(CustodyError::Failed(
                "no verifier position source".to_owned(),
            ));
        };
        if holder.accept(position, active, Some(reading.wall), |_| hash) {
            Ok(())
        } else {
            Err(CustodyError::Refused("checkpoint".to_owned()))
        }
    }

    pub(crate) fn verified_run_position(&mut self) -> Result<crate::BackupPosition, CustodyError> {
        let active = self.writer.head().generation();
        let reading = self.read();
        let Some(now) = (!reading.fault()).then_some(reading.wall) else {
            return Err(CustodyError::Clock);
        };
        if self.primary_backup {
            let checkpoint = self
                .writer
                .acknowledged()
                .filter(|checkpoint| checkpoint.position.generation() == active)
                .ok_or(CustodyError::Backup)?;
            return Ok(crate::BackupPosition {
                bucket: self.writer.bucket().to_owned(),
                checkpoint,
                verified_at: now,
            });
        }
        let Some(holder) = self.backup.as_mut() else {
            return Err(CustodyError::Backup);
        };
        let held = holder
            .position(active)
            .cloned()
            .ok_or(CustodyError::Backup)?;
        if holder.inside(held.checkpoint.position, active, Some(now)) {
            Ok(held)
        } else {
            Err(CustodyError::Backup)
        }
    }

    /// Reads one bounded page of the active chain's segment definitions (spec 1n section 3).
    ///
    /// # Errors
    ///
    /// [`CustodyError::Generation`] if `generation` is not the active one,
    /// [`CustodyError::Malformed`] for a cursor, bound or limit the chain does not allow, and
    /// [`CustodyError::Failed`] if the journal cannot answer.
    pub async fn segment_definitions(
        &mut self,
        generation: Option<Generation>,
        after: u64,
        through: Option<u64>,
        limit: i64,
    ) -> Result<fbx_io::SegmentDefinitions, CustodyError> {
        self.writer
            .segment_definitions(generation, after, through, limit)
            .await
            .map_err(|error| {
                if error.is_generation_changed() {
                    CustodyError::Generation
                } else if error.is_invalid() {
                    CustodyError::Malformed
                } else {
                    CustodyError::Failed(error.to_string())
                }
            })
    }

    pub(crate) fn address_inside(&mut self, position: Position) -> bool {
        let active = self.writer.head().generation();
        let reading = self.read();
        let now = (!reading.fault()).then_some(reading.wall);
        if self.primary_backup {
            return now.is_some()
                && self.writer.acknowledged().is_some_and(|checkpoint| {
                    checkpoint.position.generation() == active
                        && position.seq() <= checkpoint.position.seq()
                });
        }
        self.backup
            .as_mut()
            .is_some_and(|holder| holder.inside(position, active, now))
    }

    pub(crate) fn request_address(
        &mut self,
        account: fbx_core::AccountId,
        rail: &str,
    ) -> Result<fbx_server::AddressAsk, WriterError> {
        self.writer.request_address(account, rail)
    }

    /// The settings.
    #[must_use]
    pub const fn config(&self) -> ServiceConfig {
        self.config
    }

    /// The time a record gets from `r`: the reading's own time, or the last stamp if the clock
    /// went back, so times never fall. Returns that time with the health of the reading it came
    /// from, whose error an outcome records (Records 7).
    fn stamp(&mut self, r: &Reading) -> (UtcMicros, ClockHealth) {
        if r.wall >= self.last_stamp {
            self.last_stamp = r.wall;
            self.last_stamp_health = r.health;
        }
        (self.last_stamp, self.last_stamp_health)
    }

    fn read(&self) -> Reading {
        let (wall, health) = self.clock.reading();
        let mono = self.clock.monotonic();
        if wall.get() <= MAX_JSON_INT {
            return Reading { wall, mono, health };
        }
        let placed = self
            .wall_now(mono)
            .unwrap_or(MAX_JSON_INT)
            .min(MAX_JSON_INT);
        Reading {
            wall: UtcMicros::new(placed),
            mono,
            health: ClockHealth {
                synced: false,
                ..health
            },
        }
    }

    fn outage_at(&self, mono: Duration) -> bool {
        self.inherited.is_some()
            || self
                .unarchived
                .front()
                .is_some_and(|(_, since)| mono.saturating_sub(*since) > OUTAGE_AFTER)
    }

    fn outage_start(&self, since: Duration) -> i128 {
        if self.inherited.is_some() {
            return micros_i(self.started);
        }
        micros_i(since)
            .saturating_add(micros_i(OUTAGE_AFTER))
            .saturating_add(1)
    }

    fn observe(&mut self, r: &Reading) {
        let fault = r.fault();
        let since = micros_i(self.observed);
        let now = micros_i(r.mono);
        self.track(SkipReason::Clock, fault, since, now);
        let outage_from = self
            .unarchived
            .front()
            .map_or(since, |(_, at)| self.outage_start(*at));
        let outage = self.outage_at(r.mono);
        self.track(SkipReason::Records, outage, outage_from, now);
        self.prune();
        if !fault {
            if self.trusted.is_none() {
                let running = micros_u(r.mono.saturating_sub(self.started));
                let started_at = r.wall.get().saturating_sub(running);
                let interval = interval_micros(self.config);
                let first = ceil_multiple(started_at, interval);
                let ahead = self.next_seal.is_some_and(|next| next > first)
                    && matches!(self.writer.resume(), Resume::Launched(_));
                if self.next_seal.is_none() || ahead {
                    self.next_seal = Some(first);
                }
                self.next_snapshot = Some(ceil_multiple(started_at, snapshot_every()));
            }
            self.trusted = Some((r.wall.get(), r.mono));
        }
        self.observed = r.mono;
    }

    fn track(&mut self, reason: SkipReason, on: bool, from: i128, now: i128) {
        let open = self
            .spans
            .iter_mut()
            .rev()
            .find(|s| s.reason == reason && s.to.is_none());
        match (on, open) {
            (true, None) => self.spans.push(Span {
                reason,
                from,
                to: None,
            }),
            (false, Some(span)) => span.to = Some(now),
            _ => {}
        }
    }

    fn wall_now(&self, mono: Duration) -> Option<u64> {
        self.trusted
            .map(|(wall, at)| wall.saturating_add(micros_u(mono.saturating_sub(at))))
    }

    fn mono_of(&self, wall: u64) -> i128 {
        self.trusted.map_or(i128::MIN, |(w, at)| {
            micros_i(at)
                .saturating_add(i128::from(wall))
                .saturating_sub(i128::from(w))
        })
    }

    fn reason(&self, wall: u64) -> SkipReason {
        let at = self.mono_of(wall);
        if at < micros_i(self.started) {
            return SkipReason::Restart;
        }
        [SkipReason::Clock, SkipReason::Records]
            .into_iter()
            .find(|reason| {
                self.spans
                    .iter()
                    .any(|s| s.reason == *reason && s.holds(at))
            })
            .unwrap_or(SkipReason::Late)
    }

    async fn sample(&mut self, r: &Reading, on_schedule: bool) -> Result<(), WriterError> {
        let fault = r.fault();
        let changed = self.fault != Some(fault);
        let due = on_schedule && self.next_sample.is_none_or(|at| r.mono >= at);
        self.fault = Some(fault);
        if changed || due {
            let limit = i64::try_from(MAX_JSON_INT).unwrap_or(i64::MAX);
            let (at, _) = self.stamp(r);
            self.writer
                .clock_sample(
                    at,
                    r.health.offset_ns.clamp(limit.saturating_neg(), limit),
                    r.health.error_ns.min(MAX_JSON_INT),
                )
                .await?;
            self.wrote();
            self.next_sample = r.mono.checked_add(SAMPLE_EVERY);
        }
        Ok(())
    }

    async fn seal(&mut self, r: &Reading, catch_up: bool) -> Result<Progress, WriterError> {
        let interval = interval_micros(self.config);
        let (Some(due), Some(mut next)) = (self.wall_now(r.mono), self.next_seal) else {
            return Ok(Progress::Idle);
        };
        if due < next {
            return Ok(Progress::Idle);
        }
        let latest = last_multiple(due, interval);
        let mut wrote = false;
        if next < latest {
            if !catch_up {
                return Ok(Progress::Behind);
            }
            wrote = true;
            let mut batch: Vec<UtcMicros> = Vec::new();
            let mut reason = self.reason(next);
            let mut done = 0;
            while next < latest && done < SKIPS_PER_STEP {
                let this = self.reason(next);
                if this != reason && !batch.is_empty() {
                    self.skip(r, &batch, reason).await?;
                    batch.clear();
                }
                reason = this;
                batch.push(UtcMicros::new(next));
                next = next.saturating_add(interval);
                done = done.saturating_add(1);
            }
            if !batch.is_empty() {
                self.skip(r, &batch, reason).await?;
            }
            self.next_seal = Some(next);
            if next < latest {
                return Ok(Progress::Behind);
            }
        }
        let scheduled = UtcMicros::new(latest);
        let fell = self.reason(latest);
        self.writer.check_lease().await?;
        let checked = self.clock.check().await;
        let now = if wrote || checked {
            let fresh = self.read();
            self.observe(&fresh);
            self.sample(&fresh, false).await?;
            fresh
        } else {
            *r
        };
        let skip = if fell != SkipReason::Late {
            Some(fell)
        } else if now.fault() {
            Some(SkipReason::Clock)
        } else if self.outage_at(now.mono) {
            Some(SkipReason::Records)
        } else {
            None
        };
        let mut newest = now;
        if let Some(reason) = skip {
            self.skip(&now, &[scheduled], reason).await?;
        } else {
            let (sealed_at, _) = self.stamp(&now);
            let frozen = reference(self.writer.last_clear(), self.feed.latest(), sealed_at);
            self.writer.seal(scheduled, sealed_at, frozen).await?;
            let after = self.read();
            self.observe(&after);
            self.sample(&after, false).await?;
            let (executed, stamped_by) = self.stamp(&after);
            let before = self.writer.last_clear();
            let settled = self
                .writer
                .outcome(executed, stamped_by.outcome_error_ns())
                .await?;
            if let Some(clear) = self.writer.last_clear().filter(|c| Some(*c) != before) {
                self.clears.push_back((settled.outcome, clear));
                while self
                    .clears
                    .get(1)
                    .is_some_and(|(at, _)| public(&self.writer, *at))
                {
                    self.clears.pop_front();
                }
            }
            self.wrote();
            newest = after;
        }
        self.next_seal = Some(latest.saturating_add(interval));
        self.prune();
        Ok(Progress::Done(newest))
    }

    async fn skip(
        &mut self,
        now: &Reading,
        scheduled: &[UtcMicros],
        reason: SkipReason,
    ) -> Result<(), WriterError> {
        let (at, _) = self.stamp(now);
        self.writer.seals_skipped(at, scheduled, reason).await?;
        self.wrote();
        Ok(())
    }

    fn prune(&mut self) {
        let Some(next) = self.next_seal else {
            return;
        };
        let from = self.mono_of(next);
        self.spans.retain(|s| s.to.is_none_or(|to| to > from));
    }

    async fn snapshot(&mut self, r: &Reading) -> Result<(), WriterError> {
        let waiting = self.snapshot_retry.is_some_and(|at| r.mono < at);
        let (Some(now), Some(next)) = (self.wall_now(r.mono), self.next_snapshot) else {
            return Ok(());
        };
        if now < next || r.fault() || self.outage_at(r.mono) || waiting {
            return Ok(());
        }
        let (at, _) = self.stamp(r);
        match self.writer.snapshot(at).await {
            Ok(_) => {
                self.wrote();
                self.note_snapshot(None);
                self.snapshot_retry = None;
                self.next_snapshot = Some(next_multiple(now, snapshot_every()));
                Ok(())
            }
            Err(e) if self.writer.is_stopped() => Err(e),
            Err(e) => {
                self.note_snapshot(Some(e.to_string()));
                self.snapshot_retry = r.mono.checked_add(SNAPSHOT_RETRY);
                Ok(())
            }
        }
    }

    async fn archive(&mut self) -> Result<(), WriterError> {
        let mut acks = Vec::new();
        let clock = &self.clock;
        let result = self
            .writer
            .archive_noting(|seq| acks.push((seq, clock.monotonic())))
            .await;
        for (seq, at) in acks {
            self.outage_during_archive(Some(at));
            self.archived(seq);
        }
        self.archived(self.writer.acknowledged().map_or(0, |c| c.position.seq()));
        self.outage_during_archive(None);
        match result {
            Err(e) if self.writer.is_stopped() => Err(e),
            Err(e) => {
                self.note_archive(Some(e.to_string()));
                Ok(())
            }
            Ok(_) => {
                self.note_archive(None);
                Ok(())
            }
        }
    }

    fn note_archive(&mut self, now: Option<String>) {
        report_change(
            &*self.report.0,
            "archive",
            self.status.archive_error.as_deref(),
            now.as_deref(),
        );
        self.status.archive_error = now;
    }

    fn note_snapshot(&mut self, now: Option<String>) {
        report_change(
            &*self.report.0,
            "snapshot",
            self.status.snapshot_error.as_deref(),
            now.as_deref(),
        );
        self.status.snapshot_error = now;
    }

    fn archived(&mut self, done: u64) {
        while self.unarchived.front().is_some_and(|(seq, _)| *seq <= done) {
            self.unarchived.pop_front();
        }
        if self.inherited.is_some_and(|seq| seq <= done) {
            self.inherited = None;
        }
    }

    fn outage_during_archive(&mut self, acked_at: Option<Duration>) {
        let mono = acked_at.unwrap_or_else(|| self.clock.monotonic());
        let Some(from) = self
            .unarchived
            .front()
            .map(|(_, since)| self.outage_start(*since))
        else {
            return;
        };
        if from > micros_i(mono) {
            return;
        }
        let to = match acked_at {
            Some(at) => Some(micros_i(at)),
            None => (!self.outage_at(mono)).then(|| micros_i(mono)),
        };
        let open = self
            .spans
            .iter_mut()
            .rev()
            .find(|s| s.reason == SkipReason::Records && s.to.is_none());
        match open {
            Some(span) => {
                span.from = span.from.min(from);
                span.to = to;
            }
            None => self.spans.push(Span {
                reason: SkipReason::Records,
                from,
                to,
            }),
        }
    }

    fn wrote(&mut self) {
        let head = self.writer.head().seq();
        if !acknowledges(&self.writer, self.writer.head())
            && self.unarchived.back().is_none_or(|(seq, _)| *seq < head)
        {
            self.unarchived.push_back((head, self.clock.monotonic()));
        }
    }
}

fn acknowledges(writer: &Writer, position: Position) -> bool {
    writer
        .acknowledged()
        .is_some_and(|c| c.position.seq() >= position.seq())
}

/// Whether the outcome at `outcome` is public (spec 1 Records 3 and rule 13; record format 2,
/// section 2): the bucket has it, and no outcome at or before it waits for a confirmation.
fn public(writer: &Writer, outcome: Position) -> bool {
    public_at(
        writer.acknowledged().map(|c| c.position.seq()),
        writer.confirmed().1,
        outcome,
    )
}

/// [`public`] from the last acknowledged sequence number and the oldest outcome waiting for a
/// confirmation.
fn public_at(acknowledged: Option<u64>, waiting: Option<Position>, outcome: Position) -> bool {
    acknowledged.is_some_and(|seq| seq >= outcome.seq())
        && waiting.is_none_or(|waiting| waiting.seq() > outcome.seq())
}

fn interval_micros(config: ServiceConfig) -> u64 {
    let micros = u64::try_from(config.seal_interval.as_micros()).expect("a seal interval in range");
    assert!(micros > 0, "a seal interval above zero");
    micros
}

fn snapshot_every() -> u64 {
    micros_u(fbx_budget::SNAPSHOT_EVERY)
}

fn micros_u(d: Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

fn micros_i(d: Duration) -> i128 {
    i128::try_from(d.as_micros()).unwrap_or(i128::MAX)
}

fn last_multiple(now: u64, every: u64) -> u64 {
    now.saturating_sub(now.checked_rem(every).unwrap_or(0))
}

fn next_multiple(now: u64, every: u64) -> u64 {
    last_multiple(now, every).saturating_add(every)
}

fn ceil_multiple(now: u64, every: u64) -> u64 {
    now.checked_next_multiple_of(every).unwrap_or(u64::MAX)
}
