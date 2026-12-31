use std::collections::BTreeSet;
use std::time::Duration;

use fbx_core::AccountId;
use fbx_journal::{
    Body, Checkpoint, Generation, Position, Record, RecordFormat, RecordHash, Segment, SegmentKey,
    UtcMicros,
};
use tokio_postgres::{Client, GenericClient, NoTls};

use fbx_budget::Op;
use tokio::time::Instant;

use crate::Schema;
use crate::error::IoError;
use crate::rebuild::Built;
use crate::trace::{Event, Trace};

fn append_statement(records: &[Record]) -> Result<&'static str, IoError> {
    let format_3 = |record: &Record| record.format == RecordFormat::Three;
    if records.first().is_some_and(format_3) {
        if !records.iter().all(format_3) {
            return Err(IoError::invalid(
                "an append cannot mix format 3 with earlier formats",
            ));
        }
        Ok("SELECT public.fbx_append_format_3_s1($1, $2)")
    } else if records.iter().any(format_3) {
        Err(IoError::invalid(
            "an append cannot mix format 3 with earlier formats",
        ))
    } else {
        Ok("SELECT fbx_append($1, $2)")
    }
}

mod embedded {
    refinery::embed_migrations!("migrations");
}

/// The writer role's default bound on every transaction (spec 1 Records 3), as `PostgreSQL`
/// reads it, set at install.
///
/// It keeps a stalled old writer from holding up a takeover for long. A session can lower or
/// lift its own default, so a takeover also ends any writer session that holds the lease row
/// for more than [`BLOCKER_GRACE`].
fn transaction_timeout() -> String {
    interval(fbx_budget::WRITER_TRANSACTION_BOUND)
}

fn interval(d: Duration) -> String {
    format!("{}ms", d.as_millis())
}

pub use fbx_budget::BLOCKER_GRACE;

pub(crate) async fn bounded<T>(
    bound: Duration,
    work: impl Future<Output = Result<T, IoError>>,
) -> Result<T, IoError> {
    tokio::time::timeout(bound, work)
        .await
        .unwrap_or_else(|_e| Err(IoError::unanswered(bound)))
}

/// Runs `work` until `deadline`, one step of a call whose whole `bound` started earlier: past the
/// deadline it fails as the whole call gave no answer in `bound`.
async fn bounded_until<T>(
    deadline: tokio::time::Instant,
    bound: Duration,
    work: impl Future<Output = Result<T, IoError>>,
) -> Result<T, IoError> {
    tokio::time::timeout_at(deadline, work)
        .await
        .unwrap_or_else(|_e| Err(IoError::unanswered(bound)))
}

/// The journal database's three time bounds, given to [`JournalDb`] once at connect (spec 1s
/// section 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JournalBounds {
    /// The client's bound on each statement: past it, the call fails with no answer.
    pub statement: Duration,
    /// The server's bound on each writer transaction once the lease is taken, and the age past
    /// which a takeover ends a writer session that blocks it.
    pub transaction: Duration,
    /// The server's bound on the one transaction that takes the lease.
    pub acquire: Duration,
}

impl JournalBounds {
    /// The bounds production runs on, the one place their values are set.
    pub const PRODUCTION: Self = Self {
        statement: fbx_budget::STATEMENT_BOUND,
        transaction: fbx_budget::WRITER_TRANSACTION_BOUND,
        acquire: fbx_budget::LEASE_ACQUIRE_BOUND,
    };

    /// Bounds no test of other behaviour reaches: the statement bound is the longest lease, and
    /// the transaction and acquire bounds half of it.
    #[cfg(feature = "test-util")]
    #[must_use]
    pub const fn patient() -> Self {
        const HALF: Duration = match fbx_budget::MAX_LEASE.checked_div(2) {
            Some(half) => half,
            None => panic!("the longest lease halves"),
        };
        Self {
            statement: fbx_budget::MAX_LEASE,
            transaction: HALF,
            acquire: HALF,
        }
    }

    fn check(&self) -> Result<(), IoError> {
        let all = [self.statement, self.transaction, self.acquire];
        if all.iter().any(|bound| bound.as_millis() < 1) {
            return Err(IoError::invalid("a journal bound under 1 ms"));
        }
        if all.iter().any(|bound| *bound > fbx_budget::MAX_LEASE) {
            return Err(IoError::invalid("a journal bound above the longest lease"));
        }
        if self.transaction >= self.statement {
            return Err(IoError::invalid(
                "the transaction bound must be under the statement bound",
            ));
        }
        Ok(())
    }
}

/// The comment install puts on the writer role it makes, so a later install knows the role.
const INSTALL_MARK: &str = "made by fbx install as the journal's writer role";

/// Creates or updates the schema and the writer role in the database `admin` is connected to.
///
/// The role may only read journal and segment rows and call the journal's functions, which
/// check the lease and the chain inside the database; it cannot write any table itself.
/// Names are quoted, so any database or role name works. Every run applies the migrations not
/// yet applied. A role install made before (its comment is `INSTALL_MARK`) gets the password, the
/// statement bound and the grants again, so a run after a password change applies it; any other
/// role of that name is refused, as it may hold more, before any migration runs. The role, its
/// comment and its grants are one statement batch, so they commit together or not at all. A
/// journal the next release migrated is taken as it is (plan 1zn): answers how its schema stands.
///
/// # Errors
///
/// Fails if a statement or migration fails, the migration history holds a changed or missing
/// migration this release knows ([`crate::schema_against`]), or the role exists and install did
/// not make it.
pub async fn install(admin: &mut Client, role: &str, password: &str) -> Result<Schema, IoError> {
    let existing = admin
        .query_opt(
            "SELECT shobj_description(oid, 'pg_authid') FROM pg_roles WHERE rolname = $1",
            &[&role],
        )
        .await?;
    let make = match existing {
        None => "CREATE",
        Some(row) if row.get::<_, Option<String>>(0).as_deref() == Some(INSTALL_MARK) => "ALTER",
        Some(_) => {
            return Err(IoError::invalid(
                "the writer role already exists and install did not make it; install makes its \
                 own, so it holds nothing else",
            ));
        }
    };
    let schema = crate::migrate(admin, embedded::migrations::runner())
        .await
        .map_err(IoError::migration)?;
    let row = admin
        .query_one(
            "SELECT format('%s ROLE %I LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT \
                            NOREPLICATION NOBYPASSRLS PASSWORD %L', $4::text, $1::text, $2::text),
                    format('COMMENT ON ROLE %I IS %L', $1::text, $5::text),
                    format('ALTER ROLE %I SET transaction_timeout = %L', $1::text, $3::text),
                    format('GRANT CONNECT ON DATABASE %I TO %I', current_database(), $1::text),
                    format('GRANT SELECT ON public.journal, public.segment, public.archive_walk, \
                            public.definition_attempt TO %I', $1::text),
                    format('GRANT EXECUTE ON FUNCTION public.fbx_acquire(text, bigint), \
                            public.fbx_renew(bigint, bigint), public.fbx_release(bigint), \
                            public.fbx_append(bigint, text[]), \
                            public.fbx_define_segment(bigint, bigint, bigint), \
                            public.fbx_custody_lease(bigint, uuid, boolean), \
                            public.fbx_note_walk(bigint, bigint, bytea, bigint, bytea, text), \
                            public.fbx_latch_archive_breach(bigint, bigint, bytea, text), \
                            public.fbx_note_definition_attempt(bigint, bigint, bigint) TO %I', $1::text)",
            &[
                &role,
                &password,
                &transaction_timeout(),
                &make,
                &INSTALL_MARK,
            ],
        )
        .await?;
    let statements: Vec<String> = (0..row.len()).map(|i| row.get(i)).collect();
    admin.batch_execute(&statements.join("; ")).await?;
    Ok(schema)
}

/// How [`JournalDb::define_segment`] fails for a test, so an uncertain reply can be injected.
#[cfg(feature = "test-util")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DefinitionFault {
    /// Rebuild the segment, then fail before the definition is sent: no row is written.
    BeforeCommit,
    /// Append these records, rebuild the segment, then fail before the definition is sent: the
    /// head moves while the definition is timed out, and no row is written.
    BeforeCommitAfterAppending(Vec<Record>),
    /// Fail the next this many definitions this way, so a range is retried before it is halved.
    BeforeCommitFor(u32),
    /// Every definition of more than this many records rebuilds its segment, waits out the
    /// statement bound and fails unanswered with no row written, as a rebuild too slow for the
    /// host would; a range this size or smaller is defined as usual. It stays set.
    OutlastsTheBoundAbove(u64),
    /// Every definition of more than this many records runs a query that outlasts the session's
    /// `transaction_timeout`, so the server ends the session, as a range-dependent query too slow
    /// for the host would; a range this size or smaller is defined as usual. It stays set.
    ServerEndsAbove(u64),
    /// Stop before the definition is sent, after the archiver noted the attempt, as a crash, a
    /// lost reply to the note or a takeover right after it would: no row is written and the
    /// failure is not uncertain, so the archiver does not retry.
    StopAfterNote,
    /// Define the segment, then fail as a reply lost after the commit: the row is written.
    AfterCommit,
    /// Define the segment, then fail as a reply lost after the commit and hide the row from the
    /// next read: the retry learns it committed only from the chain break.
    AfterCommitUnseen,
}

/// A writer's transaction left open by [`JournalDb::renewal_held_for_test`].
#[cfg(feature = "test-util")]
pub struct HeldForTest<'a>(tokio_postgres::Transaction<'a>);

#[cfg(feature = "test-util")]
impl std::fmt::Debug for HeldForTest<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HeldForTest")
    }
}

#[cfg(feature = "test-util")]
impl HeldForTest<'_> {
    /// Commits the held transaction.
    ///
    /// # Errors
    ///
    /// Fails if the commit is refused or the session was ended.
    pub async fn commit(self) -> Result<(), IoError> {
        self.0.commit().await.map_err(IoError::from_database)
    }
}

/// The journal's database, held by one writer under a lease with an epoch (spec 1 Records 3).
///
/// Every write goes through a database function that first reads the lease row `FOR SHARE`
/// and checks, by the database's clock after any wait, that it shows this writer's epoch and is
/// unexpired; a takeover's update of that row therefore waits for every such transaction to
/// end. The same functions check, from the lines themselves, that records continue the chain.
/// A call that finds the lease lost fails with [`IoError::is_fenced`], and the writer must
/// stop.
#[derive(Debug)]
pub struct JournalDb {
    client: Client,
    epoch: i64,
    ttl_ms: i64,
    renewed: Instant,
    acquired: Instant,
    trace: Option<Trace>,
    segment_body_max: usize,
    bounds: JournalBounds,
    unusable: std::sync::atomic::AtomicBool,
    slot: Option<Box<crate::rebuild::Worker>>,
    #[cfg(feature = "test-util")]
    plants: Box<Plants>,
}

/// What a test planted in a [`JournalDb`], behind one box so a test build's session, and every
/// future that holds one, is no larger than a production one by more than a pointer.
#[cfg(feature = "test-util")]
#[derive(Debug, Default)]
struct Plants {
    definition_fault: Option<DefinitionFault>,
    hide_segment_read: std::sync::atomic::AtomicBool,
    read_back_delay: std::sync::Mutex<Option<(Duration, Duration)>>,
    rebuild_delay: std::sync::Mutex<Option<Duration>>,
    read_bound: std::sync::Mutex<Option<Duration>>,
    rebuilds: std::sync::Mutex<std::collections::VecDeque<crate::rebuild::RebuildPlant>>,
    before_send: std::sync::Mutex<Option<crate::rebuild::RebuildGate>>,
}

