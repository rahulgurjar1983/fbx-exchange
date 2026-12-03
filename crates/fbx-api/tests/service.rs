#![doc = "The service drives the writer on a clock: seals on schedule, archiving, clock faults, records outages and hourly snapshots (spec 1 rules 1, 3 and 4, Records 3, 6 and 7)."]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use aws_sdk_s3::Client as S3;
use aws_sdk_s3::config::{BehaviorVersion, Credentials, Region};
use aws_sdk_s3::types::{
    DefaultRetention, ObjectLockConfiguration, ObjectLockEnabled, ObjectLockRetentionMode,
    ObjectLockRule,
};
use fbx_api::timer_protocol::Answer;
use fbx_api::{
    Clock, ClockHealth, CustodyError, Feed, FixedFeed, Lapsed, ManualClock, Quote, Refusal,
    Service, ServiceConfig, SystemClock,
};
use fbx_core::engine::{Place, Reply, TimeInForce};
use fbx_core::{AccountId, Lots, OrderId, Price, Side};
use fbx_io::{JournalDb, SegmentStore, install};
use fbx_journal::{
    Body, Chain, Checkpoint, Generation, MAX_JSON_INT, Record, RecordFormat, SkipReason, UtcMicros,
};
use fbx_server::{Reason, Request, Writer};
use fbx_test_db::Dropped;
use rand::RngExt;
use tokio_postgres::{Client, NoTls};

const TEST_CLOCK_ERROR_NS: u64 = 1_000;
const G1: Generation = Generation::new(0x6f1c_3e2a_9b8d_4f7e_0a1b_2c3d_4e5f_6071);
const T0: u64 = 1_793_836_800_000_000;
const SECOND: u64 = 1_000_000;
const MINUTE: u64 = 60 * SECOND;
const A: AccountId = AccountId::new(1);
const B: AccountId = AccountId::new(2);
const LEASE: Duration = Duration::from_secs(5);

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
    admin_url: String,
    writer_url: String,
    s3: S3,
    bucket: String,
    _database: Dropped,
}

async fn world(with_bucket: bool) -> World {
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
    let s3 = s3();
    let bucket = format!("fbx-test-{tag:016x}");
    if with_bucket {
        make_bucket(&s3, &bucket).await;
    }
    let writer_url = format!("{scheme}://{role}:{password}@{host}");
    World {
        admin_url,
        writer_url,
        s3,
        bucket,
        _database: database,
    }
}

struct Run {
    service: Service<Arc<ManualClock>, Arc<FixedFeed>>,
    clock: Arc<ManualClock>,
    feed: Arc<FixedFeed>,
}

const HEALTHY: ClockHealth = ClockHealth {
    offset_ns: -3_500,
    error_ns: 120_000,
    synced: true,
};

async fn run(w: &World, start: u64) -> Run {
    run_with(w, start, Duration::from_mins(1)).await
}

