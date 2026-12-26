#![doc = "A start that reads a bounded tail of the archive, whatever the journal's age (plan 1j slice 1), against `PostgreSQL` 17 and `MinIO` with Object Lock."]

use std::time::{Duration, Instant};

use aws_sdk_s3::Client as S3;
use aws_sdk_s3::config::{BehaviorVersion, Credentials, Region};
use aws_sdk_s3::primitives::{ByteStream, DateTime};
use aws_sdk_s3::types::{
    DefaultRetention, ObjectLockConfiguration, ObjectLockEnabled, ObjectLockMode,
    ObjectLockRetentionMode, ObjectLockRule,
};
use fbx_budget::Op;
use fbx_core::AccountId;
use fbx_io::trace::{Event, Trace};
use fbx_io::{
    ArchiveReader, Archiver, Breach, IoError, JournalDb, SegmentStore, WalkMark, WalkPage, install,
};
use fbx_journal::{Body, Chain, Checkpoint, Generation, Record, SegmentKey, UtcMicros};
use fbx_test_db::Dropped;
use rand::Rng;
use tokio_postgres::{Client, NoTls};

const G1: Generation = Generation::new(0x5a0e_7c21_93b4_4d18_8e6f_0a2b_3c4d_5e6f);
const T0: u64 = 1_793_836_800_000_000;
const PER_SEGMENT: u64 = 2;
const LEASE: Duration = Duration::from_secs(30);
const RENEW_EVERY: u64 = 200;
const EXPIRY: Duration = Duration::from_hours(48);
const SHORT: Duration = Duration::from_secs(5);
const PAST_SHORT: Duration = Duration::from_millis(5_500);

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
    role: String,
    password: String,
    s3: S3,
    bucket: String,
    _database: Dropped,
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

async fn locked_bucket(s3: &S3) -> String {
    let tag: u64 = rand::rng().random();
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
    bucket
}

async fn world() -> World {
    world_with(None).await
}

async fn world_with(bucket: Option<String>) -> World {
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
    let bucket = match bucket {
        Some(bucket) => bucket,
        None => locked_bucket(&s3).await,
    };
    World {
        writer_url: format!("{scheme}://{role}:{password}@{host}"),
        admin_url: admin_url.clone(),
        role,
        password,
        s3,
        bucket,
        _database: database,
    }
}

impl World {
    fn store(&self) -> SegmentStore {
        SegmentStore::new(self.s3.clone(), &self.bucket)
    }

    async fn writer(&self) -> JournalDb {
        JournalDb::connect(&self.writer_url, "a", LEASE)
            .await
            .expect("the lease is free")
    }

    async fn delete_marker(&self, key: SegmentKey) {
        self.s3
            .delete_object()
            .bucket(&self.bucket)
            .key(key.to_string())
            .send()
            .await
            .expect("a lock allows a delete marker");
    }

    async fn set_defined_at(&self, key: SegmentKey, micros: u64) {
        let first = i64::try_from(key.first()).expect("a sequence");
        let at = micros.to_string();
        connect(&self.admin_url)
            .await
            .execute(
                "UPDATE segment SET defined_at = timestamptz 'epoch' + \
                 ($2 || ' microseconds')::interval WHERE first = $1",
                &[&first, &at],
            )
            .await
            .expect("a definition time");
    }

    async fn other_version(&self, key: SegmentKey, mode: Option<ObjectLockMode>) {
        let put = self
            .s3
            .put_object()
            .bucket(&self.bucket)
            .key(key.to_string())
            .body(ByteStream::from_static(b"not the segment\n"));
        let put = match mode {
            Some(mode) => put
                .object_lock_mode(mode)
                .object_lock_retain_until_date(DateTime::from_secs(4_102_444_800)),
            None => put,
        };
        put.send().await.expect("a new version over a locked key");
    }

    async fn same_bytes_in_governance(&self, db: &mut JournalDb, key: SegmentKey) {
        let segment = db
            .segment(key.first())
            .await
            .expect("read")
            .expect("defined");
        self.s3
            .put_object()
            .bucket(&self.bucket)
            .key(key.to_string())
            .body(ByteStream::from(segment.bytes().to_vec()))
            .object_lock_mode(ObjectLockMode::Governance)
            .object_lock_retain_until_date(DateTime::from_secs(4_102_444_800))
            .send()
            .await
            .expect("a governance version over a locked key");
    }
}

struct Journal {
    chain: Option<Chain>,
    records: u64,
    start: u64,
}

impl Journal {
    const fn new() -> Self {
        Self::at(T0)
    }

    const fn at(start: u64) -> Self {
        Self {
            chain: None,
            records: 0,
            start,
        }
    }

    fn next(&mut self) -> Record {
        let at = UtcMicros::new(self.start + self.records * 1_000);
        self.records += 1;
        match &mut self.chain {
            None => {
                let (chain, launch) = Chain::launch(G1, at, 1).expect("launch");
                self.chain = Some(chain);
                launch
            }
            Some(chain) => chain
                .append(
                    at,
                    Some(AccountId::new(u128::from(self.records % 3))),
                    Body::ClockSample {
                        offset_ns: 0,
                        error_ns: self.records,
                    },
                )
                .expect("append"),
        }
    }

    async fn segments(
        &mut self,
        db: &mut JournalDb,
        store: &SegmentStore,
        count: u64,
        put: bool,
    ) -> Vec<SegmentKey> {
        let mut keys = Vec::new();
        for i in 0..count {
            if i % RENEW_EVERY == 0 {
                db.renew().await.expect("renew");
            }
            let first = self.records + 1;
            let records: Vec<Record> = (0..PER_SEGMENT).map(|_| self.next()).collect();
            db.append(&records).await.expect("append");
            let segment = db
                .define_segment(first, self.records)
                .await
                .expect("define");
            if put {
                store.put(&segment).await.expect("put");
            }
            keys.push(segment.key());
        }
        db.renew().await.expect("renew");
        keys
    }
}

fn key(segment: u64) -> SegmentKey {
    SegmentKey::new(G1, (segment - 1) * PER_SEGMENT + 1)
}

const fn end_of(segment: u64) -> u64 {
    segment * PER_SEGMENT
}

fn count(events: &[Event], op: Op) -> usize {
    events.iter().filter(|e| **e == Event::Op(op)).count()
}

async fn traced_reconcile(
    db: JournalDb,
    store: &SegmentStore,
) -> (JournalDb, Result<Archiver, IoError>, Vec<Event>, Duration) {
    let trace = Trace::default();
    let mut db = db.traced(trace.clone());
    let store = store.clone().traced(trace.clone());
    let started = Instant::now();
    let result = Archiver::reconcile(&mut db, &store, trusted_now()).await;
    let took = started.elapsed();
    (db, result, trace.events(), took)
}

