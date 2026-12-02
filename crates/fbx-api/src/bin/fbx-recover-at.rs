//! `fbx-recover-at`: a test fixture, not a recovery procedure (spec 1y section 3).
//!
//! It lets fbx-custody's tests ask "the exchange came back at an earlier cut; does custody
//! cope?". It must never be used to recover a real journal: it refuses every mainnet journal and
//! is built only with the `test-util` feature, which the production image never names.
//!
//! `fbx-recover-at --at <seq> --generation <32 hex> [--verified <gen>:<seq>:<hash>]` reads
//! `FBX_JOURNAL_URL`, `FBX_ADMIN_URL`, `FBX_BUCKET`, `FBX_BACKUP_POSITION` (`verifier`, the
//! default, or `primary`), `FBX_ENVIRONMENT` and `FBX_RETENTION_DAYS` (the span the walk of the
//! bucket checks each record's lock for, through `fbx_api::retention::retention_for` as install
//! and the server read it: `RECORD_RETENTION` in production, which refuses any value but 2557
//! before it connects, else the days given), `FBX_ARCHIVE_EXPIRY_DAYS` (the bucket's
//! expiry, through `fbx_api::retention::archive_expiry_for` as the server reads it: required in
//! every phase but production, refused in production, and judged at a trusted time: `FBX_CHRONYC`, default `chronyc`, must say the clock is trusted, or no expiry is excused), `FBX_S3_PATH_STYLE` and the AWS SDK's own settings, as `fbx-exchange` reads them. It refuses two URLs that name different databases. When `FBX_STATE_DIR` is set, a breach marker there (or a partial one) refuses the run before anything connects. Under the writer lease it
//! first refuses a breach an archive walk recorded (plan 1j section 4.2), before it changes anything, then finds the floor the exchange's own `verified_run` would answer, checks the cut against the segments the bucket holds, and in one transaction deletes
//! the journal and segment rows past the cut and appends the recovery record of a new
//! generation. It prints one JSON line on standard output and exits 0 when the recovery is
//! committed and the lease released, 2 when it refused before any commit, 3 when the recovery is
//! committed but the release or the report failed, and 4 when the commit's outcome is unknown.
//!
//! Test seams: `FBX_RECOVER_AT_STOP` names a stop point, and `FBX_RECOVER_AT_BOUND_MS` replaces
//! the sessions' bound (`fbx_budget::WRITER_TRANSACTION_BOUND`) for a test that holds a commit.

use std::collections::BTreeSet;
use std::io::Write as _;
use std::process::ExitCode;
use std::time::Duration;

use aws_config::BehaviorVersion;
use fbx_api::recover_at::orphans;
use fbx_api::retention::{archive_expiry_for, environment_named, retention_for};
use fbx_api::{BackupPosition, VerifiedRun, read_chronyc};
use fbx_io::{Archiver, BreachMarker, IoError, JournalDb, SegmentStore, is_mainnet};
use fbx_journal::{
    Chain, Checkpoint, Generation, Position, Record, RecordHash, Segment, SegmentKey, UtcMicros,
    walk,
};
use tokio_postgres::{Client, NoTls};

const LINE: &str = "fbx-recover-at: test fixture, not a recovery procedure";
const REFUSED: u8 = 2;
const UNRELEASED: u8 = 3;
const UNKNOWN: u8 = 4;
const HOLDER: &str = "fbx-recover-at";
const LEASE: Duration = fbx_budget::DEFAULT_LEASE;
const BOUND: Duration = fbx_budget::WRITER_TRANSACTION_BOUND;
const BUCKET_LEASE: Duration = fbx_budget::INSTALL_LEASE;
const SETTLE: &str = "BEGIN; SELECT 1 FROM public.lease WHERE id = 1 FOR UPDATE; SELECT seq, encode(generation, 'hex') FROM public.journal ORDER BY seq DESC LIMIT 1; COMMIT;";
/// Moves an archive walk mark past the cut back to the segment ending at the cut, or to the
/// start when no segment ends there, keeping any recorded breach (plan 1j section 4.2).
const WALK_MARK_TO_CUT: &str = "UPDATE public.archive_walk w SET through = coalesce(s.last, 0), through_generation = s.generation, through_hash = s.end_hash FROM (SELECT 1) one LEFT JOIN public.segment s ON s.last = $1 WHERE w.id = 1 AND w.through > $1";
const IDENTITY: &str = "SELECT (SELECT system_identifier FROM pg_catalog.pg_control_system())::text, (SELECT oid FROM pg_catalog.pg_database WHERE datname = pg_catalog.current_database())::bigint, (SELECT generation FROM public.journal WHERE seq = 1), (SELECT hash FROM public.journal WHERE seq = 1), pg_catalog.pg_postmaster_start_time()::text, pg_catalog.pg_is_in_recovery()";
const USAGE: &str =
    "usage: fbx-recover-at --at <seq> --generation <32 hex> [--verified <gen>:<seq>:<hash>]";