#[cfg(feature = "test-util")]
impl Plants {
    /// Takes the delays planted for the next read-back: its read and restoration, and its
    /// rebuild.
    fn read_back(&self) -> (Option<(Duration, Duration)>, Option<Duration>) {
        (
            self.read_back_delay
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take(),
            self.rebuild_delay
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take(),
        )
    }

    /// The plant for the next rebuild: the first planted, the last one staying for every later
    /// rebuild.
    fn next_rebuild(&self) -> Option<crate::rebuild::RebuildPlant> {
        let mut plants = self
            .rebuilds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if plants.len() > 1 {
            plants.pop_front()
        } else {
            plants.front().cloned()
        }
    }
}

impl JournalDb {
    /// Connects and takes the lease for `ttl`, at the next epoch, if the current lease has
    /// expired, under [`JournalBounds::PRODUCTION`].
    ///
    /// # Errors
    ///
    /// Fails with [`IoError::is_held`] if another writer's lease is live, or on a database
    /// error.
    pub async fn connect(url: &str, holder: &str, ttl: Duration) -> Result<Self, IoError> {
        Self::connect_with(url, holder, ttl, JournalBounds::PRODUCTION).await
    }

    /// [`JournalDb::connect`] under `bounds`: the lease is taken under `bounds.acquire`, and
    /// from then on the session's transactions run under `bounds.transaction` and each
    /// statement under `bounds.statement`.
    ///
    /// # Errors
    ///
    /// Fails with [`IoError::is_invalid`], before it connects, if a bound is under 1 ms or
    /// above [`fbx_budget::MAX_LEASE`], or the transaction bound is not under the statement
    /// bound; otherwise as [`JournalDb::connect`].
    pub async fn connect_with(
        url: &str,
        holder: &str,
        ttl: Duration,
        bounds: JournalBounds,
    ) -> Result<Self, IoError> {
        Self::connect_after(url, holder, ttl, bounds, async { Ok(()) })
            .await
            .map(|(db, _)| db)
    }

    /// [`JournalDb::connect`], also answering the moment just before the statement that took
    /// the lease was sent: the lease cannot have been acquired earlier, so a bound measured from
    /// it never overstates the time left (plan 1zg section 5.1).
    ///
    /// # Errors
    ///
    /// As [`JournalDb::connect`].
    pub async fn connect_asked(
        url: &str,
        holder: &str,
        ttl: Duration,
    ) -> Result<(Self, Instant), IoError> {
        Self::connect_after(url, holder, ttl, JournalBounds::PRODUCTION, async {
            Ok(())
        })
        .await
    }

    /// [`JournalDb::connect_asked`] that waits on `acquired` once the lease is acquired and
    /// before the session's next statement is sent, so a test can hold the connect there (plan
    /// 1zg C2h).
    ///
    /// # Errors
    ///
    /// Fails with [`IoError::is_unavailable`] if `acquired` fails; otherwise as
    /// [`JournalDb::connect`].
    #[cfg(feature = "test-util")]
    pub async fn connect_held_for_test(
        url: &str,
        holder: &str,
        ttl: Duration,
        acquired: impl Future<Output = Result<(), String>>,
    ) -> Result<(Self, Instant), IoError> {
        Self::connect_after(url, holder, ttl, JournalBounds::PRODUCTION, acquired).await
    }

