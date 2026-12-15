#![doc = "Every operation on a lease-held path is checked first, at the threshold fbx-budget models, and the archiver renews from the writer's real last renewal (fbx-exchange spec 2, part 2)."]

use std::sync::Arc;
use std::time::Duration;

use aws_sdk_s3::Client as S3;
use aws_sdk_s3::config::{BehaviorVersion, Credentials, Region};
use aws_sdk_s3::types::{
    DefaultRetention, ObjectLockConfiguration, ObjectLockEnabled, ObjectLockRetentionMode,
    ObjectLockRule,
};
use ed25519_dalek::SigningKey;
use fbx_api::{
    Clock, ClockHealth, FixedFeed, ManualClock, Quote, Service, ServiceConfig, check_trust,
};
use fbx_budget::{Op, PATHS, Threshold, threshold};
use fbx_core::engine::{Place, Reply, TimeInForce};
use fbx_core::{AccountId, Lots, Price, Side};
use fbx_io::trace::{Event, Trace};
use fbx_io::{JournalDb, SegmentStore, install};
use fbx_journal::{Custody, Generation, OperatorKey, UtcMicros};
use fbx_server::{Request, Writer};
use fbx_test_db::Dropped;
use rand::RngExt;
use tokio_postgres::{Client, NoTls};

const TEST_CLOCK_ERROR_NS: u64 = 1_000;
const G1: Generation = Generation::new(0x6f1c_3e2a_9b8d_4f7e_0a1b_2c3d_4e5f_6072);
const T0: u64 = 1_793_836_800_000_000;
const SECOND: u64 = 1_000_000;
const A: AccountId = AccountId::new(1);
const B: AccountId = AccountId::new(2);
const LEASE: Duration = Duration::from_secs(5);
const HEALTHY: ClockHealth = ClockHealth {
    offset_ns: -3_500,
    error_ns: 120_000,
    synced: true,
};

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| {
        panic!("{name} must be set: run `env=$(check/test_env.sh) && eval \"$env\"` first")
    })
}

async fn connect(url: &str) -> Client {
    let (client, connection) = tokio_postgres::connect(url, NoTls)
        .await
        .expect("PostgreSQL accepts the connection");
    tokio::spawn(connection);
    client
}

fn s3() -> S3 {
    S3::from_conf(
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
    )
}

async fn make_bucket(s3: &S3, bucket: &str) {
    s3.create_bucket()
        .bucket(bucket)
        .object_lock_enabled_for_bucket(true)
        .send()
        .await
        .expect("a bucket with Object Lock");
    s3.put_object_lock_configuration()
        .bucket(bucket)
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
}

struct World {
    writer_url: String,
    s3: S3,
    bucket: String,
    trace: Trace,
    _database: Dropped,
}

async fn world(with_bucket: bool) -> World {
    let tag: u64 = rand::rng().random();
    let base = env("FBX_TEST_DATABASE_URL");
    let root = connect(&base).await;
    let name = format!("fbx_budget_{tag:016x}");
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
    let s3 = s3();
    let bucket = format!("fbx-budget-{tag:016x}");
    if with_bucket {
        make_bucket(&s3, &bucket).await;
    }
    World {
        writer_url: format!("{scheme}://{role}:{password}@{host}"),
        s3,
        bucket,
        trace: Trace::default(),
        _database: database,
    }
}

async fn writer(w: &World, at: u64) -> Writer {
    writer_with(w, at, LEASE).await
}

async fn writer_with(w: &World, at: u64, lease: Duration) -> Writer {
    let db = JournalDb::connect(&w.writer_url, "budget", lease)
        .await
        .expect("the lease is free")
        .traced(w.trace.clone());
    let store = SegmentStore::new(w.s3.clone(), &w.bucket).traced(w.trace.clone());
    Writer::start(db, store, G1, UtcMicros::new(at), TEST_CLOCK_ERROR_NS)
        .await
        .expect("start")
}

struct TracedClock {
    clock: ManualClock,
    trace: Trace,
}

impl Clock for TracedClock {
    fn now(&self) -> UtcMicros {
        self.clock.now()
    }

