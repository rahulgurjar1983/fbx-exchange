#![doc = "A start replays the journal through a window, whatever its length, and writes a snapshot after a long replay (plan 1zzp, issue 767)."]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use aws_sdk_s3::Client as S3;
use aws_sdk_s3::config::{BehaviorVersion, Credentials, Region};
use aws_sdk_s3::types::{
    DefaultRetention, ObjectLockConfiguration, ObjectLockEnabled, ObjectLockRetentionMode,
    ObjectLockRule,
};
use fbx_budget::{
    Op, RECORDS_PAGE, SKIPS_PER_TRANSACTION, START_PROGRESS_ROWS, START_SNAPSHOT_ROWS,
};
use fbx_core::engine::{Place, Reply, TimeInForce};
use fbx_core::{AccountId, Lots, OrderId, Price, Side};
use fbx_io::trace::{Event, Trace};
use fbx_io::{JournalDb, SegmentStore, install};
use fbx_journal::{Body, Generation, Position, Record, SkipReason, UtcMicros};
use fbx_server::{REPLAY_LOOKAHEAD, Request, Writer};
use fbx_test_db::{Dropped, advance_lease_clock, freeze_lease_clock};
use rand::Rng;
use tokio_postgres::{Client, NoTls};

const TEST_CLOCK_ERROR_NS: u64 = 1_000;
const G1: Generation = Generation::new(0x6f1c_3e2a_9b8d_4f7e_0a1b_2c3d_4e5f_6071);
const T0: u64 = 1_793_836_800_000_000;
const REF: Option<Price> = Some(Price::new(10_000_000));
const A: AccountId = AccountId::new(1);
const B: AccountId = AccountId::new(2);
const LEASE: Duration = Duration::from_secs(5);
const SHORT: Duration = Duration::from_secs(1);
const FIRST_SEAL: u64 = T0 + 60_000_000;
const SEAL_EVERY: u64 = 500_000;

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| {
        panic!(
            "{name} must be set: FBX_TEST_DATABASE_URL to a PostgreSQL 17 superuser URL, and \
             FBX_TEST_S3_ENDPOINT, FBX_TEST_S3_ACCESS_KEY and FBX_TEST_S3_SECRET_KEY to a MinIO \
             server (see crates/fbx-io/README.md)"
        )
    })
}

async fn connect(url: &str) -> Client {
    let (client, connection) = tokio_postgres::connect(url, NoTls)
        .await
        .expect("PostgreSQL accepts the connection");
    tokio::spawn(connection);
    client
}

struct World {
    writer_url: String,
    admin_url: String,
    store: SegmentStore,
    _database: Dropped,
}

async fn world() -> World {
    let tag: u64 = rand::rng().random();
    let base = env("FBX_TEST_DATABASE_URL");
    let root = connect(&base).await;
    let name = format!("fbx_test_{tag:016x}");
    root.batch_execute(&format!("CREATE DATABASE {name}"))
        .await
        .expect("a test database");
    let database = Dropped::new(&base, &name);
    let (prefix, _) = base.rsplit_once('/').expect("a URL with a database");
    let admin_url = format!("{prefix}/{name}");
    let mut admin = connect(&admin_url).await;
    let role = format!("fbx_writer_{tag:016x}");
    let password = format!("pw{tag:016x}");
    install(&mut admin, &role, &password)
        .await
        .expect("install");
    let (scheme, rest) = admin_url.split_once("://").expect("a URL");
    let (_, host) = rest.split_once('@').expect("credentials");
    let s3 = S3::from_conf(
        aws_sdk_s3::Config::builder()
            .behavior_version(BehaviorVersion::latest())
            .endpoint_url(env("FBX_TEST_S3_ENDPOINT"))
            .region(Region::new("us-east-1"))
            .credentials_provider(Credentials::new(
                env("FBX_TEST_S3_ACCESS_KEY"),
                env("FBX_TEST_S3_SECRET_KEY"),
                None,
                None,
                "test",
            ))
            .force_path_style(true)
            .build(),
    );
    let bucket = format!("fbx-test-{tag:016x}");
    s3.create_bucket()
        .bucket(&bucket)
        .object_lock_enabled_for_bucket(true)
        .send()
        .await
        .expect("a bucket with Object Lock");
    s3.put_object_lock_configuration()
        .bucket(&bucket)
        .object_lock_configuration(
            ObjectLockConfiguration::builder()
                .object_lock_enabled(ObjectLockEnabled::Enabled)
                .rule(
                    ObjectLockRule::builder()
                        .default_retention(
                            DefaultRetention::builder()
                                .mode(ObjectLockRetentionMode::Compliance)
                                .days(1)
                                .build(),
                        )
                        .build(),
                )
                .build(),
        )
        .send()
        .await
        .expect("compliance-mode retention");
    freeze_lease_clock(&admin_url).await;
    World {
        writer_url: format!("{scheme}://{role}:{password}@{host}"),
        admin_url,
        store: SegmentStore::new(s3, &bucket),
        _database: database,
    }
}