fn acknowledged_seq(archiver: &Archiver) -> Option<u64> {
    archiver
        .acknowledged()
        .map(|c: Checkpoint| c.position.seq())
}

#[tokio::test]
async fn a_start_over_many_segments_reads_at_most_two() {
    let w = world().await;
    let store = w.store();
    let mut db = w.writer().await;
    let mut journal = Journal::new();
    let mut traces: Vec<(u64, Vec<Event>)> = Vec::new();
    let mut defined = 0;
    for size in [10, 1_000, 5_000] {
        journal
            .segments(&mut db, &store, size - defined, true)
            .await;
        defined = size;
        let (back, result, events, took) = traced_reconcile(db, &store).await;
        db = back;
        let archiver = result.expect("reconcile");
        assert_eq!(
            acknowledged_seq(&archiver),
            Some(end_of(size)),
            "the last segment is the acknowledged point at {size} segments"
        );
        let gets = count(&events, Op::BucketGet);
        let statements = count(&events, Op::Statement);
        println!(
            "PROBE segments={size} bucket_gets={gets} statements={statements} reconcile_ms={}",
            took.as_millis()
        );
        assert!(
            gets <= 2,
            "{gets} bucket gets at {size} segments, not at most 2"
        );
        traces.push((size, events));
    }
    let (_, first) = &traces[0];
    for (size, events) in &traces[1..] {
        assert_eq!(
            events, first,
            "the start's checks and operations at {size} segments are those at 10"
        );
    }
}

#[tokio::test]
async fn a_start_with_the_last_segment_in_flight_acknowledges_the_one_before() {
    let w = world().await;
    let store = w.store();
    let mut db = w.writer().await;
    let mut journal = Journal::new();
    journal.segments(&mut db, &store, 10, true).await;
    journal.segments(&mut db, &store, 1, false).await;
    let (mut db, result, events, _) = traced_reconcile(db, &store).await;
    let mut archiver = result.expect("reconcile");
    assert_eq!(acknowledged_seq(&archiver), Some(end_of(10)));
    assert!(count(&events, Op::BucketGet) <= 2, "{events:?}");
    let trace = Trace::default();
    let traced = store.clone().traced(trace.clone());
    let acked = archiver.step(&mut db, &traced).await.expect("step");
    assert_eq!(
        acked.map(|c| c.position.seq()),
        Some(end_of(11)),
        "the first step puts the segment in flight"
    );
    assert_eq!(
        count(&trace.events(), Op::BucketPut),
        1,
        "only the segment in flight is put"
    );
}

#[tokio::test]
async fn a_start_missing_its_last_two_segments_is_refused_as_a_chain_break() {
    let w = world().await;
    let store = w.store();
    let mut db = w.writer().await;
    let mut journal = Journal::new();
    journal.segments(&mut db, &store, 10, true).await;
    journal.segments(&mut db, &store, 2, false).await;
    let (_, result, events, _) = traced_reconcile(db, &store).await;
    let error = result.expect_err("two segments missing at the tail");
    assert!(error.is_chain_break(), "{error}");
    let message = error.to_string();
    for missing in [key(11), key(12)] {
        assert!(
            message.contains(&missing.to_string()),
            "names {missing}: {message}"
        );
    }
    assert!(message.contains("check-archive"), "{message}");
    assert!(count(&events, Op::BucketGet) <= 2, "{events:?}");
}

#[tokio::test]
async fn a_start_against_another_bucket_is_refused_and_puts_nothing() {
    let w = world().await;
    let store = w.store();
    let mut db = w.writer().await;
    let mut journal = Journal::new();
    journal.segments(&mut db, &store, 10, true).await;
    let other = SegmentStore::new(w.s3.clone(), &locked_bucket(&w.s3).await);
    let (_, result, events, _) = traced_reconcile(db, &other).await;
    let error = result.expect_err("an empty bucket holds neither tail segment");
    assert!(error.is_chain_break(), "{error}");
    assert!(count(&events, Op::BucketGet) <= 2, "{events:?}");
    assert_eq!(count(&events, Op::BucketPut), 0, "{events:?}");
}

#[tokio::test]
async fn a_start_missing_the_one_before_its_last_is_refused() {
    let w = world().await;
    let store = w.store();
    let mut db = w.writer().await;
    let mut journal = Journal::new();
    journal.segments(&mut db, &store, 10, true).await;
    w.delete_marker(key(9)).await;
    let (_, result, events, _) = traced_reconcile(db, &store).await;
    let error = result.expect_err("the one before the last is gone");
    assert!(error.is_integrity_breach(), "{error}");
    assert!(error.to_string().contains(&key(9).to_string()), "{error}");
    assert!(count(&events, Op::BucketGet) <= 2, "{events:?}");
}

#[tokio::test]
async fn a_start_whose_oldest_segments_are_gone_serves_and_puts_nothing_old() {
    let w = world().await;
    let store = w.store();
    let mut db = w.writer().await;
    let mut journal = Journal::new();
    journal.segments(&mut db, &store, 10, true).await;
    w.delete_marker(key(1)).await;
    w.delete_marker(key(2)).await;
    let (mut db, result, events, _) = traced_reconcile(db, &store).await;
    let mut archiver = result.expect("the start reads only the tail");
    assert_eq!(acknowledged_seq(&archiver), Some(end_of(10)));
    assert!(count(&events, Op::BucketGet) <= 2, "{events:?}");
    let trace = Trace::default();
    let traced = store.clone().traced(trace.clone());
    archiver.step(&mut db, &traced).await.expect("step");
    assert_eq!(
        count(&trace.events(), Op::BucketPut),
        0,
        "no old segment is put again"
    );
}

#[tokio::test]
async fn other_bytes_at_the_last_segment_is_an_integrity_breach() {
    let w = world().await;
    let store = w.store();
    let mut db = w.writer().await;
    let mut journal = Journal::new();
    journal.segments(&mut db, &store, 10, true).await;
    w.other_version(key(10), None).await;
    let (_, result, events, _) = traced_reconcile(db, &store).await;
    let error = result.expect_err("other bytes at the last key");
    assert!(error.is_integrity_breach(), "{error}");
    assert!(count(&events, Op::BucketGet) <= 2, "{events:?}");
}

#[tokio::test]
async fn other_bytes_at_the_one_before_the_last_is_an_integrity_breach() {
    let w = world().await;
    let store = w.store();
    let mut db = w.writer().await;
    let mut journal = Journal::new();
    journal.segments(&mut db, &store, 10, true).await;
    w.other_version(key(9), Some(ObjectLockMode::Compliance))
        .await;
    let (_, result, events, _) = traced_reconcile(db, &store).await;
    let error = result.expect_err("other bytes at the one before the last");
    assert!(error.is_integrity_breach(), "{error}");
    assert!(count(&events, Op::BucketGet) <= 2, "{events:?}");
}