    fn monotonic(&self) -> Duration {
        self.clock.monotonic()
    }

    fn wake_at(&self, at: Duration) -> impl Future<Output = ()> + Send {
        self.clock.wake_at(at)
    }

    fn health(&self) -> ClockHealth {
        self.clock.health()
    }

    fn check(&self) -> impl Future<Output = bool> + Send {
        self.trace.op(Op::ChronyRead);
        std::future::ready(true)
    }
}

fn place(account: AccountId, client_id: u64, side: Side, price: u64) -> Request {
    Request::Place(Place {
        account,
        client_id,
        side,
        price: Price::new(price),
        lots: Lots::new(1),
        tif: TimeInForce::GoodTillCancelled,
    })
}

async fn open_two(writer: &mut Writer, at: u64) {
    for account in [A, B] {
        writer
            .handle(Request::OpenAccount(account), UtcMicros::new(at), None)
            .await
            .expect("open");
        writer
            .handle(Request::Faucet(account, 0), UtcMicros::new(at), None)
            .await
            .expect("faucet");
    }
}

/// Places, each with its cancel, between two archives in the long-replay test: about 400
/// records a segment, as a writer archiving every [`fbx_budget::ARCHIVE_EVERY`] cuts small
/// segments, so no one segment's definition holds the whole journal under a statement bound.
const PLACES_PER_ARCHIVE: u64 = 100;

const U: Threshold = Threshold::Unit;
const C: Threshold = Threshold::Commit;

fn assert_checked(events: &[Event], paths: &[&str], expected: &[(Threshold, Op)]) {
    assert!(
        matches!(events.first(), Some(Event::Check { .. })),
        "{paths:?} starts with a check: {events:?}"
    );
    let mut actual = Vec::new();
    for (i, event) in events.iter().enumerate() {
        let Event::Op(op) = event else {
            continue;
        };
        let before = i.checked_sub(1).and_then(|j| events.get(j));
        let Some(Event::Check { threshold: t, .. }) = before else {
            panic!("{paths:?}: {op:?} at {i} has no check right before it: {events:?}");
        };
        actual.push((*t, *op));
    }
    let want: Vec<(Duration, Op)> = expected
        .iter()
        .map(|(kind, op)| (threshold(*kind, LEASE), *op))
        .collect();
    assert_eq!(
        actual, want,
        "{paths:?}: each operation and the threshold of the check right before it"
    );
    for (kind, op) in expected {
        assert!(
            PATHS
                .iter()
                .filter(|p| paths.contains(&p.name))
                .any(|p| p.steps.iter().any(|s| s.threshold == *kind && s.op == *op)),
            "{paths:?}: fbx-budget models no step {kind:?} {op:?}"
        );
    }
}

#[tokio::test]
async fn a_request_and_its_finals_read_are_checked_at_a_third() {
    let w = world(true).await;
    let mut writer = writer(&w, T0).await;
    open_two(&mut writer, T0).await;
    w.trace.clear();
    writer
        .handle(
            place(A, 1, Side::Buy, 10_000_000),
            UtcMicros::new(T0 + SECOND),
            Some(Price::new(10_000_000)),
        )
        .await
        .expect("a place");
    assert_checked(&w.trace.events(), &["request"], &[(C, Op::Statement)]);
    writer.archive().await.expect("archived");
    w.trace.clear();
    writer.finals_since(1).await.expect("finals");
    assert_checked(&w.trace.events(), &["finals"], &[(C, Op::Statement)]);
}

#[tokio::test]
async fn an_archive_step_checks_before_every_statement_and_put() {
    let w = world(false).await;
    let mut writer = writer(&w, T0).await;
    open_two(&mut writer, T0).await;
    writer
        .archive()
        .await
        .expect_err("no bucket yet, so the defined segment is not put");
    make_bucket(&w.s3, &w.bucket).await;
    writer
        .handle(
            place(A, 1, Side::Buy, 10_000_000),
            UtcMicros::new(T0 + SECOND),
            Some(Price::new(10_000_000)),
        )
        .await
        .expect("a place after the failed put");
    w.trace.clear();
    writer.archive().await.expect("archived");
    assert_checked(
        &w.trace.events(),
        &["archive"],
        &[
            (U, Op::Statement),
            (U, Op::Statement),
            (U, Op::BucketPut),
            (U, Op::Statement),
            (U, Op::Statement),
            (U, Op::Statement),
            (U, Op::Statement),
            (U, Op::BucketPut),
        ],
    );
}