/// How a run ended short of exit 0.
enum Failure {
    /// Refused before any commit: exit 2.
    Refused(String),
    /// Committed, but the release or the report failed: exit 3.
    Unreleased(String),
    /// The commit's outcome is unknown: exit 4.
    Unknown(String),
}

fn refused(why: impl Into<String>) -> Failure {
    Failure::Refused(why.into())
}

/// A database error with its causes, which `tokio_postgres::Error`'s own text leaves out.
fn pg(e: &tokio_postgres::Error) -> String {
    let mut text = e.to_string();
    let mut cause = std::error::Error::source(e);
    while let Some(next) = cause {
        text.push_str(": ");
        text.push_str(&next.to_string());
        cause = next.source();
    }
    text
}

/// A test-util stop point, named by `FBX_RECOVER_AT_STOP`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    None,
    FailAfterDelete,
    HoldBeforeCommit,
    LoseCommitAnswer,
    LoseCommitAnswerAndReconnect,
    FailRelease,
}

impl Stop {
    fn from_env() -> Result<Self, Failure> {
        Ok(match setting("FBX_RECOVER_AT_STOP")?.as_deref() {
            None => Self::None,
            Some("fail_after_delete") => Self::FailAfterDelete,
            Some("hold_before_commit") => Self::HoldBeforeCommit,
            Some("lose_commit_answer") => Self::LoseCommitAnswer,
            Some("lose_commit_answer_and_reconnect") => Self::LoseCommitAnswerAndReconnect,
            Some("fail_release") => Self::FailRelease,
            Some(other) => {
                return Err(refused(format!(
                    "FBX_RECOVER_AT_STOP {other:?} is not a stop point"
                )));
            }
        })
    }

    const fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::FailAfterDelete => "fail_after_delete",
            Self::HoldBeforeCommit => "hold_before_commit",
            Self::LoseCommitAnswer => "lose_commit_answer",
            Self::LoseCommitAnswerAndReconnect => "lose_commit_answer_and_reconnect",
            Self::FailRelease => "fail_release",
        }
    }

    async fn hold(self, pid: i32) -> Result<(), Failure> {
        eprintln!("fbx-recover-at: stop point {} pid {pid}", self.name());
        tokio::task::spawn_blocking(|| {
            let mut line = String::new();
            std::io::stdin().read_line(&mut line).map(|_| ())
        })
        .await
        .map_err(|e| refused(format!("the stop point's wait: {e}")))?
        .map_err(|e| refused(format!("the stop point's wait: {e}")))
    }
}

/// Where the floor comes from, as `fbx-exchange` reads `FBX_BACKUP_POSITION`.
enum Floor {
    Primary,
    Verifier(Checkpoint),
}

struct Settings {
    journal_url: String,
    admin_url: String,
    bucket: String,
    retention: Duration,
    expiry: Option<Duration>,
    chronyc: String,
    path_style: bool,
    bound: Duration,
    at: u64,
    generation: Generation,
    floor: Floor,
    stop: Stop,
}

fn setting(name: &str) -> Result<Option<String>, Failure> {
    match std::env::var(name) {
        Ok(value) if value.trim().is_empty() => Err(refused(format!("{name} is set but empty"))),
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(refused(format!("{name} is not Unicode"))),
    }
}

fn required(name: &str) -> Result<String, Failure> {
    setting(name)?.ok_or_else(|| refused(format!("{name} must be set")))
}

fn retention() -> Result<(Duration, Option<Duration>), Failure> {
    let environment = environment_named(required("FBX_ENVIRONMENT")?).map_err(refused)?;
    let record = retention_for(&environment, &required("FBX_RETENTION_DAYS")?)
        .map(|r| r.record)
        .map_err(|e| refused(e.to_string()))?;
    let expiry = archive_expiry_for(&environment, setting("FBX_ARCHIVE_EXPIRY_DAYS")?.as_deref())
        .map_err(|e| refused(e.to_string()))?;
    Ok((record, expiry))
}

/// Refuses on a breach marker in `FBX_STATE_DIR`, when it is set, before anything connects
/// (plan 1j hardening, Codex round 2 finding 4): the exchange's marker of a breach it could not
/// record, or a partial one.
fn unmarked() -> Result<(), Failure> {
    let Some(dir) = setting("FBX_STATE_DIR")? else {
        return Ok(());
    };
    BreachMarker::open(&dir)
        .and_then(|marker| marker.refuse_if_marked())
        .map_err(|e| refused(format!("FBX_STATE_DIR {dir}: {e}")))
}

fn generation_arg(name: &str, text: &str) -> Result<Generation, Failure> {
    if text.len() != 32 || !text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(refused(format!(
            "{name} {text:?} is not 32 lowercase hex digits"
        )));
    }
    u128::from_str_radix(text, 16)
        .map(Generation::new)
        .map_err(|_e| refused(format!("{name} {text:?} is not 32 lowercase hex digits")))
}