#[tokio::test]
async fn a_governance_lock_at_the_last_segment_is_an_integrity_breach() {
    let w = world().await;
    let store = w.store();
    let mut db = w.writer().await;
    let mut journal = Journal::new();
    journal.segments(&mut db, &store, 10, true).await;
    w.same_bytes_in_governance(&mut db, key(10)).await;
    let (_, result, events, _) = traced_reconcile(db, &store).await;
    let error = result.expect_err("the same bytes under a governance lock");
    assert!(error.is_integrity_breach(), "{error}");
    assert!(count(&events, Op::BucketGet) <= 2, "{events:?}");
}

fn now_micros() -> u64 {
    u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after 1970")
            .as_micros(),
    )
    .expect("a time in range")
}

fn trusted_now() -> UtcMicros {
    UtcMicros::new(now_micros())
}

/// A trusted time past the expiry of a segment whose next one was defined now: the expiry, and a
/// day for the rounding to midnight.
fn after_expiry() -> UtcMicros {
    let day = u64::try_from(fbx_budget::RETENTION_DAY.as_micros()).expect("a day");
    let expiry = u64::try_from(EXPIRY.as_micros()).expect("the expiry");
    UtcMicros::new(now_micros() + expiry + day)
}

fn breach_at(segment: u64) -> Breach {
    Breach {
        key: key(segment),
        why: "the object is not its defined segment".to_owned(),
    }
}

#[tokio::test]
async fn a_new_or_existing_journal_starts_with_an_empty_walk_mark() {
    let w = world().await;
    let store = w.store();
    let mut db = w.writer().await;
    let mut journal = Journal::new();
    journal.segments(&mut db, &store, 10, true).await;
    let mut admin = connect(&w.admin_url).await;
    install(&mut admin, &w.role, &w.password)
        .await
        .expect("install again over a journal with segments");
    assert_eq!(
        db.walk_mark().await.expect("the walk mark"),
        WalkMark {
            through: None,
            breach: None
        },
        "no walk has run yet"
    );
    let archiver = Archiver::reconcile(&mut db, &store, trusted_now())
        .await
        .expect("an existing journal starts with no manual step");
    assert_eq!(acknowledged_seq(&archiver), Some(end_of(10)));
}

#[tokio::test]
async fn a_start_after_a_recorded_breach_is_refused() {
    let w = world().await;
    let store = w.store();
    let mut db = w.writer().await;
    let mut journal = Journal::new();
    journal.segments(&mut db, &store, 10, true).await;
    db.note_walk(&WalkMark {
        through: None,
        breach: Some(breach_at(3)),
    })
    .await
    .expect("the breach is recorded");
    let error = Archiver::reconcile(&mut db, &store, trusted_now())
        .await
        .expect_err("a recorded breach refuses every later start");
    assert!(error.is_integrity_breach(), "{error}");
    let message = error.to_string();
    assert!(message.contains(&key(3).to_string()), "{message}");
    assert!(message.contains("recorded"), "{message}");
    assert!(
        message.contains("the pilot runbook (kept in the private operations repository)")
            && message.contains("A recorded archive breach"),
        "the refusal names the runbook section the operator follows: {message}"
    );
}

#[tokio::test]
async fn a_recorded_breach_is_kept_by_every_later_note() {
    let w = world().await;
    let store = w.store();
    let mut db = w.writer().await;
    let mut journal = Journal::new();
    journal.segments(&mut db, &store, 10, true).await;
    let five = db
        .segment(key(5).first())
        .await
        .expect("read")
        .expect("defined");
    let six = db
        .segment(key(6).first())
        .await
        .expect("read")
        .expect("defined");
    let through = |s: &fbx_journal::Segment| {
        Some(Checkpoint::new(
            fbx_journal::Position::new(G1, s.last()),
            s.end_hash(),
        ))
    };
    db.note_walk(&WalkMark {
        through: through(&five),
        breach: Some(breach_at(3)),
    })
    .await
    .expect("noted");
    db.note_walk(&WalkMark {
        through: through(&six),
        breach: None,
    })
    .await
    .expect("noted");
    assert_eq!(
        db.walk_mark().await.expect("the walk mark"),
        WalkMark {
            through: through(&six),
            breach: Some(breach_at(3)),
        }
    );
}

#[tokio::test]
async fn the_walk_mark_moves_only_forward_through_segment_ends() {
    let w = world().await;
    let store = w.store();
    let mut db = w.writer().await;
    let mut journal = Journal::new();
    journal.segments(&mut db, &store, 10, true).await;
    let five = db
        .segment(key(5).first())
        .await
        .expect("read")
        .expect("defined");
    let three = db
        .segment(key(3).first())
        .await
        .expect("read")
        .expect("defined");
    let at = |s: &fbx_journal::Segment| {
        Some(Checkpoint::new(
            fbx_journal::Position::new(G1, s.last()),
            s.end_hash(),
        ))
    };
    db.note_walk(&WalkMark {
        through: at(&five),
        breach: None,
    })
    .await
    .expect("noted");
    let back = db
        .note_walk(&WalkMark {
            through: at(&three),
            breach: None,
        })
        .await
        .expect_err("the mark never moves back");
    assert!(back.is_chain_break(), "{back}");
    let off = db
        .note_walk(&WalkMark {
            through: Some(Checkpoint::new(
                fbx_journal::Position::new(G1, end_of(6)),
                three.end_hash(),
            )),
            breach: None,
        })
        .await
        .expect_err("the mark names a segment end and its hash");
    assert!(off.is_chain_break(), "{off}");
}

#[tokio::test]
async fn a_fenced_writer_cannot_note_the_walk() {
    let w = world().await;
    let store = w.store();
    let mut a = JournalDb::connect(&w.writer_url, "a", SHORT)
        .await
        .expect("the lease is free");
    let mut journal = Journal::new();
    journal.segments(&mut a, &store, 3, true).await;
    #[expect(
        clippy::disallowed_methods,
        reason = "lets writer a's 5 s lease lapse in real time before writer b takes over"
    )]
    tokio::time::sleep(PAST_SHORT).await;
    let _b = w.writer().await;
    let error = a
        .note_walk(&WalkMark {
            through: None,
            breach: Some(breach_at(1)),
        })
        .await
        .expect_err("a fenced writer records nothing");
    assert!(error.is_fenced(), "{error}");
}