    async fn connect_after(
        url: &str,
        holder: &str,
        ttl: Duration,
        bounds: JournalBounds,
        after_acquisition: impl Future<Output = Result<(), String>>,
    ) -> Result<(Self, Instant), IoError> {
        bounds.check()?;
        let (client, connection) = tokio_postgres::connect(url, NoTls).await?;
        tokio::spawn(connection);
        let ttl_ms =
            i64::try_from(ttl.as_millis()).map_err(|_e| IoError::invalid("lease too long"))?;
        let (watch, watch_connection) = tokio_postgres::connect(url, NoTls).await?;
        tokio::spawn(watch_connection);
        client
            .batch_execute(&format!(
                "SET transaction_timeout = '{}'",
                interval(bounds.acquire)
            ))
            .await?;
        let pid: i32 = client
            .query_one("SELECT pg_backend_pid()", &[])
            .await?
            .get(0);
        let asked = Instant::now();
        let params: [&(dyn tokio_postgres::types::ToSql + Sync); 2] = [&holder, &ttl_ms];
        let acquire = client.query_one("SELECT fbx_acquire($1, $2)", &params);
        let end_blockers = async {
            #[expect(
                clippy::disallowed_methods,
                reason = "gives the lease holder `BLOCKER_GRACE` before stale blockers are ended"
            )]
            tokio::time::sleep(BLOCKER_GRACE).await;
            loop {
                if let Err(e) = end_stale_blockers(&watch, pid, bounds.transaction).await {
                    return e;
                }
                #[expect(
                    clippy::disallowed_methods,
                    reason = "looks for stale blockers every `ACQUIRE_POLL` while the lease acquire waits"
                )]
                tokio::time::sleep(fbx_budget::ACQUIRE_POLL).await;
            }
        };
        let epoch: i64 = tokio::select! {
            row = acquire => row.map_err(IoError::from_database)?.get(0),
            failed = end_blockers => return Err(failed),
        };
        let acquired = Instant::now();
        after_acquisition.await.map_err(IoError::unavailable)?;
        client
            .batch_execute(&format!(
                "SET transaction_timeout = '{}'",
                interval(bounds.transaction)
            ))
            .await?;
        let db = Self {
            client,
            epoch,
            ttl_ms,
            renewed: asked,
            acquired,
            trace: None,
            segment_body_max: Self::default_segment_body_max(),
            bounds,
            unusable: std::sync::atomic::AtomicBool::new(false),
            slot: None,
            #[cfg(feature = "test-util")]
            plants: Box::default(),
        };
        Ok((db, asked))
    }

    /// Connects without taking the lease, with every transaction read-only.
    ///
    /// Each statement and transaction runs under [`JournalBounds::PRODUCTION`]. It is the session
    /// of a full replay of a journal (plan 1zzc section 8, condition 2). The database refuses
    /// every write it sends, and it holds no epoch, so no lease call made on it can succeed.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn connect_read_only(url: &str) -> Result<Self, IoError> {
        let bounds = JournalBounds::PRODUCTION;
        let (client, connection) = tokio_postgres::connect(url, NoTls).await?;
        tokio::spawn(connection);
        client
            .batch_execute(&format!(
                "SET default_transaction_read_only = on; SET transaction_timeout = '{}'",
                interval(bounds.transaction)
            ))
            .await?;
        let now = Instant::now();
        Ok(Self {
            client,
            epoch: 0,
            ttl_ms: 0,
            renewed: now,
            acquired: now,
            trace: None,
            segment_body_max: Self::default_segment_body_max(),
            bounds,
            unusable: std::sync::atomic::AtomicBool::new(false),
            slot: None,
            #[cfg(feature = "test-util")]
            plants: Box::default(),
        })
    }

    /// The bounds this writer runs under.
    #[must_use]
    pub const fn bounds(&self) -> JournalBounds {
        self.bounds
    }

    /// The session's `setting`, a timeout, in milliseconds as `pg_settings` holds it, read on
    /// this writer's own session.
    ///
    /// # Panics
    ///
    /// Panics if the read fails or `setting` is not a setting.
    #[cfg(feature = "test-util")]
    pub async fn timeout_ms_for_test(&self, setting: &str) -> i64 {
        self.client
            .query_one(
                "SELECT setting::bigint FROM pg_settings WHERE name = $1",
                &[&setting],
            )
            .await
            .expect("the session's setting")
            .get(0)
    }

    /// The production maximum size of a segment body, in bytes.
    #[must_use]
    pub const fn default_segment_body_max() -> usize {
        fbx_budget::SEGMENT_BODY_MAX
    }

    /// Fails the next [`JournalDb::define_segment`] as the given uncertain reply would.
    #[cfg(feature = "test-util")]
    pub fn fail_next_definition_for_test(&mut self, fault: DefinitionFault) {
        self.plants.definition_fault = Some(fault);
    }

    /// Delays the next [`JournalDb::segment`]: `read` after its own setting is raised and before
    /// its query, and `restore` before its setting is put back, as a host too loaded to answer
    /// either at once would.
    #[cfg(feature = "test-util")]
    pub fn delay_next_read_back_for_test(&self, read: Duration, restore: Duration) {
        *self
            .plants
            .read_back_delay
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((read, restore));
    }

    /// Holds every later [`JournalDb::segment`] of this session to `bound` instead of
    /// [`fbx_budget::SEGMENT_READ_BOUND`], so a test of what a read-back returns does not depend on
    /// how fast the host rebuilds a large segment; the release-build speed check
    /// (`examples/readback_speed.rs`) holds the production bound.
    #[cfg(feature = "test-util")]
    pub fn set_read_bound_for_test(&self, bound: Duration) {
        *self
            .plants
            .read_bound
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(bound);
    }

    /// Blocks the thread for `delay` while the next [`JournalDb::segment`] rebuilds the segment
    /// from its rows, as rebuilding a large segment on a loaded host would: CPU work that no
    /// timer can interrupt.
    #[cfg(feature = "test-util")]
    pub fn delay_next_rebuild_for_test(&self, delay: Duration) {
        *self
            .plants
            .rebuild_delay
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(delay);
    }

    /// Slows or holds this session's rebuilds: each rebuild takes the first plant left, and the
    /// last stays for every rebuild after it.
    #[cfg(feature = "test-util")]
    pub fn plant_rebuilds_for_test(&self, plants: Vec<crate::rebuild::RebuildPlant>) {
        *self
            .plants
            .rebuilds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = plants.into();
    }

    /// Holds the next [`JournalDb::define_built`], after its rebuild is joined and before its
    /// definition is sent, until `gate` opens, as a task descheduled there would be.
    #[cfg(feature = "test-util")]
    pub fn pause_before_send_for_test(&self, gate: crate::rebuild::RebuildGate) {
        *self
            .plants
            .before_send
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(gate);
    }

    /// Sets a smaller segment body limit for this writer and its archiver.
    ///
    /// # Errors
    ///
    /// Fails if the limit is zero or exceeds the production maximum.
    pub fn with_segment_body_max(mut self, max: usize) -> Result<Self, IoError> {
        if max == 0 || max > Self::default_segment_body_max() {
            return Err(IoError::invalid("invalid segment body limit"));
        }
        self.segment_body_max = max;
        Ok(self)
    }

    /// Notes an operation that is not a statement (a decode, a replay chunk) in the trace, so a
    /// lease-held path's own work shows beside its checks.
    pub fn note(&self, op: Op) {
        if let Some(trace) = &self.trace {
            trace.push(Event::Op(op));
        }
    }

    /// Logs every check and statement from now on to `trace`.
    #[cfg(feature = "test-util")]
    #[must_use]
    pub fn traced(mut self, trace: Trace) -> Self {
        self.trace = Some(trace);
        self
    }

    /// Time elapsed since this writer acquired its lease.
    #[must_use]
    pub fn acquired_elapsed(&self) -> Duration {
        self.acquired.elapsed()
    }

    /// When the lease was last extended: the moment just before the statement that extended it
    /// was sent, so the lease surely holds for its length from then.
    #[must_use]
    pub const fn renewed(&self) -> Instant {
        self.renewed
    }

    /// Checks the lease before an operation: renews it if `threshold` has passed since the last
    /// renewal, and answers whether it did (fbx-exchange spec 2). A zero threshold always
    /// renews.
    ///
    /// # Errors
    ///
    /// Fails with [`IoError::is_fenced`] if the lease is lost, and on a database error.
    pub async fn check(&mut self, threshold: Duration) -> Result<bool, IoError> {
        if self.unusable.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(Self::not_reusable());
        }
        let due = self.renewed.elapsed() >= threshold;
        self.log(Event::Check {
            threshold,
            renewed: due,
        });
        if due {
            let started = Instant::now();
            bounded(self.bounds.statement, async {
                self.client
                    .execute("SELECT fbx_renew($1, $2)", &[&self.epoch, &self.ttl_ms])
                    .await
                    .map_err(IoError::from_database)?;
                Ok(())
            })
            .await?;
            self.renewed = started;
        }
        Ok(due)
    }

    fn log(&self, event: Event) {
        if let Some(trace) = &self.trace {
            trace.push(event);
        }
    }

    /// Every statement this session sends passes here first: an unusable session, one whose
    /// read-back raised its timeouts and did not put them back, is refused before anything is
    /// sent, so no statement ever runs under the raised timeouts (plan 1j section 4.2).
    fn statement(&self) -> Result<(), IoError> {
        if self.unusable.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(Self::not_reusable());
        }
        self.log(Event::Op(Op::Statement));
        Ok(())
    }

    /// This writer's epoch.
    #[must_use]
    pub const fn epoch(&self) -> i64 {
        self.epoch
    }

    /// The lease's length.
    #[must_use]
    pub fn ttl(&self) -> Duration {
        Duration::from_millis(u64::try_from(self.ttl_ms).unwrap_or(0))
    }

    /// Renews the lease inside a transaction it leaves open, so a test can hold this writer's
    /// write across a takeover and commit it afterwards (plan 1zg C2).
    ///
    /// # Errors
    ///
    /// Fails with [`IoError::is_fenced`] if the lease is lost, and on a database error.
    #[cfg(feature = "test-util")]
    pub async fn renewal_held_for_test(&mut self) -> Result<HeldForTest<'_>, IoError> {
        let txn = self.client.transaction().await?;
        txn.execute("SELECT fbx_renew($1, $2)", &[&self.epoch, &self.ttl_ms])
            .await
            .map_err(IoError::from_database)?;
        Ok(HeldForTest(txn))
    }

    /// Extends the lease by its length from now: a check with a zero threshold.
    ///
    /// # Errors
    ///
    /// Fails with [`IoError::is_fenced`] if the lease has expired or been taken over.
    pub async fn renew(&mut self) -> Result<(), IoError> {
        self.check(Duration::ZERO).await.map(|_| ())
    }

    /// Gives the lease back on a clean stop, so the next writer takes it at once: the lease row
    /// keeps this epoch and holder and expires at `-infinity` (spec 1s section 1). The release
    /// runs under the statement bound, and the connection is dropped after it either way. A
    /// rebuild the session still holds is asked to stop first, as it is whenever a session is
    /// dropped.
    ///
    /// # Errors
    ///
    /// Fails with [`IoError::is_fenced`] if the lease was already lost, and on a database
    /// error.
    pub async fn release(self) -> Result<(), IoError> {
        if let Some(worker) = &self.slot {
            worker.cancel();
        }
        self.statement()?;
        bounded(self.bounds.statement, async {
            self.client
                .execute("SELECT fbx_release($1)", &[&self.epoch])
                .await
                .map_err(IoError::from_database)?;
            Ok(())
        })
        .await
    }

    /// Reads, grants, or renews the persistent custody lease under the writer lease.
    /// A grant advances the token; a renewal requires the persisted holder. Passing no holder
    /// reads the row, and cannot be combined with a grant.
    ///
    /// # Errors
    ///
    /// Fails if fenced, the operation is invalid, the token overflows, or the database fails.
    pub async fn custody_lease(
        &mut self,
        holder: Option<u128>,
        grant: bool,
    ) -> Result<(i64, Option<u128>), IoError> {
        self.statement()?;
        let holder = holder.map(|id| format!("{id:032x}"));
        bounded(self.bounds.statement, async {
            let row = self
                .client
                .query_one(
                    "SELECT token, holder FROM public.fbx_custody_lease($1, $2::text::uuid, $3)",
                    &[&self.epoch, &holder, &grant],
                )
                .await
                .map_err(IoError::from_database)?;
            let value: Option<String> = row.get(1);
            let parsed = value
                .map(|s| {
                    u128::from_str_radix(&s, 16)
                        .map_err(|_e| IoError::invalid("invalid custody holder"))
                })
                .transpose()?;
            Ok((row.get(0), parsed))
        })
        .await
    }

    /// Writes records at the end of the journal in one transaction, under the lease.
    ///
    /// # Errors
    ///
    /// Fails with [`IoError::is_fenced`] if the lease is lost, and with
    /// [`IoError::is_chain_break`] unless each record follows the one before by number and
    /// hash, keeps its generation (a recovery starts a new one from the tail), and an empty
    /// journal starts with the launch record. A database transaction timeout ends the session
    /// and fails with [`IoError::is_transaction_timeout`].
    pub async fn append(&mut self, records: &[Record]) -> Result<(), IoError> {
        self.statement()?;
        let statement = append_statement(records)?;
        bounded(self.bounds.statement, async {
            let lines = records
                .iter()
                .map(Record::to_line)
                .collect::<Result<Vec<_>, _>>()?;
            self.client
                .execute(statement, &[&self.epoch, &lines])
                .await
                .map_err(IoError::from_database)?;
            Ok(())
        })
        .await
    }

    /// [`JournalDb::append`] committed by `deadline`, or not at all: the records are serialised
    /// first, then the session's `transaction_timeout` is set to the time left, keeping `margin`
    /// back for setting it and for the append request's own transmission, and the append's own
    /// transaction, its commit included, runs under it; the setting is then put back (record
    /// format 2, section 2: a confirmation commits within 2 s of its stamp). If setting it took
    /// more than half of `margin`, leaving less than the other half for the append request's
    /// transmission, or the bound is under 1 ms (`0ms` would switch the timeout off), nothing is
    /// appended and `Ok(false)` comes back. A stall in transmission past that half is outside
    /// any client-side bound (issue #121). A timeout ends the session and leaves the result unknown.
    ///
    /// # Errors
    ///
    /// As [`JournalDb::append`], and fails when the bound runs out during the append.
    pub async fn append_by(
        &mut self,
        records: &[Record],
        deadline: std::time::Instant,
        margin: Duration,
    ) -> Result<bool, IoError> {
        self.statement()?;
        let epoch = self.epoch;
        let statement = append_statement(records)?;
        let lines = records
            .iter()
            .map(Record::to_line)
            .collect::<Result<Vec<_>, _>>()?;
        let Some(bound) = deadline
            .checked_duration_since(std::time::Instant::now())
            .and_then(|left| left.checked_sub(margin))
            .filter(|bound| bound.as_millis() >= 1)
        else {
            return Ok(false);
        };
        let restore = format!(
            "SET transaction_timeout = '{}'",
            interval(self.bounds.transaction)
        );
        bounded(self.bounds.statement, async {
            self.client
                .batch_execute(&format!(
                    "SET transaction_timeout = '{}ms'",
                    bound.as_millis()
                ))
                .await?;
            let still = deadline
                .checked_duration_since(std::time::Instant::now())
                .and_then(|left| {
                    margin
                        .checked_div(2)
                        .and_then(|half| left.checked_sub(half))
                })
                .is_some_and(|left| left >= bound);
            if !still {
                self.client.batch_execute(&restore).await?;
                return Ok(false);
            }
            let appended = self
                .client
                .execute(statement, &[&epoch, &lines])
                .await
                .map(|_| true)
                .map_err(IoError::from_database);
            if !appended
                .as_ref()
                .is_err_and(IoError::is_transaction_timeout)
            {
                self.client.batch_execute(&restore).await?;
            }
            appended
        })
        .await
    }

    /// The journal's last record, or `None` if it is empty.
    ///
    /// # Errors
    ///
    /// Fails on a database error or a malformed row.
    pub async fn tail(&self) -> Result<Option<Checkpoint>, IoError> {
        self.statement()?;
        bounded(self.bounds.statement, async { tail(&self.client).await }).await
    }

    /// The first reason the database cannot take a format-3 append from this session, or `None`
    /// when it can: the reader floor (`schema_floor`) must exist, be readable by this role and
    /// hold a release above 27, and the role must be allowed to execute
    /// `public.fbx_append_format_3_s1`. It reads only and writes nothing.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn format_3_gap(&self) -> Result<Option<(&'static str, &'static str)>, IoError> {
        self.statement()?;
        bounded(self.bounds.statement, async {
            let row = self
                .client
                .query_one(
                    "SELECT to_regclass('public.schema_floor') IS NOT NULL, \
                            coalesce(has_table_privilege(current_user, \
                                to_regclass('public.schema_floor'), 'SELECT'), false), \
                            has_function_privilege(current_user, \
                                'public.fbx_append_format_3_s1(bigint,text[])', 'EXECUTE')",
                    &[],
                )
                .await?;
            let (exists, readable, granted): (bool, bool, bool) =
                (row.get(0), row.get(1), row.get(2));
            if !exists {
                return Ok(Some(("reader-floor", "the database has no schema_floor")));
            }
            if !readable {
                return Ok(Some((
                    "reader-floor",
                    "the writer's role cannot read schema_floor",
                )));
            }
            let raised: bool = self
                .client
                .query_one(
                    "SELECT EXISTS (SELECT 1 FROM public.schema_floor WHERE release > 27)",
                    &[],
                )
                .await?
                .get(0);
            if !raised {
                return Ok(Some((
                    "reader-floor",
                    "the reader floor is not above release 27",
                )));
            }
            if !granted {
                return Ok(Some((
                    "append-grant",
                    "the writer's role may not execute fbx_append_format_3_s1",
                )));
            }
            Ok(None)
        })
        .await
    }

    /// The generations of the journal's records at or before sequence number `last`, so a
    /// writer restored from a snapshot knows the generations used before it (record format 2,
    /// section 1).
    ///
    /// It reads only the records that start a generation, through `journal_kind_seq`: the
    /// database lets only a `launch` at sequence number 1, a `region_loss_recovery` or a
    /// `format_upgrade` start one, so their generations are every generation at or before
    /// `last`, and the read does not grow with the journal (plan 1zm).
    ///
    /// # Errors
    ///
    /// Fails on a database error or a malformed row.
    pub async fn generations_through(&self, last: u64) -> Result<BTreeSet<Generation>, IoError> {
        self.statement()?;
        let last = seq_param(last)?;
        bounded(self.bounds.statement, async {
            generation_starts(&self.client)
                .await?
                .into_iter()
                .filter(|(_, seq, _)| *seq <= last)
                .map(|(g, _, _)| Ok(g))
                .collect()
        })
        .await
    }

    /// Defines the segment of records `first` to `last` under the lease, before any upload
    /// (spec 1 Records 3, archive protocol): its row is committed, and its bytes come only
    /// from the journal rows, so any writer makes the same object. The rows are read and the
    /// segment is cut first, outside any transaction; the definition is then one statement, so
    /// no transaction stays open while this process reads, parses or waits to be scheduled.
    ///
    /// # Errors
    ///
    /// Fails before the lease is checked and with nothing written: with
    /// [`IoError::is_chain_break`] if the record at `first` or at `last` is missing, with a
    /// journal error if one between them is missing, the records do not chain or one after
    /// `first` starts a generation, and as invalid if the segment exceeds the body limit. Then fails with [`IoError::is_fenced`] if
    /// the lease is lost, with [`IoError::is_chain_break`] unless the segment starts right after
    /// the last defined one (or at the journal's first record) and holds every record in it in
    /// one generation, and on a database error, including when the segment is already defined.
    /// A call whose client-side bound runs out may still have committed, so the archiver reads
    /// [`JournalDb::segment`] before defining the range again (plan 1j section 4.2).
    pub async fn define_segment(&mut self, first: u64, last: u64) -> Result<Segment, IoError> {
        Box::pin(self.define_built(first, last))
            .await
            .map(Built::into_segment)
    }

    /// [`JournalDb::define_segment`], answering the segment with what the archive path needs
    /// from its records (plan 1zzb section 6).
    ///
    /// One deadline, [`JournalBounds::statement`] from the call, covers it all. The rows are
    /// fetched under it; the segment is rebuilt by a worker on tokio's blocking pool, held in the
    /// session's one slot before the call first waits, and the call waits for it only until the
    /// deadline. The definition is then sent bounded by the time left to the deadline, computed at
    /// the send; with none left nothing is sent.
    ///
    /// # Errors
    ///
    /// As [`JournalDb::define_segment`], and before anything is sent: with
    /// [`IoError::is_waited`] when an earlier rebuild still held the slot at the deadline, and
    /// with [`IoError::is_late`] when this call's own rebuild, or the time left for its statement,
    /// ran out (the records parsed by then in [`IoError::late_done`]). A deadline spent fetching
    /// the rows is the bound's unanswered refusal, as any statement's.
    pub async fn define_built(&mut self, first: u64, last: u64) -> Result<Built, IoError> {
        self.statement()?;
        #[cfg(feature = "test-util")]
        let fault = self.plants.definition_fault.take();
        #[cfg(feature = "test-util")]
        if let Some(segment) = self.planted_fault(fault.as_ref(), first, last).await? {
            return Ok(segment);
        }
        let bound = self.bounds.statement;
        let Some(deadline) = tokio::time::Instant::now().checked_add(bound) else {
            return Err(IoError::unanswered(bound));
        };
        if !self.slot_clear_by(deadline).await {
            return Err(IoError::waited(bound));
        }
        let lines = bounded_until(deadline, bound, async {
            Ok(self
                .client
                .query(
                    "SELECT line FROM journal WHERE seq BETWEEN $1 AND $2 ORDER BY seq",
                    &[&seq_param(first)?, &seq_param(last)?],
                )
                .await?)
        })
        .await?;
        let job = self.job(
            (first, last),
            lines,
            None,
            deadline,
            #[cfg(feature = "test-util")]
            self.plants.next_rebuild(),
        );
        let built = self.rebuilt_by(deadline, bound, job).await?;
        #[cfg(feature = "test-util")]
        self.planted_pause_before_send().await;
        if tokio::time::Instant::now() >= deadline {
            return Err(IoError::late(
                bound,
                built
                    .segment()
                    .last()
                    .saturating_sub(first)
                    .saturating_add(1),
            ));
        }
        if !segment_fits(built.segment().bytes().len(), self.segment_body_max) {
            return Err(IoError::invalid("segment exceeds the body limit"));
        }
        bounded_until(deadline, bound, async {
            self.client
                .execute(
                    "SELECT fbx_define_segment($1, $2, $3)",
                    &[&self.epoch, &seq_param(first)?, &seq_param(last)?],
                )
                .await
                .map_err(IoError::from_database)
        })
        .await?;
        #[cfg(feature = "test-util")]
        match fault.as_ref() {
            Some(DefinitionFault::AfterCommit) => {
                return Err(IoError::unanswered(self.bounds.statement));
            }
            Some(DefinitionFault::AfterCommitUnseen) => {
                self.plants
                    .hide_segment_read
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                return Err(IoError::unanswered(self.bounds.statement));
            }
            _ => {}
        }
        Ok(built)
    }

    /// Runs a planted definition fault that answers before the real path: `Some` for a fault
    /// that lets the definition commit as usual, `None` to go on.
    #[cfg(feature = "test-util")]
    async fn planted_fault(
        &mut self,
        fault: Option<&DefinitionFault>,
        first: u64,
        last: u64,
    ) -> Result<Option<Built>, IoError> {
        match fault {
            Some(DefinitionFault::BeforeCommit) => {
                build(&self.client, first, last).await?;
                Err(IoError::unanswered(self.bounds.statement))
            }
            Some(DefinitionFault::BeforeCommitAfterAppending(records)) => {
                self.append(records).await?;
                build(&self.client, first, last).await?;
                Err(IoError::unanswered(self.bounds.statement))
            }
            Some(DefinitionFault::BeforeCommitFor(times)) => {
                if *times > 1 {
                    self.plants.definition_fault =
                        Some(DefinitionFault::BeforeCommitFor(times.saturating_sub(1)));
                }
                build(&self.client, first, last).await?;
                Err(IoError::unanswered(self.bounds.statement))
            }
            Some(DefinitionFault::OutlastsTheBoundAbove(records)) => {
                self.plants.definition_fault =
                    Some(DefinitionFault::OutlastsTheBoundAbove(*records));
                if last.saturating_sub(first) >= *records {
                    build(&self.client, first, last).await?;
                    #[expect(
                        clippy::disallowed_methods,
                        reason = "a rebuild too slow for the host takes the whole statement bound"
                    )]
                    tokio::time::sleep(self.bounds.statement).await;
                    return Err(IoError::unanswered(self.bounds.statement));
                }
                Ok(None)
            }
            Some(DefinitionFault::ServerEndsAbove(records)) => {
                self.plants.definition_fault = Some(DefinitionFault::ServerEndsAbove(*records));
                if last.saturating_sub(first) >= *records {
                    let slow = format!(
                        "SELECT pg_sleep_for('{}')",
                        interval(
                            self.bounds
                                .transaction
                                .saturating_add(self.bounds.transaction)
                        )
                    );
                    bounded(self.bounds.statement, async {
                        self.client
                            .batch_execute(&slow)
                            .await
                            .map_err(IoError::from_database)
                    })
                    .await?;
                    return Err(IoError::unanswered(self.bounds.statement));
                }
                Ok(None)
            }
            Some(DefinitionFault::StopAfterNote) => Err(IoError::invalid(
                "the process stopped after noting the attempt",
            )),
            Some(DefinitionFault::AfterCommit | DefinitionFault::AfterCommitUnseen) | None => {
                Ok(None)
            }
        }
    }

    /// Waits at a planted pause before the definition is sent, if one is set.
    #[cfg(feature = "test-util")]
    async fn planted_pause_before_send(&self) {
        let gate = self
            .plants
            .before_send
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(gate) = gate {
            gate.arrive();
            while !gate.is_open() {
                #[expect(
                    clippy::disallowed_methods,
                    reason = "a planted pause polls its gate every tick, as a descheduled task waits"
                )]
                tokio::time::sleep(fbx_budget::TICK).await;
            }
        }
    }

    /// The rebuild of records `first` to `last` from `lines` for this session; for a read-back,
    /// `row` is the defined row it must match.
    fn job(
        &self,
        (first, last): (u64, u64),
        lines: Vec<tokio_postgres::Row>,
        row: Option<tokio_postgres::Row>,
        deadline: tokio::time::Instant,
        #[cfg(feature = "test-util")] plant: Option<crate::rebuild::RebuildPlant>,
    ) -> crate::rebuild::Job {
        #[cfg(not(feature = "test-util"))]
        let _ = deadline;
        crate::rebuild::Job {
            first,
            last,
            epoch: self.epoch,
            lines,
            row,
            trace: self.trace.clone(),
            #[cfg(feature = "test-util")]
            plant,
            #[cfg(feature = "test-util")]
            deadline: deadline.into_std(),
        }
    }

    /// Rebuilds records `first` to `last` from `lines` on a worker held in the session's slot,
    /// waiting for it until `deadline`; for a read-back, `row` is the defined row it must match.
    /// Past the deadline the worker is asked to stop, stays in the slot, and the call fails as
    /// late with the records it had parsed, read without waiting for it.
    async fn rebuilt_by(
        &mut self,
        deadline: tokio::time::Instant,
        bound: Duration,
        job: crate::rebuild::Job,
    ) -> Result<Built, IoError> {
        let (first, last) = (job.first, job.last);
        let worker = self.slot.insert(Box::new(crate::rebuild::spawn(job)));
        let Ok(joined) = tokio::time::timeout_at(deadline, &mut worker.handle).await else {
            worker.cancel();
            return Err(IoError::late(bound, worker.done()));
        };
        let done = worker.done();
        self.slot = None;
        match joined {
            Ok(Some(Ok(built))) if built.is_for(first, last, self.epoch) => Ok(built),
            Ok(Some(Ok(_))) => Err(IoError::invalid("a rebuild answered for another range")),
            Ok(Some(Err(e))) => Err(e),
            Ok(None) => Err(IoError::late(bound, done)),
            Err(_) => Err(IoError::invalid("the segment rebuild did not finish")),
        }
    }

    /// Rebuilds the defined segment starting at `first` from its rows.
    ///
    /// Its client bound is [`fbx_budget::SEGMENT_READ_BOUND`], not the statement bound: a
    /// committed segment can be up to [`fbx_budget::SEGMENT_BODY_MAX`] bytes and must never be
    /// retried smaller, so a read-back that ran under the statement bound could time out on every
    /// read after a heavy load and keep the archiver from acknowledging (plan 1j section 4.2).
    /// The bound is a proof, not a guess: a committed segment's own definition rebuilt these exact
    /// bytes from these rows inside [`fbx_budget::STATEMENT_BOUND`] on this host, or the
    /// definition could not have committed; the read-back repeats that one query and parse with
    /// twice the budget, so a range that committed has the same work and more time to answer.
    ///
    /// The session's own `transaction_timeout` is raised to that bound for the read and put back
    /// after it, because the server ends a session whose transaction outlasts the writer's bound,
    /// and the writer's bound would otherwise abort the read and stop the session before the
    /// client can give up on it. The read writes nothing, so one that outlasts the lease cannot
    /// cause a double write. The whole call, restoration included, ends within that one bound,
    /// its deadline taken at entry. The read may use the deadline minus
    /// [`fbx_budget::SEGMENT_RESTORE_RESERVE`], and the server bounds it in-band: each of its
    /// statements runs under a server `statement_timeout` of the read share remaining when it is
    /// sent, so a rebuild that started late still ends by the share's end as a statement, never
    /// left in front of the restoration or ended with the session, and no cancel can arrive after
    /// the call returns. Either way a read that does not finish fails with the bound's unanswered
    /// refusal, and the restoration, which gets whatever remains, still runs and keeps the session
    /// usable. The read share only fetches the raw rows; the segment is rebuilt and checked after
    /// the restoration on tokio's blocking pool, CPU work no timer can interrupt, and the call
    /// waits for it only until the deadline: a rebuild not done by then is the same unanswered
    /// refusal at the deadline, on a session already restored, and finishes on its own with its
    /// result dropped. The session keeps that abandoned rebuild and the next call waits for it
    /// only until its own deadline, refusing before sending if it still runs, so at most one is
    /// outstanding per session. The session is marked
    /// unusable before the raise is sent and cleared only once the restoration is confirmed, so a
    /// restoration that fails by the deadline, or a caller that drops this future mid-read or
    /// mid-restore, leaves a session that every statement method refuses before sending: a
    /// statement is never run under the raised timeouts. The call takes the session exclusively,
    /// so two read-backs cannot overlap.
    ///
    /// # Errors
    ///
    /// Fails on a database error, or if the rows no longer give the defined generation, last
    /// number and end hash; and with [`IoError::is_unavailable`] once the session's setting could
    /// not be restored.
    ///
    /// Two read-backs on one session cannot overlap, so one's restoration cannot cut short the
    /// other's rebuild:
    ///
    /// ```compile_fail,E0499
    /// async fn overlapping(db: &mut fbx_io::JournalDb) {
    ///     let first = db.segment(1);
    ///     let second = db.segment(2);
    ///     let _ = (first.await, second.await);
    /// }
    /// ```
    ///
    /// One after the other they compile:
    ///
    /// ```
    /// async fn in_turn(db: &mut fbx_io::JournalDb) {
    ///     let _ = db.segment(1).await;
    ///     let _ = db.segment(2).await;
    /// }
    /// ```
    pub async fn segment(&mut self, first: u64) -> Result<Option<Segment>, IoError> {
        Ok(Box::pin(self.segment_built(first))
            .await?
            .map(Built::into_segment))
    }

    /// [`JournalDb::segment`], answering the segment with what the archive path needs from its
    /// records, rebuilt by the session's one worker as [`JournalDb::define_built`] does.
    ///
    /// # Errors
    ///
    /// As [`JournalDb::segment`].
    pub async fn segment_built(&mut self, first: u64) -> Result<Option<Built>, IoError> {
        if self.unusable.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(Self::not_reusable());
        }
        #[cfg(feature = "test-util")]
        if self
            .plants
            .hide_segment_read
            .swap(false, std::sync::atomic::Ordering::Relaxed)
        {
            return Ok(None);
        }
        #[cfg(feature = "test-util")]
        let (delay, rebuild) = self.plants.read_back();
        self.statement()?;
        let bound = read_bound(
            #[cfg(feature = "test-util")]
            &self.plants,
        );
        let share = bound.saturating_sub(fbx_budget::SEGMENT_RESTORE_RESERVE);
        let entered = tokio::time::Instant::now();
        let (Some(deadline), Some(read_deadline)) =
            (entered.checked_add(bound), entered.checked_add(share))
        else {
            return Err(IoError::unanswered(bound));
        };
        if !self.slot_clear_by(deadline).await {
            return Err(IoError::unanswered(bound));
        }
        let restore = format!(
            "SET transaction_timeout = '{}'; RESET statement_timeout",
            interval(self.bounds.transaction)
        );
        self.unusable
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let read = tokio::time::timeout_at(read_deadline, async {
            self.client
                .batch_execute(&format!("SET transaction_timeout = '{}'", interval(bound)))
                .await?;
            #[cfg(feature = "test-util")]
            if let Some((read, _)) = delay {
                #[expect(
                    clippy::disallowed_methods,
                    reason = "a planted read-back delay, as a loaded host would take"
                )]
                tokio::time::sleep(read).await;
            }
            fetch_within(&self.client, first, read_deadline, bound).await
        })
        .await;
        let read = match read {
            Ok(Err(e)) if e.is_query_canceled() => Err(IoError::unanswered(bound)),
            Ok(read) => read,
            Err(_elapsed) => Err(IoError::unanswered(bound)),
        };
        let restored = bounded_until(deadline, bound, async {
            #[cfg(feature = "test-util")]
            if let Some((_, restore)) = delay {
                #[expect(
                    clippy::disallowed_methods,
                    reason = "a planted restoration delay, as a loaded host would take"
                )]
                tokio::time::sleep(restore).await;
            }
            self.client
                .batch_execute(&restore)
                .await
                .map_err(IoError::from_database)
        })
        .await;
        restored?;
        self.unusable
            .store(false, std::sync::atomic::Ordering::Relaxed);
        let Some((row, last, lines)) = read? else {
            return Ok(None);
        };
        let job = self.job(
            (first, last),
            lines,
            Some(row),
            deadline,
            #[cfg(feature = "test-util")]
            rebuild
                .map(|fixed| crate::rebuild::RebuildPlant {
                    fixed,
                    ..crate::rebuild::RebuildPlant::default()
                })
                .or_else(|| self.plants.next_rebuild()),
        );
        let built = match self.rebuilt_by(deadline, bound, job).await {
            Err(e) if e.is_late() => return Err(IoError::unanswered(bound)),
            other => other?,
        };
        if tokio::time::Instant::now() >= deadline {
            return Err(IoError::unanswered(bound));
        }
        Ok(Some(built))
    }

    /// Asks a rebuild an earlier call left in the session's slot to stop, waits until `deadline`
    /// for it to end and drops what it returned: an earlier result is never given to a later
    /// call. Answers whether the slot is free; a caller that drops this wait leaves the worker
    /// held, so a session never has two.
    async fn slot_clear_by(&mut self, deadline: tokio::time::Instant) -> bool {
        if let Some(previous) = self.slot.as_mut() {
            previous.cancel();
            if tokio::time::timeout_at(deadline, &mut previous.handle)
                .await
                .is_err()
            {
                return false;
            }
            self.slot = None;
        }
        true
    }

    fn not_reusable() -> IoError {
        IoError::unavailable(
            "the session's transaction_timeout could not be restored after a committed \
             read-back; the session is not reused",
        )
    }

    /// The range a session last noted it was about to define, or `None` before any (plan 1j
    /// section 4.2). When its first record is the next one to define, that attempt left no
    /// segment.
    ///
    /// # Errors
    ///
    /// Fails on a database error or a malformed row.
    pub async fn definition_attempt(&self) -> Result<Option<(u64, u64)>, IoError> {
        self.statement()?;
        bounded(self.bounds.statement, async {
            let row = self
                .client
                .query_one(
                    "SELECT first, last FROM definition_attempt WHERE id = 1",
                    &[],
                )
                .await?;
            let first = seq_value(row.get(0))?;
            if first == 0 {
                return Ok(None);
            }
            Ok(Some((first, seq_value(row.get(1))?)))
        })
        .await
    }

    /// Notes, under the lease, that this session is about to define records `first` to `last`,
    /// before the definition is sent, so a session the server ends mid-definition leaves the
    /// range for the next session to halve (plan 1j section 4.2). For an unchanged first record
    /// the row keeps the smaller last, so it never grows.
    ///
    /// # Errors
    ///
    /// Fails with [`IoError::is_fenced`] if the lease is lost, and on a database error.
    pub async fn note_definition_attempt(&self, first: u64, last: u64) -> Result<(), IoError> {
        self.statement()?;
        bounded(self.bounds.statement, async {
            self.client
                .execute(
                    "SELECT fbx_note_definition_attempt($1, $2, $3)",
                    &[&self.epoch, &seq_param(first)?, &seq_param(last)?],
                )
                .await
                .map_err(IoError::from_database)?;
            Ok(())
        })
        .await
    }

    /// The last record from `first` that fits in one bounded segment of its generation.
    ///
    /// # Errors
    ///
    /// Fails if there is no record `first`, or on a database error.
    pub async fn generation_end(&self, first: u64) -> Result<u64, IoError> {
        self.statement()?;
        bounded(self.bounds.statement, async {
            let max = i64::try_from(self.segment_body_max)
                .map_err(|_e| IoError::invalid("segment limit out of range"))?;
            let last: Option<i64> = self
                .client
                .query_one(
                    "SELECT public.fbx_generation_end($1, $2)",
                    &[&seq_param(first)?, &max],
                )
                .await?
                .get(0);
            seq_value(last.ok_or_else(|| {
                IoError::invalid("first record is missing or exceeds the segment body limit")
            })?)
        })
        .await
    }

    /// Every record from sequence number `first` on, in order.
    ///
    /// # Errors
    ///
    /// Fails on a database error or a line that is not a record.
    pub async fn records(&self, first: u64) -> Result<Vec<Record>, IoError> {
        self.statement()?;
        bounded(self.bounds.statement, async {
            self.client
                .query(
                    "SELECT line FROM journal WHERE seq >= $1 ORDER BY seq",
                    &[&seq_param(first)?],
                )
                .await?
                .iter()
                .map(|r| Ok(Record::parse_line(r.get(0))?))
                .collect()
        })
        .await
    }

    /// The records after sequence number `after`, at most `limit` of them, by sequence number: one
    /// page of a start's read of the records it replays, a range of `journal_pkey` (plan 1zm
    /// slice 2).
    ///
    /// # Errors
    ///
    /// Fails on a database error or a line that is not a record.
    pub async fn records_page(&self, after: u64, limit: usize) -> Result<Vec<Record>, IoError> {
        let limit = i64::try_from(limit).map_err(|_e| IoError::invalid("a page past i64::MAX"))?;
        self.lines(RECORDS_PAGE, &[&seq_param(after)?, &limit])
            .await
    }

    /// The records of `kind` after sequence number `after` and at or before `through`, at most
    /// [`fbx_budget::REPLAY_CHUNK`] of them, by sequence number: one page of a restore's read of a
    /// kind (record format 2, section 6), a range of `journal_kind_seq`.
    ///
    /// # Errors
    ///
    /// Fails on a database error or a line that is not a record.
    pub async fn kind_page(
        &self,
        kind: &str,
        after: u64,
        through: u64,
    ) -> Result<Vec<Record>, IoError> {
        let limit = i64::try_from(fbx_budget::REPLAY_CHUNK)
            .map_err(|_e| IoError::invalid("a page past i64::MAX"))?;
        self.lines(
            KIND_PAGE,
            &[&kind, &seq_param(after)?, &seq_param(through)?, &limit],
        )
        .await
    }

    /// The newest record of `kind` after `after` and at or before `through`, if any.
    ///
    /// # Errors
    ///
    /// Fails on a database error or a line that is not a record.
    pub async fn newest_of_kind(
        &self,
        kind: &str,
        after: u64,
        through: u64,
    ) -> Result<Option<Record>, IoError> {
        Ok(self
            .lines(
                NEWEST_OF_KIND,
                &[&kind, &seq_param(after)?, &seq_param(through)?],
            )
            .await?
            .pop())
    }

    /// The oldest record of `kind` after `after` and at or before `through`, if any.
    ///
    /// # Errors
    ///
    /// Fails on a database error or a line that is not a record.
    pub async fn oldest_of_kind(
        &self,
        kind: &str,
        after: u64,
        through: u64,
    ) -> Result<Option<Record>, IoError> {
        Ok(self
            .lines(
                OLDEST_OF_KIND,
                &[&kind, &seq_param(after)?, &seq_param(through)?],
            )
            .await?
            .pop())
    }

    /// The account's newest `balance` record in `asset` at or before `through`, if any (record
    /// format 2, section 6's restore check of `held`, debt and the ledgers).
    ///
    /// # Errors
    ///
    /// Fails on a database error or a line that is not a record.
    pub async fn newest_balance(
        &self,
        account: AccountId,
        asset: &str,
        through: u64,
    ) -> Result<Option<Record>, IoError> {
        let account = format!("{:032x}", account.get());
        Ok(self
            .lines(NEWEST_BALANCE, &[&account, &asset, &seq_param(through)?])
            .await?
            .pop())
    }

    /// The latest option balance for an account and asset within one journal suffix.
    ///
    /// # Errors
    ///
    /// Fails on a database error or a line that is not a record.
    pub async fn newest_option_balance(
        &self,
        account: AccountId,
        asset: &str,
        after: u64,
        through: u64,
    ) -> Result<Option<Record>, IoError> {
        let account = format!("{:032x}", account.get());
        Ok(self
            .lines(
                "SELECT line FROM journal WHERE kind = 'option_balance'
                AND (line::jsonb ->> 'account') = $1
                AND (line::jsonb -> 'body' ->> 'asset') = $2 AND seq > $3 AND seq <= $4
                ORDER BY seq DESC LIMIT 1",
                &[&account, &asset, &seq_param(after)?, &seq_param(through)?],
            )
            .await?
            .pop())
    }

    /// The outcomes made public by their segment's `segment_confirmed`, after `after` (a
    /// confirmation's and an outcome's sequence numbers), at most `limit`, in confirmation then
    /// outcome order (record format 2, section 2): an outcome pending when an earlier page was
    /// read appears once its confirmation commits, after that page's cursor, so none is skipped.
    /// `limit` is 1 to 1,000.
    ///
    /// # Errors
    ///
    /// Fails on a database error or a confirmation line that is not a record.
    pub async fn published_page(
        &self,
        after: (u64, u64),
        limit: i64,
    ) -> Result<Vec<Published>, IoError> {
        if !(1..=MAX_PUBLISHED_PAGE).contains(&limit) {
            return Err(IoError::invalid("a published page of 1 to 1,000 outcomes"));
        }
        self.statement()?;
        bounded(self.bounds.statement, async {
            self.client
                .query(
                    PUBLISHED_PAGE,
                    &[&seq_param(after.0)?, &seq_param(after.1)?, &limit],
                )
                .await?
                .iter()
                .map(|row| {
                    let confirmation = Record::parse_line(row.get(0))?;
                    let Body::SegmentConfirmed { clock_error_ns, .. } = confirmation.body else {
                        return Err(IoError::invalid("a published row of another kind"));
                    };
                    Ok(Published {
                        outcome: Position::new(generation(row.get(2))?, seq_value(row.get(1))?),
                        watermark: confirmation.position,
                        time: confirmation.time,
                        clock_error_ns,
                        uncertain: u128::from(clock_error_ns)
                            > fbx_budget::UNCERTAIN_ABOVE.as_nanos(),
                        earlier: row.get(3),
                    })
                })
                .collect()
        })
        .await
    }

    /// The record at `seq`, if the journal holds one (record format 2, section 4: a
    /// `segment_confirmed` range's first record).
    ///
    /// # Errors
    ///
    /// Fails on a database error or a line that is not a record.
    pub async fn record_at(&self, seq: u64) -> Result<Option<Record>, IoError> {
        Ok(self.lines(RECORD_AT, &[&seq_param(seq)?]).await?.pop())
    }

    /// How many records from `first` through `last` are of a generation other than
    /// `generation`: one indexed range read (record format 2, section 4: every position of a
    /// `segment_confirmed` range is of the key's generation).
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn others_in_range(
        &self,
        first: u64,
        last: u64,
        generation: Generation,
    ) -> Result<i64, IoError> {
        self.statement()?;
        let generation = generation.get().to_be_bytes();
        bounded(self.bounds.statement, async {
            Ok(self
                .client
                .query_one(
                    OTHERS_IN_RANGE,
                    &[
                        &seq_param(first)?,
                        &seq_param(last)?,
                        &generation.as_slice(),
                    ],
                )
                .await?
                .get(0))
        })
        .await
    }

    async fn lines(
        &self,
        sql: &str,
        params: &[&(dyn tokio_postgres::types::ToSql + Sync)],
    ) -> Result<Vec<Record>, IoError> {
        self.statement()?;
        bounded(self.bounds.statement, async {
            self.client
                .query(sql, params)
                .await?
                .iter()
                .map(|r| Ok(Record::parse_line(r.get(0))?))
                .collect()
        })
        .await
    }

    /// Every snapshot record in the journal, newest first (spec 1 Records 6).
    ///
    /// # Errors
    ///
    /// Fails on a database error or a line that is not a record.
    pub async fn snapshot_records(&self) -> Result<Vec<Record>, IoError> {
        self.statement()?;
        bounded(self.bounds.statement, async {
            self.client
                .query(
                    "SELECT line FROM journal WHERE kind = 'snapshot' \
                     ORDER BY seq DESC",
                    &[],
                )
                .await?
                .iter()
                .map(|r| Ok(Record::parse_line(r.get(0))?))
                .collect()
        })
        .await
    }

    /// The keys of every defined segment, in order.
    ///
    /// # Errors
    ///
    /// Fails on a database error or a malformed row.
    pub async fn segments(&self) -> Result<Vec<SegmentKey>, IoError> {
        self.statement()?;
        self.segment_keys(1).await
    }

    /// The keys of the defined segments whose first record is at or after `first`, at most
    /// [`fbx_budget::REPLAY_CHUNK`] of them, rising: one page of a start's catch-up (record
    /// format 2, section 2).
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn segments_page(&self, first: u64) -> Result<Vec<SegmentKey>, IoError> {
        self.statement()?;
        bounded(self.bounds.statement, segment_page(&self.client, first)).await
    }

    /// The generation and last record of the defined segment whose first record is `first`.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn segment_row(&self, first: u64) -> Result<Option<(Generation, u64)>, IoError> {
        self.statement()?;
        bounded(self.bounds.statement, async {
            self.client
                .query_opt(
                    "SELECT generation, last FROM segment WHERE first = $1",
                    &[&seq_param(first)?],
                )
                .await?
                .map(|r| Ok((generation(r.get(0))?, seq_value(r.get(1))?)))
                .transpose()
        })
        .await
    }

    /// The background walk's durable mark (plan 1j section 4.2): how far it has compared the
    /// archive with the rows, and the first breach it found, if any.
    ///
    /// # Errors
    ///
    /// Fails on a database error or a malformed row.
    pub async fn walk_mark(&self) -> Result<WalkMark, IoError> {
        self.statement()?;
        bounded(self.bounds.statement, walk_mark(&self.client)).await
    }

    /// Records the walk's progress and any breach under the lease. The mark moves only
    /// forward, to a segment end and its hash, and a recorded breach is never replaced.
    ///
    /// # Errors
    ///
    /// Fails with [`IoError::is_fenced`] if the lease is lost, with [`IoError::is_chain_break`]
    /// if the mark would move back or names no segment end, and on a database error.
    pub async fn note_walk(&mut self, mark: &WalkMark) -> Result<(), IoError> {
        self.statement()?;
        let (through, hash) = match mark.through {
            Some(c) => (
                seq_param(c.position.seq())?,
                Some(c.hash.as_bytes().to_vec()),
            ),
            None => (0, None),
        };
        let breach_first = mark
            .breach
            .as_ref()
            .map(|b| seq_param(b.key.first()))
            .transpose()?;
        let breach_generation = mark
            .breach
            .as_ref()
            .map(|b| b.key.generation().get().to_be_bytes().to_vec());
        let why = mark.breach.as_ref().map(|b| b.why.as_str());
        bounded(self.bounds.statement, async {
            self.client
                .execute(
                    "SELECT fbx_note_walk($1, $2, $3, $4, $5, $6)",
                    &[
                        &self.epoch,
                        &through,
                        &hash,
                        &breach_first,
                        &breach_generation,
                        &why,
                    ],
                )
                .await
                .map_err(IoError::from_database)?;
            Ok(())
        })
        .await
    }

    /// Latches the first archive breach under the lease, independently of cached walk progress.
    ///
    /// # Errors
    ///
    /// Fails if the lease is lost or the database refuses the write.
    pub async fn latch_archive_breach(&mut self, breach: &Breach) -> Result<(), IoError> {
        self.statement()?;
        let first = seq_param(breach.key.first())?;
        let generation = breach.key.generation().get().to_be_bytes();
        bounded(self.bounds.statement, async {
            self.client
                .execute(
                    "SELECT fbx_latch_archive_breach($1, $2, $3, $4)",
                    &[&self.epoch, &first, &generation.as_slice(), &breach.why],
                )
                .await
                .map_err(IoError::from_database)?;
            Ok(())
        })
        .await
    }

    /// When the segment after the one starting at `first` was defined, by the database's clock:
    /// the latest time that segment's put can have been made, as the archiver defines the next
    /// segment only after the put (plan 1j section 4.2). `None` when none follows it.
    ///
    /// # Errors
    ///
    /// Fails on a database error or a malformed row.
    pub(crate) async fn next_defined_at(&self, first: u64) -> Result<Option<UtcMicros>, IoError> {
        self.statement()?;
        bounded(self.bounds.statement, next_defined_at(&self.client, first)).await
    }

    /// The keys of the last two defined segments, newest first: the archive's tail, whatever the
    /// journal's age (plan 1j section 4.1).
    ///
    /// # Errors
    ///
    /// Fails on a database error or a malformed row.
    pub async fn tail_segments(&self) -> Result<Vec<SegmentKey>, IoError> {
        self.statement()?;
        bounded(self.bounds.statement, async {
            self.client
                .query(
                    "SELECT generation, first FROM segment ORDER BY first DESC LIMIT 2",
                    &[],
                )
                .await?
                .iter()
                .map(|r| Ok(SegmentKey::new(generation(r.get(0))?, seq_value(r.get(1))?)))
                .collect()
        })
        .await
    }

    /// The keys of every defined segment that starts at `first` or later, in order.
    ///
    /// # Errors
    ///
    /// Fails on a database error or a malformed row.
    pub async fn segments_from(&self, first: u64) -> Result<Vec<SegmentKey>, IoError> {
        self.statement()?;
        self.segment_keys(first).await
    }

    /// One bounded page of the active chain's segment definitions, for the verifier's source
    /// call (spec 1n section 3).
    ///
    /// Every row read and the head come from one statement, so they are one snapshot. `after` is
    /// 0 or a segment end on the chain; `through`, when given, is a segment end at or below the
    /// head and at or after `after`. The page rises by `first_seq`, and `next` is its last
    /// `last_seq` unless the page ends at the head.
    ///
    /// # Errors
    ///
    /// Fails with [`IoError::is_invalid`] for a limit outside 1 to 100 or a cursor or `through`
    /// that is not a segment end, with [`IoError::is_generation_changed`] if `generation` is not
    /// the active one, with [`IoError::is_unavailable`] if no segment is defined, and on a
    /// database error or a page that does not rise through the chain.
    pub async fn segment_definitions(
        &self,
        asked_generation: Option<Generation>,
        after: u64,
        through: Option<u64>,
        limit: i64,
    ) -> Result<SegmentDefinitions, IoError> {
        if !(1..=MAX_DEFINITION_PAGE).contains(&limit) {
            return Err(IoError::invalid("a definition page of 1 to 100 segments"));
        }
        self.statement()?;
        let after_seq = after;
        let after = seq_param(after)?;
        let through_seq = through;
        let through = through.map(seq_param).transpose()?;
        let page = limit
            .checked_add(1)
            .ok_or_else(|| IoError::invalid("a page limit above i64::MAX"))?;
        bounded(self.bounds.statement, async {
            let rows = self
                .client
                .query(SEGMENT_DEFINITIONS, &[&after, &through, &page])
                .await?;
            let first = rows
                .first()
                .ok_or_else(|| IoError::unavailable("the journal has no defined segment"))?;
            let defined: bool = first.get(0);
            if !defined {
                return Err(IoError::unavailable("the journal has no defined segment"));
            }
            let head_generation = generation(first.get(1))?;
            let head_seq = seq_value(first.get(2))?;
            let head = Checkpoint::new(
                Position::new(head_generation, head_seq),
                hash(first.get(3))?,
            );
            let active_generation = generation(first.get(10))?;
            if asked_generation.is_some_and(|asked| asked != active_generation) {
                return Err(IoError::generation_changed(active_generation));
            }
            if after_seq != 0 && !first.get::<_, bool>(4) {
                return Err(IoError::invalid("the cursor is not a segment end"));
            }
            if let Some(through_seq) = through_seq {
                let end: bool = first.get(5);
                if !end || through_seq > head_seq || through_seq < after_seq {
                    return Err(IoError::invalid(
                        "through is not a segment end between the cursor and the head",
                    ));
                }
            }
            let mut segments = Vec::new();
            let mut expected = after_seq.checked_add(1);
            for row in &rows {
                let Some(first_seq) = row.get::<_, Option<i64>>(7) else {
                    continue;
                };
                let first_seq = seq_value(first_seq)?;
                let last_seq = seq_value(row.get(8))?;
                if expected != Some(first_seq) || last_seq < first_seq {
                    return Err(IoError::chain_break(
                        "the definition page does not rise through the chain",
                    ));
                }
                segments.push(SegmentDefinition {
                    generation: generation(row.get(6))?,
                    first_seq,
                    last_seq,
                    end_hash: hash(row.get(9))?,
                });
                expected = last_seq.checked_add(1);
            }
            let limit = usize::try_from(limit)
                .map_err(|_e| IoError::invalid("a page limit above usize::MAX"))?;
            if segments.len() > limit {
                segments.truncate(limit);
            }
            let next = segments
                .last()
                .and_then(|s| (s.last_seq < head_seq).then_some(s.last_seq));
            Ok(SegmentDefinitions {
                generation: active_generation,
                head,
                segments,
                next,
            })
        })
        .await
    }

    async fn segment_keys(&self, first: u64) -> Result<Vec<SegmentKey>, IoError> {
        bounded(self.bounds.statement, async {
            self.client
                .query(
                    "SELECT generation, first FROM segment WHERE first >= $1 ORDER BY first",
                    &[&seq_param(first)?],
                )
                .await?
                .iter()
                .map(|r| Ok(SegmentKey::new(generation(r.get(0))?, seq_value(r.get(1))?)))
                .collect()
        })
        .await
    }

    /// The last sequence number any defined segment covers, or 0 if none is defined.
    ///
    /// # Errors
    ///
    /// Fails on a database error or a malformed row.
    pub async fn last_defined(&self) -> Result<u64, IoError> {
        self.statement()?;
        bounded(self.bounds.statement, async {
            let last: Option<i64> = self
                .client
                .query_one("SELECT max(last) FROM segment", &[])
                .await?
                .get(0);
            last.map_or(Ok(0), seq_value)
        })
        .await
    }
}