async fn run_with(w: &World, start: u64, seal_interval: Duration) -> Run {
    let db = JournalDb::connect(&w.writer_url, "service", LEASE)
        .await
        .expect("the lease is free");
    let store = SegmentStore::new(w.s3.clone(), &w.bucket);
    let writer = Writer::start(db, store, G1, UtcMicros::new(start), TEST_CLOCK_ERROR_NS)
        .await
        .expect("start");
    let clock = Arc::new(ManualClock::new(UtcMicros::new(start), HEALTHY));
    let feed = Arc::new(FixedFeed::new(Some(Quote {
        mid: Price::new(10_000_000),
        time: UtcMicros::new(start),
    })));
    let service = Service::new(
        writer,
        Arc::clone(&clock),
        Arc::clone(&feed),
        ServiceConfig {
            seal_interval,
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
    );
    Run {
        service,
        clock,
        feed,
    }
}

impl Run {
    async fn advance(&mut self, by: Duration) {
        let step = Duration::from_millis(100);
        let mut left = by;
        while !left.is_zero() {
            let d = left.min(step);
            self.clock.advance(d);
            self.feed.set(Some(Quote {
                mid: Price::new(10_000_000),
                time: self.clock.now_utc(),
            }));
            self.service.step().await.expect("step");
            left -= d;
        }
    }

    async fn handle(&mut self, request: Request) -> Result<Reply, Refusal> {
        self.service
            .handle(request)
            .await
            .map(|handled| handled.answer.reply)
    }

    async fn bodies(&self) -> Vec<Body> {
        self.service
            .writer()
            .records()
            .await
            .expect("records")
            .into_iter()
            .map(|r| r.body)
            .collect()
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

async fn two_accounts(r: &mut Run) {
    for account in [A, B] {
        r.handle(Request::OpenAccount(account)).await.expect("open");
        r.handle(Request::Faucet(account, 0)).await.expect("faucet");
    }
}

fn seals(bodies: &[Body]) -> Vec<u64> {
    bodies
        .iter()
        .filter_map(|b| match b {
            Body::Seal { scheduled, .. } => Some(scheduled.get()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn seals_follow_the_utc_schedule_and_each_outcome_comes_right_after() {
    let w = world(true).await;
    let mut r = run(&w, T0 + SECOND).await;
    two_accounts(&mut r).await;
    r.handle(place(A, 1, Side::Buy, 10_000_000, 2))
        .await
        .expect("buy");
    r.handle(place(B, 1, Side::Sell, 10_000_000, 2))
        .await
        .expect("sell");
    r.advance(Duration::from_mins(2)).await;
    let bodies = r.bodies().await;
    assert_eq!(seals(&bodies), vec![T0 + MINUTE, T0 + 2 * MINUTE]);
    for (i, b) in bodies.iter().enumerate() {
        if matches!(b, Body::Seal { .. }) {
            assert!(
                matches!(bodies[i + 1], Body::Outcome { .. }),
                "the outcome follows its seal"
            );
        }
    }
    assert_eq!(
        r.service.writer().last_clear().map(|(p, _)| p),
        Some(Price::new(10_000_000))
    );
}

#[tokio::test]
async fn a_write_is_acknowledged_only_once_the_archive_has_it() {
    let w = world(true).await;
    let mut r = run(&w, T0 + SECOND).await;
    let handled = r
        .service
        .handle(Request::OpenAccount(A))
        .await
        .expect("open");
    assert!(!r.service.is_acknowledged(handled.position));
    r.advance(Duration::from_millis(300)).await;
    assert!(r.service.is_acknowledged(handled.position));
}

#[tokio::test]
async fn a_clock_fault_refuses_orders_takes_cancels_and_skips_seals() {
    let w = world(true).await;
    let mut r = run(&w, T0 + SECOND).await;
    two_accounts(&mut r).await;
    let Ok(Reply::Accepted { order }) = r.handle(place(A, 1, Side::Buy, 9_900_000, 1)).await else {
        panic!("accepted")
    };
    r.clock.set_health(ClockHealth {
        offset_ns: 0,
        error_ns: 2_000_000,
        synced: true,
    });
    r.advance(Duration::from_millis(100)).await;
    assert!(r.service.clock_fault());
    assert_eq!(
        r.handle(place(A, 2, Side::Buy, 9_900_000, 1)).await,
        Err(Refusal::Clock)
    );
    assert_eq!(
        r.handle(Request::Cancel { account: A, order }).await,
        Ok(Reply::Cancelled { order })
    );
    r.advance(Duration::from_mins(1)).await;
    let bodies = r.bodies().await;
    assert!(seals(&bodies).is_empty());
    assert!(bodies.contains(&Body::SealSkipped {
        scheduled: UtcMicros::new(T0 + MINUTE),
        reason: SkipReason::Clock
    }));
    assert!(bodies.contains(&Body::ClockSample {
        offset_ns: 0,
        error_ns: 2_000_000
    }));
    r.clock.set_health(HEALTHY);
    r.advance(Duration::from_mins(1)).await;
    assert!(!r.service.clock_fault());
    assert_eq!(seals(&r.bodies().await), vec![T0 + 2 * MINUTE]);
}

#[tokio::test]
async fn a_clock_sample_is_journaled_every_minute() {
    let w = world(true).await;
    let mut r = run(&w, T0 + SECOND).await;
    r.advance(Duration::from_secs(181)).await;
    let samples = r
        .bodies()
        .await
        .iter()
        .filter(|b| matches!(b, Body::ClockSample { .. }))
        .count();
    assert_eq!(samples, 4, "at the start and once a minute after");
}

#[tokio::test]
async fn records_go_out_after_five_seconds_unarchived_and_come_back_with_the_bucket() {
    let w = world(false).await;
    let mut r = run(&w, T0 + SECOND).await;
    r.advance(Duration::from_millis(4_900)).await;
    assert!(
        !r.service.outage(),
        "the launch record has waited under 5 seconds"
    );
    r.advance(Duration::from_millis(200)).await;
    assert!(r.service.outage());
    assert_eq!(
        r.handle(Request::OpenAccount(A)).await,
        Err(Refusal::RecordsUnavailable)
    );
    r.advance(Duration::from_mins(1)).await;
    assert!(r.bodies().await.contains(&Body::SealSkipped {
        scheduled: UtcMicros::new(T0 + MINUTE),
        reason: SkipReason::Records
    }));
    make_bucket(&w.s3, &w.bucket).await;
    r.advance(Duration::from_millis(300)).await;
    assert!(!r.service.outage());
    assert_eq!(r.handle(Request::OpenAccount(A)).await, Ok(Reply::Done));
}

#[tokio::test]
async fn a_snapshot_is_taken_on_the_hour() {
    let w = world(true).await;
    let mut r = run(&w, T0 + 59 * MINUTE).await;
    r.advance(Duration::from_secs(61)).await;
    let snapshots = r
        .bodies()
        .await
        .iter()
        .filter(|b| matches!(b, Body::Snapshot { .. }))
        .count();
    assert_eq!(snapshots, 1);
}

#[tokio::test]
async fn the_reference_is_the_last_clear_for_ten_minutes_then_the_feed() {
    let w = world(true).await;
    let mut r = run(&w, T0 + SECOND).await;
    two_accounts(&mut r).await;
    r.handle(place(A, 1, Side::Buy, 10_200_000, 2))
        .await
        .expect("buy");
    r.handle(place(B, 1, Side::Sell, 10_200_000, 2))
        .await
        .expect("sell");
    r.advance(Duration::from_mins(1)).await;
    assert_eq!(r.service.reference(), Some(Price::new(10_200_000)));
    r.advance(Duration::from_mins(10)).await;
    assert_eq!(r.service.reference(), Some(Price::new(10_000_000)));
    r.feed.set(None);
    assert_eq!(r.service.reference(), None);
}

#[tokio::test]
async fn a_late_step_journals_every_seal_it_missed_as_skipped() {
    let w = world(true).await;
    let mut r = run(&w, T0 + SECOND).await;
    r.service.step().await.expect("step");
    r.clock.advance(Duration::from_secs(150));
    r.service.step().await.expect("step");
    let bodies = r.bodies().await;
    assert_eq!(seals(&bodies), vec![T0 + 2 * MINUTE]);
    assert!(bodies.contains(&Body::SealSkipped {
        scheduled: UtcMicros::new(T0 + MINUTE),
        reason: SkipReason::Late
    }));
}

#[tokio::test]
async fn a_service_started_exactly_on_a_scheduled_time_seals_it() {
    let w = world(true).await;
    let mut r = run(&w, T0 + MINUTE).await;
    r.service.step().await.expect("step");
    assert_eq!(seals(&r.bodies().await), vec![T0 + MINUTE]);
}

#[tokio::test]
async fn a_clock_fault_refuses_an_order_even_before_the_next_step() {
    let w = world(true).await;
    let mut r = run(&w, T0 + SECOND).await;
    two_accounts(&mut r).await;
    r.clock.set_health(ClockHealth {
        offset_ns: 0,
        error_ns: 0,
        synced: false,
    });
    assert_eq!(
        r.handle(place(A, 1, Side::Buy, 10_000_000, 1)).await,
        Err(Refusal::Clock)
    );
}

#[tokio::test]
async fn a_clock_that_jumps_ahead_in_a_fault_journals_only_the_seals_real_time_passed() {
    let w = world(true).await;
    let mut r = run(&w, T0 + SECOND).await;
    r.service.step().await.expect("step");
    r.clock.set_health(ClockHealth {
        offset_ns: 0,
        error_ns: 0,
        synced: false,
    });
    r.clock
        .set_now(UtcMicros::new(T0 + SECOND + 24 * 60 * MINUTE));
    r.clock.advance(Duration::from_secs(150));
    r.service.step().await.expect("step");
    let skipped: Vec<_> = r
        .bodies()
        .await
        .into_iter()
        .filter(|b| matches!(b, Body::SealSkipped { .. }))
        .collect();
    assert_eq!(
        skipped,
        vec![
            Body::SealSkipped {
                scheduled: UtcMicros::new(T0 + MINUTE),
                reason: SkipReason::Clock
            },
            Body::SealSkipped {
                scheduled: UtcMicros::new(T0 + 2 * MINUTE),
                reason: SkipReason::Clock
            },
        ]
    );
}

#[tokio::test]
async fn after_a_fault_the_schedule_follows_real_time_not_the_bad_clock() {
    let w = world(true).await;
    let mut r = run(&w, T0 + SECOND).await;
    r.service.step().await.expect("step");
    r.clock.set_health(ClockHealth {
        offset_ns: 0,
        error_ns: 0,
        synced: false,
    });
    r.clock.set_now(UtcMicros::new(T0 + SECOND + 120 * MINUTE));
    r.advance(Duration::from_secs(30)).await;
    r.clock.set_now(UtcMicros::new(T0 + 31 * SECOND));
    r.clock.set_health(HEALTHY);
    r.advance(Duration::from_mins(1)).await;
    let bodies = r.bodies().await;
    assert_eq!(seals(&bodies), vec![T0 + MINUTE]);
    assert!(
        !bodies.iter().any(|b| matches!(b, Body::SealSkipped { .. })),
        "no scheduled time passed during the fault"
    );
}

#[tokio::test]
async fn seals_missed_in_a_records_outage_are_journaled_as_records() {
    let w = world(false).await;
    let mut r = run(&w, T0 + SECOND).await;
    r.advance(Duration::from_millis(5_100)).await;
    assert!(r.service.outage());
    r.clock.advance(Duration::from_secs(150));
    r.service.step().await.expect("step");
    let skipped: Vec<_> = r
        .bodies()
        .await
        .into_iter()
        .filter(|b| matches!(b, Body::SealSkipped { .. }))
        .collect();
    assert_eq!(
        skipped,
        vec![
            Body::SealSkipped {
                scheduled: UtcMicros::new(T0 + MINUTE),
                reason: SkipReason::Records
            },
            Body::SealSkipped {
                scheduled: UtcMicros::new(T0 + 2 * MINUTE),
                reason: SkipReason::Records
            },
        ]
    );
}

#[tokio::test]
async fn an_order_after_a_scheduled_time_goes_into_the_next_batch_even_before_a_step() {
    let w = world(true).await;
    let mut r = run(&w, T0 + SECOND).await;
    two_accounts(&mut r).await;
    r.service.step().await.expect("step");
    r.clock.advance(Duration::from_secs(90));
    r.handle(place(A, 1, Side::Buy, 10_000_000, 1))
        .await
        .expect("buy");
    let bodies = r.bodies().await;
    let seal = bodies
        .iter()
        .position(|b| matches!(b, Body::Seal { scheduled, .. } if scheduled.get() == T0 + MINUTE))
        .expect("the batch due at T0 + 1 min is sealed before the order is taken");
    assert!(seal < bodies.len() - 1, "the order comes after the seal");
}

#[tokio::test]
async fn a_restart_journals_the_seals_missed_while_down() {
    let w = world(true).await;
    let mut r = run(&w, T0 + SECOND).await;
    r.advance(Duration::from_secs(70)).await;
    assert_eq!(seals(&r.bodies().await), vec![T0 + MINUTE]);
    drop(r);
    #[expect(
        clippy::disallowed_methods,
        reason = "lets the dropped writer's 5 s lease lapse in real time before the next start"
    )]
    tokio::time::sleep(Duration::from_millis(5_500)).await;
    let mut r = run(&w, T0 + 5 * MINUTE + SECOND).await;
    r.service.step().await.expect("step");
    let bodies = r.bodies().await;
    for m in 2..=5 {
        assert!(
            bodies.contains(&Body::SealSkipped {
                scheduled: UtcMicros::new(T0 + m * MINUTE),
                reason: SkipReason::Restart
            }),
            "minute {m} was missed while the writer was down"
        );
    }
    assert_eq!(
        seals(&bodies),
        vec![T0 + MINUTE],
        "minute 5 fell while the writer was down"
    );
}

#[tokio::test]
async fn a_bucket_outage_does_not_lose_the_lease() {
    let w = world(false).await;
    let mut r = run(&w, T0 + SECOND).await;
    for _ in 0..35 {
        r.clock.advance(Duration::from_millis(200));
        r.service.step().await.expect("step");
        #[expect(
            clippy::disallowed_methods,
            reason = "200 ms of real time per step, so 35 steps outlast the 5 s lease during the bucket outage"
        )]
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(r.service.outage());
    make_bucket(&w.s3, &w.bucket).await;
    r.clock.advance(Duration::from_millis(300));
    r.service
        .step()
        .await
        .expect("the writer kept its lease through the outage");
    assert!(!r.service.outage());
}

#[tokio::test]
async fn the_status_names_a_failing_archive_and_snapshot_until_they_work() {
    let w = world(false).await;
    let mut r = run(&w, T0 + 60 * MINUTE - SECOND).await;
    r.advance(Duration::from_millis(1_500)).await;
    let status = r.service.status();
    assert!(status.archive_error.is_some(), "{status:?}");
    assert!(status.snapshot_error.is_some(), "{status:?}");
    make_bucket(&w.s3, &w.bucket).await;
    r.advance(Duration::from_secs(61)).await;
    let status = r.service.status();
    assert_eq!(status.archive_error, None);
    assert_eq!(status.snapshot_error, None);
}

#[tokio::test]
async fn a_failing_archive_and_snapshot_are_logged_once_with_their_cause_and_once_when_they_work() {
    let w = world(false).await;
    let mut r = run(&w, T0 + 60 * MINUTE - SECOND).await;
    let lines = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let sink = Arc::clone(&lines);
    r.service
        .set_report(move |line| sink.lock().expect("the lines").push(line.to_owned()));
    r.advance(Duration::from_millis(1_500)).await;
    r.advance(Duration::from_secs(4)).await;
    let seen = lines.lock().expect("the lines").clone();
    let status = r.service.status();
    assert!(status.archive_error.is_some(), "{status:?}");
    assert!(status.snapshot_error.is_some(), "{status:?}");
    for (what, error) in [
        ("archive", status.archive_error.clone()),
        ("snapshot", status.snapshot_error.clone()),
    ] {
        let failed: Vec<&String> = seen
            .iter()
            .filter(|l| l.starts_with(&format!("records {what} failed: ")))
            .collect();
        let error = error.expect("an error");
        assert_eq!(
            failed,
            [&format!("records {what} failed: {error}")],
            "{seen:?}"
        );
        assert!(error.starts_with("storage: "), "{error}");
    }
    let secret = env("FBX_TEST_S3_SECRET_KEY");
    assert!(
        seen.iter()
            .all(|l| !l.contains(&secret) && !l.contains(&w.writer_url)),
        "a line holds a credential"
    );
    make_bucket(&w.s3, &w.bucket).await;
    r.advance(Duration::from_secs(61)).await;
    let seen = lines.lock().expect("the lines").clone();
    for what in ["archive", "snapshot"] {
        let failed = seen
            .iter()
            .filter(|l| l.starts_with(&format!("records {what} failed: ")))
            .count();
        let again = seen
            .iter()
            .filter(|l| *l == &format!("records {what} works again"))
            .count();
        assert_eq!((failed, again), (1, 1), "{what}: {seen:?}");
    }
}

const UNSYNCED: ClockHealth = ClockHealth {
    offset_ns: 0,
    error_ns: 0,
    synced: false,
};

fn skips(bodies: &[Body]) -> Vec<(u64, SkipReason)> {
    bodies
        .iter()
        .filter_map(|b| match b {
            Body::SealSkipped { scheduled, reason } => Some((scheduled.get(), *reason)),
            _ => None,
        })
        .collect()
}

async fn restart(w: &World, r: Run, at: u64, seal_interval: Duration, health: ClockHealth) -> Run {
    drop(r);
    #[expect(
        clippy::disallowed_methods,
        reason = "lets the dropped writer's 5 s lease lapse in real time before the next start"
    )]
    tokio::time::sleep(Duration::from_millis(5_500)).await;
    start_at(w, at, seal_interval, health).await
}

async fn start_at(w: &World, at: u64, seal_interval: Duration, health: ClockHealth) -> Run {
    let db = JournalDb::connect(&w.writer_url, "service", LEASE)
        .await
        .expect("the lease is free");
    let store = SegmentStore::new(w.s3.clone(), &w.bucket);
    let writer = Writer::start(db, store, G1, UtcMicros::new(at), TEST_CLOCK_ERROR_NS)
        .await
        .expect("start");
    let clock = Arc::new(ManualClock::new(UtcMicros::new(at), health));
    let feed = Arc::new(FixedFeed::new(Some(Quote {
        mid: Price::new(10_000_000),
        time: UtcMicros::new(at),
    })));
    let service = Service::new(
        writer,
        Arc::clone(&clock),
        Arc::clone(&feed),
        ServiceConfig {
            seal_interval,
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
    );
    Run {
        service,
        clock,
        feed,
    }
}

#[tokio::test]
async fn a_start_during_a_clock_fault_waits_for_a_good_clock_then_journals_what_it_missed() {
    let w = world(true).await;
    let mut r = run(&w, T0 + SECOND).await;
    r.advance(Duration::from_secs(70)).await;
    let mut r = restart(
        &w,
        r,
        T0 + 24 * 60 * MINUTE,
        Duration::from_mins(1),
        UNSYNCED,
    )
    .await;
    r.advance(Duration::from_mins(1)).await;
    assert_eq!(
        skips(&r.bodies().await),
        vec![],
        "nothing is journaled on a bad clock"
    );
    r.clock
        .set_now(UtcMicros::new(T0 + 5 * MINUTE + 30 * SECOND));
    r.clock.set_health(HEALTHY);
    r.service.step().await.expect("step");
    assert_eq!(
        skips(&r.bodies().await),
        vec![
            (T0 + 2 * MINUTE, SkipReason::Restart),
            (T0 + 3 * MINUTE, SkipReason::Restart),
            (T0 + 4 * MINUTE, SkipReason::Restart),
            (T0 + 5 * MINUTE, SkipReason::Clock),
        ]
    );
    r.advance(Duration::from_secs(31)).await;
    assert_eq!(seals(&r.bodies().await), vec![T0 + MINUTE, T0 + 6 * MINUTE]);
}

#[tokio::test]
async fn no_snapshot_is_taken_on_a_bad_clock_and_the_hour_is_kept_after_it() {
    let w = world(true).await;
    let mut r = run(&w, T0 + 59 * MINUTE).await;
    r.service.step().await.expect("step");
    r.clock.set_health(UNSYNCED);
    r.clock.set_now(UtcMicros::new(T0 + 24 * 60 * MINUTE));
    r.advance(Duration::from_mins(2)).await;
    let count = |bodies: &[Body]| {
        bodies
            .iter()
            .filter(|b| matches!(b, Body::Snapshot { .. }))
            .count()
    };
    assert_eq!(count(&r.bodies().await), 0);
    r.clock.set_now(UtcMicros::new(T0 + 61 * MINUTE));
    r.clock.set_health(HEALTHY);
    r.advance(Duration::from_secs(1)).await;
    assert_eq!(count(&r.bodies().await), 1);
    r.advance(Duration::from_mins(2)).await;
    assert_eq!(count(&r.bodies().await), 1, "the next is on the next hour");
}

#[tokio::test]
async fn a_short_fault_long_before_a_stall_does_not_name_the_stall() {
    let w = world(true).await;
    let mut r = run(&w, T0 + SECOND).await;
    r.service.step().await.expect("step");
    r.clock.set_health(UNSYNCED);
    r.advance(Duration::from_secs(2)).await;
    r.clock.set_health(HEALTHY);
    r.advance(Duration::from_secs(40)).await;
    r.clock.advance(Duration::from_secs(80));
    r.service.step().await.expect("step");
    assert_eq!(
        skips(&r.bodies().await),
        vec![(T0 + MINUTE, SkipReason::Late)]
    );
}

#[tokio::test]
async fn a_restart_with_a_new_interval_journals_only_times_on_the_new_schedule() {
    let w = world(true).await;
    let mut r = run(&w, T0 + SECOND).await;
    r.advance(Duration::from_secs(70)).await;
    let mut r = restart(
        &w,
        r,
        T0 + 11 * MINUTE + SECOND,
        Duration::from_mins(5),
        HEALTHY,
    )
    .await;
    r.service.step().await.expect("step");
    let bodies = r.bodies().await;
    assert_eq!(
        skips(&bodies),
        vec![
            (T0 + 5 * MINUTE, SkipReason::Restart),
            (T0 + 10 * MINUTE, SkipReason::Restart),
        ]
    );
    assert_eq!(seals(&bodies), vec![T0 + MINUTE]);
    r.advance(Duration::from_mins(4)).await;
    assert_eq!(
        seals(&r.bodies().await),
        vec![T0 + MINUTE, T0 + 15 * MINUTE]
    );
}

#[tokio::test]
async fn a_long_catch_up_goes_a_transaction_per_step_and_refuses_requests_until_done() {
    let w = world(true).await;
    let mut r = run_with(&w, T0 + SECOND, Duration::from_secs(1)).await;
    two_accounts(&mut r).await;
    r.advance(Duration::from_secs(2)).await;
    let mut r = restart(
        &w,
        r,
        T0 + 2_503 * SECOND + 500_000,
        Duration::from_secs(1),
        HEALTHY,
    )
    .await;
    r.service.step().await.expect("step");
    assert_eq!(skips(&r.bodies().await).len(), 1_000);
    assert_eq!(
        r.handle(place(A, 1, Side::Buy, 10_000_000, 1)).await,
        Err(Refusal::Opening)
    );
    r.service.step().await.expect("step");
    r.service.step().await.expect("step");
    let bodies = r.bodies().await;
    assert_eq!(skips(&bodies).len(), 2_500);
    assert!(
        skips(&bodies)
            .iter()
            .all(|(_, reason)| *reason == SkipReason::Restart)
    );
    assert!(matches!(
        r.handle(place(A, 1, Side::Buy, 10_000_000, 1)).await,
        Ok(Reply::Accepted { .. })
    ));
}

#[tokio::test]
async fn a_fault_seen_by_a_request_is_journaled_before_the_seal_it_skips() {
    let w = world(true).await;
    let mut r = run(&w, T0 + SECOND).await;
    two_accounts(&mut r).await;
    let Ok(Reply::Accepted { order }) = r.handle(place(A, 1, Side::Buy, 9_900_000, 1)).await else {
        panic!("accepted")
    };
    r.service.step().await.expect("step");
    r.clock.advance(Duration::from_mins(1));
    r.clock.set_health(UNSYNCED);
    r.handle(Request::Cancel { account: A, order })
        .await
        .expect("a cancel is taken in a fault");
    let bodies = r.bodies().await;
    let sample = bodies
        .iter()
        .position(|b| {
            *b == Body::ClockSample {
                offset_ns: 0,
                error_ns: 0,
            }
        })
        .expect("the fault is journaled");
    let skip = bodies
        .iter()
        .position(|b| matches!(b, Body::SealSkipped { .. }))
        .expect("the seal is skipped");
    assert!(sample < skip);
}

#[tokio::test]
async fn a_clock_sample_beyond_what_the_journal_holds_is_journaled_at_its_limit() {
    let w = world(true).await;
    let mut r = run(&w, T0 + SECOND).await;
    r.clock.set_health(ClockHealth {
        offset_ns: i64::MIN,
        error_ns: u64::MAX,
        synced: false,
    });
    r.service.step().await.expect("step");
    let limit = i64::try_from(MAX_JSON_INT).expect("2^53 - 1 fits");
    assert!(r.bodies().await.contains(&Body::ClockSample {
        offset_ns: -limit,
        error_ns: MAX_JSON_INT,
    }));
}

#[test]
fn only_an_interval_rule_1_allows_is_taken() {
    for ok in [
        Duration::from_millis(500),
        Duration::from_secs(1),
        Duration::from_mins(1),
        Duration::from_mins(5),
        Duration::from_hours(1),
    ] {
        assert!(
            ServiceConfig {
                seal_interval: ok,
                custody_lease: fbx_budget::CUSTODY_LEASE
            }
            .check()
            .is_ok(),
            "{ok:?}"
        );
    }
    for bad in [
        Duration::ZERO,
        Duration::from_millis(100),
        Duration::from_millis(700),
        Duration::from_mins(7),
        Duration::from_hours(2),
        Duration::from_nanos(500_000_001),
        Duration::from_nanos(878_906_250),
        Duration::from_nanos(585_937_500),
    ] {
        assert!(
            ServiceConfig {
                seal_interval: bad,
                custody_lease: fbx_budget::CUSTODY_LEASE
            }
            .check()
            .is_err(),
            "{bad:?}"
        );
    }
}

#[tokio::test]
async fn a_recovery_stamped_before_the_last_scheduled_time_resumes_after_it() {
    let w = world(true).await;
    let mut r = run(&w, T0 + SECOND).await;
    r.advance(Duration::from_secs(70)).await;
    let writer = r.service.writer();
    let head = writer.head();
    let hash = writer
        .records()
        .await
        .expect("records")
        .last()
        .expect("a record")
        .hash()
        .expect("a hash");
    drop(r);
    #[expect(
        clippy::disallowed_methods,
        reason = "lets the dropped writer's 5 s lease lapse in real time before the next start"
    )]
    tokio::time::sleep(Duration::from_millis(5_500)).await;
    let mut db = JournalDb::connect(&w.writer_url, "recovery", LEASE)
        .await
        .expect("the lease is free");
    let g2 = Generation::new(0x7a2c_4f3b_0c9e_5a8f_1b2c_3d4e_5f60_7182);
    let (_, record) = Chain::recover(
        g2,
        Checkpoint::new(head, hash),
        RecordFormat::One,
        Vec::new(),
        UtcMicros::new(T0 + 30 * SECOND),
    )
    .expect("a recovery record");
    db.append(&[record]).await.expect("append");
    drop(db);
    #[expect(
        clippy::disallowed_methods,
        reason = "lets the recovery writer's 5 s lease lapse in real time before the next start"
    )]
    tokio::time::sleep(Duration::from_millis(5_500)).await;
    let mut r = start_at(
        &w,
        T0 + 3 * MINUTE + SECOND,
        Duration::from_mins(1),
        HEALTHY,
    )
    .await;
    r.service
        .step()
        .await
        .expect("no time at or before the last scheduled one is tried");
    assert_eq!(
        skips(&r.bodies().await),
        vec![
            (T0 + 2 * MINUTE, SkipReason::Restart),
            (T0 + 3 * MINUTE, SkipReason::Restart),
        ]
    );
}