#[tokio::test]
async fn a_snapshot_puts_at_a_tenth_and_commits_at_a_third() {
    let w = world(true).await;
    let mut writer = writer(&w, T0).await;
    open_two(&mut writer, T0).await;
    w.trace.clear();
    writer
        .snapshot(UtcMicros::new(T0 + SECOND))
        .await
        .expect("a snapshot");
    assert_checked(
        &w.trace.events(),
        &["snapshot"],
        &[(U, Op::Statement), (U, Op::BucketPut), (C, Op::Statement)],
    );
}

#[tokio::test]
async fn a_start_from_a_sealed_snapshot_checks_every_read_get_and_its_outcome_commit() {
    let w = world(true).await;
    let mut first = writer(&w, T0).await;
    open_two(&mut first, T0).await;
    for k in 0..3 {
        first
            .handle(
                place(A, k + 1, Side::Buy, 10_000_000),
                UtcMicros::new(T0 + SECOND),
                Some(Price::new(10_000_000)),
            )
            .await
            .expect("a place");
        first.archive().await.expect("one more segment");
    }
    first
        .seal(
            UtcMicros::new(T0 + 2 * SECOND),
            UtcMicros::new(T0 + 2 * SECOND),
            Some(Price::new(10_000_000)),
        )
        .await
        .expect("a seal with no outcome yet");
    first
        .snapshot(UtcMicros::new(T0 + 2 * SECOND))
        .await
        .expect("a snapshot of the sealed book");
    first.archive().await.expect("archived");
    drop(first);
    #[expect(
        clippy::disallowed_methods,
        reason = "lets the first writer's 5 s lease lapse in real time before the second start"
    )]
    tokio::time::sleep(LEASE + Duration::from_millis(500)).await;
    w.trace.clear();
    let second = writer(&w, T0 + 3 * SECOND).await;
    assert!(
        second.restored_from().is_some(),
        "it started from the snapshot"
    );
    let segment = [(U, Op::Statement), (U, Op::BucketGet)];
    let mut expected = vec![
        (U, Op::Statement),
        (U, Op::BucketGet),
        (U, Op::BucketGet),
        (U, Op::Decode),
        (U, Op::Statement),
        (U, Op::Statement),
        (U, Op::ReplayChunk),
        (U, Op::Decode),
        (U, Op::Statement),
        (U, Op::Statement),
    ];
    for _ in 0..2 {
        expected.extend(segment);
    }
    expected.push((U, Op::BucketList));
    expected.push((C, Op::Statement));
    assert_checked(&w.trace.events(), &["start", "reconcile"], &expected);
}