impl World {
    async fn db(&self, holder: &str, lease: Duration) -> JournalDb {
        JournalDb::connect(&self.writer_url, holder, lease)
            .await
            .expect("the lease is free")
    }

    async fn start(&self, holder: &str) -> Writer {
        self.start_on(holder, &self.store, UtcMicros::new(T0)).await
    }

    async fn start_on(&self, holder: &str, store: &SegmentStore, now: UtcMicros) -> Writer {
        Writer::start(
            self.db(holder, LEASE).await,
            store.clone(),
            G1,
            now,
            TEST_CLOCK_ERROR_NS,
        )
        .await
        .expect("start")
    }
}

fn place(account: AccountId, client_id: u64, side: Side, price: u64, lots: u64) -> Request {
    Request::Place(Place {
        account,
        client_id,
        side,
        price: Price::new(price),
        lots: Lots::new(lots),
        tif: TimeInForce::GoodTillCancelled,
    })
}

async fn handle(w: &mut Writer, request: Request) -> Reply {
    w.handle(request, UtcMicros::new(T0 + 1_000), REF)
        .await
        .expect("handled")
        .answer
        .reply
}

async fn accepted(w: &mut Writer, request: Request) -> OrderId {
    match handle(w, request).await {
        Reply::Accepted { order } => order,
        other => panic!("expected accepted, got {other:?}"),
    }
}

/// The records from one past the window on: the journal a start cannot hold at once.
fn past_the_window() -> u64 {
    u64::try_from(REPLAY_LOOKAHEAD + 2 * RECORDS_PAGE).expect("a count")
}

/// More skipped seals than a start replays without writing a snapshot.
fn past_the_snapshot_bound() -> u64 {
    START_SNAPSHOT_ROWS + u64::try_from(RECORDS_PAGE).expect("a count")
}

fn scheduled(i: u64) -> UtcMicros {
    UtcMicros::new(FIRST_SEAL + i * SEAL_EVERY)
}