fn checkpoint_arg(text: &str) -> Result<Checkpoint, Failure> {
    let bad = || refused(format!("--verified {text:?} is not <gen>:<seq>:<hash>"));
    let mut parts = text.split(':');
    let (Some(generation), Some(seq), Some(hash), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(bad());
    };
    let generation = generation_arg("--verified", generation)?;
    let seq: u64 = seq.parse().map_err(|_e| bad())?;
    let hash: RecordHash = hash.parse().map_err(|_e| bad())?;
    Ok(Checkpoint::new(Position::new(generation, seq), hash))
}

impl Settings {
    fn read() -> Result<Self, Failure> {
        let journal_url = required("FBX_JOURNAL_URL")?;
        let admin_url = required("FBX_ADMIN_URL")?;
        let bucket = required("FBX_BUCKET")?;
        let (retention, expiry) = retention()?;
        let chronyc = setting("FBX_CHRONYC")?.unwrap_or_else(|| "chronyc".to_owned());
        let path_style = match setting("FBX_S3_PATH_STYLE")?.as_deref() {
            None | Some("0") => false,
            Some("1") => true,
            Some(other) => {
                return Err(refused(format!(
                    "FBX_S3_PATH_STYLE must be 0 or 1, not {other:?}"
                )));
            }
        };
        let bound = match setting("FBX_RECOVER_AT_BOUND_MS")? {
            None => BOUND,
            Some(ms) => ms
                .parse::<u64>()
                .ok()
                .filter(|ms| *ms > 0)
                .map(Duration::from_millis)
                .ok_or_else(|| {
                    refused(format!(
                        "FBX_RECOVER_AT_BOUND_MS must be milliseconds above 0, not {ms:?}"
                    ))
                })?,
        };
        let (mut at, mut generation, mut verified) = (None, None, None);
        let args: Vec<String> = std::env::args_os()
            .skip(1)
            .map(|arg| {
                arg.into_string().map_err(|arg| {
                    refused(format!(
                        "the argument {} is not Unicode; {USAGE}",
                        arg.display()
                    ))
                })
            })
            .collect::<Result<_, _>>()?;
        let mut words = args.iter();
        while let Some(flag) = words.next() {
            let slot = match flag.as_str() {
                "--at" => &mut at,
                "--generation" => &mut generation,
                "--verified" => &mut verified,
                _ => return Err(refused(USAGE)),
            };
            let Some(value) = words.next() else {
                return Err(refused(format!("{flag} needs a value; {USAGE}")));
            };
            if slot.replace(value.clone()).is_some() {
                return Err(refused(format!("{flag} is given twice; {USAGE}")));
            }
        }
        let at = at.ok_or_else(|| refused(format!("--at must be given; {USAGE}")))?;
        let at: u64 = at
            .parse()
            .ok()
            .filter(|seq| *seq > 0)
            .ok_or_else(|| refused(format!("--at {at:?} is not a sequence number")))?;
        let generation =
            generation.ok_or_else(|| refused(format!("--generation must be given; {USAGE}")))?;
        let generation = generation_arg("--generation", &generation)?;
        let position = setting("FBX_BACKUP_POSITION")?.unwrap_or_else(|| "verifier".to_owned());
        let floor = match (position.as_str(), verified) {
            ("primary", None) => Floor::Primary,
            ("primary", Some(_)) => {
                return Err(refused(
                    "--verified is refused under FBX_BACKUP_POSITION=primary: the floor is the \
                     archive's acknowledged checkpoint",
                ));
            }
            ("verifier", Some(text)) => Floor::Verifier(checkpoint_arg(&text)?),
            ("verifier", None) => {
                return Err(refused(
                    "--verified must be given under FBX_BACKUP_POSITION=verifier: a stopped \
                     exchange keeps no verifier checkpoint",
                ));
            }
            _ => {
                return Err(refused("FBX_BACKUP_POSITION must be primary or verifier"));
            }
        };
        Ok(Self {
            journal_url,
            admin_url,
            bucket,
            retention,
            expiry,
            chronyc,
            path_style,
            bound,
            at,
            generation,
            floor,
            stop: Stop::from_env()?,
        })
    }
}

/// What a committed recovery prints.
struct Report {
    parent: Checkpoint,
    generation: Generation,
    orphaned: Vec<SegmentKey>,
}