#[tokio::test]
async fn a_bad_reading_in_a_fault_does_not_date_the_records_after_it() {
    let w = world(true).await;
    let mut r = run(&w, T0 + SECOND).await;
    r.service.step().await.expect("step");
    r.clock.set_health(UNSYNCED);
    r.clock.set_now(UtcMicros::new(T0 + SECOND + 120 * MINUTE));
    r.advance(Duration::from_secs(30)).await;
    r.clock.set_now(UtcMicros::new(T0 + 31 * SECOND));
    r.clock.set_health(HEALTHY);
    r.advance(Duration::from_secs(40)).await;
    let records = r.service.writer().records().await.expect("records");
    let seal = records
        .iter()
        .find(|rec| matches!(rec.body, Body::Seal { .. }))
        .expect("the T0 + 1 min seal");
    assert!(
        seal.time.get() < T0 + 2 * MINUTE,
        "sealed at {} by a good clock",
        seal.time.get()
    );
    let clear = r.service.writer().last_clear().map(|(_, at)| at.get());
    assert!(clear.is_none_or(|at| at < T0 + 2 * MINUTE), "{clear:?}");
}

#[test]
fn an_interval_that_is_not_whole_microseconds_is_named_as_such() {
    let e = ServiceConfig {
        seal_interval: Duration::from_nanos(1_757_812_500),
        custody_lease: fbx_budget::CUSTODY_LEASE,
    }
    .check()
    .expect_err("not whole microseconds");
    assert!(e.contains("microsecond"), "{e}");
}

#[tokio::test]
async fn a_cancel_is_taken_while_missed_times_are_still_being_journaled() {
    let w = world(true).await;
    let mut r = run_with(&w, T0 + SECOND, Duration::from_secs(1)).await;
    two_accounts(&mut r).await;
    let Ok(Reply::Accepted { order }) = r.handle(place(A, 1, Side::Buy, 9_900_000, 1)).await else {
        panic!("accepted")
    };
    r.service.step().await.expect("step");
    r.clock.advance(Duration::from_secs(10));
    assert_eq!(
        r.handle(place(A, 2, Side::Buy, 9_900_000, 1)).await,
        Err(Refusal::Opening),
        "a new order waits for the catch-up"
    );
    assert_eq!(
        r.handle(Request::Cancel { account: A, order }).await,
        Ok(Reply::Cancelled { order }),
        "a cancel never waits (rule 4, Records 7)"
    );
    assert_eq!(
        r.handle(Request::CancelAll(A)).await.map(|_| ()),
        Ok(()),
        "nor does a cancel-all"
    );
}

#[tokio::test]
async fn a_restart_over_an_old_unarchived_backlog_starts_in_a_records_outage() {
    let w = world(false).await;
    let mut r = run(&w, T0 + SECOND).await;
    r.handle(Request::OpenAccount(A)).await.expect("open");
    let r = restart(&w, r, T0 + 10 * MINUTE, Duration::from_mins(1), HEALTHY).await;
    assert!(
        r.service.outage(),
        "the records left unarchived are minutes old, not new"
    );
}

#[tokio::test]
async fn a_time_exactly_five_seconds_after_an_unarchived_record_is_not_yet_in_the_outage() {
    let w = world(false).await;
    let mut r = run_with(&w, T0 + SECOND, Duration::from_secs(1)).await;
    r.service.step().await.expect("step");
    r.clock.advance(Duration::from_secs(7));
    r.service.step().await.expect("step");
    let found = skips(&r.bodies().await);
    assert!(
        found.contains(&(T0 + 6 * SECOND, SkipReason::Late)),
        "mono 5 s is not more than 5 s: {found:?}"
    );
    assert!(
        found.contains(&(T0 + 7 * SECOND, SkipReason::Records)),
        "{found:?}"
    );
}

struct FlipClock {
    inner: Arc<ManualClock>,
    healthy_reads: AtomicUsize,
    then: ClockHealth,
    back_ns: u64,
}

impl Clock for FlipClock {
    fn now(&self) -> UtcMicros {
        let now = self.inner.now();
        if self.healthy_reads.load(Ordering::SeqCst) == 0 {
            return UtcMicros::new(now.get() - self.back_ns / 1_000);
        }
        now
    }

    fn monotonic(&self) -> Duration {
        self.inner.monotonic()
    }

    fn wake_at(&self, at: Duration) -> impl Future<Output = ()> + Send {
        self.inner.wake_at(at)
    }

    fn health(&self) -> ClockHealth {
        let left = self.healthy_reads.load(Ordering::SeqCst);
        if left == 0 {
            return self.then;
        }
        self.healthy_reads.store(left - 1, Ordering::SeqCst);
        self.inner.health()
    }
}