/// A session with a cleared batch, then `skips` skipped seals, then two crossing orders for
/// the next batch. With `snapshot`, a snapshot is written after the session, before the skips.
async fn long_journal(w: &World, skips: u64, snapshot: bool) -> (Writer, Option<Position>) {
    let mut writer = w.start("a").await;
    for account in [A, B] {
        handle(&mut writer, Request::OpenAccount(account)).await;
        handle(&mut writer, Request::Faucet(account, 0)).await;
    }
    accepted(&mut writer, place(A, 1, Side::Buy, 10_500_000, 10)).await;
    accepted(&mut writer, place(B, 1, Side::Sell, 10_000_000, 4)).await;
    accepted(&mut writer, place(A, 2, Side::Buy, 9_900_000, 1)).await;
    writer
        .seal(scheduled(0), UtcMicros::new(FIRST_SEAL + 100), REF)
        .await
        .expect("seal");
    writer
        .outcome(UtcMicros::new(FIRST_SEAL + 200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("outcome");
    accepted(&mut writer, place(B, 2, Side::Sell, 10_400_000, 3)).await;
    let covers = if snapshot {
        Some(
            writer
                .snapshot(UtcMicros::new(FIRST_SEAL + 300))
                .await
                .expect("a snapshot"),
        )
    } else {
        None
    };
    let missed: Vec<UtcMicros> = (1..=skips).map(scheduled).collect();
    writer
        .seals_skipped(scheduled(skips + 1), &missed, SkipReason::Records)
        .await
        .expect("the skipped seals");
    accepted(&mut writer, place(A, 3, Side::Buy, 10_200_000, 2)).await;
    accepted(&mut writer, place(B, 3, Side::Sell, 10_100_000, 2)).await;
    (writer, covers)
}

fn next_batch(skips: u64) -> (UtcMicros, UtcMicros) {
    (
        scheduled(skips + 2),
        UtcMicros::new(FIRST_SEAL + (skips + 2) * SEAL_EVERY + 100),
    )
}

async fn run_next_batch(writer: &mut Writer, skips: u64) -> Vec<Record> {
    let head = writer.head().seq();
    let (at, now) = next_batch(skips);
    writer.seal(at, now, REF).await.expect("the next seal");
    writer
        .outcome(now, TEST_CLOCK_ERROR_NS)
        .await
        .expect("the next outcome");
    after(writer, head).await
}

async fn after(writer: &Writer, seq: u64) -> Vec<Record> {
    writer
        .records()
        .await
        .expect("records")
        .into_iter()
        .filter(|r| r.position.seq() > seq)
        .collect()
}

#[tokio::test]
async fn a_start_with_no_snapshot_over_a_journal_longer_than_the_window_gives_the_state_a_snapshot_and_its_tail_give()
 {
    let skips = past_the_window();
    let cold = world().await;
    let empty = world().await;
    let (live, covers) = long_journal(&cold, skips, true).await;
    let (engine, head) = (live.engine().clone(), live.head());
    live.release().await.expect("released");
    let mut from_launch = cold.start_on("b", &empty.store, UtcMicros::new(T0)).await;
    assert_eq!(
        from_launch.restored_from(),
        None,
        "its bucket holds no snapshot"
    );
    assert_eq!(from_launch.passed_over().len(), 1, "the journal names one");
    assert_eq!(
        from_launch.start_replay().rows,
        head.seq(),
        "it replays every record"
    );
    assert_eq!(
        from_launch.start_replay().snapshot,
        None,
        "under the snapshot bound"
    );
    assert_eq!(from_launch.engine(), &engine);
    assert_eq!(from_launch.head(), head);

    let warm = world().await;
    let (live, warm_covers) = long_journal(&warm, skips, true).await;
    assert_eq!(warm_covers, covers, "the same journal");
    live.release().await.expect("released");
    let mut from_snapshot = warm.start("b").await;
    assert_eq!(from_snapshot.restored_from(), covers);
    assert!(
        from_snapshot.start_replay().rows > past_the_window(),
        "its tail is longer than the window: {}",
        from_snapshot.start_replay().rows
    );
    assert_eq!(
        from_snapshot.engine(),
        &engine,
        "balances and open orders with their priority"
    );
    assert_eq!(from_snapshot.head(), head);
    assert_eq!(
        after(&from_launch, 0).await,
        after(&from_snapshot, 0).await,
        "the same chain, hash for hash"
    );

    let launched = run_next_batch(&mut from_launch, skips).await;
    let snapshotted = run_next_batch(&mut from_snapshot, skips).await;
    assert!(
        launched
            .iter()
            .any(|r| matches!(r.body, Body::Outcome { .. })),
        "the next batch has its outcome"
    );
    assert!(
        launched.iter().any(|r| matches!(r.body, Body::Fill { .. })),
        "the next batch clears"
    );
    assert_eq!(
        launched, snapshotted,
        "the next batch's records, hash for hash"
    );
    assert_eq!(from_launch.engine(), from_snapshot.engine());
}

#[tokio::test]
async fn a_start_never_holds_more_than_one_window_of_records() {
    let w = world().await;
    let (live, _) = long_journal(&w, past_the_window(), false).await;
    let rows = live.head().seq();
    live.release().await.expect("released");
    let started = w.start("b").await;
    let window = REPLAY_LOOKAHEAD + RECORDS_PAGE;
    assert!(
        rows > u64::try_from(window).expect("a count"),
        "the journal is longer than the window: {rows}"
    );
    assert_eq!(started.start_replay().rows, rows);
    assert!(
        started.start_replay().held_max <= window,
        "a start over {rows} records held {} at once, more than the window's {window}",
        started.start_replay().held_max
    );
    assert!(
        started.start_replay().held_max > 0,
        "the start counts what it holds"
    );
}

#[tokio::test]
async fn a_long_start_from_the_launch_writes_a_snapshot_the_next_start_loads() {
    let w = world().await;
    let (live, _) = long_journal(&w, past_the_snapshot_bound(), false).await;
    let (engine, head) = (live.engine().clone(), live.head());
    live.release().await.expect("released");
    let mut first = w.start("b").await;
    assert_eq!(first.restored_from(), None, "there is no snapshot");
    assert!(
        first.start_replay().rows > START_SNAPSHOT_ROWS,
        "{} records",
        first.start_replay().rows
    );
    assert_eq!(
        first.start_replay().snapshot,
        None,
        "the start leaves the snapshot to its caller, after the snapshot settings"
    );
    first
        .snapshot_after_a_long_start(UtcMicros::new(T0))
        .await
        .expect("the snapshot after a long start");
    assert_eq!(
        first.start_replay().snapshot,
        Some(head),
        "it snapshots its replayed head"
    );
    assert_eq!(first.engine(), &engine);
    assert_eq!(
        w.store.snapshots().await.expect("list"),
        vec![head],
        "the object is in the bucket"
    );
    let last = after(&first, head.seq()).await;
    assert!(
        matches!(last.as_slice(), [Record { body: Body::Snapshot { covers, .. }, .. }] if *covers == head),
        "the journal names it: {last:?}"
    );
    first.release().await.expect("released");
    let second = w.start("c").await;
    assert_eq!(
        second.restored_from(),
        Some(head),
        "the next start loads it"
    );
    assert_eq!(
        second.start_replay().rows,
        1,
        "and replays only the snapshot's own record after it"
    );
    assert_eq!(second.start_replay().snapshot, None);
    assert!(second.start_replay().progress.is_empty());
    assert_eq!(second.engine(), &engine);
}

#[tokio::test]
async fn the_snapshot_after_a_long_start_follows_the_compressed_snapshots_setting() {
    let w = world().await;
    let (live, _) = long_journal(&w, past_the_snapshot_bound(), false).await;
    let (engine, head) = (live.engine().clone(), live.head());
    live.release().await.expect("released");
    let mut first = w.start("b").await;
    first.set_compressed_snapshots(true);
    first
        .snapshot_after_a_long_start(UtcMicros::new(T0))
        .await
        .expect("the snapshot after a long start");
    assert_eq!(first.start_replay().snapshot, Some(head));
    assert!(
        w.store
            .compressed_snapshot(head)
            .await
            .expect("a get")
            .is_some(),
        "the object is compressed, as the hourly snapshot is"
    );
    assert_eq!(
        w.store.snapshot(head).await.expect("a get"),
        None,
        "no uncompressed object"
    );
    first.release().await.expect("released");
    let second = w.start("c").await;
    assert_eq!(
        second.restored_from(),
        Some(head),
        "the next start loads it"
    );
    assert_eq!(second.start_replay().rows, 1);
    assert_eq!(second.engine(), &engine);
}

#[tokio::test]
async fn a_short_start_writes_no_snapshot_after_it() {
    let w = world().await;
    let (live, _) = long_journal(&w, past_the_window(), false).await;
    live.release().await.expect("released");
    let mut started = w.start("b").await;
    started
        .snapshot_after_a_long_start(UtcMicros::new(T0))
        .await
        .expect("nothing to do");
    assert_eq!(started.start_replay().snapshot, None);
    assert!(w.store.snapshots().await.expect("list").is_empty());
}

fn span(events: &[Event]) -> &[Event] {
    let chunks: Vec<usize> = events
        .iter()
        .enumerate()
        .filter(|(_, e)| **e == Event::Op(Op::ReplayChunk))
        .map(|(i, _)| i)
        .collect();
    let (Some(&first), Some(&last)) = (chunks.first(), chunks.last()) else {
        return &[];
    };
    events
        .get(first.saturating_sub(1)..=last)
        .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_windowed_start_keeps_its_lease_and_no_second_holder_takes_it() {
    let w = world().await;
    let (live, _) = long_journal(&w, past_the_window(), false).await;
    let head = live.head();
    live.release().await.expect("released");
    let trace = Trace::default();
    let db = w.db("b", SHORT).await.traced(trace.clone());
    let done = Arc::new(AtomicBool::new(false));
    let refused = Arc::new(AtomicU64::new(0));
    let contender = {
        let (done, refused) = (Arc::clone(&done), Arc::clone(&refused));
        let (url, admin) = (w.writer_url.clone(), w.admin_url.clone());
        tokio::spawn(async move {
            let mut last = Instant::now();
            while !done.load(Ordering::SeqCst) {
                let by = last.elapsed();
                last = Instant::now();
                advance_lease_clock(&admin, by).await;
                match JournalDb::connect(&url, "c", SHORT).await {
                    Ok(_) => return Err("a second holder took the lease mid-start".to_owned()),
                    Err(e) if e.is_held() => {
                        refused.fetch_add(1, Ordering::SeqCst);
                    }
                    Err(e) => return Err(format!("the second holder's connect failed: {e}")),
                }
                tokio::task::yield_now().await;
            }
            Ok(())
        })
    };
    let started = Writer::start(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await;
    done.store(true, Ordering::SeqCst);
    contender
        .await
        .expect("the contender ran")
        .expect("no second holder took the lease");
    let mut started = started.expect("the start keeps its lease throughout");
    assert_eq!(started.head(), head);
    assert!(
        refused.load(Ordering::SeqCst) > 0,
        "the second holder tried"
    );
    let events = trace.events();
    let replay = span(&events);
    assert!(!replay.is_empty(), "the start replayed in chunks");
    let pages = replay
        .iter()
        .filter(|e| **e == Event::Op(Op::Statement))
        .count();
    assert!(
        pages > 0,
        "the start reads pages while it replays, not all of them before"
    );
    for (i, e) in replay.iter().enumerate() {
        if matches!(e, Event::Op(Op::Statement | Op::ReplayChunk | Op::Decode)) {
            assert!(
                matches!(
                    i.checked_sub(1).and_then(|j| replay.get(j)),
                    Some(Event::Check { .. })
                ),
                "each page and each chunk of the replay follows a lease check: {e:?} at {i}"
            );
        }
    }
    assert_eq!(
        handle(&mut started, Request::Faucet(A, 1)).await,
        Reply::Done,
        "it still holds the lease"
    );
}

#[tokio::test]
async fn a_pending_seal_at_the_tail_of_a_long_journal_is_completed_as_a_running_writer_completes_it()
 {
    let skips = past_the_window();
    let (at, now) = next_batch(skips);
    let running = world().await;
    let (mut live, _) = long_journal(&running, skips, true).await;
    let sealed = live.seal(at, now, REF).await.expect("the seal");
    let later = UtcMicros::new(now.get() + 1_000);
    live.outcome(later, TEST_CLOCK_ERROR_NS)
        .await
        .expect("the outcome");
    let completed = after(&live, sealed.seq()).await;
    let engine = live.engine().clone();

    let restarted = world().await;
    let (mut crashed, _) = long_journal(&restarted, skips, true).await;
    assert_eq!(crashed.seal(at, now, REF).await.expect("the seal"), sealed);
    drop(crashed);
    advance_lease_clock(&restarted.admin_url, LEASE).await;
    let started = restarted.start_on("b", &restarted.store, later).await;
    assert!(
        started.start_replay().rows > past_the_window(),
        "a tail longer than the window"
    );
    assert_eq!(
        after(&started, sealed.seq()).await,
        completed,
        "the start writes the outcome the running writer wrote, hash for hash"
    );
    assert!(
        completed
            .iter()
            .any(|r| matches!(r.body, Body::Outcome { .. })),
        "an outcome"
    );
    assert_eq!(started.engine(), &engine);
}

#[tokio::test]
async fn a_long_start_prints_its_progress_at_each_multiple_of_the_interval() {
    let w = world().await;
    let (live, _) = long_journal(&w, past_the_window(), false).await;
    let rows = live.head().seq();
    live.release().await.expect("released");
    let started = w.start("b").await;
    let progress = &started.start_replay().progress;
    let expected = rows / START_PROGRESS_ROWS;
    assert!(
        expected >= 2,
        "the journal passes the interval twice: {rows}"
    );
    assert_eq!(
        u64::try_from(progress.len()).expect("a count"),
        expected,
        "one line each {START_PROGRESS_ROWS} records of {rows}: {progress:?}"
    );
    for (k, line) in (1_u64..).zip(progress) {
        let n: u64 = line
            .strip_prefix("replay: ")
            .and_then(|rest| rest.split_once(" records replayed, at "))
            .and_then(|(n, _)| n.parse().ok())
            .unwrap_or_else(|| panic!("a progress line: {line}"));
        let step = u64::try_from(SKIPS_PER_TRANSACTION).expect("a count");
        assert!(
            n >= k * START_PROGRESS_ROWS && n < k * START_PROGRESS_ROWS + step,
            "line {k} falls at the first transaction past {}: {line}",
            k * START_PROGRESS_ROWS
        );
        assert_eq!(
            line,
            &format!("replay: {n} records replayed, at {}", Position::new(G1, n)),
            "it names how far the replay is"
        );
    }
}