impl Report {
    fn line(&self) -> String {
        let orphaned: Vec<serde_json::Value> = self
            .orphaned
            .iter()
            .map(|key| {
                serde_json::json!({
                    "gen": format!("{:032x}", key.generation().get()),
                    "first": key.first(),
                })
            })
            .collect();
        serde_json::json!({
            "parent": {
                "gen": format!("{:032x}", self.parent.position.generation().get()),
                "seq": self.parent.position.seq(),
                "hash": self.parent.hash.to_string(),
            },
            "generation": format!("{:032x}", self.generation.get()),
            "recovery_seq": self.parent.position.seq().saturating_add(1),
            "orphaned": orphaned,
        })
        .to_string()
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    eprintln!("{LINE}");
    match Box::pin(run()).await {
        Ok(report) => {
            let mut out = std::io::stdout().lock();
            match writeln!(out, "{}", report.line()).and_then(|()| out.flush()) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("fbx-recover-at: recovered, but the report failed: {e}");
                    ExitCode::from(UNRELEASED)
                }
            }
        }
        Err(Failure::Refused(why)) => {
            eprintln!("fbx-recover-at: {why}");
            ExitCode::from(REFUSED)
        }
        Err(Failure::Unreleased(why)) => {
            eprintln!("fbx-recover-at: recovered (committed), but {why}");
            ExitCode::from(UNRELEASED)
        }
        Err(Failure::Unknown(why)) => {
            eprintln!("fbx-recover-at: {why}");
            ExitCode::from(UNKNOWN)
        }
    }
}

async fn session(name: &str, url: &str, bound: Duration) -> Result<Client, String> {
    let (client, connection) = tokio_postgres::connect(url, NoTls)
        .await
        .map_err(|e| format!("{name}: {}", pg(&e)))?;
    tokio::spawn(connection);
    let bound = bound.as_millis();
    client
        .batch_execute(&format!(
            "SET transaction_timeout = '{bound}ms'; SET lock_timeout = '{bound}ms'"
        ))
        .await
        .map_err(|e| format!("{name}: {}", pg(&e)))?;
    Ok(client)
}

async fn admin_session(url: &str, bound: Duration) -> Result<Client, String> {
    session("FBX_ADMIN_URL", url, bound).await
}

/// What one session says of the database it reached.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Identity {
    /// The cluster's `system_identifier`, which a physical replica or clone keeps.
    system: String,
    /// The database's oid.
    database: i64,
    /// The launch row's generation and hash.
    launch: Option<(Vec<u8>, Vec<u8>)>,
    /// `pg_postmaster_start_time()`: one running server, not a copy of it.
    started: String,
    /// `pg_is_in_recovery()`: a standby.
    standby: bool,
}

async fn identity(client: &Client) -> Result<Identity, String> {
    let row = client.query_one(IDENTITY, &[]).await.map_err(|e| pg(&e))?;
    let (generation, hash): (Option<Vec<u8>>, Option<Vec<u8>>) = (row.get(2), row.get(3));
    Ok(Identity {
        system: row.get(0),
        database: row.get(1),
        launch: generation.zip(hash),
        started: row.get(4),
        standby: row.get(5),
    })
}

/// Accepts only two sessions on one running, writable server and one database of it.
fn one_writable_server(admin: &Identity, journal: &Identity) -> Result<(), String> {
    if admin.standby || journal.standby {
        return Err(
            "a session reached a standby (pg_is_in_recovery): this fixture changes only a \
             writable database"
                .to_owned(),
        );
    }
    if admin != journal {
        return Err(
            "FBX_JOURNAL_URL and FBX_ADMIN_URL name different databases (cluster, database, \
             launch record or server start): this fixture changes only one database, under its \
             own lease"
                .to_owned(),
        );
    }
    Ok(())
}

/// Refuses unless both URLs name one database of one running, writable server: the mainnet
/// check, the lease and the change must all be on it. Answers the admin session's identity.
async fn one_database(s: &Settings, admin: &Client) -> Result<Identity, Failure> {
    let mut journal = session("FBX_JOURNAL_URL", &s.journal_url, s.bound)
        .await
        .map_err(refused)?;
    let theirs = identity(&journal)
        .await
        .map_err(|e| refused(format!("FBX_JOURNAL_URL: {e}")))?;
    let ours = identity(admin)
        .await
        .map_err(|e| refused(format!("FBX_ADMIN_URL: {e}")))?;
    one_writable_server(&ours, &theirs).map_err(refused)?;
    if is_mainnet(&mut journal)
        .await
        .map_err(|e| refused(format!("FBX_JOURNAL_URL: {e}")))?
    {
        return Err(refused(
            "the journal is a mainnet journal: this test fixture refuses every mainnet journal",
        ));
    }
    Ok(ours)
}

/// Accepts the lease-holding connection only when the launch record it reads is the proved
/// one. `JournalDb` offers no raw query, so the launch record is what it can prove there.
fn lease_connection_reaches_the_proof(
    proof: &Identity,
    launch: Option<(Vec<u8>, Vec<u8>)>,
) -> Result<(), String> {
    if let Some(reached) = launch
        && proof.launch.as_ref() == Some(&reached)
    {
        return Ok(());
    }
    Err(
        "the lease connection of FBX_JOURNAL_URL reached a database whose launch record is not \
         the proved one: the lease was released and nothing else changed, but the lease epoch \
         on that database advanced"
            .to_owned(),
    )
}