async fn end_stale_blockers(watch: &Client, waiter: i32, age: Duration) -> Result<(), IoError> {
    watch
        .execute(
            "SELECT pg_terminate_backend(a.pid)
             FROM unnest(pg_blocking_pids($1)) AS b(pid)
             JOIN pg_stat_activity a ON a.pid = b.pid
             WHERE a.usename = current_user
               AND a.xact_start < clock_timestamp() - $2::text::interval",
            &[&waiter, &interval(age)],
        )
        .await?;
    Ok(())
}

pub(crate) async fn segment_at(
    client: &impl GenericClient,
    first: u64,
) -> Result<Option<Segment>, IoError> {
    let Some(row) = client
        .query_opt(
            "SELECT last, end_hash, generation FROM segment WHERE first = $1",
            &[&seq_param(first)?],
        )
        .await?
    else {
        return Ok(None);
    };
    let last = seq_value(row.get(0))?;
    let segment = build(client, first, last).await?;
    matches_row(first, segment, &row).map(Some)
}

/// `segment` if it ends at the last number, hash and generation its row `row` names.
pub(crate) fn matches_row(
    first: u64,
    segment: Segment,
    row: &tokio_postgres::Row,
) -> Result<Segment, IoError> {
    let last = seq_value(row.get(0))?;
    let end_hash: &[u8] = row.get(1);
    if segment.last() != last
        || segment.end_hash().as_bytes().as_slice() != end_hash
        || segment.key().generation() != generation(row.get(2))?
    {
        return Err(IoError::chain_break(format!(
            "segment {first} no longer matches its rows"
        )));
    }
    Ok(segment)
}