#[tokio::test]
async fn a_seal_and_a_catch_up_through_the_service_check_the_chrony_read_and_every_commit() {
    let w = world(true).await;
    let writer = writer(&w, T0).await;
    let clock = Arc::new(TracedClock {
        clock: ManualClock::new(UtcMicros::new(T0), HEALTHY),
        trace: w.trace.clone(),
    });
    let feed = Arc::new(FixedFeed::new(Some(Quote {
        mid: Price::new(10_000_000),
        time: UtcMicros::new(T0),
    })));
    let mut service = Service::new(
        writer,
        Arc::clone(&clock),
        Arc::clone(&feed),
        ServiceConfig {
            seal_interval: Duration::from_secs(1),
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
    );
    service
        .step()
        .await
        .expect("the first step places the schedule");
    clock.clock.advance(Duration::from_millis(1_100));
    feed.set(Some(Quote {
        mid: Price::new(10_000_000),
        time: clock.clock.now_utc(),
    }));
    w.trace.clear();
    service.step().await.expect("a due seal");
    let archive = [
        (U, Op::Statement),
        (U, Op::Statement),
        (U, Op::Statement),
        (U, Op::Statement),
        (U, Op::Statement),
        (U, Op::BucketPut),
    ];
    let mut expected = vec![(C, Op::ChronyRead), (C, Op::Statement), (C, Op::Statement)];
    expected.extend(archive);
    assert_checked(&w.trace.events(), &["seal", "archive"], &expected);
    clock.clock.set_health(ClockHealth {
        synced: false,
        ..HEALTHY
    });
    clock.clock.advance(Duration::from_secs(3));
    service.step().await.expect("a step in a clock fault");
    clock.clock.set_health(HEALTHY);
    clock.clock.advance(Duration::from_secs(3));
    feed.set(Some(Quote {
        mid: Price::new(10_000_000),
        time: clock.clock.now_utc(),
    }));
    w.trace.clear();
    service.step().await.expect("a catch-up");
    let mut expected = vec![
        (C, Op::Statement),
        (C, Op::Statement),
        (C, Op::ChronyRead),
        (C, Op::Statement),
    ];
    expected.extend(archive);
    assert_checked(&w.trace.events(), &["seal", "archive"], &expected);
}

#[tokio::test]
async fn the_archiver_renews_from_the_writers_real_last_renewal() {
    let w = world(true).await;
    let mut writer = writer(&w, T0).await;
    open_two(&mut writer, T0).await;
    writer.renew().await.expect("renewed");
    w.trace.clear();
    tokio::time::pause();
    tokio::time::advance(LEASE / 3 + Duration::from_millis(10)).await;
    tokio::time::resume();
    writer.archive().await.expect("archived");
    let events = w.trace.events();
    assert_eq!(
        events.first(),
        Some(&Event::Check {
            threshold: threshold(Threshold::Unit, LEASE),
            renewed: true,
        }),
        "a third of the lease after the writer's renewal, the archive's first check renews: {events:?}"
    );
}

#[tokio::test]
async fn a_start_on_an_empty_journal_checks_its_read_and_its_launch() {
    let w = world(true).await;
    let _writer = writer(&w, T0).await;
    assert_checked(
        &w.trace.events(),
        &["start", "reconcile"],
        &[
            (U, Op::Statement),
            (U, Op::Statement),
            (U, Op::Statement),
            (U, Op::Statement),
            (U, Op::Statement),
            (U, Op::BucketList),
        ],
    );
}

#[tokio::test]
async fn a_start_that_replays_with_no_snapshot_checks_the_replay_read() {
    let w = world(true).await;
    let mut first = writer(&w, T0).await;
    open_two(&mut first, T0).await;
    first.archive().await.expect("archived");
    drop(first);
    #[expect(
        clippy::disallowed_methods,
        reason = "lets the first writer's 5 s lease lapse in real time before the second start"
    )]
    tokio::time::sleep(LEASE + Duration::from_millis(500)).await;
    w.trace.clear();
    let second = writer(&w, T0 + SECOND).await;
    assert!(
        second.restored_from().is_none(),
        "it replayed from the launch"
    );
    assert_checked(
        &w.trace.events(),
        &["start", "reconcile"],
        &[
            (U, Op::Statement),
            (U, Op::Statement),
            (U, Op::ReplayChunk),
            (U, Op::Statement),
            (U, Op::Statement),
            (U, Op::Statement),
            (U, Op::BucketGet),
            (U, Op::BucketList),
        ],
    );
}

