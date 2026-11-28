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
use fbx_io::{Archiver, IoError, JournalDb, SegmentStore, install};
use fbx_journal::{Body, Chain, Checkpoint, Generation, Record, SegmentKey, UtcMicros};
use fbx_test_db::Dropped;
use rand::Rng;
use tokio_postgres::{Client, NoTls};

const G1: Generation = Generation::new(0x5a0e_7c21_93b4_4d18_8e6f_0a2b_3c4d_5e6f);
const T0: u64 = 1_793_836_800_000_000;
const PER_SEGMENT: u64 = 2;
const LEASE: Duration = Duration::from_secs(30);
const RENEW_EVERY: u64 = 200;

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
    let bucket = locked_bucket(&s3).await;
    World {
        writer_url: format!("{scheme}://{role}:{password}@{host}"),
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

    async fn same_bytes_in_governance(&self, db: &JournalDb, key: SegmentKey) {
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
}

impl Journal {
    const fn new() -> Self {
        Self {
            chain: None,
            records: 0,
        }
    }

    fn next(&mut self) -> Record {
        let at = UtcMicros::new(T0 + self.records * 1_000);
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
    let result = Archiver::reconcile(&mut db, &store).await;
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
    w.same_bytes_in_governance(&db, key(10)).await;
    let (_, result, events, _) = traced_reconcile(db, &store).await;
    let error = result.expect_err("the same bytes under a governance lock");
    assert!(error.is_integrity_breach(), "{error}");
    assert!(count(&events, Op::BucketGet) <= 2, "{events:?}");
}