/// The rows of `sql` under a server `statement_timeout` of what is left until `until`
/// (plan 1j section 4.2).
///
/// The setting is pipelined with the statement in one round trip, and the statement is sent as
/// one Parse, Bind and Execute group, so the server's timer covers all of it and the server
/// itself ends it by `until`, give or take the time the statement takes to reach it. With
/// nothing left, it fails as `bound` gave no answer without sending anything.
async fn rows_within(
    client: &Client,
    until: Instant,
    bound: Duration,
    sql: &str,
    params: &[(
        &(dyn tokio_postgres::types::ToSql + Sync),
        tokio_postgres::types::Type,
    )],
) -> Result<Vec<tokio_postgres::Row>, IoError> {
    let left = until.saturating_duration_since(Instant::now()).as_millis();
    if left == 0 {
        return Err(IoError::unanswered(bound));
    }
    let limit = format!("SET statement_timeout = '{left}ms'");
    let (limited, rows) = tokio::join!(
        client.batch_execute(&limit),
        client.query_typed(sql, params)
    );
    limited?;
    Ok(rows?)
}

/// The bound on one read-back: [`fbx_budget::SEGMENT_READ_BOUND`], unless a test set another.
fn read_bound(#[cfg(feature = "test-util")] plants: &Plants) -> Duration {
    #[cfg(feature = "test-util")]
    if let Some(bound) = *plants
        .read_bound
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
    {
        return bound;
    }
    fbx_budget::SEGMENT_READ_BOUND
}