async fn outcome_errors_after_a_flip(then: ClockHealth, back_ns: u64) -> Vec<u64> {
    let w = world(true).await;
    let db = JournalDb::connect(&w.writer_url, "service", LEASE)
        .await
        .expect("the lease is free");
    let store = SegmentStore::new(w.s3.clone(), &w.bucket);
    let writer = Writer::start(
        db,
        store,
        G1,
        UtcMicros::new(T0 + SECOND),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start");
    let inner = Arc::new(ManualClock::new(UtcMicros::new(T0 + SECOND), HEALTHY));
    let clock = FlipClock {
        inner: Arc::clone(&inner),
        healthy_reads: AtomicUsize::new(2),
        then,
        back_ns,
    };
    let feed = FixedFeed::new(Some(Quote {
        mid: Price::new(10_000_000),
        time: UtcMicros::new(T0 + SECOND),
    }));
    let mut service = Service::new(
        writer,
        clock,
        feed,
        ServiceConfig {
            seal_interval: Duration::from_mins(1),
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
    );
    service.step().await.expect("step");
    inner.advance(Duration::from_mins(1));
    service.step().await.expect("step");
    service
        .writer()
        .records()
        .await
        .expect("records")
        .into_iter()
        .filter_map(|rec| match rec.body {
            Body::Outcome { clock_error_ns, .. } => Some(clock_error_ns),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn an_outcome_read_on_an_unsynchronised_clock_carries_no_bound() {
    assert_eq!(
        outcome_errors_after_a_flip(UNSYNCED, 0).await,
        vec![(1 << 53) - 1]
    );
}

#[tokio::test]
async fn an_outcome_read_with_a_2_ms_error_carries_2_000_000() {
    let two_ms = ClockHealth {
        offset_ns: 0,
        error_ns: 2_000_000,
        synced: true,
    };
    assert_eq!(
        outcome_errors_after_a_flip(two_ms, 0).await,
        vec![2_000_000]
    );
}

#[tokio::test]
async fn an_outcome_stamped_by_the_seal_s_reading_carries_that_reading_s_error() {
    assert_eq!(
        outcome_errors_after_a_flip(UNSYNCED, 1_000_000).await,
        vec![HEALTHY.error_ns],
        "the clock stepped back, so the seal's later time stamps the outcome, with its bound"
    );
}

#[tokio::test]
async fn a_fault_that_starts_during_a_catch_up_skips_the_latest_time() {
    let w = world(true).await;
    let db = JournalDb::connect(&w.writer_url, "service", LEASE)
        .await
        .expect("the lease is free");
    let store = SegmentStore::new(w.s3.clone(), &w.bucket);
    let writer = Writer::start(
        db,
        store,
        G1,
        UtcMicros::new(T0 + SECOND),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start");
    let inner = Arc::new(ManualClock::new(UtcMicros::new(T0 + SECOND), HEALTHY));
    let clock = FlipClock {
        inner: Arc::clone(&inner),
        healthy_reads: AtomicUsize::new(2),
        then: UNSYNCED,
        back_ns: 0,
    };
    let feed = FixedFeed::new(Some(Quote {
        mid: Price::new(10_000_000),
        time: UtcMicros::new(T0 + SECOND),
    }));
    let mut service = Service::new(
        writer,
        clock,
        feed,
        ServiceConfig {
            seal_interval: Duration::from_mins(1),
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
    );
    service.step().await.expect("step");
    inner.advance(Duration::from_secs(150));
    service.step().await.expect("step");
    let bodies: Vec<Body> = service
        .writer()
        .records()
        .await
        .expect("records")
        .into_iter()
        .map(|rec| rec.body)
        .collect();
    assert_eq!(
        skips(&bodies),
        vec![
            (T0 + MINUTE, SkipReason::Late),
            (T0 + 2 * MINUTE, SkipReason::Clock)
        ],
        "the reading taken after the catch-up writes decides the latest time"
    );
    assert!(seals(&bodies).is_empty());
}

#[tokio::test]
async fn a_restart_before_the_first_seal_journals_the_times_since_the_launch() {
    let w = world(true).await;
    let mut r = run(&w, T0 + 5 * SECOND).await;
    r.handle(Request::OpenAccount(A)).await.expect("open");
    r.advance(Duration::from_secs(30)).await;
    assert!(seals(&r.bodies().await).is_empty(), "no seal yet");
    let mut r = restart(&w, r, T0 + 10 * MINUTE, Duration::from_mins(1), HEALTHY).await;
    r.service.step().await.expect("step");
    let found = skips(&r.bodies().await);
    for m in 1..=9 {
        assert!(
            found.contains(&(T0 + m * MINUTE, SkipReason::Restart)),
            "minute {m} fell while the writer was down: {found:?}"
        );
    }
}

#[tokio::test]
async fn a_fault_that_starts_between_the_seal_and_the_outcome_is_journaled_before_the_outcome() {
    let w = world(true).await;
    let db = JournalDb::connect(&w.writer_url, "service", LEASE)
        .await
        .expect("the lease is free");
    let store = SegmentStore::new(w.s3.clone(), &w.bucket);
    let writer = Writer::start(
        db,
        store,
        G1,
        UtcMicros::new(T0 + SECOND),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start");
    let inner = Arc::new(ManualClock::new(UtcMicros::new(T0 + SECOND), HEALTHY));
    let clock = FlipClock {
        inner: Arc::clone(&inner),
        healthy_reads: AtomicUsize::new(2),
        then: UNSYNCED,
        back_ns: 0,
    };
    let feed = FixedFeed::new(Some(Quote {
        mid: Price::new(10_000_000),
        time: UtcMicros::new(T0 + SECOND),
    }));
    let mut service = Service::new(
        writer,
        clock,
        feed,
        ServiceConfig {
            seal_interval: Duration::from_mins(1),
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
    );
    service.step().await.expect("step");
    inner.advance(Duration::from_mins(1));
    service.step().await.expect("step");
    let bodies: Vec<Body> = service
        .writer()
        .records()
        .await
        .expect("records")
        .into_iter()
        .map(|rec| rec.body)
        .collect();
    let seal = bodies
        .iter()
        .position(|b| matches!(b, Body::Seal { .. }))
        .expect("the seal, on a trusted clock");
    let outcome = bodies
        .iter()
        .position(|b| matches!(b, Body::Outcome { .. }))
        .expect("its outcome");
    assert!(
        bodies[seal..outcome].contains(&Body::ClockSample {
            offset_ns: 0,
            error_ns: 0
        }),
        "the fault read for the outcome's time is journaled before it: {:?}",
        &bodies[seal..=outcome]
    );
    assert!(
        matches!(bodies[outcome], Body::Outcome { clock_error_ns, .. } if clock_error_ns == (1 << 53) - 1),
        "the outcome read on an unsynchronised clock carries no bound: {:?}",
        bodies[outcome]
    );
}

#[tokio::test]
async fn a_service_first_trusted_exactly_on_the_hour_takes_that_hours_snapshot() {
    let w = world(true).await;
    let mut r = run(&w, T0 + 60 * MINUTE).await;
    r.advance(Duration::from_millis(500)).await;
    let snapshots = r
        .bodies()
        .await
        .iter()
        .filter(|b| matches!(b, Body::Snapshot { .. }))
        .count();
    assert_eq!(snapshots, 1, "the 01:00 snapshot is taken at 01:00");
}

struct TickClock {
    inner: Arc<ManualClock>,
    synced_until: UtcMicros,
}

impl Clock for TickClock {
    fn now(&self) -> UtcMicros {
        self.inner.advance(Duration::from_micros(1));
        self.inner.now()
    }

    fn monotonic(&self) -> Duration {
        self.inner.monotonic()
    }

    fn wake_at(&self, at: Duration) -> impl Future<Output = ()> + Send {
        self.inner.wake_at(at)
    }

    fn health(&self) -> ClockHealth {
        if self.inner.now_utc() > self.synced_until {
            return UNSYNCED;
        }
        self.inner.health()
    }
}

async fn ticking(
    w: &World,
    synced_until: UtcMicros,
) -> (
    Service<TickClock, Arc<FixedFeed>>,
    Arc<ManualClock>,
    Arc<FixedFeed>,
) {
    let db = JournalDb::connect(&w.writer_url, "service", LEASE)
        .await
        .expect("the lease is free");
    let store = SegmentStore::new(w.s3.clone(), &w.bucket);
    let writer = Writer::start(
        db,
        store,
        G1,
        UtcMicros::new(T0 + SECOND),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start");
    let inner = Arc::new(ManualClock::new(UtcMicros::new(T0 + SECOND), HEALTHY));
    let feed = Arc::new(FixedFeed::new(Some(Quote {
        mid: Price::new(10_000_000),
        time: UtcMicros::new(T0 + SECOND),
    })));
    let service = Service::new(
        writer,
        TickClock {
            inner: Arc::clone(&inner),
            synced_until,
        },
        Arc::clone(&feed),
        ServiceConfig {
            seal_interval: Duration::from_mins(1),
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
    );
    (service, inner, feed)
}

#[tokio::test]
async fn a_request_that_arrives_at_a_seal_takes_the_price_that_batch_just_cleared_as_its_reference()
{
    let w = world(true).await;
    let (mut service, inner, feed) = ticking(&w, UtcMicros::new(u64::MAX)).await;
    service.step().await.expect("step");
    for account in [A, B] {
        service
            .handle(Request::OpenAccount(account))
            .await
            .expect("open");
        service
            .handle(Request::Faucet(account, 0))
            .await
            .expect("faucet");
    }
    service
        .handle(place(A, 1, Side::Buy, 9_100_000, 1))
        .await
        .expect("a buy");
    service
        .handle(place(B, 2, Side::Sell, 9_100_000, 1))
        .await
        .expect("a sell");
    inner.set_now(UtcMicros::new(T0 + MINUTE));
    feed.set(Some(Quote {
        mid: Price::new(10_000_000),
        time: UtcMicros::new(T0 + MINUTE),
    }));
    service
        .handle(place(A, 3, Side::Buy, 9_000_000, 1))
        .await
        .expect("a request at the seal");
    let bodies: Vec<Body> = service
        .writer()
        .records()
        .await
        .expect("records")
        .into_iter()
        .map(|rec| rec.body)
        .collect();
    assert!(
        bodies.iter().any(|b| matches!(b, Body::Outcome { .. })),
        "the batch cleared: {bodies:?}"
    );
    let reference = bodies.iter().find_map(|b| match b {
        Body::OrderAccepted {
            client_id: 3,
            reference,
            ..
        }
        | Body::OrderRejected {
            client_id: 3,
            reference,
            ..
        } => Some(*reference),
        _ => None,
    });
    assert_eq!(
        reference,
        Some(Some(Price::new(9_100_000))),
        "the clear the seal just made is the reference, not the feed's mid"
    );
}

#[tokio::test]
async fn a_fault_that_starts_during_the_seal_a_request_makes_refuses_that_request() {
    let w = world(true).await;
    let (mut service, inner, feed) = ticking(&w, UtcMicros::new(T0 + MINUTE)).await;
    service.step().await.expect("step");
    service.handle(Request::OpenAccount(A)).await.expect("open");
    service.handle(Request::Faucet(A, 0)).await.expect("faucet");
    while inner.now_utc().get() < T0 + MINUTE - SECOND {
        inner.advance(Duration::from_millis(100));
        service.step().await.expect("step");
    }
    inner.set_now(UtcMicros::new(T0 + MINUTE - 1));
    feed.set(Some(Quote {
        mid: Price::new(10_000_000),
        time: UtcMicros::new(T0 + MINUTE - 1),
    }));
    let answer = service.handle(place(A, 1, Side::Buy, 9_900_000, 1)).await;
    let bodies: Vec<Body> = service
        .writer()
        .records()
        .await
        .expect("records")
        .into_iter()
        .map(|rec| rec.body)
        .collect();
    assert_eq!(
        seals(&bodies),
        vec![T0 + MINUTE],
        "the request's own reading was trusted, so the seal went ahead: {answer:?} {bodies:?}"
    );
    assert!(
        matches!(answer, Err(Refusal::Clock)),
        "the fault read during the seal refuses the new order: {answer:?}"
    );
}

#[tokio::test]
async fn a_journal_launched_on_an_untrusted_clock_is_scheduled_from_the_first_trusted_reading() {
    let w = world(true).await;
    let db = JournalDb::connect(&w.writer_url, "service", LEASE)
        .await
        .expect("the lease is free");
    let store = SegmentStore::new(w.s3.clone(), &w.bucket);
    let fast = T0 + 20 * MINUTE + SECOND;
    let writer = Writer::start(db, store, G1, UtcMicros::new(fast), TEST_CLOCK_ERROR_NS)
        .await
        .expect("start");
    let clock = Arc::new(ManualClock::new(UtcMicros::new(fast), UNSYNCED));
    let feed = FixedFeed::new(Some(Quote {
        mid: Price::new(10_000_000),
        time: UtcMicros::new(T0 + SECOND),
    }));
    let mut service = Service::new(
        writer,
        Arc::clone(&clock),
        feed,
        ServiceConfig {
            seal_interval: Duration::from_mins(1),
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
    );
    service.step().await.expect("step");
    clock.set_now(UtcMicros::new(T0 + SECOND));
    clock.set_health(HEALTHY);
    for _ in 0..600 {
        clock.advance(Duration::from_millis(100));
        service.step().await.expect("step");
    }
    let bodies: Vec<Body> = service
        .writer()
        .records()
        .await
        .expect("records")
        .into_iter()
        .map(|rec| rec.body)
        .collect();
    assert_eq!(
        seals(&bodies),
        vec![T0 + MINUTE],
        "the schedule starts at the first trusted reading, not the launch's untrusted time"
    );
}

#[tokio::test]
async fn a_restart_after_a_launch_on_a_clock_running_ahead_is_scheduled_from_the_first_trusted_reading()
 {
    let w = world(true).await;
    let r = start_at(
        &w,
        T0 + 20 * MINUTE + SECOND,
        Duration::from_mins(1),
        UNSYNCED,
    )
    .await;
    let mut r = restart(&w, r, T0 + 5 * SECOND, Duration::from_mins(1), HEALTHY).await;
    r.advance(Duration::from_mins(1)).await;
    assert_eq!(
        seals(&r.bodies().await),
        vec![T0 + MINUTE],
        "a launch time ahead of the first trusted reading does not hold the schedule back"
    );
}

#[tokio::test]
async fn an_outcome_a_request_seals_is_archived_before_the_request_returns() {
    let w = world(true).await;
    let mut r = run(&w, T0 + SECOND).await;
    two_accounts(&mut r).await;
    r.handle(place(A, 1, Side::Buy, 9_900_000, 1))
        .await
        .expect("a buy");
    r.advance(Duration::from_secs(58)).await;
    r.clock.advance(Duration::from_secs(1));
    r.feed.set(Some(Quote {
        mid: Price::new(10_000_000),
        time: r.clock.now_utc(),
    }));
    r.handle(place(B, 2, Side::Buy, 9_900_000, 1))
        .await
        .expect("a request at the seal");
    let outcome = r
        .service
        .writer()
        .records()
        .await
        .expect("records")
        .into_iter()
        .find(|rec| matches!(rec.body, Body::Outcome { .. }))
        .map(|rec| rec.position)
        .expect("the seal the request made has its outcome");
    assert!(
        r.service.is_acknowledged(outcome),
        "the outcome is in the bucket right after it, not at the next step"
    );
}

#[tokio::test]
async fn a_recovery_stamped_ahead_of_the_restart_is_still_where_the_schedule_resumes() {
    let w = world(true).await;
    let mut r = run(&w, T0 + SECOND).await;
    r.handle(Request::OpenAccount(A)).await.expect("open");
    r.service.step().await.expect("step");
    let writer = r.service.writer();
    let head = writer.head();
    let hash = writer
        .records()
        .await
        .expect("records")
        .last()
        .expect("a record")
        .hash()
        .expect("a hash");
    drop(r);
    #[expect(
        clippy::disallowed_methods,
        reason = "lets the dropped writer's 5 s lease lapse in real time before the next start"
    )]
    tokio::time::sleep(Duration::from_millis(5_500)).await;
    let mut db = JournalDb::connect(&w.writer_url, "recovery", LEASE)
        .await
        .expect("the lease is free");
    let g2 = Generation::new(0x7a2c_4f3b_0c9e_5a8f_1b2c_3d4e_5f60_7182);
    let (_, record) = Chain::recover(
        g2,
        Checkpoint::new(head, hash),
        RecordFormat::One,
        Vec::new(),
        UtcMicros::new(T0 + 150 * SECOND),
    )
    .expect("a recovery record");
    db.append(&[record]).await.expect("append");
    drop(db);
    #[expect(
        clippy::disallowed_methods,
        reason = "lets the recovery writer's 5 s lease lapse in real time before the next start"
    )]
    tokio::time::sleep(Duration::from_millis(5_500)).await;
    let mut r = start_at(&w, T0 + MINUTE + SECOND, Duration::from_mins(1), HEALTHY).await;
    r.advance(Duration::from_secs(130)).await;
    assert_eq!(
        seals(&r.bodies().await),
        vec![T0 + 3 * MINUTE],
        "nothing before the recovery's time is scheduled, however early the trusted clock is"
    );
}

async fn switch_proxy(to: &str, armed: Arc<std::sync::atomic::AtomicBool>) -> String {
    proxy(to, armed, None).await
}

async fn proxy(
    to: &str,
    armed: Arc<std::sync::atomic::AtomicBool>,
    delay: Option<Duration>,
) -> String {
    let target = to
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_owned();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let addr = listener.local_addr().expect("an address");
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let target = target.clone();
            let armed = Arc::clone(&armed);
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let Ok(server) = tokio::net::TcpStream::connect(&target).await else {
                    return;
                };
                let (mut client_read, mut client_write) = client.into_split();
                let (mut server_read, mut server_write) = server.into_split();
                tokio::spawn(async move {
                    tokio::io::copy(&mut server_read, &mut client_write)
                        .await
                        .unwrap_or_default();
                });
                let mut buf = vec![0; 64 * 1024];
                let mut delayed = false;
                while let Ok(n) = client_read.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    if armed.load(Ordering::SeqCst) {
                        if let Some(delay) = delay {
                            if !delayed {
                                delayed = true;
                                #[expect(
                                    clippy::disallowed_methods,
                                    reason = "the proxy holds the armed request for its set delay"
                                )]
                                tokio::time::sleep(delay).await;
                            }
                        } else {
                            #[expect(
                                clippy::disallowed_methods,
                                reason = "the proxy stalls the armed request 6 s, past the archive bound, then drops it"
                            )]
                            tokio::time::sleep(Duration::from_secs(6)).await;
                            return;
                        }
                    }
                    let Some(chunk) = buf.get(..n) else { break };
                    if server_write.write_all(chunk).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    format!("http://{addr}")
}

struct RealClock {
    started: std::time::Instant,
}

impl Clock for RealClock {
    fn now(&self) -> UtcMicros {
        UtcMicros::new(now_micros())
    }

    fn monotonic(&self) -> Duration {
        self.started.elapsed()
    }

    fn wake_at(&self, at: Duration) -> impl Future<Output = ()> + Send {
        let deadline = self.started.checked_add(at);
        async move {
            match deadline {
                Some(deadline) => {
                    #[expect(
                        clippy::disallowed_methods,
                        reason = "the test clock wakes at its real deadline, as `SystemClock::wake_at` does"
                    )]
                    tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
                }
                None => std::future::pending().await,
            }
        }
    }

    fn health(&self) -> ClockHealth {
        HEALTHY
    }
}

fn now_micros() -> u64 {
    u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after 1970")
            .as_micros(),
    )
    .expect("in range")
}

#[tokio::test]
async fn a_request_whose_seal_archive_stalls_past_5_seconds_is_refused_as_records_unavailable() {
    let w = world(true).await;
    let armed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let endpoint = switch_proxy(&env("FBX_TEST_S3_ENDPOINT"), Arc::clone(&armed)).await;
    let s3 = S3::from_conf(
        aws_sdk_s3::Config::builder()
            .behavior_version(BehaviorVersion::latest())
            .endpoint_url(endpoint)
            .region(Region::new("us-east-1"))
            .credentials_provider(Credentials::new(
                env("FBX_TEST_S3_ACCESS_KEY"),
                env("FBX_TEST_S3_SECRET_KEY"),
                None,
                None,
                "test",
            ))
            .retry_config(aws_sdk_s3::config::retry::RetryConfig::standard().with_max_attempts(1))
            .force_path_style(true)
            .build(),
    );
    let db = JournalDb::connect(&w.writer_url, "service", Duration::from_secs(30))
        .await
        .expect("the lease is free");
    let start = UtcMicros::new(now_micros());
    let writer = Writer::start(
        db,
        SegmentStore::new(s3, &w.bucket),
        G1,
        start,
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start");
    let feed = Arc::new(FixedFeed::new(Some(Quote {
        mid: Price::new(10_000_000),
        time: start,
    })));
    let mut service = Service::new(
        writer,
        RealClock {
            started: std::time::Instant::now(),
        },
        Arc::clone(&feed),
        ServiceConfig {
            seal_interval: Duration::from_secs(2),
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
    );
    service.step().await.expect("step");
    service.handle(Request::OpenAccount(A)).await.expect("open");
    service.handle(Request::Faucet(A, 0)).await.expect("faucet");
    service.step().await.expect("step");
    let next = service.next_seal().expect("a scheduled time").get();
    #[expect(
        clippy::disallowed_methods,
        reason = "waits in real time until 50 ms past the next seal time"
    )]
    tokio::time::sleep(Duration::from_micros(
        next.saturating_sub(now_micros()) + 50_000,
    ))
    .await;
    feed.set(Some(Quote {
        mid: Price::new(10_000_000),
        time: UtcMicros::new(now_micros()),
    }));
    armed.store(true, Ordering::SeqCst);
    let answer = service.handle(place(A, 1, Side::Buy, 9_900_000, 1)).await;
    assert_eq!(
        answer.map(|handled| handled.answer.reply),
        Err(Refusal::RecordsUnavailable),
        "the outcome went unarchived for 6 s while the request waited"
    );
}

/// Hands `request` to `service`, stepping and asking again while it answers `Opening`: a
/// request that crosses a scheduled seal time is refused so the next batch takes it.
async fn taken_once_open<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    request: Request,
) {
    for _ in 0..20 {
        match service.handle(request).await {
            Err(Refusal::Opening) => service.step().await.expect("step"),
            answer => {
                answer.expect("taken once its batch is open");
                return;
            }
        }
    }
    panic!("still opening after 20 tries");
}