/// The launch record's generation and hash, as the lease-holding connection reads them.
async fn lease_launch(db: &JournalDb) -> Result<Option<(Vec<u8>, Vec<u8>)>, Failure> {
    Ok(record_at(db, 1).await?.map(|(record, hash)| {
        (
            record.position.generation().get().to_be_bytes().to_vec(),
            hash.as_bytes().to_vec(),
        )
    }))
}

async fn s3_client(path_style: bool) -> aws_sdk_s3::Client {
    let attempt = fbx_budget::bucket_attempt(BUCKET_LEASE);
    let sdk = aws_config::defaults(BehaviorVersion::latest()).load().await;
    aws_sdk_s3::Client::from_conf(
        aws_sdk_s3::config::Builder::from(&sdk)
            .force_path_style(path_style)
            .timeout_config(
                aws_sdk_s3::config::timeout::TimeoutConfig::builder()
                    .operation_attempt_timeout(attempt)
                    .read_timeout(attempt)
                    .operation_timeout(fbx_budget::bucket_call(BUCKET_LEASE))
                    .build(),
            )
            .build(),
    )
}

fn system_now() -> UtcMicros {
    let micros = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_micros()).unwrap_or(u64::MAX)
        });
    UtcMicros::new(micros)
}

/// The time the archive probe judges expiry at (plan 1j hardening item 2): the system clock's,
/// once chrony says it is trusted as the server requires (`ClockHealth::is_fault`), or why there
/// is no trusted reading.
async fn trusted_now(chronyc: &str) -> Result<UtcMicros, String> {
    let health = read_chronyc(chronyc)
        .await
        .map_err(|e| format!("FBX_CHRONYC {chronyc}: {e}"))?;
    if health.is_fault() {
        return Err(format!(
            "FBX_CHRONYC {chronyc}: not synchronised, or its error is above CLOCK_BOUND"
        ));
    }
    Ok(system_now())
}

/// A time at which no segment is past its expiry: without a trusted reading the probe excuses
/// none.
const NO_EXCUSE: UtcMicros = UtcMicros::new(0);

async fn run() -> Result<Report, Failure> {
    let s = Settings::read()?;
    unmarked()?;
    let mut admin = admin_session(&s.admin_url, s.bound)
        .await
        .map_err(refused)?;
    let proof = one_database(&s, &admin).await?;
    if is_mainnet(&mut admin)
        .await
        .map_err(|e| refused(format!("FBX_ADMIN_URL: {e}")))?
    {
        return Err(refused(
            "the journal is a mainnet journal: this test fixture refuses every mainnet journal",
        ));
    }
    let store = SegmentStore::new(s3_client(s.path_style).await, &s.bucket)
        .with_body_limit(fbx_budget::bucket_attempt(BUCKET_LEASE))
        .with_retention(s.retention);
    let store = match s.expiry {
        Some(expiry) => store.with_expiry(expiry),
        None => store,
    };
    let mut db = match JournalDb::connect(&s.journal_url, HOLDER, LEASE).await {
        Ok(db) => db,
        Err(e) if e.is_held() => {
            return Err(refused("the lease is held; stop the exchange first"));
        }
        Err(e) => return Err(refused(format!("FBX_JOURNAL_URL: {e}"))),
    };
    let reached = match lease_launch(&db).await {
        Ok(launch) => lease_connection_reaches_the_proof(&proof, launch).map_err(refused),
        Err(e) => Err(e),
    };
    if let Err(why) = reached {
        let _ = db.release().await;
        return Err(why);
    }
    match Box::pin(under_lease(&s, &proof, &mut admin, &mut db, &store)).await {
        Ok(report) => {
            if s.stop == Stop::FailRelease {
                return Err(Failure::Unreleased(
                    "the lease was not released (stop point fail_release): let it lapse before \
                     the exchange restarts"
                        .to_owned(),
                ));
            }
            db.release().await.map_err(|e| {
                Failure::Unreleased(format!(
                    "the lease release failed ({e}): let it lapse before the exchange restarts"
                ))
            })?;
            Ok(report)
        }
        Err(Failure::Refused(why)) => {
            let _ = db.release().await;
            Err(Failure::Refused(why))
        }
        Err(other) => Err(other),
    }
}

fn storage(e: &IoError) -> Failure {
    refused(format!("the journal or the bucket: {e}"))
}

async fn record_at(db: &JournalDb, seq: u64) -> Result<Option<(Record, RecordHash)>, Failure> {
    let Some(record) = db.record_at(seq).await.map_err(|e| storage(&e))? else {
        return Ok(None);
    };
    let hash = record
        .hash()
        .map_err(|e| refused(format!("the record at {seq}: {e}")))?;
    Ok(Some((record, hash)))
}