#[tokio::test]
async fn a_start_down_past_the_expiry_names_the_expiry() {
    let w = world().await;
    let store = w.store().with_expiry(EXPIRY);
    let mut db = w.writer().await;
    let mut journal = Journal::new();
    journal.segments(&mut db, &store, 10, true).await;
    w.delete_marker(key(9)).await;
    w.delete_marker(key(10)).await;
    let error = Archiver::reconcile(&mut db, &store, after_expiry())
        .await
        .expect_err("both tail segments expired");
    assert!(error.is_expired(), "{error}");
    let message = error.to_string();
    assert!(message.contains("expiry"), "{message}");
    assert!(message.contains("wipe"), "{message}");
}

#[tokio::test]
async fn an_expired_one_before_the_last_with_the_last_present_starts() {
    let w = world().await;
    let store = w.store().with_expiry(EXPIRY);
    let mut db = w.writer().await;
    let mut journal = Journal::new();
    journal.segments(&mut db, &store, 10, true).await;
    w.delete_marker(key(9)).await;
    let archiver = Archiver::reconcile(&mut db, &store, after_expiry())
        .await
        .expect("an expired object is not a breach under the expiry");
    assert_eq!(acknowledged_seq(&archiver), Some(end_of(10)));
}

#[tokio::test]
async fn a_young_missing_tail_is_a_chain_break_under_the_expiry() {
    let w = world().await;
    let store = w.store().with_expiry(EXPIRY);
    let mut db = w.writer().await;
    let mut journal = Journal::at(now_micros());
    journal.segments(&mut db, &store, 10, true).await;
    w.delete_marker(key(9)).await;
    w.delete_marker(key(10)).await;
    let error = Archiver::reconcile(&mut db, &store, trusted_now())
        .await
        .expect_err("two young segments missing");
    assert!(error.is_chain_break(), "{error}");
    assert!(!error.is_expired(), "{error}");
}

#[tokio::test]
async fn a_young_missing_one_before_the_last_is_a_breach_under_the_expiry() {
    let w = world().await;
    let store = w.store().with_expiry(EXPIRY);
    let mut db = w.writer().await;
    let mut journal = Journal::at(now_micros());
    journal.segments(&mut db, &store, 10, true).await;
    w.delete_marker(key(9)).await;
    let error = Archiver::reconcile(&mut db, &store, trusted_now())
        .await
        .expect_err("a young object deleted is no expiry");
    assert!(error.is_integrity_breach(), "{error}");
}

#[test]
fn an_expiry_counts_from_the_earliest_second_the_object_can_have_been_created() {
    let store = SegmentStore::new(s3_offline(), "fbx-test-offline").with_expiry(EXPIRY);
    let at_midnight = UtcMicros::new(1_796_947_200_400_000);
    assert!(
        !store.expired_at(at_midnight, UtcMicros::new(1_797_119_999_999_999)),
        "a microsecond before the first midnight at or after creation + 2 days"
    );
    assert!(store.expired_at(at_midnight, UtcMicros::new(1_797_120_000_000_000)));
    let just_before_midnight = UtcMicros::new(1_796_947_199_900_000);
    assert!(
        !store.expired_at(just_before_midnight, UtcMicros::new(1_797_119_999_999_999)),
        "a deletion inside the window is still a breach"
    );
    assert!(store.expired_at(just_before_midnight, UtcMicros::new(1_797_120_000_000_000)));
    let after_midnight = UtcMicros::new(1_796_947_201_000_000);
    assert!(!store.expired_at(after_midnight, UtcMicros::new(1_797_206_399_000_000)));
    assert!(store.expired_at(after_midnight, UtcMicros::new(1_797_206_400_000_000)));
    let production = SegmentStore::new(s3_offline(), "fbx-test-offline");
    assert!(
        !production.expired_at(at_midnight, UtcMicros::new(u64::MAX)),
        "nothing expires in production"
    );
}

fn s3_offline() -> S3 {
    S3::from_conf(
        aws_sdk_s3::Config::builder()
            .behavior_version(BehaviorVersion::latest())
            .region(Region::new("us-east-1"))
            .build(),
    )
}

async fn reader(w: &World) -> ArchiveReader {
    ArchiveReader::connect(&w.writer_url)
        .await
        .expect("a read-only journal connection")
}

fn upto(segment: u64, db_segment: &fbx_journal::Segment) -> Checkpoint {
    assert_eq!(db_segment.last(), end_of(segment));
    Checkpoint::new(
        fbx_journal::Position::new(G1, db_segment.last()),
        db_segment.end_hash(),
    )
}

async fn acknowledged(db: &mut JournalDb, store: &SegmentStore) -> Option<Checkpoint> {
    Archiver::reconcile(db, store, trusted_now())
        .await
        .expect("reconcile")
        .acknowledged()
}

struct Walked {
    pages: Vec<WalkPage>,
    gets: usize,
}

async fn walk_all(
    db: &mut JournalDb,
    reader: ArchiveReader,
    store: &SegmentStore,
    upto: Option<Checkpoint>,
    now: UtcMicros,
) -> Walked {
    let trace = Trace::default();
    let reader = reader.traced(trace.clone());
    let store = store.clone().traced(trace.clone());
    let mut pages = Vec::new();
    loop {
        let mark = db.walk_mark().await.expect("the walk mark");
        let page = Archiver::walk_page(&reader, &store, mark.through, upto, now)
            .await
            .expect("a walk page");
        db.note_walk(&WalkMark {
            through: page.through,
            breach: page.breach.clone(),
        })
        .await
        .expect("the page is noted");
        let end = page.done || page.breach.is_some();
        pages.push(page);
        if end {
            break;
        }
    }
    let events = trace.events();
    assert!(
        !events.iter().any(|e| matches!(e, Event::Check { .. })),
        "the walk checks no lease: {events:?}"
    );
    Walked {
        gets: count(&events, Op::BucketGet),
        pages,
    }
}

fn checked(walked: &Walked) -> u64 {
    walked.pages.iter().map(|p| p.checked).sum()
}

fn expired(walked: &Walked) -> u64 {
    walked.pages.iter().map(|p| p.expired).sum()
}

fn breach(walked: &Walked) -> Option<Breach> {
    walked.pages.iter().find_map(|p| p.breach.clone())
}

async fn walk_finds(
    w: &World,
    store: &SegmentStore,
    mut db: JournalDb,
    plant: u64,
) -> (Breach, WalkMark, IoError) {
    let to = acknowledged(&mut db, store).await;
    let walked = walk_all(&mut db, reader(w).await, store, to, trusted_now()).await;
    let found = breach(&walked).expect("the walk finds the planted breach");
    assert_eq!(found.key, key(plant), "{found:?}");
    let mark = db.walk_mark().await.expect("the walk mark");
    let refused = Archiver::reconcile(&mut db, store, trusted_now())
        .await
        .expect_err("the next start refuses on the recorded breach");
    (found, mark, refused)
}