#[tokio::test]
async fn a_request_whose_seal_archive_outlasts_the_interval_waits_for_the_next_batch() {
    let w = world(true).await;
    let armed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let endpoint = proxy(
        &env("FBX_TEST_S3_ENDPOINT"),
        Arc::clone(&armed),
        Some(Duration::from_secs(1)),
    )
    .await;
    let s3 = S3::from_conf(
        aws_sdk_s3::Config::builder()
            .behavior_version(BehaviorVersion::latest())
            .endpoint_url(endpoint)
            .region(Region::new("us-east-1"))
            .credentials_provider(Credentials::new(
                env("FBX_TEST_S3_ACCESS_KEY"),
                env("FBX_TEST_S3_SECRET_KEY"),
                None,
                None,
                "test",
            ))
            .retry_config(aws_sdk_s3::config::retry::RetryConfig::standard().with_max_attempts(1))
            .force_path_style(true)
            .build(),
    );
    let db = JournalDb::connect(&w.writer_url, "service", Duration::from_secs(30))
        .await
        .expect("the lease is free");
    let start = UtcMicros::new(now_micros());
    let writer = Writer::start(
        db,
        SegmentStore::new(s3, &w.bucket),
        G1,
        start,
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start");
    let feed = Arc::new(FixedFeed::new(Some(Quote {
        mid: Price::new(10_000_000),
        time: start,
    })));
    let mut service = Service::new(
        writer,
        RealClock {
            started: std::time::Instant::now(),
        },
        Arc::clone(&feed),
        ServiceConfig {
            seal_interval: Duration::from_millis(500),
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
    );
    service.step().await.expect("step");
    for request in [Request::OpenAccount(A), Request::Faucet(A, 0)] {
        taken_once_open(&mut service, request).await;
    }
    service.step().await.expect("step");
    let crossed = service.next_seal().expect("a scheduled time").get();
    #[expect(
        clippy::disallowed_methods,
        reason = "waits in real time until 50 ms past the seal time the archive outlasts"
    )]
    tokio::time::sleep(Duration::from_micros(
        crossed.saturating_sub(now_micros()) + 50_000,
    ))
    .await;
    feed.set(Some(Quote {
        mid: Price::new(10_000_000),
        time: UtcMicros::new(now_micros()),
    }));
    armed.store(true, Ordering::SeqCst);
    let answer = service.handle(place(A, 1, Side::Buy, 9_900_000, 1)).await;
    assert_eq!(
        answer.map(|handled| handled.answer.reply),
        Err(Refusal::Opening),
        "the archive took 1 s, past the next scheduled time and 4 s short of an outage"
    );
    let bodies: Vec<Body> = service
        .writer()
        .records()
        .await
        .expect("records")
        .into_iter()
        .map(|rec| rec.body)
        .collect();
    assert!(
        seals(&bodies).contains(&crossed),
        "the request's own seal sealed the time it crossed, so the refusal is not the catch-up one: {:?}",
        seals(&bodies)
    );
    assert!(
        !bodies
            .iter()
            .any(|b| matches!(b, Body::OrderAccepted { client_id: 1, .. })),
        "the order was not taken"
    );
}