async fn floor_of(
    s: &Settings,
    db: &mut JournalDb,
    store: &SegmentStore,
    active: Generation,
) -> Result<Checkpoint, Failure> {
    match s.floor {
        Floor::Primary => {
            let trusted = trusted_now(&s.chronyc).await;
            let now = trusted.as_ref().map_or(NO_EXCUSE, |now| *now);
            let acknowledged = Archiver::reconcile(db, store, now)
                .await
                .map_err(|e| match &trusted {
                    Err(why) if e.is_integrity_breach() || e.is_chain_break() => refused(format!(
                        "the journal or the bucket: {e}; the clock is not trusted, so no expiry \
                         is excused: {why}"
                    )),
                    _ => storage(&e),
                })?
                .acknowledged();
            acknowledged
                .filter(|checkpoint| checkpoint.position.generation() == active)
                .ok_or_else(|| {
                    refused(
                        "no verified position: the archive's acknowledged checkpoint is not in \
                         the journal's active generation, so verified_run would answer 503 backup",
                    )
                })
        }
        Floor::Verifier(checkpoint) => {
            let seq = checkpoint.position.seq();
            let held = record_at(db, seq).await?;
            let off = || {
                refused(format!(
                    "--verified {}:{} is not a checkpoint of the journal's active generation",
                    checkpoint.position, checkpoint.hash
                ))
            };
            let Some((record, hash)) = held else {
                return Err(off());
            };
            let label = HOLDER.to_owned();
            let now = system_now();
            let mut run = VerifiedRun::new(label.clone());
            let accepted = run.accept(
                BackupPosition {
                    bucket: label,
                    checkpoint,
                    verified_at: now,
                },
                active,
                Some(now),
                |at| (at == seq).then_some(hash),
            );
            if !accepted || record.position.generation() != checkpoint.position.generation() {
                return Err(off());
            }
            Ok(checkpoint)
        }
    }
}

fn segment_end(key: SegmentKey, bytes: &[u8]) -> Option<u64> {
    Segment::parse(&key, bytes)
        .ok()?
        .last()
        .map(|record| record.position.seq())
}

/// Under the lease, the admin session still reaches the proved server and database, and its
/// launch record is the one the lease's own connection reads.
async fn still_one_database(
    proof: &Identity,
    admin: &Client,
    launch_hash: RecordHash,
) -> Result<(), Failure> {
    let now = identity(admin)
        .await
        .map_err(|e| refused(format!("FBX_ADMIN_URL: {e}")))?;
    one_writable_server(proof, &now).map_err(refused)?;
    if now.launch.as_ref().map(|(_, hash)| hash.as_slice())
        != Some(launch_hash.as_bytes().as_slice())
    {
        return Err(refused(
            "FBX_JOURNAL_URL and FBX_ADMIN_URL name different databases: the launch record under \
             the lease is not the admin session's",
        ));
    }
    Ok(())
}

/// Refuses, before anything changes, a journal whose `archive_walk` row names a breach (plan 1j
/// hardening item 1): a recovery keeps the breach, so every start would refuse after it.
async fn no_recorded_breach(db: &JournalDb) -> Result<(), Failure> {
    match db.walk_mark().await.map_err(|e| storage(&e))?.breach {
        None => Ok(()),
        Some(breach) => Err(refused(format!(
            "a walk recorded a breach at segment {}: {}; a recovery would keep it and every start \
             would refuse, so nothing is changed: follow \"A recorded archive breach\" in \
             docs/pilot-runbook.md",
            breach.key, breach.why
        ))),
    }
}