async fn planted(segments: u64, store: &SegmentStore, w: &World) -> JournalDb {
    let mut db = w.writer().await;
    let mut journal = Journal::new();
    journal.segments(&mut db, store, segments, true).await;
    db
}

#[tokio::test]
async fn the_background_walk_records_other_bytes_in_an_old_segment() {
    let w = world().await;
    let store = w.store();
    let db = planted(50, &store, &w).await;
    w.other_version(key(3), Some(ObjectLockMode::Compliance))
        .await;
    let (found, mark, refused) = walk_finds(&w, &store, db, 3).await;
    assert!(found.why.contains("not its defined segment"), "{found:?}");
    assert_eq!(mark.through.map(|c| c.position.seq()), Some(end_of(2)));
    assert_eq!(mark.breach, Some(found));
    assert!(refused.is_integrity_breach(), "{refused}");
    assert!(
        refused.to_string().contains(&key(3).to_string()),
        "{refused}"
    );
}

#[tokio::test]
async fn the_background_walk_records_a_governance_lock_in_an_old_segment() {
    let w = world().await;
    let store = w.store();
    let mut db = planted(50, &store, &w).await;
    w.same_bytes_in_governance(&mut db, key(7)).await;
    let (found, _, refused) = walk_finds(&w, &store, db, 7).await;
    assert!(found.why.contains("retention"), "{found:?}");
    assert!(refused.is_integrity_breach(), "{refused}");
}

#[tokio::test]
async fn the_background_walk_records_a_short_lock_in_an_old_segment() {
    let w = world().await;
    let store = w.store();
    let mut db = planted(50, &store, &w).await;
    let segment = db
        .segment(key(5).first())
        .await
        .expect("read")
        .expect("defined");
    w.s3.put_object()
        .bucket(&w.bucket)
        .key(key(5).to_string())
        .body(ByteStream::from(segment.bytes().to_vec()))
        .object_lock_mode(ObjectLockMode::Compliance)
        .object_lock_retain_until_date(DateTime::from_secs(
            i64::try_from(now_micros() / 1_000_000).expect("seconds") + 86_400,
        ))
        .send()
        .await
        .expect("the same bytes under a short compliance lock");
    let (found, _, refused) = walk_finds(&w, &store, db, 5).await;
    assert!(found.why.contains("retention"), "{found:?}");
    assert!(refused.is_integrity_breach(), "{refused}");
}

#[tokio::test]
async fn the_background_walk_records_a_missing_segment_in_production() {
    let w = world().await;
    let store = w.store();
    let db = planted(50, &store, &w).await;
    w.delete_marker(key(4)).await;
    let (found, _, refused) = walk_finds(&w, &store, db, 4).await;
    assert!(found.why.contains("missing"), "{found:?}");
    assert!(refused.is_integrity_breach(), "{refused}");
}

#[tokio::test]
async fn the_background_walk_counts_expired_segments_and_breaks_on_early_missing() {
    let w = world().await;
    let store = w.store().with_expiry(EXPIRY);
    let mut db = w.writer().await;
    let mut old = Journal::new();
    old.segments(&mut db, &store, 10, true).await;
    w.delete_marker(key(1)).await;
    w.delete_marker(key(2)).await;
    let to = acknowledged(&mut db, &store).await;
    let walked = walk_all(&mut db, reader(&w).await, &store, to, after_expiry()).await;
    assert_eq!(breach(&walked), None, "old missing objects are expired");
    assert_eq!(expired(&walked), 2);
    assert_eq!(checked(&walked), 10);

    let young = world().await;
    let young_store = young.store().with_expiry(EXPIRY);
    let mut young_db = young.writer().await;
    let mut journal = Journal::at(now_micros());
    journal
        .segments(&mut young_db, &young_store, 10, true)
        .await;
    young.delete_marker(key(2)).await;
    let to = acknowledged(&mut young_db, &young_store).await;
    let walked = walk_all(
        &mut young_db,
        reader(&young).await,
        &young_store,
        to,
        trusted_now(),
    )
    .await;
    let found = breach(&walked).expect("a young object missing is a breach");
    assert_eq!(found.key, key(2));
    assert_eq!(expired(&walked), 0);
}

#[tokio::test]
async fn a_segment_whose_last_record_is_past_the_expiry_missing_now_is_expired() {
    let w = world().await;
    let store = w.store().with_expiry(EXPIRY);
    let mut db = w.writer().await;
    let mut journal = Journal::new();
    journal.segments(&mut db, &store, 10, true).await;
    w.delete_marker(key(2)).await;
    let to = acknowledged(&mut db, &store).await;
    let walked = walk_all(&mut db, reader(&w).await, &store, to, trusted_now()).await;
    assert_eq!(
        breach(&walked),
        None,
        "records older than the expiry read as expired, not a breach"
    );
    assert_eq!(expired(&walked), 1);
}

#[tokio::test]
async fn a_start_missing_a_segment_whose_last_record_is_past_the_expiry_starts() {
    let w = world().await;
    let store = w.store().with_expiry(EXPIRY);
    let mut db = w.writer().await;
    let mut journal = Journal::new();
    journal.segments(&mut db, &store, 10, true).await;
    w.delete_marker(key(9)).await;
    let archiver = Archiver::reconcile(&mut db, &store, trusted_now())
        .await
        .expect("a segment whose records are past the expiry is not a breach");
    assert_eq!(acknowledged_seq(&archiver), Some(end_of(10)));
}

#[tokio::test]
async fn a_missing_segment_expires_from_its_last_record_not_the_next_definition() {
    let w = world().await;
    let store = w.store().with_expiry(EXPIRY);
    let mut db = w.writer().await;
    let mut journal = Journal::at(1_796_947_199_899_000);
    journal.segments(&mut db, &store, 10, true).await;
    w.set_defined_at(key(2), 1_796_947_200_400_000).await;
    w.delete_marker(key(1)).await;
    let to = acknowledged(&mut db, &store).await;
    let midnight = UtcMicros::new(1_797_120_000_000_000);
    let early = Archiver::walk_page(
        &reader(&w).await,
        &store,
        None,
        to,
        UtcMicros::new(1_797_119_999_999_999),
    )
    .await
    .expect("a page");
    assert_eq!(
        early.breach.map(|b| b.key),
        Some(key(1)),
        "a deletion a microsecond before that midnight is a breach"
    );
    let at = Archiver::walk_page(&reader(&w).await, &store, None, to, midnight)
        .await
        .expect("a page");
    assert_eq!(at.breach, None, "at that midnight it is expired");
    assert_eq!((at.checked, at.expired), (10, 1));
}