#[tokio::test]
async fn a_restart_that_settles_a_sealed_batch_is_not_a_records_outage() {
    let w = world(true).await;
    let db = JournalDb::connect(&w.writer_url, "first", LEASE)
        .await
        .expect("the lease is free");
    let store = SegmentStore::new(w.s3.clone(), &w.bucket);
    let mut first = Writer::start(
        db,
        store,
        G1,
        UtcMicros::new(T0 + SECOND),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start");
    first
        .handle(Request::OpenAccount(A), UtcMicros::new(T0 + SECOND), None)
        .await
        .expect("open");
    first
        .seal(
            UtcMicros::new(T0 + MINUTE),
            UtcMicros::new(T0 + MINUTE + 100),
            None,
        )
        .await
        .expect("seal, then the writer dies before the outcome");
    while first.acknowledged().map(|c| c.position) != Some(first.head()) {
        first.archive().await.expect("archive");
    }
    drop(first);
    #[expect(
        clippy::disallowed_methods,
        reason = "lets the dropped writer's 5 s lease lapse in real time before the next start"
    )]
    tokio::time::sleep(Duration::from_millis(5_500)).await;
    let mut r = start_at(&w, T0 + MINUTE + SECOND, Duration::from_mins(1), HEALTHY).await;
    assert!(
        !r.service.outage(),
        "the outcome the start just wrote is not an earlier writer's backlog"
    );
    r.handle(Request::OpenAccount(B))
        .await
        .expect("a request at once is taken");
}

#[tokio::test]
async fn the_reference_is_judged_on_the_trusted_time_while_the_clock_is_in_a_fault() {
    let w = world(true).await;
    let mut r = run(&w, T0 + SECOND).await;
    r.service.step().await.expect("step");
    r.clock.set_health(UNSYNCED);
    r.clock.advance(Duration::from_mins(4));
    r.clock.set_now(UtcMicros::new(T0 + SECOND));
    r.feed.set(Some(Quote {
        mid: Price::new(10_000_000),
        time: UtcMicros::new(T0 + SECOND),
    }));
    assert_eq!(
        r.service.reference(),
        None,
        "the quote is four minutes old by the trusted time, though the stopped wall clock says it is fresh"
    );
}