async fn under_lease(
    s: &Settings,
    proof: &Identity,
    admin: &mut Client,
    db: &mut JournalDb,
    store: &SegmentStore,
) -> Result<Report, Failure> {
    no_recorded_breach(db).await?;
    let tail = db
        .tail()
        .await
        .map_err(|e| storage(&e))?
        .ok_or_else(|| refused("the journal is empty"))?;
    let active = tail.position.generation();
    let floor = floor_of(s, db, store, active).await?;
    if s.at < floor.position.seq() {
        return Err(refused(format!(
            "the cut {} is below the verified floor {}",
            s.at,
            floor.position.seq()
        )));
    }
    let (launch, launch_hash) = record_at(db, 1)
        .await?
        .ok_or_else(|| refused("the journal has no launch record"))?;
    let launch = launch.position.generation();
    still_one_database(proof, admin, launch_hash).await?;
    let segments = store.list().await.map_err(|e| storage(&e))?;
    let walked = walk(&segments, Checkpoint::before_launch(launch));
    let (at_record, at_hash) = record_at(db, s.at)
        .await?
        .ok_or_else(|| refused(format!("the journal holds no record at {}", s.at)))?;
    let on_the_walk = walked
        .active
        .iter()
        .any(|key| segments.get(key).and_then(|bytes| segment_end(*key, bytes)) == Some(s.at))
        && walked
            .records
            .iter()
            .any(|r| r.position == at_record.position && r.hash().ok() == Some(at_hash));
    if !on_the_walk {
        for key in db.segments().await.map_err(|e| storage(&e))? {
            let row = db.segment_row(key.first()).await.map_err(|e| storage(&e))?;
            if row.is_some_and(|(_, last)| last == s.at) && !segments.contains_key(&key) {
                return Err(refused(format!(
                    "the segment {key} ending at {} is defined but not in the bucket",
                    s.at
                )));
            }
        }
        return Err(refused(format!(
            "{} is not the last record of a stored segment on the active chain, with the \
             journal's hash there",
            s.at
        )));
    }
    for key in db.segments().await.map_err(|e| storage(&e))? {
        let row = db.segment_row(key.first()).await.map_err(|e| storage(&e))?;
        if key.first() <= s.at && row.is_some_and(|(_, last)| last > s.at) {
            return Err(refused(format!("the segment {key} spans the cut {}", s.at)));
        }
    }
    let mut used: BTreeSet<Generation> = db
        .generations_through(tail.position.seq())
        .await
        .map_err(|e| storage(&e))?;
    used.extend(segments.keys().map(|key| key.generation()));
    if used.contains(&s.generation) {
        return Err(refused(format!(
            "--generation {:032x} is already used by the journal or the bucket",
            s.generation.get()
        )));
    }
    let parent = Checkpoint::new(at_record.position, at_hash);
    let orphaned = orphans(&segments, launch, parent);
    let (_, recovery) = Chain::recover(
        s.generation,
        parent,
        at_record.format,
        orphaned.clone(),
        system_now(),
    )
    .map_err(|e| refused(format!("the recovery record: {e}")))?;
    let expected = Checkpoint::new(
        recovery.position,
        recovery
            .hash()
            .map_err(|e| refused(format!("the recovery record: {e}")))?,
    );
    let line = recovery
        .to_line()
        .map_err(|e| refused(format!("the recovery record: {e}")))?;
    db.renew().await.map_err(|e| storage(&e))?;
    Box::pin(change(s, proof, admin, db.epoch(), &line, expected)).await?;
    Ok(Report {
        parent,
        generation: s.generation,
        orphaned,
    })
}

async fn change(
    s: &Settings,
    proof: &Identity,
    admin: &mut Client,
    epoch: i64,
    line: &str,
    expected: Checkpoint,
) -> Result<(), Failure> {
    let at = i64::try_from(s.at).map_err(|_e| refused("--at is above i64::MAX"))?;
    let pid: i32 = admin
        .query_one("SELECT pg_backend_pid()", &[])
        .await
        .map_err(|e| refused(format!("FBX_ADMIN_URL: {}", pg(&e))))?
        .get(0);
    let failed =
        |e: tokio_postgres::Error| refused(format!("the change is rolled back: {}", pg(&e)));
    let txn = admin.transaction().await.map_err(failed)?;
    txn.execute("DELETE FROM public.segment WHERE first > $1", &[&at])
        .await
        .map_err(failed)?;
    txn.execute("DELETE FROM public.journal WHERE seq > $1", &[&at])
        .await
        .map_err(failed)?;
    txn.execute(WALK_MARK_TO_CUT, &[&at])
        .await
        .map_err(failed)?;
    if s.stop == Stop::FailAfterDelete {
        return Err(refused(
            "the change is rolled back: stop point fail_after_delete",
        ));
    }
    txn.execute(
        "SELECT public.fbx_append($1, $2)",
        &[&epoch, &vec![line.to_owned()]],
    )
    .await
    .map_err(failed)?;
    let row = txn
        .query_one(
            "SELECT seq, generation, hash FROM public.journal ORDER BY seq DESC LIMIT 1",
            &[],
        )
        .await
        .map_err(failed)?;
    let seq: i64 = row.get(0);
    let generation: &[u8] = row.get(1);
    let hash: &[u8] = row.get(2);
    let read_back = u64::try_from(seq).ok() == Some(expected.position.seq())
        && generation
            == expected
                .position
                .generation()
                .get()
                .to_be_bytes()
                .as_slice()
        && hash == expected.hash.as_bytes().as_slice();
    if !read_back {
        return Err(refused(
            "the change is rolled back: the new tail is not the recovery record",
        ));
    }
    if s.stop == Stop::HoldBeforeCommit {
        s.stop.hold(pid).await?;
    }
    let committed = match txn.commit().await {
        Err(e) => Err(pg(&e)),
        Ok(())
            if matches!(
                s.stop,
                Stop::LoseCommitAnswer | Stop::LoseCommitAnswerAndReconnect
            ) =>
        {
            Err(format!(
                "the commit's answer was lost (stop point {})",
                s.stop.name()
            ))
        }
        Ok(()) => Ok(()),
    };
    let Err(lost) = committed else {
        return Ok(());
    };
    let settled = if s.stop == Stop::LoseCommitAnswerAndReconnect {
        Err(format!(
            "the reconnect failed (stop point {})",
            s.stop.name()
        ))
    } else {
        settle(&s.admin_url, s.bound, proof, s.generation).await
    };
    match settled {
        Ok(true) => Ok(()),
        Ok(false) => Err(refused(format!(
            "not committed: the commit failed ({lost}) and the journal's last row is not of \
             generation {:032x}",
            s.generation.get()
        ))),
        Err(e) => Err(Failure::Unknown(format!(
            "the commit's outcome is unknown: {lost}; {e}. Before any retry, run this one \
             transaction on the journal database: {SETTLE} The recovery committed exactly when \
             that row's generation is {:032x}.",
            s.generation.get()
        ))),
    }
}