/// The raw rows [`segment_at`] rebuilds from, its row and the lines of its records, with each
/// statement bounded in-band by [`rows_within`] until `until`; the rebuild, CPU work no timer can
/// interrupt, is the caller's, after the read share. The lines are at most the segment's body,
/// [`fbx_budget::SEGMENT_BODY_MAX`] bytes, as a rebuild holds them anyway.
async fn fetch_within(
    client: &Client,
    first: u64,
    until: Instant,
    bound: Duration,
) -> Result<Option<(tokio_postgres::Row, u64, Vec<tokio_postgres::Row>)>, IoError> {
    use tokio_postgres::types::Type;
    let at = seq_param(first)?;
    let rows = rows_within(
        client,
        until,
        bound,
        "SELECT last, end_hash, generation FROM segment WHERE first = $1",
        &[(&at, Type::INT8)],
    )
    .await?;
    let Some(row) = rows.into_iter().next() else {
        return Ok(None);
    };
    let last = seq_value(row.get(0))?;
    let to = seq_param(last)?;
    let lines = rows_within(
        client,
        until,
        bound,
        "SELECT line FROM journal WHERE seq BETWEEN $1 AND $2 ORDER BY seq",
        &[(&at, Type::INT8), (&to, Type::INT8)],
    )
    .await?;
    Ok(Some((row, last, lines)))
}