async fn put_proxy(
    to: &str,
    clock: Arc<ManualClock>,
    armed: Arc<std::sync::atomic::AtomicBool>,
    later: Duration,
) -> String {
    let target = to
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_owned();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let addr = listener.local_addr().expect("an address");
    let puts = Arc::new(AtomicUsize::new(0));
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let target = target.clone();
            let (clock, armed, puts) = (Arc::clone(&clock), Arc::clone(&armed), Arc::clone(&puts));
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let Ok(server) = tokio::net::TcpStream::connect(&target).await else {
                    return;
                };
                let (mut client_read, mut client_write) = client.into_split();
                let (mut server_read, mut server_write) = server.into_split();
                tokio::spawn(async move {
                    tokio::io::copy(&mut server_read, &mut client_write)
                        .await
                        .unwrap_or_default();
                });
                let mut buf = vec![0; 64 * 1024];
                while let Ok(n) = client_read.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let Some(chunk) = buf.get(..n) else { break };
                    if armed.load(Ordering::SeqCst)
                        && chunk.starts_with(b"PUT /")
                        && puts.fetch_add(1, Ordering::SeqCst) >= 1
                    {
                        clock.advance(later);
                    }
                    if server_write.write_all(chunk).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn a_records_outage_ends_when_its_oldest_record_is_put_not_when_the_archive_returns() {
    let w = world(false).await;
    let start = T0 + SECOND;
    let clock = Arc::new(ManualClock::new(UtcMicros::new(start), HEALTHY));
    let armed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let endpoint = put_proxy(
        &env("FBX_TEST_S3_ENDPOINT"),
        Arc::clone(&clock),
        Arc::clone(&armed),
        Duration::from_secs(2),
    )
    .await;
    let s3 = S3::from_conf(
        aws_sdk_s3::Config::builder()
            .behavior_version(BehaviorVersion::latest())
            .endpoint_url(endpoint)
            .region(Region::new("us-east-1"))
            .credentials_provider(Credentials::new(
                env("FBX_TEST_S3_ACCESS_KEY"),
                env("FBX_TEST_S3_SECRET_KEY"),
                None,
                None,
                "test",
            ))
            .retry_config(aws_sdk_s3::config::retry::RetryConfig::standard().with_max_attempts(1))
            .force_path_style(true)
            .build(),
    );
    let db = JournalDb::connect(&w.writer_url, "service", LEASE)
        .await
        .expect("the lease is free");
    let writer = Writer::start(
        db,
        SegmentStore::new(s3, &w.bucket),
        G1,
        UtcMicros::new(start),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start");
    let feed = Arc::new(FixedFeed::new(Some(Quote {
        mid: Price::new(10_000_000),
        time: UtcMicros::new(start),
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
    let fresh = |feed: &FixedFeed, clock: &ManualClock| {
        feed.set(Some(Quote {
            mid: Price::new(10_000_000),
            time: clock.now_utc(),
        }));
    };
    service
        .step()
        .await
        .expect("the launch is defined but not put");
    clock.advance(Duration::from_millis(6_500));
    fresh(&feed, &clock);
    service
        .step()
        .await
        .expect("the missed times are journaled, still not put");
    make_bucket(&w.s3, &w.bucket).await;
    armed.store(true, Ordering::SeqCst);
    clock.advance(Duration::from_millis(500));
    fresh(&feed, &clock);
    service
        .step()
        .await
        .expect("the launch's segment is put at once, the rest 2 s later");
    fresh(&feed, &clock);
    service.step().await.expect("the missed time is journaled");
    let bodies: Vec<Body> = service
        .writer()
        .records()
        .await
        .expect("records")
        .into_iter()
        .map(|rec| rec.body)
        .collect();
    let found = skips(&bodies);
    assert!(
        found.contains(&(T0 + 8 * SECOND, SkipReason::Records)),
        "the launch was still out then: {found:?}"
    );
    assert!(
        found.contains(&(T0 + 9 * SECOND, SkipReason::Late)),
        "the launch was put at T0 + 8 s and the next record was 1.5 s old, so records were not out: {found:?}"
    );
}

#[tokio::test]
async fn a_clock_that_reports_a_time_no_record_can_hold_keeps_the_service_running() {
    let w = world(true).await;
    let db = JournalDb::connect(&w.writer_url, "service", LEASE)
        .await
        .expect("the lease is free");
    let store = SegmentStore::new(w.s3.clone(), &w.bucket);
    let writer = Writer::start(
        db,
        store,
        G1,
        UtcMicros::new(T0 + SECOND),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start");
    let clock = Arc::new(ManualClock::new(UtcMicros::new(u64::MAX), UNSYNCED));
    let mut service = Service::new(
        writer,
        clock,
        Arc::new(FixedFeed::new(None)),
        ServiceConfig {
            seal_interval: Duration::from_mins(1),
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
    );
    service
        .step()
        .await
        .expect("the fault is journaled at a time a record can hold");
    assert!(!service.writer().is_stopped());
    let samples: Vec<Body> = service
        .writer()
        .records()
        .await
        .expect("records")
        .into_iter()
        .filter(|rec| rec.time.get() <= MAX_JSON_INT)
        .map(|rec| rec.body)
        .filter(|b| matches!(b, Body::ClockSample { .. }))
        .collect();
    assert_eq!(samples.len(), 1, "{samples:?}");
}

struct BackClock {
    inner: Arc<ManualClock>,
    reads_before_back: AtomicUsize,
    back: Duration,
}

impl Clock for BackClock {
    fn now(&self) -> UtcMicros {
        let left = self.reads_before_back.load(Ordering::SeqCst);
        if left == 0 {
            let back = u64::try_from(self.back.as_micros()).expect("micros");
            return UtcMicros::new(self.inner.now().get() - back);
        }
        self.reads_before_back.store(left - 1, Ordering::SeqCst);
        self.inner.now()
    }

    fn monotonic(&self) -> Duration {
        self.inner.monotonic()
    }

    fn wake_at(&self, at: Duration) -> impl Future<Output = ()> + Send {
        self.inner.wake_at(at)
    }

    fn health(&self) -> ClockHealth {
        self.inner.health()
    }
}

#[tokio::test]
async fn a_seal_takes_only_a_reference_good_at_the_time_it_is_recorded() {
    let w = world(true).await;
    let db = JournalDb::connect(&w.writer_url, "service", LEASE)
        .await
        .expect("the lease is free");
    let store = SegmentStore::new(w.s3.clone(), &w.bucket);
    let writer = Writer::start(
        db,
        store,
        G1,
        UtcMicros::new(T0 + SECOND),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start");
    let inner = Arc::new(ManualClock::new(UtcMicros::new(T0 + SECOND), HEALTHY));
    let clock = Arc::new(BackClock {
        inner: Arc::clone(&inner),
        reads_before_back: AtomicUsize::new(usize::MAX),
        back: Duration::from_secs(2),
    });
    let feed = Arc::new(FixedFeed::new(Some(Quote {
        mid: Price::new(10_000_000),
        time: UtcMicros::new(T0 - 7 * SECOND),
    })));
    let mut service = Service::new(
        writer,
        Arc::clone(&clock),
        feed,
        ServiceConfig {
            seal_interval: Duration::from_secs(1),
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
    );
    service.step().await.expect("step");
    inner.advance(Duration::from_secs(3));
    clock.reads_before_back.store(1, Ordering::SeqCst);
    service
        .step()
        .await
        .expect("a catch-up, then a reading 2 s earlier");
    let bodies: Vec<Body> = service
        .writer()
        .records()
        .await
        .expect("records")
        .into_iter()
        .map(|rec| rec.body)
        .collect();
    let latest = bodies
        .iter()
        .rev()
        .find_map(|b| match b {
            Body::Seal {
                scheduled,
                reference,
                ..
            } => Some((scheduled.get(), *reference)),
            _ => None,
        })
        .expect("the latest time is sealed");
    assert_eq!(
        latest,
        (T0 + 4 * SECOND, None),
        "the seal is recorded at T0 + 4 s, where the quote is 11 s old: {bodies:?}"
    );
}

#[tokio::test]
async fn a_clock_past_any_record_time_is_a_fault_everywhere_and_prices_on_the_trusted_time() {
    let w = world(true).await;
    let mut r = run(&w, T0 + SECOND).await;
    r.advance(Duration::from_secs(2)).await;
    assert!(!r.service.clock_fault());
    r.clock.set_now(UtcMicros::new(u64::MAX));
    r.feed.set(Some(Quote {
        mid: Price::new(10_000_000),
        time: UtcMicros::new(T0 + 3 * SECOND),
    }));
    assert!(
        r.service.clock_fault(),
        "a wall no record can hold is a fault, as the service's own readings say"
    );
    assert_eq!(
        r.service.reference(),
        Some(Price::new(10_000_000)),
        "the quote is fresh by the trusted time, whatever the raw wall says"
    );
}

struct CheckedClock {
    inner: Arc<ManualClock>,
}

impl Clock for CheckedClock {
    fn now(&self) -> UtcMicros {
        self.inner.now()
    }

    fn monotonic(&self) -> Duration {
        self.inner.monotonic()
    }

    fn wake_at(&self, at: Duration) -> impl Future<Output = ()> + Send {
        self.inner.wake_at(at)
    }

    fn health(&self) -> ClockHealth {
        self.inner.health()
    }

    fn check(&self) -> impl Future<Output = bool> + Send {
        self.inner.set_health(UNSYNCED);
        std::future::ready(true)
    }
}

#[tokio::test]
async fn a_seal_decides_on_a_clock_reading_taken_for_it() {
    let w = world(true).await;
    let db = JournalDb::connect(&w.writer_url, "service", LEASE)
        .await
        .expect("the lease is free");
    let store = SegmentStore::new(w.s3.clone(), &w.bucket);
    let writer = Writer::start(
        db,
        store,
        G1,
        UtcMicros::new(T0 + SECOND),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start");
    let inner = Arc::new(ManualClock::new(UtcMicros::new(T0 + SECOND), HEALTHY));
    let feed = FixedFeed::new(Some(Quote {
        mid: Price::new(10_000_000),
        time: UtcMicros::new(T0 + SECOND),
    }));
    let mut service = Service::new(
        writer,
        CheckedClock {
            inner: Arc::clone(&inner),
        },
        feed,
        ServiceConfig {
            seal_interval: Duration::from_mins(1),
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
    );
    service.step().await.expect("step");
    inner.advance(Duration::from_mins(1));
    service.step().await.expect("step");
    let bodies: Vec<Body> = service
        .writer()
        .records()
        .await
        .expect("records")
        .into_iter()
        .map(|rec| rec.body)
        .collect();
    assert!(seals(&bodies).is_empty(), "{bodies:?}");
    assert_eq!(
        skips(&bodies),
        vec![(T0 + MINUTE, SkipReason::Clock)],
        "the reading the seal took found the clock unsynchronised"
    );
}

#[tokio::test]
async fn an_outcome_carries_the_error_of_the_reading_that_stamped_it() {
    let w = world(true).await;
    let mut r = run(&w, T0 + SECOND).await;
    r.advance(Duration::from_mins(1)).await;
    let errors: Vec<u64> = r
        .bodies()
        .await
        .iter()
        .filter_map(|b| match b {
            Body::Outcome { clock_error_ns, .. } => Some(*clock_error_ns),
            _ => None,
        })
        .collect();
    assert_eq!(
        errors,
        vec![HEALTHY.error_ns],
        "a trusted reading carries its bound"
    );
}

#[test]
fn an_outcome_s_clock_error_is_the_reading_s_bound_or_none() {
    let synced = |error_ns| ClockHealth {
        offset_ns: 0,
        error_ns,
        synced: true,
    };
    assert_eq!(synced(120_000).outcome_error_ns(), 120_000);
    assert_eq!(
        synced(2_000_000).outcome_error_ns(),
        2_000_000,
        "an error above 1 ms is reported as it is"
    );
    assert_eq!(
        synced(u64::MAX).outcome_error_ns(),
        (1 << 53) - 1,
        "clamped to what a record can hold"
    );
    let unsynced = ClockHealth {
        offset_ns: 0,
        error_ns: 5,
        synced: false,
    };
    assert_eq!(
        unsynced.outcome_error_ns(),
        (1 << 53) - 1,
        "an unsynchronised clock has no bound"
    );
}

#[tokio::test]
async fn one_holder_renews_and_a_new_holder_takes_over_after_expiry() {
    let w = world(true).await;
    let mut run = run(&w, 1_000_000).await;
    let first = run.service.custody_lease(1).await.expect("grant");
    assert_eq!(run.service.custody_lease(1).await.expect("renew"), first);
    assert!(matches!(
        run.service.custody_lease(2).await,
        Err(CustodyError::Held)
    ));
    run.service
        .check_custody(1, first)
        .expect("the live lease is accepted");
    run.clock.advance(fbx_budget::CUSTODY_LEASE);
    assert_eq!(
        run.service.check_custody(1, first).unwrap_err(),
        CustodyError::Lease
    );
    let head = run.service.writer().head();
    assert!(matches!(
        run.service
            .custody_address(
                1,
                first,
                A,
                "BTC/bitcoin-regtest",
                "bcrt1qdepositaddressforaccountaaaaaaaaaa".to_owned(),
            )
            .await,
        Err(CustodyError::Lease)
    ));
    assert_eq!(run.service.writer().head(), head);
    let next = run.service.custody_lease(2).await.expect("takeover");
    assert!(next > first);
    assert_eq!(
        run.service.check_custody(1, first).unwrap_err(),
        CustodyError::Lease
    );
}

#[tokio::test]
async fn restart_preserves_the_old_holders_full_lease_window() {
    let w = world(true).await;
    let mut first = run(&w, 1_000_000).await;
    let token = first.service.custody_lease(1).await.expect("grant");
    drop(first);
    connect(&w.admin_url)
        .await
        .execute(
            "UPDATE lease SET expires_at = '-infinity' WHERE id = 1",
            &[],
        )
        .await
        .expect("expire writer lease");
    let mut restarted = start_at(&w, 2_000_000, Duration::from_mins(1), HEALTHY).await;
    assert!(matches!(
        restarted.service.custody_lease(2).await,
        Err(CustodyError::Held)
    ));
    assert_eq!(
        restarted.service.custody_lease(1).await.expect("renew"),
        token
    );
    restarted.clock.advance(fbx_budget::CUSTODY_LEASE);
    assert!(restarted.service.custody_lease(2).await.expect("takeover") > token);
}

#[tokio::test]
async fn custody_address_preserves_writer_refusal() {
    let w = world(true).await;
    let mut run = run(&w, 1_000_000).await;
    let token = run.service.custody_lease(1).await.expect("grant");
    let head = run.service.writer().head();
    let result = run
        .service
        .custody_address(
            1,
            token,
            A,
            "BTC/bitcoin-regtest",
            "bcrt1qdepositaddressforaccountaaaaaaaaaa".to_owned(),
        )
        .await;
    assert!(matches!(result, Err(CustodyError::Refused(_))));
    assert_eq!(run.service.writer().head(), head);
}

async fn a_clear_at(r: &mut Run, price: u64) -> UtcMicros {
    two_accounts(r).await;
    r.handle(place(A, 1, Side::Buy, price, 2))
        .await
        .expect("buy");
    r.handle(place(B, 1, Side::Sell, price, 2))
        .await
        .expect("sell");
    r.advance(Duration::from_mins(1)).await;
    let (cleared, at) = r.service.writer().last_clear().expect("a clear");
    assert_eq!(cleared, Price::new(price), "the batch cleared at its price");
    at
}

fn micros(by: Duration) -> u64 {
    u64::try_from(by.as_micros()).expect("a short span")
}

const fn quote(mid: u64, time: u64) -> Quote {
    Quote {
        mid: Price::new(mid),
        time: UtcMicros::new(time),
    }
}

#[tokio::test]
async fn custody_price_counts_a_clear_only_while_it_is_at_most_five_minutes_old() {
    let w = world(true).await;
    let mut r = run(&w, T0 + SECOND).await;
    let at = a_clear_at(&mut r, 10_200_000).await;
    r.feed.set(None);
    let bound = at
        .get()
        .checked_add(micros(fbx_budget::CUSTODY_PRICE_AGE))
        .expect("a time");
    r.clock.set_now(UtcMicros::new(bound));
    assert_eq!(
        r.service.custody_price(),
        Some((Price::new(10_200_000), fbx_budget::CUSTODY_PRICE_AGE)),
        "a clear exactly 5 minutes old counts"
    );
    r.clock
        .set_now(UtcMicros::new(bound.checked_add(1).expect("a time")));
    assert_eq!(
        r.service.custody_price(),
        None,
        "a clear 5 minutes and a microsecond old does not"
    );
    assert_eq!(
        r.service.reference(),
        Some(Price::new(10_200_000)),
        "the order path's reference keeps rule 3's 10 minutes"
    );
}

#[tokio::test]
async fn custody_price_is_the_highest_candidate_that_counts() {
    let w = world(true).await;
    let mut r = run(&w, T0 + SECOND).await;
    let at = a_clear_at(&mut r, 10_200_000).await.get();
    let one_minute = at
        .checked_add(micros(Duration::from_mins(1)))
        .expect("a time");
    r.clock.set_now(UtcMicros::new(one_minute));
    r.feed.set(Some(quote(10_300_000, one_minute)));
    assert_eq!(
        r.service.custody_price(),
        Some((Price::new(10_300_000), Duration::ZERO)),
        "a fresh low clear beside a fresh higher feed answers the feed"
    );
    r.feed.set(Some(quote(10_100_000, one_minute)));
    assert_eq!(
        r.service.custody_price(),
        Some((Price::new(10_200_000), Duration::from_mins(1))),
        "a fresh higher clear beside a fresh lower feed answers the clear"
    );
    let stale = at
        .checked_add(micros(fbx_budget::CUSTODY_PRICE_AGE))
        .and_then(|t| t.checked_add(1))
        .expect("a time");
    r.clock.set_now(UtcMicros::new(stale));
    r.feed.set(Some(quote(10_300_000, stale)));
    assert_eq!(
        r.service.custody_price(),
        Some((Price::new(10_300_000), Duration::ZERO)),
        "a stale clear beside a fresh higher feed answers the feed"
    );
    r.feed.set(Some(quote(10_100_000, stale)));
    assert_eq!(
        r.service.custody_price(),
        Some((Price::new(10_100_000), Duration::ZERO)),
        "a stale higher clear never counts, even above a fresh lower feed"
    );
    r.feed.set(Some(quote(10_300_000, at)));
    assert_eq!(r.service.custody_price(), None, "both stale is no price");
}

const PILOT_NOW: u64 = 1_795_300_000_000_000;
const PAST_LEASE: Duration = Duration::from_millis(5500);

/// A service over the mainnet journal fixture, replayed from its launch at `PILOT_NOW`, as
/// `pilot_writer` in `tests/http.rs` builds one.
async fn pilot_run(w: &World) -> Run {
    let doc: serde_json::Value = serde_json::from_str(include_str!(
        "../../fbx-journal/tests/record_lines_mainnet.json"
    ))
    .expect("the mainnet fixture");
    let records: Vec<Record> = doc["journals"][0]["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .map(|line| Record::parse_line(line["line"].as_str().expect("line")).expect("a record"))
        .collect();
    let mut db = JournalDb::connect(&w.writer_url, "fixture", LEASE)
        .await
        .expect("the lease is free");
    db.append(&records).await.expect("the mainnet journal");
    drop(db);
    #[expect(
        clippy::disallowed_methods,
        reason = "lets the fixture's 5 s lease lapse in real time before the service takes it"
    )]
    tokio::time::sleep(PAST_LEASE).await;
    let db = JournalDb::connect(&w.writer_url, "service", LEASE)
        .await
        .expect("the lease is free");
    let store = SegmentStore::new(w.s3.clone(), &w.bucket);
    let now = UtcMicros::new(PILOT_NOW);
    let writer = Writer::start_from_launch(
        db,
        store,
        records[0].position.generation(),
        now,
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a replay from the launch");
    let clock = Arc::new(ManualClock::new(now, HEALTHY));
    let feed = Arc::new(FixedFeed::new(Some(Quote {
        mid: Price::new(10_200_000),
        time: now,
    })));
    let service = Service::new(
        writer,
        Arc::clone(&clock),
        Arc::clone(&feed),
        ServiceConfig {
            seal_interval: Duration::from_hours(1),
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
    );
    Run {
        service,
        clock,
        feed,
    }
}

#[tokio::test]
async fn the_service_passes_a_refusals_reason_on_and_answers_a_bare_refusal_ledger_id() {
    let w = world(true).await;
    let mut r = pilot_run(&w).await;
    r.advance(Duration::from_millis(300)).await;
    let cancel = Request::Cancel {
        account: AccountId::new(0xa001),
        order: OrderId::new(56),
    };
    assert_eq!(
        r.handle(cancel).await,
        Err(Refusal::Typed(Reason::Mainnet)),
        "a refused cancel carries its reason"
    );
    assert!(!r.service.writer().is_stopped(), "the writer runs");
    let ledger = AccountId::new(0xff00_0000_0000_0000_0000_0000_0000_0001);
    assert_eq!(
        r.handle(Request::OpenAccount(ledger)).await,
        Err(Refusal::LedgerId),
        "a refusal with no reason is ledger_id"
    );
}

struct Woken(AtomicUsize);

impl std::task::Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn a_manual_clock_wakes_a_waiter_at_its_time_and_not_before() {
    let clock = ManualClock::new(UtcMicros::new(T0), HEALTHY);
    let at = fbx_budget::TICK;
    let woken = Arc::new(Woken(AtomicUsize::new(0)));
    let waker = std::task::Waker::from(Arc::clone(&woken));
    let mut cx = std::task::Context::from_waker(&waker);
    let mut waiting = std::pin::pin!(clock.wake_at(at));
    clock.advance(at.saturating_sub(Duration::from_micros(1)));
    assert!(
        waiting.as_mut().poll(&mut cx).is_pending(),
        "a microsecond before its time the waiter still waits"
    );
    let before = woken.0.load(Ordering::SeqCst);
    clock.advance(Duration::from_micros(1));
    assert!(
        woken.0.load(Ordering::SeqCst) > before,
        "the advance that reaches its time wakes the waiter"
    );
    assert!(
        waiting.as_mut().poll(&mut cx).is_ready(),
        "at its time the waiter is ready"
    );
}

#[tokio::test]
async fn a_system_clock_wakes_a_waiter_at_its_time_and_not_before() {
    let clock = SystemClock::with_health(HEALTHY);
    #[expect(
        clippy::disallowed_methods,
        reason = "moves real time `WEDGED` past the clock's start before the waiter is set"
    )]
    tokio::time::sleep(fbx_budget::WEDGED).await;
    let at = clock.monotonic().saturating_add(fbx_budget::TICK);
    let mut waiting = std::pin::pin!(clock.wake_at(at));
    let first = std::future::poll_fn(|cx| std::task::Poll::Ready(waiting.as_mut().poll(cx))).await;
    let read = clock.monotonic();
    assert!(
        first.is_pending() || read >= at,
        "before its time the waiter still waits: ready at {read:?}, due at {at:?}"
    );
    tokio::time::timeout(fbx_budget::WEDGED, waiting)
        .await
        .expect("the waiter wakes within WEDGED");
    let woke = clock.monotonic();
    assert!(woke >= at, "it wakes at its time: {woke:?}, due at {at:?}");
}

async fn lease_expires_micros(admin: &Client) -> i64 {
    admin
        .query_one(
            "SELECT floor(extract(epoch FROM expires_at) * 1000000)::bigint \
             FROM public.lease WHERE id = 1",
            &[],
        )
        .await
        .expect("the lease row")
        .get(0)
}

#[tokio::test]
async fn a_step_renews_the_writers_lease() {
    let w = world(true).await;
    let db = JournalDb::connect(&w.writer_url, "service", LEASE * 3)
        .await
        .expect("the lease is free");
    let store = SegmentStore::new(w.s3.clone(), &w.bucket);
    let writer = Writer::start(db, store, G1, UtcMicros::new(T0), TEST_CLOCK_ERROR_NS)
        .await
        .expect("start");
    let clock = Arc::new(ManualClock::new(UtcMicros::new(T0), HEALTHY));
    let feed = Arc::new(FixedFeed::new(None));
    let mut service = Service::new(
        writer,
        clock,
        feed,
        ServiceConfig {
            seal_interval: Duration::from_mins(1),
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
    );
    service
        .step()
        .await
        .expect("the first step archives the launch");
    let admin = connect(&w.admin_url).await;
    let first = lease_expires_micros(&admin).await;
    loop {
        service
            .step()
            .await
            .expect("a step fails only once the lease is gone");
        if lease_expires_micros(&admin).await > first {
            break;
        }
        assert!(
            service.writer().lease_valid(),
            "the lease ended before a step renewed it"
        );
        #[expect(
            clippy::disallowed_methods,
            reason = "steps once a tick while the lease runs, so each step is shown to renew it"
        )]
        tokio::time::sleep(fbx_budget::TICK).await;
    }
}

fn deadline_in(r: &Run, by: Duration) -> (UtcMicros, Duration) {
    let micros = u64::try_from(by.as_micros()).expect("micros");
    (
        UtcMicros::new(r.clock.now_utc().get() + micros),
        r.clock.monotonic() + by,
    )
}

fn cancel_alls(bodies: &[Body]) -> usize {
    bodies
        .iter()
        .filter(|b| matches!(b, Body::CancelAll { .. }))
        .count()
}

#[tokio::test]
async fn a_place_or_modify_at_a_reading_past_its_deadline_is_refused_held_with_no_step_between_and_cancels_once_when_the_store_takes_the_lapse()
 {
    let w = world(true).await;
    let mut r = run(&w, T0 + SECOND).await;
    two_accounts(&mut r).await;
    let Ok(Reply::Accepted { order }) = r.handle(place(A, 1, Side::Buy, 9_900_000, 1)).await else {
        panic!("a resting buy");
    };
    let (wall, mono) = deadline_in(&r, Duration::from_secs(5));
    r.service.arm_timer(A, 1, wall, mono);
    r.clock.advance(Duration::from_millis(4_999));
    assert!(
        matches!(
            r.handle(place(A, 2, Side::Buy, 9_900_000, 1)).await,
            Ok(Reply::Accepted { .. })
        ),
        "a reading before the deadline takes a place"
    );
    r.clock.advance(Duration::from_millis(1));
    assert_eq!(
        r.handle(place(A, 3, Side::Buy, 9_900_000, 1)).await,
        Err(Refusal::Typed(Reason::Held)),
        "the reading at the deadline refuses, with no step since"
    );
    assert_eq!(
        r.handle(Request::Modify {
            account: A,
            order,
            price: Price::new(9_800_000),
            lots: Lots::new(1),
            expected: Lots::new(1),
        })
        .await,
        Err(Refusal::Typed(Reason::Held))
    );
    assert!(
        matches!(
            r.handle(place(B, 1, Side::Buy, 9_900_000, 1)).await,
            Ok(Reply::Accepted { .. })
        ),
        "another account is not held"
    );
    assert_eq!(cancel_alls(&r.bodies().await), 0, "no step yet");
    r.advance(Duration::from_millis(300)).await;
    assert_eq!(
        cancel_alls(&r.bodies().await),
        0,
        "a fire is provisional until the store takes the lapse"
    );
    r.service.lapse_answered(A, 1, &Answer::Taken).await;
    r.advance(Duration::from_millis(300)).await;
    assert_eq!(
        cancel_alls(&r.bodies().await),
        1,
        "the store took the lapse: it cancels, and only once"
    );
    r.advance(fbx_budget::ARCHIVE_EVERY * 2).await;
    assert_eq!(cancel_alls(&r.bodies().await), 1, "still once");
    let notes: Vec<Lapsed> = r
        .service
        .take_lapsed()
        .into_iter()
        .filter(|n| !matches!(n, Lapsed::Stepped { .. }))
        .collect();
    assert!(
        matches!(
            notes.as_slice(),
            [
                Lapsed::Fired {
                    account: A,
                    arm: 1,
                    ..
                },
                Lapsed::Cancelled {
                    account: A,
                    arm: 1,
                    ..
                }
            ]
        ),
        "{notes:?}"
    );
    assert_eq!(
        r.handle(place(A, 4, Side::Buy, 9_900_000, 1)).await,
        Err(Refusal::Typed(Reason::Held)),
        "still held after its cancel-all"
    );
}

#[tokio::test]
async fn arms_and_disarms_reaching_the_service_out_of_order_keep_the_newest() {
    let w = world(true).await;
    let mut r = run(&w, T0 + SECOND).await;
    two_accounts(&mut r).await;
    let (late_wall, late_mono) = deadline_in(&r, Duration::from_secs(30));
    let (soon_wall, soon_mono) = deadline_in(&r, Duration::from_secs(5));
    r.service.arm_timer(A, 2, late_wall, late_mono);
    r.service.arm_timer(A, 1, soon_wall, soon_mono);
    r.service.arm_timer(A, 2, soon_wall, soon_mono);
    r.service.disarm_timer(B, 3);
    r.service.arm_timer(B, 2, soon_wall, soon_mono);
    r.advance(Duration::from_secs(6)).await;
    for account in [A, B] {
        assert!(
            matches!(
                r.handle(place(account, 1, Side::Buy, 9_900_000, 1)).await,
                Ok(Reply::Accepted { .. })
            ),
            "{account:?}: an older or equal arm changes nothing"
        );
    }
    r.advance(Duration::from_secs(25)).await;
    assert_eq!(
        r.handle(place(A, 2, Side::Buy, 9_900_000, 1)).await,
        Err(Refusal::Typed(Reason::Held)),
        "the newest arm's deadline fires"
    );
    r.service.lapse_answered(A, 2, &Answer::Taken).await;
    assert!(
        matches!(
            r.handle(place(B, 2, Side::Buy, 9_900_000, 1)).await,
            Ok(Reply::Accepted { .. })
        ),
        "the disarm stays"
    );
    assert_eq!(cancel_alls(&r.bodies().await), 1);
}

/// The clock's reading now, as the API takes it for a cancel-after change.
fn reading(r: &Run) -> (UtcMicros, ClockHealth, Duration) {
    let (wall, health) = r.clock.reading();
    (wall, health, r.clock.monotonic())
}

#[tokio::test]
async fn a_rearm_whose_check_came_before_the_fire_wins_and_owes_no_cancel_all() {
    let w = world(true).await;
    let mut r = run(&w, T0 + SECOND).await;
    two_accounts(&mut r).await;
    assert!(matches!(
        r.handle(place(A, 1, Side::Buy, 9_900_000, 1)).await,
        Ok(Reply::Accepted { .. })
    ));
    let (wall, mono) = deadline_in(&r, Duration::from_secs(5));
    r.service.arm_timer(A, 1, wall, mono);
    let checked = reading(&r);
    assert!(
        !r.service.timer_lapsed(A, 1, checked),
        "the deadline has not passed at the change's reading"
    );
    r.clock.advance(Duration::from_secs(5));
    assert_eq!(
        r.handle(place(A, 2, Side::Buy, 9_900_000, 1)).await,
        Err(Refusal::Typed(Reason::Held)),
        "the deadline fired after the check and before the change's message"
    );
    let (wall, mono) = deadline_in(&r, Duration::from_mins(1));
    r.service.arm_timer(A, 2, wall, mono);
    assert!(
        matches!(
            r.handle(place(A, 3, Side::Buy, 9_900_000, 1)).await,
            Ok(Reply::Accepted { .. })
        ),
        "the change the store committed wins: the newer arm lets places in"
    );
    r.advance(Duration::from_millis(300)).await;
    assert_eq!(
        cancel_alls(&r.bodies().await),
        0,
        "nothing is owed for the old arm, as the store shows nothing owed"
    );
}

#[tokio::test]
async fn a_change_checked_past_the_deadline_or_after_the_fire_is_passed_and_fires_the_entry() {
    let w = world(true).await;
    let mut r = run(&w, T0 + SECOND).await;
    two_accounts(&mut r).await;
    let (wall, mono) = deadline_in(&r, Duration::from_secs(5));
    r.service.arm_timer(A, 1, wall, mono);
    let early = reading(&r);
    r.clock.advance(Duration::from_secs(5));
    assert!(
        !r.service.timer_lapsed(A, 2, reading(&r)),
        "a check of an arm the service does not hold is left to the store"
    );
    assert!(
        r.service.timer_lapsed(A, 1, reading(&r)),
        "due at the change's reading: passed"
    );
    assert_eq!(
        r.handle(place(A, 1, Side::Buy, 9_900_000, 1)).await,
        Err(Refusal::Typed(Reason::Held)),
        "the check fired the entry as a place would"
    );
    assert!(
        r.service.timer_lapsed(A, 1, early),
        "an entry already fired is passed whatever the change's reading"
    );
    r.service.lapse_answered(A, 1, &Answer::Taken).await;
    r.advance(Duration::from_millis(300)).await;
    assert_eq!(
        cancel_alls(&r.bodies().await),
        1,
        "the fired lapse's cancel-all"
    );
}