#[tokio::test]
async fn a_replay_longer_than_a_chunk_checks_the_lease_before_every_chunk() {
    let w = world(true).await;
    let mut first = writer(&w, T0).await;
    open_two(&mut first, T0).await;
    let places = u64::try_from(fbx_budget::REPLAY_CHUNK).expect("a small count") + 1;
    for k in 1..=places {
        let handled = first
            .handle(
                place(A, k, Side::Buy, 10_000_000),
                UtcMicros::new(T0 + SECOND),
                Some(Price::new(10_000_000)),
            )
            .await
            .expect("a place");
        let Reply::Accepted { order } = handled.answer.reply else {
            panic!("a place is accepted, not {:?}", handled.answer.reply);
        };
        first
            .handle(
                Request::Cancel { account: A, order },
                UtcMicros::new(T0 + SECOND),
                Some(Price::new(10_000_000)),
            )
            .await
            .expect("a cancel");
        if k % PLACES_PER_ARCHIVE == 0 {
            first.archive().await.expect("archived");
        }
    }
    first.archive().await.expect("archived");
    let records = first.records().await.expect("records").len();
    let chunks = records.div_ceil(fbx_budget::REPLAY_CHUNK);
    assert!(chunks >= 2, "{records} records make at least two chunks");
    drop(first);
    #[expect(
        clippy::disallowed_methods,
        reason = "lets the first writer's 5 s lease lapse in real time before the second start"
    )]
    tokio::time::sleep(LEASE + Duration::from_millis(500)).await;
    w.trace.clear();
    let second = writer(&w, T0 + SECOND).await;
    assert!(
        second.restored_from().is_none(),
        "it replayed from the launch"
    );
    let pages = records / fbx_budget::RECORDS_PAGE + 1;
    assert!(pages >= 3, "{records} records make at least three pages");
    let mut expected = vec![(U, Op::Statement)];
    expected.extend(std::iter::repeat_n((U, Op::Statement), pages));
    expected.extend(std::iter::repeat_n((U, Op::ReplayChunk), chunks));
    expected.extend([
        (U, Op::Statement),
        (U, Op::Statement),
        (U, Op::Statement),
        (U, Op::BucketGet),
        (U, Op::Statement),
        (U, Op::BucketGet),
        (U, Op::BucketList),
    ]);
    assert_checked(&w.trace.events(), &["start", "reconcile"], &expected);
}

#[tokio::test]
async fn the_archiver_does_not_renew_when_the_writer_just_did() {
    let lease = Duration::from_mins(1);
    let w = world(true).await;
    let mut writer = writer_with(&w, T0, lease).await;
    open_two(&mut writer, T0).await;
    tokio::time::pause();
    tokio::time::advance(lease / 3 + Duration::from_millis(10)).await;
    tokio::time::resume();
    writer.renew().await.expect("renewed");
    w.trace.clear();
    writer.archive().await.expect("archived");
    let events = w.trace.events();
    assert!(
        threshold(Threshold::Unit, lease) > fbx_budget::STATEMENT_BOUND,
        "a renew that returns at all returns before the archive's first check is due"
    );
    assert_eq!(
        events.first(),
        Some(&Event::Check {
            threshold: threshold(Threshold::Unit, lease),
            renewed: false,
        }),
        "right after the writer's renewal, the archive's first check does not renew, whatever time passed before it: {events:?}"
    );
}

#[tokio::test]
async fn the_start_checks_the_lease_before_its_trust_read() {
    let w = world(true).await;
    let mut db = JournalDb::connect(&w.writer_url, "budget", LEASE)
        .await
        .expect("the lease is free")
        .traced(w.trace.clone());
    let clock = TracedClock {
        clock: ManualClock::new(UtcMicros::new(T0), HEALTHY),
        trace: w.trace.clone(),
    };
    check_trust(&mut db, &clock).await.expect("checked");
    assert_checked(&w.trace.events(), &["start"], &[(U, Op::ChronyRead)]);
}

/// A format-2 writer launched with no rails (the local environment) and two operator keys.
async fn format_2_writer(w: &World) -> Writer {
    let db = JournalDb::connect(&w.writer_url, "budget", LEASE)
        .await
        .expect("the lease is free")
        .traced(w.trace.clone());
    let store = SegmentStore::new(w.s3.clone(), &w.bucket).traced(w.trace.clone());
    let mut keys = [7_u8, 8].map(|b| SigningKey::from_bytes(&[b; 32]));
    keys.sort_by_key(|k| k.verifying_key().to_bytes());
    let operators = keys.map(|k| OperatorKey::from_bytes(k.verifying_key().to_bytes()));
    Writer::start_format_2(
        db,
        store,
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
        Custody::new(Vec::new(), operators).expect("custody terms"),
    )
    .await
    .expect("a format-2 launch")
}