pub(crate) async fn segment_page(
    client: &impl GenericClient,
    first: u64,
) -> Result<Vec<SegmentKey>, IoError> {
    let limit = i64::try_from(fbx_budget::REPLAY_CHUNK)
        .map_err(|_e| IoError::invalid("a page past i64::MAX"))?;
    client
        .query(
            "SELECT generation, first FROM segment WHERE first >= $1 ORDER BY first LIMIT $2",
            &[&seq_param(first)?, &limit],
        )
        .await?
        .iter()
        .map(|r| Ok(SegmentKey::new(generation(r.get(0))?, seq_value(r.get(1))?)))
        .collect()
}

pub(crate) async fn next_defined_at(
    client: &impl GenericClient,
    first: u64,
) -> Result<Option<UtcMicros>, IoError> {
    client
        .query_opt(
            "SELECT (extract(epoch FROM defined_at) * 1000000)::bigint FROM segment \
             WHERE first > $1 ORDER BY first LIMIT 1",
            &[&seq_param(first)?],
        )
        .await?
        .map(|r| {
            u64::try_from(r.get::<_, i64>(0))
                .map(UtcMicros::new)
                .map_err(|_e| IoError::invalid("a definition time before 1970"))
        })
        .transpose()
}

pub(crate) async fn walk_mark(client: &impl GenericClient) -> Result<WalkMark, IoError> {
    let row = client
        .query_one(
            "SELECT through, through_generation, through_hash, breach_first, breach_generation, \
                    breach FROM archive_walk WHERE id = 1",
            &[],
        )
        .await?;
    let through = match (
        row.get::<_, Option<&[u8]>>(1),
        row.get::<_, Option<&[u8]>>(2),
    ) {
        (Some(g), Some(h)) => Some(Checkpoint::new(
            Position::new(generation(g)?, seq_value(row.get(0))?),
            hash(h)?,
        )),
        _ => None,
    };
    let breach = match (
        row.get::<_, Option<i64>>(3),
        row.get::<_, Option<&[u8]>>(4),
        row.get::<_, Option<String>>(5),
    ) {
        (Some(first), Some(g), Some(why)) => Some(Breach {
            key: SegmentKey::new(generation(g)?, seq_value(first)?),
            why,
        }),
        _ => None,
    };
    Ok(WalkMark { through, breach })
}

async fn tail(client: &impl GenericClient) -> Result<Option<Checkpoint>, IoError> {
    client
        .query_opt(
            "SELECT seq, generation, hash FROM journal ORDER BY seq DESC LIMIT 1",
            &[],
        )
        .await?
        .map(|r| {
            let hash: &[u8] = r.get(2);
            Ok(Checkpoint::new(
                Position::new(generation(r.get(1))?, seq_value(r.get(0))?),
                RecordHash::from_bytes(
                    hash.try_into()
                        .map_err(|_e| IoError::invalid("a hash is not 32 bytes"))?,
                ),
            ))
        })
        .transpose()
}

async fn build(client: &impl GenericClient, first: u64, last: u64) -> Result<Segment, IoError> {
    let rows = client
        .query(
            "SELECT line FROM journal WHERE seq BETWEEN $1 AND $2 ORDER BY seq",
            &[&seq_param(first)?, &seq_param(last)?],
        )
        .await?;
    cut_rows(&rows, first, last)
}

/// The segment of records `first` to `last` from their journal `rows`, each holding one line.
fn cut_rows(rows: &[tokio_postgres::Row], first: u64, last: u64) -> Result<Segment, IoError> {
    let records = rows
        .iter()
        .map(|r| Record::parse_line(r.get(0)))
        .collect::<Result<Vec<_>, _>>()?;
    let complete = records.first().map(|r| r.position.seq()) == Some(first)
        && records.last().map(|r| r.position.seq()) == Some(last);
    if !complete {
        return Err(IoError::chain_break(format!(
            "records {first} to {last} are not all present"
        )));
    }
    Ok(Segment::cut(&records)?)
}

/// The background walk's durable mark (plan 1j section 4.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkMark {
    /// The end of the last segment the walk has compared, and its hash; `None` before any.
    pub through: Option<Checkpoint>,
    /// The first breach any walk found; once recorded, every later start refuses.
    pub breach: Option<Breach>,
}

/// A segment whose object breaks the archive: missing before its expiry, other bytes, or a lock
/// that is not compliance mode to its deadline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Breach {
    /// The segment's key.
    pub key: SegmentKey,
    /// What is wrong with its object.
    pub why: String,
}