#[tokio::test]
async fn the_walk_stops_at_the_acknowledged_point() {
    let w = world().await;
    let store = w.store();
    let mut db = w.writer().await;
    let mut journal = Journal::new();
    journal.segments(&mut db, &store, 10, true).await;
    journal.segments(&mut db, &store, 1, false).await;
    let to = acknowledged(&mut db, &store).await;
    let ten = db
        .segment(key(10).first())
        .await
        .expect("read")
        .expect("defined");
    assert_eq!(to, Some(upto(10, &ten)));
    let walked = walk_all(&mut db, reader(&w).await, &store, to, trusted_now()).await;
    assert_eq!(breach(&walked), None, "the segment in flight is not walked");
    assert_eq!(checked(&walked), 10);
    assert_eq!(db.walk_mark().await.expect("mark").through, to);
}

#[tokio::test]
async fn the_walk_is_incremental_and_resumes_after_a_restart() {
    let w = world().await;
    let store = w.store();
    let mut db = w.writer().await;
    let mut journal = Journal::new();
    let chunk = u64::try_from(fbx_budget::REPLAY_CHUNK).expect("a page");
    journal.segments(&mut db, &store, chunk + 50, true).await;
    let to = acknowledged(&mut db, &store).await;
    let first = Archiver::walk_page(&reader(&w).await, &store, None, to, trusted_now())
        .await
        .expect("one page");
    assert_eq!(first.checked, chunk, "one page of keys a statement");
    assert!(!first.done);
    db.note_walk(&WalkMark {
        through: first.through,
        breach: None,
    })
    .await
    .expect("noted");
    let resumed = walk_all(&mut db, reader(&w).await, &store, to, trusted_now()).await;
    assert_eq!(checked(&resumed), 50, "the walk resumes from its mark");
    assert_eq!(resumed.gets, 50);
    journal.segments(&mut db, &store, 100, true).await;
    let to = acknowledged(&mut db, &store).await;
    let next = walk_all(&mut db, reader(&w).await, &store, to, trusted_now()).await;
    assert_eq!(
        checked(&next),
        100,
        "a later walk reads only the new segments"
    );
    assert_eq!(next.gets, 100);
}

#[tokio::test]
async fn the_walk_takes_no_lease_and_writes_nothing() {
    let w = world().await;
    let store = w.store();
    let mut db = w.writer().await;
    let mut journal = Journal::new();
    journal.segments(&mut db, &store, 20, true).await;
    let to = acknowledged(&mut db, &store).await;
    let admin = connect(&w.admin_url).await;
    let before: (i64, String) = {
        let row = admin
            .query_one(
                "SELECT epoch, expires_at::text FROM lease WHERE id = 1",
                &[],
            )
            .await
            .expect("the lease row");
        (row.get(0), row.get(1))
    };
    let page = Archiver::walk_page(&reader(&w).await, &store, None, to, trusted_now())
        .await
        .expect("a page");
    assert!(page.done);
    let row = admin
        .query_one(
            "SELECT epoch, expires_at::text FROM lease WHERE id = 1",
            &[],
        )
        .await
        .expect("the lease row");
    assert_eq!((row.get::<_, i64>(0), row.get::<_, String>(1)), before);
    assert_eq!(
        db.walk_mark().await.expect("mark"),
        WalkMark {
            through: None,
            breach: None
        },
        "the walk itself records nothing"
    );
    let read_only = reader(&w).await.read_only().await.expect("the setting");
    assert!(read_only, "the walk's connection is read-only");
}

const G2: Generation = Generation::new(0x7c21_5a0e_4d18_93b4_0a2b_8e6f_5e6f_3c4d);

async fn admin_execute(w: &World, sql: &str, first: u64) {
    let first = i64::try_from(first).expect("a sequence");
    let changed = connect(&w.admin_url)
        .await
        .execute(sql, &[&first])
        .await
        .expect("the admin changes the row");
    assert_eq!(changed, 1, "{sql}");
}

async fn delete_row(w: &World, segment: u64) {
    admin_execute(
        w,
        "DELETE FROM segment WHERE first = $1",
        key(segment).first(),
    )
    .await;
}

async fn forge_generation(w: &World, segment: u64) {
    let first = i64::try_from(key(segment).first()).expect("a sequence");
    let forged = G2.get().to_be_bytes().to_vec();
    let changed = connect(&w.admin_url)
        .await
        .execute(
            "UPDATE segment SET generation = $1 WHERE first = $2",
            &[&forged, &first],
        )
        .await
        .expect("the admin forges the row's generation");
    assert_eq!(changed, 1);
}

#[tokio::test]
async fn the_background_walk_records_a_missing_segment_row() {
    let w = world().await;
    let store = w.store();
    let mut db = planted(20, &store, &w).await;
    let to = acknowledged(&mut db, &store).await;
    delete_row(&w, 7).await;
    let walked = walk_all(&mut db, reader(&w).await, &store, to, trusted_now()).await;
    let found = breach(&walked).expect("a missing row is a breach");
    assert_eq!(found.key, key(7), "{found:?}");
    assert!(found.why.contains("no segment row starts at"), "{found:?}");
    let mark = db.walk_mark().await.expect("the walk mark");
    assert_eq!(mark.through.map(|c| c.position.seq()), Some(end_of(6)));
    assert_eq!(mark.breach, Some(found));
    let refused = Archiver::reconcile(&mut db, &store, trusted_now())
        .await
        .expect_err("the next start refuses on the recorded breach");
    assert!(refused.is_integrity_breach(), "{refused}");
}

#[tokio::test]
async fn the_background_walk_records_rows_that_end_before_the_acknowledged_point() {
    let w = world().await;
    let store = w.store();
    let mut db = planted(20, &store, &w).await;
    let to = acknowledged(&mut db, &store).await;
    assert_eq!(to.map(|c| c.position.seq()), Some(end_of(20)));
    delete_row(&w, 20).await;
    let walked = walk_all(&mut db, reader(&w).await, &store, to, trusted_now()).await;
    let found = breach(&walked).expect("rows short of the acknowledged point are a breach");
    assert_eq!(found.key, key(20), "{found:?}");
    assert_eq!(checked(&walked), 19);
    let mark = db.walk_mark().await.expect("the walk mark");
    assert_eq!(mark.through.map(|c| c.position.seq()), Some(end_of(19)));
}

#[tokio::test]
async fn the_background_walk_records_a_mark_whose_hash_the_next_segment_does_not_chain_to() {
    let w = world().await;
    let store = w.store();
    let mut db = planted(20, &store, &w).await;
    let to = acknowledged(&mut db, &store).await;
    let forged = Checkpoint::new(
        fbx_journal::Position::new(G1, end_of(5)),
        fbx_journal::RecordHash::from_bytes([0x11; 32]),
    );
    let page = Archiver::walk_page(&reader(&w).await, &store, Some(forged), to, trusted_now())
        .await
        .expect("a page");
    let found = page.breach.expect("a broken link is a breach");
    assert_eq!(found.key, key(6), "{found:?}");
    assert!(found.why.contains("chain"), "{found:?}");
    assert_eq!(page.through, Some(forged));
    assert_eq!(page.checked, 0);
}