/// Settles a commit whose answer was lost: one transaction that first takes the lease row's
/// exclusive lock, which waits out any transaction still holding its shared lock (the append's,
/// through `fbx_check_lease`), and only then reads the journal's last row. Its session must reach
/// the server and database the change was made on.
async fn settle(
    admin_url: &str,
    bound: Duration,
    proof: &Identity,
    generation: Generation,
) -> Result<bool, String> {
    let mut client = admin_session(admin_url, bound).await?;
    let reached = identity(&client)
        .await
        .map_err(|e| format!("the settling session: {e}"))?;
    one_writable_server(proof, &reached).map_err(|e| format!("the settling session: {e}"))?;
    let txn = client
        .transaction()
        .await
        .map_err(|e| format!("the settling transaction: {}", pg(&e)))?;
    txn.execute("SELECT 1 FROM public.lease WHERE id = 1 FOR UPDATE", &[])
        .await
        .map_err(|e| format!("the settling lock: {}", pg(&e)))?;
    let row = txn
        .query_opt(
            "SELECT seq, encode(generation, 'hex') FROM public.journal ORDER BY seq DESC LIMIT 1",
            &[],
        )
        .await
        .map_err(|e| format!("the settling read: {}", pg(&e)))?;
    txn.commit()
        .await
        .map_err(|e| format!("the settling commit: {}", pg(&e)))?;
    Ok(row.is_some_and(|row| row.get::<_, String>(1) == format!("{:032x}", generation.get())))
}

#[cfg(test)]
mod tests {
    use super::{Identity, lease_connection_reaches_the_proof, one_writable_server};

    fn primary() -> Identity {
        Identity {
            system: "7711364607866413095".to_owned(),
            database: 16_384,
            launch: Some((vec![1; 16], vec![2; 32])),
            started: "2026-11-24 00:50:00.123456+00".to_owned(),
            standby: false,
        }
    }

    #[test]
    fn one_running_writable_server_is_accepted() {
        assert_eq!(one_writable_server(&primary(), &primary()), Ok(()));
    }

    #[test]
    fn each_value_that_differs_is_refused() {
        let altered: [fn(&mut Identity); 5] = [
            |i| i.system.push('0'),
            |i| i.database += 1,
            |i| i.launch = Some((vec![1; 16], vec![3; 32])),
            |i| i.launch = None,
            |i| i.started = "2026-11-24 00:51:00.123456+00".to_owned(),
        ];
        for alter in altered {
            let mut other = primary();
            alter(&mut other);
            for (admin, journal) in [(&primary(), &other), (&other, &primary())] {
                let refused = one_writable_server(admin, journal);
                assert!(
                    refused
                        .as_ref()
                        .is_err_and(|why| why.contains("different databases")),
                    "{refused:?}"
                );
            }
        }
    }

    #[test]
    fn a_standby_is_refused_even_when_every_value_matches() {
        let mut standby = primary();
        standby.standby = true;
        for (admin, journal) in [
            (&primary(), &standby),
            (&standby, &primary()),
            (&standby, &standby),
        ] {
            let refused = one_writable_server(admin, journal);
            assert!(
                refused.as_ref().is_err_and(|why| why.contains("standby")),
                "{refused:?}"
            );
        }
    }

    #[test]
    fn the_lease_connection_with_the_proved_launch_record_is_accepted() {
        let proof = primary();
        assert_eq!(
            lease_connection_reaches_the_proof(&proof, proof.launch.clone()),
            Ok(())
        );
    }

    #[test]
    fn a_lease_connection_with_another_launch_record_is_refused_naming_the_epoch() {
        let proof = primary();
        for launch in [
            Some((vec![1; 16], vec![3; 32])),
            Some((vec![4; 16], vec![2; 32])),
            None,
        ] {
            let refused = lease_connection_reaches_the_proof(&proof, launch);
            assert!(
                refused
                    .as_ref()
                    .is_err_and(|why| why.contains("lease epoch") && why.contains("advanced")),
                "{refused:?}"
            );
        }
    }
}