impl Breach {
    /// The breach as the integrity breach that stops the writer and refuses every later start,
    /// naming the key (plan 1j section 4.2).
    #[must_use]
    pub fn to_error(&self) -> IoError {
        IoError::integrity_breach(format!(
            "the archive walk found a breach at segment {}: {}; every start refuses until the \
             on-call clears it",
            self.key, self.why
        ))
    }
}

/// The most segments one definition page may hold (spec 1n section 3).
const MAX_DEFINITION_PAGE: i64 = 100;
/// The query used to page segment definitions.
pub const SEGMENT_DEFINITIONS: &str = "
WITH head AS (
  SELECT generation, last, end_hash FROM segment ORDER BY first DESC LIMIT 1
), page AS (
  SELECT generation, first, last, end_hash FROM segment
  WHERE first > $1 AND ($2::bigint IS NULL OR last <= $2)
  ORDER BY first LIMIT $3
)
SELECT EXISTS (SELECT 1 FROM head),
       (SELECT generation FROM head), (SELECT last FROM head),
       (SELECT end_hash FROM head),
       EXISTS (SELECT 1 FROM segment WHERE last = $1),
       EXISTS (SELECT 1 FROM segment WHERE last = $2),
       p.generation, p.first, p.last, p.end_hash,
       (SELECT generation FROM journal ORDER BY seq DESC LIMIT 1)
FROM (SELECT 1) AS one LEFT JOIN page p ON true ORDER BY p.first";
const KIND_PAGE: &str = "SELECT line FROM journal WHERE kind = $1 AND seq > $2 AND seq <= $3 \
                         ORDER BY seq LIMIT $4";
const NEWEST_OF_KIND: &str = "SELECT line FROM journal WHERE kind = $1 AND seq > $2 \
                              AND seq <= $3 ORDER BY seq DESC LIMIT 1";
const RECORD_AT: &str = "SELECT line FROM journal WHERE seq = $1";
const RECORDS_PAGE: &str = "SELECT line FROM journal WHERE seq > $1 ORDER BY seq LIMIT $2";
const GENERATION_STARTS: &str = "SELECT generation, seq, kind FROM journal \
                                 WHERE kind IN ('launch', 'region_loss_recovery', 'format_upgrade')";
/// The most outcomes one published page may hold.
const MAX_PUBLISHED_PAGE: i64 = 1_000;
const PUBLISHED_PAGE: &str = "SELECT c.line, o.seq, o.generation, EXISTS (\
       SELECT 1 FROM journal r WHERE r.kind = 'region_loss_recovery' \
       AND r.seq > (c.line::jsonb -> 'body' -> 'last' ->> 'seq')::bigint AND r.seq < c.seq) \
     FROM journal c JOIN journal o ON o.kind = 'outcome' \
       AND o.seq >= split_part(c.line::jsonb -> 'body' ->> 'segment', '/', 2)::bigint \
       AND o.seq <= (c.line::jsonb -> 'body' -> 'last' ->> 'seq')::bigint \
     WHERE c.kind = 'segment_confirmed' AND (c.seq, o.seq) > ($1, $2) \
     ORDER BY c.seq, o.seq LIMIT $3";
const OTHERS_IN_RANGE: &str = "SELECT count(*) FROM journal WHERE seq >= $1 AND seq <= $2 \
                               AND generation <> $3";
const OLDEST_OF_KIND: &str = "SELECT line FROM journal WHERE kind = $1 AND seq > $2 \
                              AND seq <= $3 ORDER BY seq LIMIT 1";
const NEWEST_BALANCE: &str = "SELECT line FROM journal WHERE kind = 'balance' \
                              AND (line::jsonb ->> 'account') = $1 \
                              AND (line::jsonb -> 'body' ->> 'asset') = $2 AND seq <= $3 \
                              ORDER BY seq DESC LIMIT 1";

/// Every read a restore makes beyond the replay, as (name, SQL, sample arguments, the index it
/// ranges over), so a test can check each has an index path.
pub const RESTORE_READS: [(&str, &str, &str, &str); 4] = [
    (
        "kind_page",
        KIND_PAGE,
        "'seal', 0, 100, 1000",
        "journal_kind_seq",
    ),
    (
        "newest_of_kind",
        NEWEST_OF_KIND,
        "'seal', 0, 100",
        "journal_kind_seq",
    ),
    (
        "oldest_of_kind",
        OLDEST_OF_KIND,
        "'seal', 0, 100",
        "journal_kind_seq",
    ),
    (
        "newest_balance",
        NEWEST_BALANCE,
        "'00000000000000000000000000000001', 'BTC', 100",
        "journal_balance_account_asset_seq",
    ),
];

/// Whether the journal `client` reads is a mainnet journal.
///
/// It is when its record at `seq` 1 is a launch whose terms are mainnet terms
/// ([`launches_mainnet`]); an empty journal is not. It is one read in a read-only transaction,
/// so it takes no lease and writes nothing.
///
/// # Errors
///
/// Fails on a database error, a read that outlasts its bound or a line that is not a record.
pub async fn is_mainnet(client: &mut Client) -> Result<bool, IoError> {
    Ok(launch_record(client)
        .await?
        .as_ref()
        .is_some_and(launches_mainnet))
}

/// The journal's record at `seq` 1, its launch, or none for an empty journal (spec 1z section
/// 3). It is one read in a read-only transaction, so it takes no lease and writes nothing.
///
/// # Errors
///
/// Fails on a database error, a read that outlasts its bound or a line that is not a record.
pub async fn launch_record(client: &mut Client) -> Result<Option<Record>, IoError> {
    bounded(fbx_budget::STATEMENT_BOUND, async {
        let read = client.build_transaction().read_only(true).start().await?;
        let launch = read.query_opt(RECORD_AT, &[&seq_param(1)?]).await?;
        read.commit().await?;
        Ok(launch
            .map(|row| Record::parse_line(row.get(0)))
            .transpose()?)
    })
    .await
}

/// The kind of the first record of `generation` in the journal `client` reads, or none if the
/// journal holds no record of it (plan 1zm).
///
/// A generation's first record is the only one that may start it: a `launch`, a
/// `region_loss_recovery` or a `format_upgrade`, as the database enforces. So it is found among
/// those records through `journal_kind_seq`, and the read does not grow with the records before
/// the generation.
///
/// # Errors
///
/// Fails on a database error or a read that outlasts its bound.
pub async fn generation_first_kind(
    client: &Client,
    generation: Generation,
) -> Result<Option<String>, IoError> {
    bounded(fbx_budget::STATEMENT_BOUND, async {
        Ok(generation_starts(client)
            .await?
            .into_iter()
            .filter(|(g, _, _)| *g == generation)
            .min_by_key(|(_, seq, _)| *seq)
            .map(|(_, _, kind)| kind))
    })
    .await
}

/// Every record that starts a generation, its generation, sequence number and kind: the only
/// read of them, so its plan can be nothing but `journal_kind_seq`'s three kinds, with no bound on
/// `seq` that would let the planner walk `journal_pkey` instead (plan 1zm slice 2).
async fn generation_starts(
    client: &impl GenericClient,
) -> Result<Vec<(Generation, i64, String)>, IoError> {
    client
        .query(GENERATION_STARTS, &[])
        .await?
        .iter()
        .map(|r| Ok((generation(r.get(0))?, r.get(1), r.get(2))))
        .collect()
}

/// Whether `launch`, a journal's record at `seq` 1, launches a mainnet journal.
///
/// It does when it is a launch whose terms are mainnet terms
/// ([`fbx_journal::Custody::is_mainnet`], the rule the writer's replay keeps; spec 1m section 1,
/// "One kind per journal").
#[must_use]
pub fn launches_mainnet(launch: &Record) -> bool {
    matches!(
        launch.body,
        Body::Launch {
            custody: Some(ref terms),
            ..
        } if terms.is_mainnet()
    )
}

pub(crate) fn seq_param(seq: u64) -> Result<i64, IoError> {
    i64::try_from(seq).map_err(|_e| IoError::invalid("a sequence number above i64::MAX"))
}

pub(crate) fn seq_value(seq: i64) -> Result<u64, IoError> {
    u64::try_from(seq).map_err(|_e| IoError::invalid("a negative sequence number"))
}

fn generation(bytes: &[u8]) -> Result<Generation, IoError> {
    let raw: [u8; 16] = bytes
        .try_into()
        .map_err(|_e| IoError::invalid("a generation is not 16 bytes"))?;
    Ok(Generation::new(u128::from_be_bytes(raw)))
}

fn hash(bytes: &[u8]) -> Result<RecordHash, IoError> {
    let raw: [u8; 32] = bytes
        .try_into()
        .map_err(|_e| IoError::invalid("a hash is not 32 bytes"))?;
    Ok(RecordHash::from_bytes(raw))
}

/// One segment of the active chain, as the verifier's source call serves it (spec 1n section 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentDefinition {
    /// The segment's generation, which an inherited segment keeps.
    pub generation: Generation,
    /// The first record's sequence number.
    pub first_seq: u64,
    /// The last record's sequence number.
    pub last_seq: u64,
    /// The hash of the record at `last_seq`.
    pub end_hash: RecordHash,
}

/// One bounded page of active-chain segment definitions (spec 1n section 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentDefinitions {
    /// The active generation.
    pub generation: Generation,
    /// The chain's last defined record and its hash.
    pub head: Checkpoint,
    /// The page's segments, in active-chain order.
    pub segments: Vec<SegmentDefinition>,
    /// The last `last_seq`, or `None` when the page ends at the head.
    pub next: Option<u64>,
}

/// An outcome made public by its segment's confirmation (record format 2, section 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Published {
    /// The outcome.
    pub outcome: Position,
    /// The confirmation's position: the watermark of an answer that shows the outcome.
    pub watermark: Position,
    /// The publication time: the confirmation's time.
    pub time: UtcMicros,
    /// The error of the reading that stamped it.
    pub clock_error_ns: u64,
    /// Whether that error is above 1 ms, so the time is uncertain.
    pub uncertain: bool,
    /// Whether a recovery on the active chain lies between the segment and its confirmation:
    /// the report "may have been published earlier".
    pub earlier: bool,
}

fn segment_fits(size: usize, limit: usize) -> bool {
    size <= limit
}

#[cfg(test)]
mod segment_bound_tests {
    use super::segment_fits;

    #[test]
    fn segment_size_bound_accepts_under_and_rejects_over() {
        let limit = fbx_budget::SEGMENT_BODY_MAX;
        assert!(segment_fits(0, limit));
        assert!(segment_fits(limit, limit));
        assert!(segment_fits(limit.checked_sub(1).expect("a size"), limit));
        assert!(!segment_fits(limit.checked_add(1).expect("a size"), limit));
    }
}

#[cfg(test)]
mod bound_tests {
    use fbx_budget::TICK;
    use tokio::time::Instant;

    use super::bounded;
    use crate::error::IoError;

    #[tokio::test(start_paused = true)]
    async fn a_wait_past_its_bound_ends_at_that_bound() {
        let started = Instant::now();
        let err = bounded(TICK, std::future::pending::<Result<(), IoError>>())
            .await
            .expect_err("a wait that never ends is no answer");
        let waited = started.elapsed();
        assert_eq!(
            err.to_string(),
            format!(
                "storage: the journal database gave no answer in {} ms",
                TICK.as_millis()
            )
        );
        let twice = TICK.checked_mul(2).expect("twice a tick");
        assert!(waited >= TICK && waited < twice, "waited {waited:?}");
    }
}