#[tokio::test]
async fn the_background_walk_records_a_row_naming_another_generation() {
    let w = world().await;
    let store = w.store();
    let mut db = planted(20, &store, &w).await;
    let to = acknowledged(&mut db, &store).await;
    forge_generation(&w, 5).await;
    let walked = walk_all(&mut db, reader(&w).await, &store, to, trusted_now()).await;
    let found = breach(&walked).expect("a forged generation is a breach");
    assert_eq!(found.key, SegmentKey::new(G2, key(5).first()), "{found:?}");
    assert!(
        found.why.contains("no longer matches its rows"),
        "{found:?}"
    );
    let mark = db.walk_mark().await.expect("the walk mark");
    assert_eq!(mark.through.map(|c| c.position.seq()), Some(end_of(4)));
}

#[tokio::test]
async fn a_start_whose_last_row_names_another_generation_is_refused() {
    let w = world().await;
    let store = w.store();
    let db = planted(10, &store, &w).await;
    forge_generation(&w, 10).await;
    let (_, result, _, _) = traced_reconcile(db, &store).await;
    let error = result.expect_err("a forged generation at the tail");
    assert!(error.is_chain_break(), "{error}");
    assert!(
        error.to_string().contains("no longer matches its rows"),
        "{error}"
    );
}

#[tokio::test]
async fn a_start_whose_database_is_behind_the_archive_is_refused_and_puts_nothing() {
    let w = world().await;
    let store = w.store();
    let mut ahead = w.writer().await;
    let mut journal = Journal::new();
    journal.segments(&mut ahead, &store, 10, true).await;
    let restored = world_with(Some(w.bucket.clone())).await;
    let mut behind = restored.writer().await;
    let mut copy = Journal::new();
    copy.segments(&mut behind, &store, 10, true).await;
    journal.segments(&mut ahead, &store, 2, true).await;
    let (_, result, events, _) = traced_reconcile(behind, &store).await;
    let error = result.expect_err("the bucket holds segments past the database's last one");
    assert!(error.is_chain_break(), "{error}");
    let message = error.to_string();
    assert!(
        message.contains(&key(11).to_string()),
        "names the first segment the database lacks: {message}"
    );
    assert!(
        message.contains(&key(10).to_string()),
        "names the database's last segment: {message}"
    );
    assert!(
        message.contains("restore catch-up"),
        "names the way out: {message}"
    );
    assert_eq!(count(&events, Op::BucketPut), 0, "{events:?}");
    assert!(count(&events, Op::BucketGet) <= 2, "{events:?}");
}

#[tokio::test]
async fn a_start_level_with_the_archive_still_serves_after_the_check() {
    let w = world().await;
    let store = w.store();
    let mut db = w.writer().await;
    let mut journal = Journal::new();
    journal.segments(&mut db, &store, 10, true).await;
    let (_, result, events, _) = traced_reconcile(db, &store).await;
    let archiver = result.expect("nothing in the bucket after the last defined segment");
    assert_eq!(acknowledged_seq(&archiver), Some(end_of(10)));
    assert_eq!(
        count(&events, Op::BucketList),
        1,
        "one listing after the last key: {events:?}"
    );
}

#[tokio::test]
async fn an_empty_journal_refuses_a_bucket_that_holds_another_journal() {
    let w = world().await;
    let store = w.store();
    let mut old = w.writer().await;
    let mut journal = Journal::new();
    journal.segments(&mut old, &store, 3, true).await;
    let fresh = world_with(Some(w.bucket.clone())).await;
    let db = fresh.writer().await;
    let (_, result, events, _) = traced_reconcile(db, &store).await;
    let error = result.expect_err("empty volumes against a used bucket");
    assert!(error.is_chain_break(), "{error}");
    let message = error.to_string();
    assert!(
        message.contains(&format!("{:032x}", G1.get())),
        "names the generation found: {message}"
    );
    assert!(
        message.contains("FBX_LAUNCH_BESIDE"),
        "names the deliberate way: {message}"
    );
    assert_eq!(count(&events, Op::BucketPut), 0, "{events:?}");
}

#[tokio::test]
async fn an_empty_journal_launches_beside_generations_it_was_told_of() {
    let w = world().await;
    let store = w.store();
    let mut old = w.writer().await;
    let mut journal = Journal::new();
    journal.segments(&mut old, &store, 3, true).await;
    let fresh = world_with(Some(w.bucket.clone())).await;
    let db = fresh.writer().await;
    let beside = store.clone().with_beside([G1].into_iter().collect());
    let (_, result, _, _) = traced_reconcile(db, &beside).await;
    let archiver = result.expect("the operator named the old generation");
    assert_eq!(acknowledged_seq(&archiver), None);
}

#[tokio::test]
async fn an_empty_journal_on_an_empty_bucket_starts_as_before() {
    let w = world().await;
    let db = w.writer().await;
    let (_, result, _, _) = traced_reconcile(db, &w.store()).await;
    let archiver = result.expect("nothing to refuse");
    assert_eq!(acknowledged_seq(&archiver), None);
}

#[tokio::test]
async fn catch_up_brings_a_database_behind_the_archive_level_and_the_start_then_serves() {
    let w = world().await;
    let store = w.store();
    let mut ahead = w.writer().await;
    let mut journal = Journal::new();
    journal.segments(&mut ahead, &store, 10, true).await;
    let restored = world_with(Some(w.bucket.clone())).await;
    let mut behind = restored.writer().await;
    Journal::new().segments(&mut behind, &store, 10, true).await;
    journal.segments(&mut ahead, &store, 2, true).await;
    let before = fbx_io::restore::compare(&behind, &store, None)
        .await
        .expect("compare");
    assert_eq!(before.last_defined, Some(key(10)));
    assert_eq!(before.archived_after, vec![key(11), key(12)]);
    let added = fbx_io::restore::catch_up(&mut behind, &store, None)
        .await
        .expect("catch up");
    assert_eq!(added, vec![key(11), key(12)]);
    let after = fbx_io::restore::compare(&behind, &store, None)
        .await
        .expect("compare");
    assert!(after.archived_after.is_empty(), "{after:?}");
    assert_eq!(
        behind.tail().await.expect("tail"),
        ahead.tail().await.expect("tail"),
        "the caught-up head is the archive's head, hash included"
    );
    let (_, result, _, _) = traced_reconcile(behind, &store).await;
    let archiver = result.expect("level with the archive");
    assert_eq!(acknowledged_seq(&archiver), Some(end_of(12)));
}