#[tokio::test]
async fn an_archive_that_confirms_an_outcome_checks_before_its_clock_read_and_its_commit() {
    let w = world(true).await;
    let mut writer = format_2_writer(&w).await;
    open_two(&mut writer, T0).await;
    for (account, side) in [(A, Side::Buy), (B, Side::Sell)] {
        writer
            .handle(
                place(account, 1, side, 10_000_000),
                UtcMicros::new(T0 + SECOND),
                Some(Price::new(10_000_000)),
            )
            .await
            .expect("a place");
    }
    writer
        .seal(
            UtcMicros::new(T0 + 2 * SECOND),
            UtcMicros::new(T0 + 2 * SECOND),
            Some(Price::new(10_000_000)),
        )
        .await
        .expect("a seal");
    writer
        .outcome(UtcMicros::new(T0 + 2 * SECOND + 200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("an outcome");
    writer.set_stamp(|| Some((UtcMicros::new(T0 + 3 * SECOND), TEST_CLOCK_ERROR_NS)));
    w.trace.clear();
    writer.archive().await.expect("archived and confirmed");
    let st = (U, Op::Statement);
    let put = (U, Op::BucketPut);
    assert_checked(
        &w.trace.events(),
        &["archive"],
        &[
            st,
            st,
            st,
            st,
            st,
            st,
            st,
            put,
            (Threshold::Renewal, Op::ChronyRead),
            (C, Op::Statement),
            st,
            st,
            st,
            st,
            st,
            st,
            put,
        ],
    );
}

#[tokio::test]
async fn a_format_2_start_that_confirms_a_waiting_segment_checks_before_each_read_and_its_commit() {
    let w = world(true).await;
    let mut writer = format_2_writer(&w).await;
    open_two(&mut writer, T0).await;
    for (account, side) in [(A, Side::Buy), (B, Side::Sell)] {
        writer
            .handle(
                place(account, 1, side, 10_000_000),
                UtcMicros::new(T0 + SECOND),
                Some(Price::new(10_000_000)),
            )
            .await
            .expect("a place");
    }
    writer
        .seal(
            UtcMicros::new(T0 + 2 * SECOND),
            UtcMicros::new(T0 + 2 * SECOND),
            Some(Price::new(10_000_000)),
        )
        .await
        .expect("a seal");
    writer
        .outcome(UtcMicros::new(T0 + 2 * SECOND + 200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("an outcome");
    writer.set_stamp(|| None);
    writer
        .archive()
        .await
        .expect_err("put, its confirmation waiting for a trusted clock");
    drop(writer);
    #[expect(
        clippy::disallowed_methods,
        reason = "lets the dropped writer's 5 s lease lapse in real time before the format 2 start"
    )]
    tokio::time::sleep(LEASE + Duration::from_millis(500)).await;
    w.trace.clear();
    let db = JournalDb::connect(&w.writer_url, "budget2", LEASE)
        .await
        .expect("the lease is free")
        .traced(w.trace.clone());
    let store = SegmentStore::new(w.s3.clone(), &w.bucket).traced(w.trace.clone());
    let mut keys = [7_u8, 8].map(|b| SigningKey::from_bytes(&[b; 32]));
    keys.sort_by_key(|k| k.verifying_key().to_bytes());
    let operators = keys.map(|k| OperatorKey::from_bytes(k.verifying_key().to_bytes()));
    let _writer = Writer::start_format_2_stamped(
        db,
        store,
        G1,
        UtcMicros::new(T0 + 3 * SECOND),
        TEST_CLOCK_ERROR_NS,
        Custody::new(Vec::new(), operators).expect("custody terms"),
        || Some((UtcMicros::new(T0 + 3 * SECOND), TEST_CLOCK_ERROR_NS)),
    )
    .await
    .expect("a start that confirms");
    let st = (U, Op::Statement);
    assert_checked(
        &w.trace.events(),
        &["start", "reconcile"],
        &[
            st,
            st,
            (U, Op::ReplayChunk),
            st,
            st,
            st,
            (U, Op::BucketGet),
            (U, Op::BucketList),
            st,
            st,
            st,
            st,
            (Threshold::Renewal, Op::ChronyRead),
            (C, Op::Statement),
            st,
            st,
        ],
    );
}