async fn archive_checkpoint(w: &World, segment: SegmentKey, hash: fbx_journal::RecordHash) {
    let at = trusted_now().get().saturating_sub(1);
    let key = format!("audit-checkpoints/{:032x}/{:020}", G1.get(), u64::MAX - at);
    let body = serde_json::json!({
        "version": 1,
        "sequence": end_of(5),
        "segment": segment.to_string(),
        "hash": hash.to_string(),
        "verified_at_micros": at,
        "audit_run": format!("{:032x}:{at}", G1.get()),
        "previous": null,
    });
    w.s3.put_object()
        .bucket(&w.bucket)
        .key(key)
        .body(ByteStream::from(body.to_string().into_bytes()))
        .object_lock_mode(ObjectLockMode::Compliance)
        .object_lock_retain_until_date(DateTime::from_secs(4_102_444_800))
        .send()
        .await
        .expect("a checkpoint in the locked archive");
}

#[tokio::test]
async fn recovery_ignores_the_database_checkpoint_without_an_archive_checkpoint() {
    let w = world().await;
    let store = w.store();
    let mut db = w.writer().await;
    let mut journal = Journal::new();
    journal.segments(&mut db, &store, 5, true).await;
    let from = acknowledged(&mut db, &store).await;
    db.note_walk(&WalkMark {
        through: from,
        breach: None,
    })
    .await
    .expect("database mark");
    journal.segments(&mut db, &store, 5, true).await;
    w.other_version(key(2), None).await;
    let error = fbx_io::restore::verify(
        &mut db,
        &reader(&w).await,
        &store,
        trusted_now(),
        10 * PER_SEGMENT,
    )
    .await
    .expect_err("without an archive checkpoint the bad prefix must be walked");
    assert!(error.is_integrity_breach(), "{error}");
}

#[tokio::test]
async fn recovery_refuses_the_prefix_breach_when_the_archive_checkpoint_hash_is_forged() {
    let w = world().await;
    let store = w.store();
    let mut db = w.writer().await;
    let mut journal = Journal::new();
    journal.segments(&mut db, &store, 5, true).await;
    let from = acknowledged(&mut db, &store).await;
    db.note_walk(&WalkMark {
        through: from,
        breach: None,
    })
    .await
    .expect("database mark");
    archive_checkpoint(&w, key(5), fbx_journal::RecordHash::ZERO).await;
    journal.segments(&mut db, &store, 5, true).await;
    let reader = reader(&w).await;
    let walked = fbx_io::restore::verify(&mut db, &reader, &store, trusted_now(), 10 * PER_SEGMENT)
        .await
        .expect("the intact archive can still be verified from genesis");
    w.other_version(key(2), None).await;
    let error = fbx_io::restore::verify(&mut db, &reader, &store, trusted_now(), 10 * PER_SEGMENT)
        .await
        .expect_err("the forged hash cannot hide a prefix breach");
    assert!(error.is_integrity_breach(), "{error}");
    assert_eq!(walked.from, None);
    assert_eq!(walked.segments, 10);
}

#[tokio::test]
async fn recovery_verifies_only_the_bounded_suffix_and_latches_a_breach() {
    let w = world().await;
    let store = w.store();
    let mut db = w.writer().await;
    let mut journal = Journal::new();
    journal.segments(&mut db, &store, 5, true).await;
    let from = acknowledged(&mut db, &store).await;
    archive_checkpoint(&w, key(5), from.expect("archived head").hash).await;
    journal.segments(&mut db, &store, 5, true).await;
    let admin = connect(&w.admin_url).await;
    admin
        .batch_execute(
            "UPDATE archive_walk SET through = s.last, through_generation = s.generation, \
         through_hash = s.end_hash FROM segment s WHERE s.last = 20",
        )
        .await
        .expect("tamper with the cache to skip the whole suffix");
    w.other_version(key(2), None).await;
    let reader = reader(&w).await;
    let bound = 5 * PER_SEGMENT;
    let refused = fbx_io::restore::verify(&mut db, &reader, &store, trusted_now(), bound - 1)
        .await
        .expect_err("the suffix is beyond the record bound");
    assert!(refused.to_string().contains("bound"), "{refused}");
    let verified = fbx_io::restore::verify(&mut db, &reader, &store, trusted_now(), bound)
        .await
        .expect("only segments after the checkpoint are verified");
    assert_eq!(verified.from, from);
    assert_eq!(
        verified.head,
        db.tail().await.expect("head").expect("nonempty")
    );
    assert_eq!(verified.segments, 5);
    w.other_version(key(7), None).await;
    let refused = fbx_io::restore::verify(&mut db, &reader, &store, trusted_now(), bound)
        .await
        .expect_err("a breach in the suffix blocks recovery");
    assert!(refused.is_integrity_breach(), "{refused}");
    assert_eq!(
        db.walk_mark()
            .await
            .expect("mark")
            .breach
            .expect("latched")
            .key,
        key(7)
    );
    let refused = Archiver::reconcile(&mut db, &store, trusted_now())
        .await
        .expect_err("the latched breach blocks startup");
    assert!(refused.is_integrity_breach(), "{refused}");
}

#[tokio::test]
async fn catch_up_rebuilds_an_empty_journal_from_the_archive_alone() {
    let w = world().await;
    let store = w.store();
    let mut old = w.writer().await;
    Journal::new().segments(&mut old, &store, 5, true).await;
    let fresh = world_with(Some(w.bucket.clone())).await;
    let mut db = fresh.writer().await;
    let refused = fbx_io::restore::catch_up(&mut db, &store, None).await;
    assert!(
        refused.is_err(),
        "an empty journal needs the generation named"
    );
    let added = fbx_io::restore::catch_up(&mut db, &store, Some(G1))
        .await
        .expect("rebuild");
    assert_eq!(added, (1..=5).map(key).collect::<Vec<_>>());
    assert_eq!(
        db.tail().await.expect("tail"),
        old.tail().await.expect("tail")
    );
    let (_, result, _, _) = traced_reconcile(db, &store).await;
    assert_eq!(acknowledged_seq(&result.expect("rebuilt")), Some(end_of(5)));
}

#[tokio::test]
async fn catch_up_refuses_an_archived_object_that_is_not_the_next_segment_and_appends_nothing() {
    let w = world().await;
    let store = w.store();
    let mut db = w.writer().await;
    Journal::new().segments(&mut db, &store, 10, true).await;
    w.other_version(key(11), None).await;
    let error = fbx_io::restore::catch_up(&mut db, &store, None)
        .await
        .expect_err("the object at the next key is not a segment of this chain");
    assert!(error.to_string().contains(&key(11).to_string()), "{error}");
    assert_eq!(
        db.tail().await.expect("tail").map(|c| c.position.seq()),
        Some(end_of(10)),
        "nothing was appended"
    );
}
