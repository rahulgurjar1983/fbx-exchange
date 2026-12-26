#![doc = "Segments in a write-once bucket (spec 1 Records 3, archive protocol), against `PostgreSQL` 17 and `MinIO` with Object Lock."]

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aws_sdk_s3::Client as S3;
use aws_sdk_s3::config::{BehaviorVersion, Credentials, Region};
use aws_sdk_s3::primitives::ByteStream;
use aws_sdk_s3::types::{
    ChecksumMode, DefaultRetention, ObjectLockConfiguration, ObjectLockEnabled,
    ObjectLockRetentionMode, ObjectLockRule,
};
use fbx_core::AccountId;
use fbx_io::trace::{Off, Trace};
use fbx_io::{
    Archiver, DefinitionFault, JournalBounds, JournalDb, Put, RebuildGate, RebuildPlant,
    SegmentStore, install,
};
use fbx_journal::{
    Body, Chain, Checkpoint, Generation, Record, RecordFormat, Segment, SegmentKey, UtcMicros, walk,
};
use fbx_test_db::Dropped;
use rand::Rng;
use sha2::Digest;
use tokio::time::Instant;
use tokio_postgres::{Client, NoTls};

const G1: Generation = Generation::new(0x6f1c_3e2a_9b8d_4f7e_0a1b_2c3d_4e5f_6071);
const T0: u64 = 1_793_836_800_000_000;
const FIRST_TRY: u64 = 1_794_009_600_000_000;
const LATER_TRY: u64 = 1_794_096_000_000_000;
const SHORT: Duration = Duration::from_secs(5);
const PAST_SHORT: Duration = Duration::from_millis(5500);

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
    admin_url: String,
    writer_url: String,
    s3: S3,
    bucket: String,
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
    let writer_url = format!("{scheme}://{role}:{password}@{host}");
    World {
        admin_url,
        writer_url,
        s3,
        bucket,
        _database: database,
    }
}

impl World {
    fn store(&self) -> SegmentStore {
        SegmentStore::new(self.s3.clone(), &self.bucket)
    }

    async fn writer(&self, holder: &str, ttl: Duration) -> JournalDb {
        JournalDb::connect(&self.writer_url, holder, ttl)
            .await
            .expect("the lease is free")
    }
}

fn records(n: u64) -> Vec<Record> {
    let (mut chain, launch) = Chain::launch(G1, UtcMicros::new(T0), 1).expect("launch");
    let mut out = vec![launch];
    for i in 1..n {
        out.push(
            chain
                .append(
                    UtcMicros::new(T0 + i * 1000),
                    Some(AccountId::new(u128::from(i % 3))),
                    Body::ClockSample {
                        offset_ns: 0,
                        error_ns: i,
                    },
                )
                .expect("append"),
        );
    }
    out
}

fn head(records: &[Record]) -> Checkpoint {
    let last = records.last().expect("a record");
    Checkpoint::new(last.position, last.hash().expect("hash"))
}

fn trusted_now() -> UtcMicros {
    UtcMicros::new(
        u64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("after 1970")
                .as_micros(),
        )
        .expect("a time in range"),
    )
}

#[tokio::test]
async fn a_segment_is_created_once_with_its_sha256_checksum() {
    let w = world().await;
    let store = w.store();
    let segment = Segment::cut(&records(10)).expect("cut");
    assert_eq!(store.put(&segment).await.expect("put"), Put::Created);
    let object =
        w.s3.head_object()
            .bucket(&w.bucket)
            .key(segment.key().to_string())
            .checksum_mode(ChecksumMode::Enabled)
            .send()
            .await
            .expect("head");
    assert!(
        object.checksum_sha256().is_some(),
        "S3 checked the upload's SHA-256"
    );
    assert_eq!(store.put(&segment).await.expect("again"), Put::AlreadyThere);
    assert_eq!(
        store.get(segment.key()).await.expect("get").as_deref(),
        Some(segment.bytes())
    );
}

#[tokio::test]
async fn a_segment_and_snapshot_have_explicit_seven_year_compliance_retention() {
    let w = world().await;
    let store = w.store();
    let segment = Segment::cut(&records(10)).expect("cut");
    let position = head(&records(10)).position;
    let earliest = T0
        .checked_add(9_000)
        .expect("last record time")
        .checked_div(1_000_000)
        .expect("seconds")
        .checked_add(fbx_budget::RECORD_RETENTION.as_secs())
        .expect("retention deadline");
    store.put(&segment).await.expect("segment");
    store
        .put_snapshot(
            position,
            b"snapshot",
            records(10).last().expect("last record").time,
        )
        .await
        .expect("snapshot");
    for key in [
        segment.key().to_string(),
        format!(
            "snapshots/{:032x}/{:020}",
            position.generation().get(),
            position.seq()
        ),
    ] {
        let retention =
            w.s3.get_object_retention()
                .bucket(&w.bucket)
                .key(key)
                .send()
                .await
                .expect("retention");
        let retention = retention.retention().expect("object retention");
        assert_eq!(retention.mode(), Some(&ObjectLockRetentionMode::Compliance));
        let until = retention.retain_until_date().expect("deadline").secs();
        assert!(u64::try_from(until).expect("positive deadline") >= earliest);
    }
}

#[tokio::test]
async fn a_snapshot_retry_accepts_identical_bytes_and_refuses_different_bytes() {
    let w = world().await;
    let position = head(&records(10)).position;
    let last = records(10).last().expect("last record").time;
    assert_eq!(
        w.store()
            .put_snapshot(position, b"snapshot", last)
            .await
            .expect("create"),
        Put::Created
    );
    assert_eq!(
        w.store()
            .put_snapshot(position, b"snapshot", last)
            .await
            .expect("retry"),
        Put::AlreadyThere
    );
    assert!(
        w.store()
            .put_snapshot(position, b"different", last)
            .await
            .expect_err("different")
            .is_integrity_breach()
    );
}

#[tokio::test]
async fn a_retried_compressed_put_that_finds_its_own_bytes_is_accepted_and_other_bytes_are_a_breach()
 {
    let w = world().await;
    let position = head(&records(10)).position;
    let last = records(10).last().expect("last record").time;
    let earliest = last
        .get()
        .checked_div(1_000_000)
        .expect("seconds")
        .checked_add(fbx_budget::RECORD_RETENTION.as_secs())
        .expect("retention deadline");
    assert_eq!(
        w.store()
            .put_compressed_snapshot(position, b"compressed", last)
            .await
            .expect("create"),
        Put::Created
    );
    assert_eq!(
        w.store()
            .put_compressed_snapshot(position, b"compressed", last)
            .await
            .expect("retry"),
        Put::AlreadyThere
    );
    assert!(
        w.store()
            .put_compressed_snapshot(position, b"different", last)
            .await
            .expect_err("different")
            .is_integrity_breach()
    );
    let key = format!(
        "snapshots/{:032x}/{:020}.z",
        position.generation().get(),
        position.seq()
    );
    let retention =
        w.s3.get_object_retention()
            .bucket(&w.bucket)
            .key(&key)
            .send()
            .await
            .expect("the object is at the compressed key");
    let retention = retention.retention().expect("object retention");
    assert_eq!(retention.mode(), Some(&ObjectLockRetentionMode::Compliance));
    let until = retention.retain_until_date().expect("deadline").secs();
    assert!(u64::try_from(until).expect("positive deadline") >= earliest);
    assert_eq!(
        w.store().compressed_snapshot(position).await.expect("get"),
        Some(b"compressed".to_vec())
    );
    assert_eq!(
        w.store().snapshot(position).await.expect("get"),
        None,
        "the old key holds nothing"
    );
}

#[test]
fn a_store_reads_each_snapshot_key_within_its_budget() {
    let s3 = S3::from_conf(
        aws_sdk_s3::Config::builder()
            .behavior_version(BehaviorVersion::latest())
            .region(Region::new("us-east-1"))
            .build(),
    );
    assert_eq!(
        SegmentStore::new(s3, "b").snapshot_read_bounds(),
        (
            fbx_budget::SNAPSHOT_BYTES_MAX,
            fbx_budget::SNAPSHOT_COMPRESSED_BYTES_MAX
        )
    );
}

#[tokio::test]
async fn a_snapshot_read_past_its_bound_is_refused_by_name_and_one_at_it_is_read() {
    let w = world().await;
    let [plain, compressed] = [10, 11].map(|n| head(&records(n)).position);
    let last = records(10).last().expect("last record").time;
    let store = w.store().with_snapshot_read_bounds(16, 8);
    store
        .put_snapshot(plain, &[7; 17], last)
        .await
        .expect("plain");
    store
        .put_compressed_snapshot(compressed, &[7; 9], last)
        .await
        .expect("compressed");
    let past = store.snapshot(plain).await.expect_err("17 bytes past 16");
    assert!(past.is_past_read_bound(), "{past}");
    assert!(
        past.to_string().contains(&format!(
            "snapshots/{:032x}/{:020}",
            plain.generation().get(),
            plain.seq()
        )) && past.to_string().contains("16 bytes"),
        "{past}"
    );
    let past = store
        .compressed_snapshot(compressed)
        .await
        .expect_err("9 bytes past 8");
    assert!(past.is_past_read_bound(), "{past}");
    assert!(
        past.to_string().contains(".z") && past.to_string().contains("8 bytes"),
        "{past}"
    );
    let at = w.store().with_snapshot_read_bounds(17, 9);
    assert_eq!(
        at.snapshot(plain).await.expect("17 at 17"),
        Some(vec![7; 17])
    );
    assert_eq!(
        at.compressed_snapshot(compressed).await.expect("9 at 9"),
        Some(vec![7; 9])
    );
}

#[tokio::test]
async fn a_snapshot_put_that_meets_an_object_past_the_read_bound_is_refused_unread() {
    let w = world().await;
    let [plain, compressed] = [10, 11].map(|n| head(&records(n)).position);
    let last = records(10).last().expect("last record").time;
    for (key, size) in [
        (
            format!(
                "snapshots/{:032x}/{:020}",
                plain.generation().get(),
                plain.seq()
            ),
            17,
        ),
        (
            format!(
                "snapshots/{:032x}/{:020}.z",
                compressed.generation().get(),
                compressed.seq()
            ),
            9,
        ),
    ] {
        w.s3.put_object()
            .bucket(&w.bucket)
            .key(&key)
            .body(ByteStream::from(vec![7_u8; size]))
            .send()
            .await
            .expect("an object already at the key");
    }
    let store = w.store().with_snapshot_read_bounds(16, 8);
    let past = store
        .put_snapshot(plain, &[1; 5], last)
        .await
        .expect_err("the held object is past the plain bound");
    assert!(
        past.is_past_read_bound() && !past.is_integrity_breach(),
        "{past}"
    );
    assert!(past.to_string().contains("16 bytes"), "{past}");
    let past = store
        .put_compressed_snapshot(compressed, &[1; 5], last)
        .await
        .expect_err("the held object is past the compressed bound");
    assert!(
        past.is_past_read_bound() && !past.is_integrity_breach(),
        "{past}"
    );
    assert!(
        past.to_string().contains("8 bytes") && past.to_string().contains(".z"),
        "{past}"
    );
    let within = w.store().with_snapshot_read_bounds(17, 9);
    assert!(
        within
            .put_snapshot(plain, &[1; 5], last)
            .await
            .expect_err("other bytes within the bound")
            .is_integrity_breach()
    );
}

#[tokio::test]
async fn the_bucket_lists_each_snapshot_position_once_whichever_keys_hold_it() {
    let w = world().await;
    let store = w.store();
    let [plain, compressed, both] = [10, 11, 12].map(|n| head(&records(n)).position);
    let last = records(10).last().expect("last record").time;
    store
        .put_snapshot(plain, b"plain", last)
        .await
        .expect("plain");
    store
        .put_compressed_snapshot(compressed, b"compressed", last)
        .await
        .expect("compressed");
    store
        .put_snapshot(both, b"plain", last)
        .await
        .expect("both, plain");
    store
        .put_compressed_snapshot(both, b"compressed", last)
        .await
        .expect("both, compressed");
    assert_eq!(
        store.snapshots().await.expect("list"),
        vec![plain, compressed, both]
    );
}

#[tokio::test]
async fn a_put_long_after_its_last_record_locks_from_the_put() {
    let w = world().await;
    let store = w.store();
    let records = records(10);
    let segment = Segment::cut(&records).expect("cut");
    let position = head(&records).position;
    let last = records.last().expect("last record").time;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("a clock after the epoch")
        .as_secs();
    let last_secs = last.get().checked_div(1_000_000).expect("seconds");
    assert!(
        now > last_secs
            .checked_add(fbx_budget::RETENTION_DAY.as_secs())
            .expect("a day later"),
        "the last record is over a day old"
    );
    let earliest = now
        .checked_add(fbx_budget::RECORD_RETENTION.as_secs())
        .expect("retention deadline");
    assert_eq!(store.put(&segment).await.expect("segment"), Put::Created);
    assert_eq!(
        store
            .put_snapshot(position, b"snapshot", last)
            .await
            .expect("snapshot"),
        Put::Created
    );
    for key in [
        segment.key().to_string(),
        format!(
            "snapshots/{:032x}/{:020}",
            position.generation().get(),
            position.seq()
        ),
    ] {
        let retention =
            w.s3.get_object_retention()
                .bucket(&w.bucket)
                .key(&key)
                .send()
                .await
                .expect("retention");
        let retention = retention.retention().expect("object retention");
        assert_eq!(retention.mode(), Some(&ObjectLockRetentionMode::Compliance));
        let until = retention.retain_until_date().expect("deadline").secs();
        assert!(
            u64::try_from(until).expect("positive deadline") >= earliest,
            "{key} is locked until {until}, before the put plus RECORD_RETENTION ({earliest})"
        );
    }
}

#[tokio::test]
async fn a_store_with_a_shorter_retention_locks_each_put_for_it_and_confirms_its_own_objects() {
    let w = world().await;
    let store = w.store().with_retention(fbx_budget::RETENTION_DAY);
    let records = records(10);
    let segment = Segment::cut(&records).expect("cut");
    let position = head(&records).position;
    let last = records.last().expect("last record").time;
    let now = || {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("a clock after the epoch")
            .as_secs()
    };
    let before = now();
    assert_eq!(store.put(&segment).await.expect("segment"), Put::Created);
    assert_eq!(
        store
            .put_snapshot(position, b"snapshot", last)
            .await
            .expect("snapshot"),
        Put::Created
    );
    let after = now();
    let day = fbx_budget::RETENTION_DAY.as_secs();
    for key in [
        segment.key().to_string(),
        format!(
            "snapshots/{:032x}/{:020}",
            position.generation().get(),
            position.seq()
        ),
    ] {
        let retention =
            w.s3.get_object_retention()
                .bucket(&w.bucket)
                .key(&key)
                .send()
                .await
                .expect("retention");
        let retention = retention.retention().expect("object retention");
        assert_eq!(retention.mode(), Some(&ObjectLockRetentionMode::Compliance));
        let until = u64::try_from(retention.retain_until_date().expect("deadline").secs())
            .expect("positive deadline");
        assert!(
            until >= before + day && until <= after + day + 1,
            "{key} is locked until {until}, not a day after its put ({before}..{after})"
        );
    }
    assert_eq!(store.put(&segment).await.expect("retry"), Put::AlreadyThere);
    assert_eq!(
        store
            .put_snapshot(position, b"snapshot", last)
            .await
            .expect("retry"),
        Put::AlreadyThere
    );
    assert!(
        w.store()
            .put(&segment)
            .await
            .expect_err("the rule's store")
            .is_integrity_breach(),
        "a store on RECORD_RETENTION accepted a one-day lock"
    );
}

#[tokio::test]
async fn a_retry_with_a_later_clock_finds_the_identical_object() {
    let w = world().await;
    let records = records(10);
    let segment = Segment::cut(&records).expect("cut");
    let position = head(&records).position;
    let last = records.last().expect("last record").time;
    let first = w.store().with_clock(|| UtcMicros::new(FIRST_TRY));
    let later = w.store().with_clock(|| UtcMicros::new(LATER_TRY));
    assert_eq!(first.put(&segment).await.expect("create"), Put::Created);
    assert_eq!(later.put(&segment).await.expect("retry"), Put::AlreadyThere);
    assert_eq!(
        first
            .put_snapshot(position, b"snapshot", last)
            .await
            .expect("create"),
        Put::Created
    );
    assert_eq!(
        later
            .put_snapshot(position, b"snapshot", last)
            .await
            .expect("retry"),
        Put::AlreadyThere
    );
}

#[tokio::test]
async fn an_incorrect_checksum_is_rejected() {
    let w = world().await;
    let result =
        w.s3.put_object()
            .bucket(&w.bucket)
            .key("bad-checksum")
            .checksum_sha256("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=")
            .body(ByteStream::from_static(b"different bytes"))
            .send()
            .await;
    result.expect_err("checksum mismatch");
}

#[tokio::test]
async fn identical_snapshot_with_weak_retention_is_an_integrity_breach() {
    let w = world().await;
    let position = head(&records(10)).position;
    let key = format!(
        "snapshots/{:032x}/{:020}",
        position.generation().get(),
        position.seq()
    );
    w.s3.put_object()
        .bucket(&w.bucket)
        .key(key)
        .body(ByteStream::from_static(b"snapshot"))
        .send()
        .await
        .expect("weak object");
    let error = w
        .store()
        .put_snapshot(
            position,
            b"snapshot",
            records(10).last().expect("last record").time,
        )
        .await
        .expect_err("weak retention");
    assert!(error.is_integrity_breach(), "{error}");
}

#[tokio::test]
async fn identical_segment_with_weak_retention_is_an_integrity_breach() {
    let w = world().await;
    let segment = Segment::cut(&records(10)).expect("cut");
    w.s3.put_object()
        .bucket(&w.bucket)
        .key(segment.key().to_string())
        .body(ByteStream::from(segment.bytes().to_vec()))
        .send()
        .await
        .expect("weak object");
    let error = w.store().put(&segment).await.expect_err("weak retention");
    assert!(error.is_integrity_breach(), "{error}");
}

#[tokio::test]
async fn different_bytes_under_a_taken_key_are_an_integrity_breach() {
    let w = world().await;
    let store = w.store();
    let ours = Segment::cut(&records(10)).expect("cut");
    let (mut other, launch) = Chain::launch(G1, UtcMicros::new(T0 + 1), 1).expect("launch");
    let mut forged = vec![launch];
    for i in 1..10 {
        forged.push(
            other
                .append(
                    UtcMicros::new(T0 + i),
                    None,
                    Body::ClockSample {
                        offset_ns: 1,
                        error_ns: i,
                    },
                )
                .expect("append"),
        );
    }
    let theirs = Segment::cut(&forged).expect("cut");
    assert_eq!(ours.key(), theirs.key());
    store.put(&theirs).await.expect("first object");
    let err = store.put(&ours).await.expect_err("a fork");
    assert!(err.is_integrity_breach(), "{err}");
}

#[tokio::test]
async fn a_locked_segment_cannot_be_deleted() {
    let w = world().await;
    let segment = Segment::cut(&records(10)).expect("cut");
    w.store().put(&segment).await.expect("put");
    let versions =
        w.s3.list_object_versions()
            .bucket(&w.bucket)
            .send()
            .await
            .expect("versions");
    let version = versions.versions()[0]
        .version_id()
        .expect("a version id")
        .to_owned();
    w.s3.delete_object()
        .bucket(&w.bucket)
        .key(segment.key().to_string())
        .version_id(version)
        .send()
        .await
        .expect_err("compliance mode refuses the delete");
}

#[tokio::test]
async fn the_acknowledged_records_are_the_unbroken_run_in_the_bucket() {
    let w = world().await;
    let r = records(25);
    let mut db = w.writer("a", Duration::from_secs(30)).await;
    let store = w.store();
    let mut archiver = Archiver::reconcile(&mut db, &store, trusted_now())
        .await
        .expect("reconcile");
    assert_eq!(archiver.acknowledged(), None);
    db.append(&r[..10]).await.expect("append");
    assert_eq!(
        archiver.step(&mut db, &store).await.expect("step"),
        Some(head(&r[..10]))
    );
    db.append(&r[10..]).await.expect("append");
    assert_eq!(
        archiver.step(&mut db, &store).await.expect("step"),
        Some(head(&r))
    );
    assert_eq!(
        archiver.step(&mut db, &store).await.expect("idle step"),
        Some(head(&r)),
        "nothing new, nothing defined"
    );
    let bucket = store.list().await.expect("list");
    let walked = walk(&bucket, Checkpoint::before_launch(G1), None);
    assert_eq!(walked.records, r);
    assert_eq!(walked.end, head(&r));
    assert_eq!(db.segments().await.expect("segments").len(), 2);
}

#[tokio::test]
async fn a_crash_between_defining_and_uploading_loses_nothing_and_forks_nothing() {
    let w = world().await;
    let r = records(20);
    let store = w.store();
    let mut a = w.writer("a", SHORT).await;
    let mut archiver = Archiver::reconcile(&mut a, &store, trusted_now())
        .await
        .expect("reconcile");
    a.append(&r[..10]).await.expect("append");
    archiver
        .step(&mut a, &store)
        .await
        .expect("first segment archived");
    a.append(&r[10..]).await.expect("append");
    a.renew()
        .await
        .expect("the lease runs a full term from here");
    let defined = a
        .define_segment(11, 20)
        .await
        .expect("defined, then the writer dies");
    #[expect(
        clippy::disallowed_methods,
        reason = "lets the dead writer's 5 s lease lapse in real time before writer b takes over"
    )]
    tokio::time::sleep(PAST_SHORT).await;
    let mut b = w.writer("b", Duration::from_secs(30)).await;
    let mut taken = Archiver::reconcile(&mut b, &store, trusted_now())
        .await
        .expect("reconcile");
    assert_eq!(taken.acknowledged(), Some(head(&r[..10])));
    assert_eq!(
        taken.step(&mut b, &store).await.expect("step"),
        Some(head(&r))
    );
    assert_eq!(
        store.get(defined.key()).await.expect("get").as_deref(),
        Some(defined.bytes()),
        "the new writer uploads exactly the old writer's segment"
    );
    assert_eq!(store.put(&defined).await.expect("again"), Put::AlreadyThere);
    assert_eq!(
        walk(
            &store.list().await.expect("list"),
            Checkpoint::before_launch(G1),
            None
        )
        .records,
        r
    );
}

#[tokio::test]
async fn reconcile_refuses_matching_segment_with_weak_retention() {
    let w = world().await;
    let records = records(10);
    let mut db = w.writer("a", Duration::from_secs(30)).await;
    db.append(&records).await.expect("append");
    let segment = db.define_segment(1, 10).await.expect("defined");
    w.s3.put_object()
        .bucket(&w.bucket)
        .key(segment.key().to_string())
        .body(ByteStream::from(segment.bytes().to_vec()))
        .send()
        .await
        .expect("weak object");
    let error = Archiver::reconcile(&mut db, &w.store(), trusted_now())
        .await
        .expect_err("weak retention");
    assert!(error.is_integrity_breach(), "{error}");
}

#[tokio::test]
async fn reconcile_refuses_a_bucket_whose_object_differs_from_its_defined_segment() {
    let w = world().await;
    let r = records(10);
    let store = w.store();
    let mut a = w.writer("a", Duration::from_secs(30)).await;
    a.append(&r).await.expect("append");
    let defined = a.define_segment(1, 10).await.expect("defined");
    w.s3.put_object()
        .bucket(&w.bucket)
        .key(defined.key().to_string())
        .body(ByteStream::from_static(b"not the segment\n"))
        .send()
        .await
        .expect("a stray object at the segment's key");
    let err = Archiver::reconcile(&mut a, &store, trusted_now())
        .await
        .expect_err("the bucket's object is not the defined segment");
    assert!(err.is_integrity_breach(), "{err}");
}

#[tokio::test]
async fn a_backlog_across_a_recovery_is_archived_one_generation_per_segment() {
    let w = world().await;
    let g1 = records(10);
    let g2_id = Generation::new(0xc0ff_ee00_1122_3344_5566_7788_99aa_bbcc);
    let (mut chain, recovery) = Chain::recover(
        g2_id,
        head(&g1),
        RecordFormat::One,
        vec![],
        UtcMicros::new(T0 + 9_000_000),
        None,
    )
    .expect("recover");
    let mut g2 = vec![recovery];
    for i in 1..5 {
        g2.push(
            chain
                .append(
                    UtcMicros::new(T0 + 9_000_000 + i),
                    None,
                    Body::ClockSample {
                        offset_ns: 0,
                        error_ns: i,
                    },
                )
                .expect("append"),
        );
    }
    let store = w.store();
    let mut db = w.writer("a", Duration::from_secs(30)).await;
    let mut archiver = Archiver::reconcile(&mut db, &store, trusted_now())
        .await
        .expect("reconcile");
    db.append(&g1).await.expect("append");
    db.append(&g2)
        .await
        .expect("a recovery continues the journal");
    assert_eq!(
        archiver.step(&mut db, &store).await.expect("step"),
        Some(head(&g2))
    );
    assert_eq!(
        db.segments().await.expect("segments"),
        vec![SegmentKey::new(G1, 1), SegmentKey::new(g2_id, 11)]
    );
    let mut all = g1.clone();
    all.extend(g2);
    assert_eq!(
        walk(
            &store.list().await.expect("list"),
            Checkpoint::before_launch(G1),
            None
        )
        .records,
        all
    );
}

#[tokio::test]
async fn definition_timeout_with_new_appends_makes_bounded_progress() {
    let w = world().await;
    let store = w.store();
    let first = records(20);
    let mut db = w.writer("a", Duration::from_secs(30)).await;
    db.append(&first[..10]).await.expect("append");
    let mut archiver = Archiver::reconcile(&mut db, &store, trusted_now())
        .await
        .expect("reconcile");
    db.fail_next_definition_for_test(DefinitionFault::BeforeCommitAfterAppending(
        first[10..].to_vec(),
    ));
    assert_eq!(
        archiver
            .step(&mut db, &store)
            .await
            .expect("bounded progress"),
        Some(head(&first[..10])),
        "the retry defines the range chosen before the appends arrived"
    );
    assert_eq!(
        db.last_defined().await.expect("last defined"),
        10,
        "the retry selects no new end from the advancing head"
    );
    assert_eq!(
        walk(
            &store.list().await.expect("list"),
            Checkpoint::before_launch(G1),
            None
        )
        .records,
        first[..10].to_vec()
    );
    assert_eq!(
        archiver.step(&mut db, &store).await.expect("step"),
        Some(head(&first)),
        "the next step acknowledges the records appended during the timeout"
    );
    assert_eq!(
        walk(
            &store.list().await.expect("list"),
            Checkpoint::before_launch(G1),
            None
        )
        .records,
        first
    );
}

#[tokio::test]
async fn a_lost_definition_whose_read_back_fails_keeps_its_range_for_the_next_step() {
    let w = world().await;
    let store = w.store();
    let r = records(30);
    let mut db = w.writer("a", Duration::from_secs(30)).await;
    db.append(&r[..10]).await.expect("append");
    let mut archiver = Archiver::reconcile(&mut db, &store, trusted_now())
        .await
        .expect("reconcile");
    assert_eq!(
        archiver.step(&mut db, &store).await.expect("step"),
        Some(head(&r[..10])),
        "the session defines its first segment"
    );
    db.append(&r[10..20]).await.expect("append");
    db.fail_next_definition_for_test(DefinitionFault::BeforeCommitAfterAppending(
        r[20..].to_vec(),
    ));
    db.delay_next_read_back_for_test(fbx_budget::SEGMENT_READ_BOUND, Duration::ZERO);
    let failed = archiver
        .step(&mut db, &store)
        .await
        .expect_err("the read-back after the lost reply fails");
    assert!(failed.is_storage(), "{failed}");
    assert_eq!(
        db.last_defined().await.expect("last defined"),
        10,
        "the lost definition left no row"
    );
    assert_eq!(
        archiver.step(&mut db, &store).await.expect("step"),
        Some(head(&r)),
        "the next step acknowledges every record"
    );
    assert_eq!(
        db.segment_row(11)
            .await
            .expect("the row")
            .map(|(_, last)| last),
        Some(20),
        "the next step defines the range it had tried, not a larger one from the advanced head"
    );
}

async fn a_saved_range(w: &World, store: &SegmentStore) -> (JournalDb, Archiver, Vec<Record>) {
    let r = records(30);
    let mut db = w.writer("a", Duration::from_secs(30)).await;
    db.append(&r[..10]).await.expect("append");
    let mut archiver = Archiver::reconcile(&mut db, store, trusted_now())
        .await
        .expect("reconcile");
    archiver.step(&mut db, store).await.expect("step");
    db.append(&r[10..20]).await.expect("append");
    db.fail_next_definition_for_test(DefinitionFault::BeforeCommitAfterAppending(
        r[20..].to_vec(),
    ));
    db.delay_next_read_back_for_test(fbx_budget::SEGMENT_READ_BOUND, Duration::ZERO);
    archiver
        .step(&mut db, store)
        .await
        .expect_err("the read-back after the lost reply fails, so the range 11 to 20 is saved");
    (db, archiver, r)
}

async fn the_saved_range_is_defined(
    db: &mut JournalDb,
    archiver: &mut Archiver,
    store: &SegmentStore,
    r: &[Record],
) {
    assert_eq!(
        archiver.step(db, store).await.expect("step"),
        Some(head(r)),
        "a later step acknowledges every record"
    );
    assert_eq!(
        db.segment_row(11)
            .await
            .expect("the row")
            .map(|(_, last)| last),
        Some(20),
        "the saved range is defined, not a larger one from the advanced head"
    );
}

#[tokio::test]
async fn a_step_whose_definition_fails_after_its_note_keeps_the_saved_range() {
    let w = world().await;
    let store = w.store();
    let (mut db, mut archiver, r) = a_saved_range(&w, &store).await;
    db.fail_next_definition_for_test(DefinitionFault::StopAfterNote);
    archiver
        .step(&mut db, &store)
        .await
        .expect_err("the definition after the note fails");
    the_saved_range_is_defined(&mut db, &mut archiver, &store, &r).await;
}

#[tokio::test]
async fn a_step_cancelled_during_its_note_keeps_the_saved_range() {
    let w = world().await;
    let store = w.store();
    let (mut db, mut archiver, r) = a_saved_range(&w, &store).await;
    let admin = connect(&w.admin_url).await;
    admin
        .batch_execute("BEGIN; LOCK TABLE public.definition_attempt IN ACCESS EXCLUSIVE MODE")
        .await
        .expect("hold the note's row");
    let cancelled = tokio::time::timeout(
        fbx_budget::STATEMENT_BOUND / 5,
        archiver.step(&mut db, &store),
    )
    .await;
    assert!(
        cancelled.is_err(),
        "the caller drops the step while its note waits"
    );
    admin.batch_execute("COMMIT").await.expect("commit");
    the_saved_range_is_defined(&mut db, &mut archiver, &store, &r).await;
}

#[tokio::test]
async fn repeated_definition_timeouts_halve_the_range_and_make_bounded_progress() {
    let w = world().await;
    let store = w.store();
    let r = records(20);
    let mut db = w.writer("a", Duration::from_secs(30)).await;
    db.append(&r).await.expect("append");
    let mut archiver = Archiver::reconcile(&mut db, &store, trusted_now())
        .await
        .expect("reconcile");
    db.fail_next_definition_for_test(DefinitionFault::BeforeCommitFor(2));
    let mut stops = |_: &fbx_io::Built| true;
    let mut acked = |_: u64| {};
    let stopped = archiver
        .step_until(&mut db, &store, &mut stops, &mut acked)
        .await
        .expect("bounded progress")
        .expect("a segment");
    assert_eq!(
        stopped.last.seq(),
        10,
        "the range is retried once, then halved, before it commits"
    );
    assert_eq!(db.last_defined().await.expect("last defined"), 10);
    assert_eq!(
        archiver.step(&mut db, &store).await.expect("step"),
        Some(head(&r)),
        "the next step acknowledges the rest"
    );
    assert_eq!(
        walk(
            &store.list().await.expect("list"),
            Checkpoint::before_launch(G1),
            None
        )
        .records,
        r
    );
}

#[tokio::test]
async fn an_unseen_committed_definition_is_reused_after_the_retry_breaks_the_chain() {
    let w = world().await;
    let store = w.store();
    let r = records(20);
    let mut db = w.writer("a", Duration::from_secs(30)).await;
    db.append(&r).await.expect("append");
    let mut archiver = Archiver::reconcile(&mut db, &store, trusted_now())
        .await
        .expect("reconcile");
    db.fail_next_definition_for_test(DefinitionFault::AfterCommitUnseen);
    assert_eq!(
        archiver
            .step(&mut db, &store)
            .await
            .expect("the committed definition is reused"),
        Some(head(&r)),
        "the retry's chain break is answered from the committed row"
    );
    let defined = db.segment(1).await.expect("durable").expect("defined");
    assert_eq!(defined.last(), 20);
    assert_eq!(
        db.segments().await.expect("segments"),
        vec![SegmentKey::new(G1, 1)],
        "the committed range is not defined again"
    );
    assert_eq!(
        store.get(defined.key()).await.expect("get").as_deref(),
        Some(defined.bytes()),
        "the committed bytes are the ones put"
    );
}

#[tokio::test]
async fn lost_definition_reply_reuses_the_committed_segment() {
    let first = world().await;
    let first_store = first.store();
    let r = records(20);
    let mut db = first.writer("a", Duration::from_secs(30)).await;
    db.append(&r).await.expect("append");
    let mut archiver = Archiver::reconcile(&mut db, &first_store, trusted_now())
        .await
        .expect("reconcile");
    db.fail_next_definition_for_test(DefinitionFault::AfterCommit);
    assert_eq!(
        archiver
            .step(&mut db, &first_store)
            .await
            .expect("the committed definition is read back"),
        Some(head(&r)),
        "the step acknowledges what the lost reply committed"
    );
    let defined = db.segment(1).await.expect("durable").expect("defined");
    assert_eq!(defined.last(), 20);
    assert_eq!(
        db.segments().await.expect("segments"),
        vec![SegmentKey::new(G1, 1)],
        "the committed range is not defined again"
    );
    assert_eq!(
        first_store
            .get(defined.key())
            .await
            .expect("get")
            .as_deref(),
        Some(defined.bytes()),
        "the committed bytes are the ones put"
    );
    let second = world().await;
    let second_store = second.store();
    let later = records(21);
    let mut dying = second.writer("a", SHORT).await;
    dying.append(&r).await.expect("append");
    let committed = dying
        .define_segment(1, 20)
        .await
        .expect("the definition committed before the reply was lost");
    drop(dying);
    #[expect(
        clippy::disallowed_methods,
        reason = "lets the dead writer's 5 s lease lapse in real time before writer b takes over"
    )]
    tokio::time::sleep(PAST_SHORT).await;
    let mut restarted = second.writer("b", Duration::from_secs(30)).await;
    let mut archiver = Archiver::reconcile(&mut restarted, &second_store, trusted_now())
        .await
        .expect("reconcile");
    assert_eq!(
        archiver.acknowledged(),
        None,
        "the committed segment was never put"
    );
    assert_eq!(
        archiver
            .step(&mut restarted, &second_store)
            .await
            .expect("step"),
        Some(head(&r)),
        "the restarted archiver puts the committed segment"
    );
    assert_eq!(
        second_store
            .get(committed.key())
            .await
            .expect("get")
            .as_deref(),
        Some(committed.bytes())
    );
    restarted
        .append(&later[20..])
        .await
        .expect("a later seal continues the journal");
    restarted.fail_next_definition_for_test(DefinitionFault::AfterCommit);
    assert_eq!(
        archiver
            .step(&mut restarted, &second_store)
            .await
            .expect("the lost reply is read back, not redefined smaller"),
        Some(head(&later)),
        "the restarted archiver still reuses a commit whose reply was lost"
    );
    assert_eq!(
        second_store.list().await.expect("list").len(),
        2,
        "the committed ranges are put, not defined again"
    );
}

#[tokio::test]
async fn a_definition_timed_out_in_flight_reports_it_and_a_lease_expiry_restart_puts_the_later_records()
 {
    let w = world().await;
    let store = w.store();
    let r = records(20);
    let later = records(21);
    let bounds = JournalBounds {
        statement: Duration::from_millis(1_200),
        transaction: Duration::from_millis(800),
        ..JournalBounds::PRODUCTION
    };
    let mut db = JournalDb::connect_with(&w.writer_url, "a", SHORT, bounds)
        .await
        .expect("the lease is free");
    db.append(&r).await.expect("append");
    let epoch = db.epoch();
    let mut archiver = Archiver::reconcile(&mut db, &store, trusted_now())
        .await
        .expect("reconcile");
    let admin = connect(&w.admin_url).await;
    admin
        .batch_execute("BEGIN; LOCK TABLE public.segment IN SHARE MODE")
        .await
        .expect("hold the definition's insert");
    let append_url = w.writer_url.clone();
    let later_lines: Vec<String> = later[20..]
        .iter()
        .map(|r| r.to_line().expect("line"))
        .collect();
    let release = tokio::spawn(async move {
        #[expect(
            clippy::disallowed_methods,
            reason = "appends a seal before the definition's server bound, then holds the insert past it, as a loaded database would"
        )]
        tokio::time::sleep(Duration::from_millis(400)).await;
        let appending = connect(&append_url).await;
        appending
            .execute("SELECT fbx_append($1, $2)", &[&epoch, &later_lines])
            .await
            .expect("a later seal is appended while the definition is in flight");
        #[expect(
            clippy::disallowed_methods,
            reason = "holds the insert past the writer's server bound, as a loaded database would"
        )]
        tokio::time::sleep(Duration::from_millis(600)).await;
        admin.batch_execute("COMMIT").await.expect("commit");
    });
    let error = archiver
        .step(&mut db, &store)
        .await
        .expect_err("the definition times out while its insert waits");
    assert!(
        error.is_transaction_timeout(),
        "the session's own timeout is reported, not the dead connection's: {error}"
    );
    release.await.expect("the insert is released");
    let tail: i64 = connect(&w.admin_url)
        .await
        .query_one("SELECT max(seq) FROM journal", &[])
        .await
        .expect("the journal's tail")
        .get(0);
    assert_eq!(tail, 21, "the later seal was journaled during the fault");
    drop(db);
    #[expect(
        clippy::disallowed_methods,
        reason = "lets the dead session's 5 s lease lapse in real time before writer b takes over"
    )]
    tokio::time::sleep(PAST_SHORT).await;
    let mut restarted = w.writer("b", Duration::from_secs(30)).await;
    let mut archiver = Archiver::reconcile(&mut restarted, &store, trusted_now())
        .await
        .expect("reconcile");
    assert_eq!(archiver.acknowledged(), None);
    assert_eq!(
        archiver.step(&mut restarted, &store).await.expect("step"),
        Some(head(&later)),
        "the restarted archiver defines and puts the records the timeout left unclaimed"
    );
    assert_eq!(
        restarted.segments().await.expect("segments"),
        vec![SegmentKey::new(G1, 1), SegmentKey::new(G1, 11)],
        "the restart tries half of the range the ended session noted, then the rest, contiguous"
    );
    assert_eq!(
        walk(
            &store.list().await.expect("list"),
            Checkpoint::before_launch(G1),
            None
        )
        .records,
        later,
        "the backup verifier reads every affected record, the later seal included"
    );
}

#[tokio::test]
async fn a_range_that_always_outlasts_the_bound_shrinks_across_steps_until_a_prefix_commits() {
    let w = world().await;
    let store = w.store();
    let r = records(40);
    let mut db = w.writer("a", Duration::from_secs(30)).await;
    db.append(&r[..20]).await.expect("append");
    let mut archiver = Archiver::reconcile(&mut db, &store, trusted_now())
        .await
        .expect("reconcile");
    db.fail_next_definition_for_test(DefinitionFault::OutlastsTheBoundAbove(5));
    let mut appended = 20;
    for _ in 0..4 {
        match archiver.step(&mut db, &store).await {
            Ok(_) => {}
            Err(e) if e.is_storage() => {}
            Err(e) => panic!("each step either commits a prefix or reports the timeout: {e}"),
        }
        if archiver.acknowledged().is_some() {
            break;
        }
        assert_eq!(
            db.segments().await.expect("segments"),
            Vec::<SegmentKey>::new(),
            "a definition that outlasts the bound writes no row"
        );
        db.append(&r[appended..appended + 5])
            .await
            .expect("a seal arrives between steps");
        appended += 5;
    }
    assert!(
        appended > 20,
        "the first step used up its budget on the full range"
    );
    assert_eq!(
        archiver.acknowledged(),
        Some(head(&r[..5])),
        "a later step resumes from the smaller range, not the advancing head, and the prefix that \
         fits commits"
    );
    assert_eq!(
        db.segments().await.expect("segments"),
        vec![SegmentKey::new(G1, 1)]
    );
    assert_eq!(
        walk(
            &store.list().await.expect("list"),
            Checkpoint::before_launch(G1),
            None
        )
        .records,
        r[..5].to_vec(),
        "the backup verifier reads the committed prefix"
    );
}

#[tokio::test]
async fn a_range_the_server_always_ends_shrinks_across_restarts_until_a_prefix_commits() {
    let w = world().await;
    let store = w.store();
    let r = records(30);
    let bounds = JournalBounds {
        statement: Duration::from_millis(1_200),
        transaction: Duration::from_millis(800),
        ..JournalBounds::PRODUCTION
    };
    let admin = connect(&w.admin_url).await;
    let mut appended = 20;
    let mut acknowledged = None;
    let mut sessions = 0;
    while sessions < 6 && acknowledged.is_none() {
        let mut db = JournalDb::connect_with(&w.writer_url, &format!("w{sessions}"), SHORT, bounds)
            .await
            .expect("the dead session's lease has lapsed");
        if sessions == 0 {
            db.append(&r[..20]).await.expect("append");
        } else {
            db.append(&r[appended..=appended])
                .await
                .expect("a seal arrives after the restart");
            appended += 1;
        }
        sessions += 1;
        let mut archiver = Archiver::reconcile(&mut db, &store, trusted_now())
            .await
            .expect("reconcile");
        db.fail_next_definition_for_test(DefinitionFault::ServerEndsAbove(8));
        if let Err(e) = archiver.step(&mut db, &store).await {
            assert!(
                e.is_transaction_timeout(),
                "the server ends the session and the writer stops: {e}"
            );
        }
        acknowledged = archiver.acknowledged();
        if acknowledged.is_none() {
            let rows: i64 = admin
                .query_one("SELECT count(*) FROM segment", &[])
                .await
                .expect("segment rows")
                .get(0);
            assert_eq!(rows, 0, "a session the server ended defined nothing");
            drop(db);
            #[expect(
                clippy::disallowed_methods,
                reason = "lets the dead session's 5 s lease lapse in real time before the restart"
            )]
            tokio::time::sleep(PAST_SHORT).await;
        }
    }
    assert!(
        sessions > 1,
        "the first session's full range was ended by the server"
    );
    let done = acknowledged
        .expect("a later session commits a prefix that fits")
        .position
        .seq();
    assert!(
        (1..=8).contains(&done),
        "each restart tries at most half of the range the session before it tried, so the \
         prefix that commits fits: {done}"
    );
    assert_eq!(
        walk(
            &store.list().await.expect("list"),
            Checkpoint::before_launch(G1),
            None
        )
        .records,
        r[..usize::try_from(done).expect("index")].to_vec(),
        "the backup verifier reads the committed prefix"
    );
}

#[tokio::test]
async fn interrupted_notes_shrink_one_range_to_one_record_and_full_ranges_resume_after_it_commits()
{
    let w = world().await;
    let store = w.store();
    let r = records(20);
    let mut db = w.writer("a", Duration::from_secs(30)).await;
    db.append(&r).await.expect("append");
    db.release().await.expect("a clean stop");
    for session in 0..7 {
        let mut db = w
            .writer(&format!("i{session}"), Duration::from_secs(30))
            .await;
        let mut archiver = Archiver::reconcile(&mut db, &store, trusted_now())
            .await
            .expect("reconcile");
        db.fail_next_definition_for_test(DefinitionFault::StopAfterNote);
        archiver
            .step(&mut db, &store)
            .await
            .expect_err("the session stops between its note and its definition");
        assert_eq!(
            db.segments().await.expect("segments"),
            Vec::<SegmentKey>::new()
        );
        db.release().await.expect("a takeover follows");
    }
    let mut db = w.writer("z", Duration::from_secs(30)).await;
    assert_eq!(
        db.definition_attempt().await.expect("the noted attempt"),
        Some((1, 1)),
        "each interrupted session halved the range it inherited, down to one record"
    );
    let mut archiver = Archiver::reconcile(&mut db, &store, trusted_now())
        .await
        .expect("reconcile");
    assert_eq!(
        archiver.step(&mut db, &store).await.expect("step"),
        Some(head(&r))
    );
    assert_eq!(
        db.segments().await.expect("segments"),
        vec![SegmentKey::new(G1, 1), SegmentKey::new(G1, 2)],
        "one one-record segment commits, then the row no longer applies and the full range resumes"
    );
    assert_eq!(
        walk(
            &store.list().await.expect("list"),
            Checkpoint::before_launch(G1),
            None
        )
        .records,
        r,
        "the backup verifier reads every record across the short segment"
    );
}

async fn boundaries(restarting: bool) -> (Vec<SegmentKey>, Vec<Record>) {
    let w = world().await;
    let store = w.store();
    let r = records(20);
    let mut db = w.writer("s0", Duration::from_secs(30)).await;
    let mut archiver = Archiver::reconcile(&mut db, &store, trusted_now())
        .await
        .expect("reconcile");
    for batch in 0..4 {
        if restarting && batch > 0 {
            db.release().await.expect("a clean stop");
            db = w
                .writer(&format!("s{batch}"), Duration::from_secs(30))
                .await;
            archiver = Archiver::reconcile(&mut db, &store, trusted_now())
                .await
                .expect("reconcile");
        }
        db.append(&r[batch * 5..batch * 5 + 5])
            .await
            .expect("append");
        archiver.step(&mut db, &store).await.expect("step");
    }
    let records = walk(
        &store.list().await.expect("list"),
        Checkpoint::before_launch(G1),
        None,
    )
    .records;
    (db.segments().await.expect("segments"), records)
}

#[tokio::test]
async fn clean_restarts_leave_the_same_segment_boundaries_as_one_session() {
    let (once, once_records) = boundaries(false).await;
    let (restarted, restarted_records) = boundaries(true).await;
    assert_eq!(
        once,
        [1, 6, 11, 16]
            .map(|first| SegmentKey::new(G1, first))
            .to_vec()
    );
    assert_eq!(
        restarted, once,
        "a clean restart's noted range commits, so it never shortens the next session's range"
    );
    assert_eq!(restarted_records, once_records);
    assert_eq!(once_records, records(20));
}

const B: Duration = fbx_budget::STATEMENT_BOUND;

/// Opens its gate when dropped, so a failed assertion never leaves a planted rebuild blocked and
/// the runtime waiting for it at shutdown.
#[derive(Debug)]
struct Opens(RebuildGate);

impl Drop for Opens {
    fn drop(&mut self) {
        self.0.open();
    }
}

fn slow(plant: RebuildPlant) -> Vec<RebuildPlant> {
    vec![plant, RebuildPlant::default()]
}

fn one_worker_at_a_time(trace: &Trace) {
    let mut running = 0_u32;
    for (step, _) in trace.rebuild_steps() {
        match step {
            Off::Start => {
                running += 1;
                assert_eq!(running, 1, "two rebuilds overlapped in one session");
            }
            Off::End(_) => running -= 1,
            Off::Parse | Off::Cut | Off::Scan | Off::Sha | Off::Skipped => {}
        }
    }
}

async fn wait_until(what: &str, done: impl Fn() -> bool) {
    let waiting = async {
        while !done() {
            #[expect(
                clippy::disallowed_methods,
                reason = "polls a planted gate or the rebuild log every tick until the worker reaches it"
            )]
            tokio::time::sleep(fbx_budget::TICK).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), waiting)
        .await
        .unwrap_or_else(|_| panic!("{what} within 30 s"));
}

async fn appended(w: &World, n: u64) -> (JournalDb, Vec<Record>, Trace) {
    let trace = Trace::default();
    let r = records(n);
    let mut db = w
        .writer("a", Duration::from_mins(1))
        .await
        .traced(trace.clone());
    db.append(&r).await.expect("append");
    (db, r, trace)
}

#[tokio::test]
async fn a_definition_whose_rebuild_outlasts_the_bound_returns_late_at_the_bound_and_sends_nothing()
{
    let w = world().await;
    let (mut db, _, _) = appended(&w, 20).await;
    db.plant_rebuilds_for_test(slow(RebuildPlant {
        fixed: B + B,
        ..RebuildPlant::default()
    }));
    let asked = Instant::now();
    let late = db.define_built(1, 20).await.expect_err("late");
    assert!(late.is_late(), "{late}");
    assert!(
        asked.elapsed() < B + fbx_budget::TICK,
        "{:?}",
        asked.elapsed()
    );
    assert_eq!(db.last_defined().await.expect("last defined"), 0);
}

#[tokio::test]
async fn a_rebuild_that_finishes_as_the_deadline_passes_sends_nothing() {
    let w = world().await;
    let (mut db, _, _) = appended(&w, 20).await;
    db.plant_rebuilds_for_test(slow(RebuildPlant {
        until_deadline: true,
        ..RebuildPlant::default()
    }));
    let late = db.define_built(1, 20).await.expect_err("late");
    assert!(late.is_late(), "{late}");
    assert_eq!(db.last_defined().await.expect("last defined"), 0);
}

#[tokio::test]
async fn a_definition_paused_past_its_deadline_before_its_send_sends_nothing() {
    let w = world().await;
    let (mut db, _, _) = appended(&w, 20).await;
    let gate = RebuildGate::default();
    let _opens = Opens(gate.clone());
    db.pause_before_send_for_test(gate.clone());
    let asked = Instant::now();
    let opener = async {
        wait_until("the definition reaches its pause", || gate.reached()).await;
        wait_until("the deadline passes", || asked.elapsed() > B).await;
        gate.open();
    };
    let (late, ()) = tokio::join!(db.define_built(1, 20), opener);
    let late = late.expect_err("late");
    assert!(late.is_late(), "{late}");
    assert_eq!(db.last_defined().await.expect("last defined"), 0);
}

#[tokio::test]
async fn a_read_back_waits_for_a_definition_rebuild_held_in_the_session() {
    let w = world().await;
    let (mut db, _, trace) = appended(&w, 20).await;
    db.define_built(1, 10).await.expect("the first segment");
    let gate = RebuildGate::default();
    let _opens = Opens(gate.clone());
    db.plant_rebuilds_for_test(slow(RebuildPlant {
        gate: Some(gate.clone()),
        ..RebuildPlant::default()
    }));
    let late = db.define_built(11, 20).await.expect_err("late");
    assert!(late.is_late(), "{late}");
    db.set_read_bound_for_test(B);
    let refused = db.segment_built(1).await.expect_err("the slot is held");
    assert!(refused.is_storage(), "{refused}");
    gate.open();
    let back = db
        .segment_built(1)
        .await
        .expect("read back")
        .expect("defined");
    assert_eq!(back.segment().last(), 10);
    one_worker_at_a_time(&trace);
}

#[tokio::test]
async fn a_definition_waits_for_a_read_back_rebuild_held_in_the_session() {
    let w = world().await;
    let (mut db, _, trace) = appended(&w, 20).await;
    db.define_built(1, 10).await.expect("the first segment");
    let gate = RebuildGate::default();
    let _opens = Opens(gate.clone());
    db.plant_rebuilds_for_test(slow(RebuildPlant {
        gate: Some(gate.clone()),
        ..RebuildPlant::default()
    }));
    db.set_read_bound_for_test(B);
    let refused = db
        .segment_built(1)
        .await
        .expect_err("the read-back is late");
    assert!(refused.is_storage(), "{refused}");
    let asked = Instant::now();
    let waited = db.define_built(11, 20).await.expect_err("the slot is held");
    assert!(waited.is_waited(), "{waited}");
    assert!(
        asked.elapsed() < B + fbx_budget::TICK,
        "{:?}",
        asked.elapsed()
    );
    gate.open();
    let built = db.define_built(11, 20).await.expect("defined");
    assert_eq!(built.segment().last(), 20);
    one_worker_at_a_time(&trace);
}

#[tokio::test]
async fn a_dropped_definition_leaves_its_rebuild_in_the_session() {
    let w = world().await;
    let (mut db, _, trace) = appended(&w, 20).await;
    let gate = RebuildGate::default();
    let _opens = Opens(gate.clone());
    db.plant_rebuilds_for_test(slow(RebuildPlant {
        gate: Some(gate.clone()),
        ..RebuildPlant::default()
    }));
    assert!(
        tokio::time::timeout(B / 5, db.define_built(1, 20))
            .await
            .is_err(),
        "the caller drops the definition while its rebuild is held"
    );
    let waited = db.define_built(1, 20).await.expect_err("the slot is held");
    assert!(waited.is_waited(), "{waited}");
    gate.open();
    db.define_built(1, 20).await.expect("defined");
    one_worker_at_a_time(&trace);
}

async fn cancelled_in(phase: RebuildPlant) {
    let w = world().await;
    let (mut db, _, trace) = appended(&w, 400).await;
    db.plant_rebuilds_for_test(slow(phase));
    let late = db.define_built(1, 400).await.expect_err("late");
    assert!(late.is_late(), "{late}");
    let built = db
        .define_built(1, 10)
        .await
        .expect("the next request is not kept waiting by the cancelled rebuild");
    assert_eq!(built.segment().last(), 10, "its own range");
    assert_eq!(built.epoch(), db.epoch(), "its own epoch");
    let ends: Vec<Off> = trace
        .rebuild_steps()
        .into_iter()
        .map(|(step, _)| step)
        .filter(|step| matches!(step, Off::End(_)))
        .collect();
    assert_eq!(
        ends,
        [Off::End(false), Off::End(true)],
        "the cancelled rebuild returned nothing"
    );
}

#[tokio::test]
async fn a_rebuild_cancelled_while_it_parses_returns_nothing() {
    cancelled_in(RebuildPlant {
        parse_each: Duration::from_millis(20),
        ..RebuildPlant::default()
    })
    .await;
}

#[tokio::test]
async fn a_rebuild_cancelled_while_it_cuts_returns_nothing() {
    cancelled_in(RebuildPlant {
        cut_each: Duration::from_millis(20),
        ..RebuildPlant::default()
    })
    .await;
}

#[tokio::test]
async fn a_rebuild_cancelled_while_it_scans_returns_nothing() {
    cancelled_in(RebuildPlant {
        scan_each: Duration::from_millis(20),
        ..RebuildPlant::default()
    })
    .await;
}

#[tokio::test]
async fn a_finished_rebuild_of_a_dropped_caller_is_given_to_no_later_request() {
    let w = world().await;
    let trace = Trace::default();
    let r = records(400);
    let mut db = w.writer("a", SHORT).await.traced(trace.clone());
    db.append(&r).await.expect("append");
    let gate = RebuildGate::default();
    let _opens = Opens(gate.clone());
    db.plant_rebuilds_for_test(slow(RebuildPlant {
        gate: Some(gate.clone()),
        ..RebuildPlant::default()
    }));
    assert!(
        tokio::time::timeout(B / 5, db.define_built(1, 400))
            .await
            .is_err(),
        "the caller is dropped while its rebuild is held"
    );
    gate.open();
    wait_until(
        "the dropped caller's rebuild finishes with a result",
        || {
            trace
                .rebuild_steps()
                .iter()
                .any(|(step, _)| *step == Off::End(true))
        },
    )
    .await;
    let built = db.define_built(1, 10).await.expect("defined");
    assert_eq!(built.segment().last(), 10, "its own range, not 1 to 400");
}

#[tokio::test]
async fn a_rebuild_result_tagged_with_another_epoch_is_refused() {
    let w = world().await;
    let (mut db, _, _) = appended(&w, 20).await;
    db.plant_rebuilds_for_test(slow(RebuildPlant {
        epoch_tag: Some(db.epoch() + 1),
        ..RebuildPlant::default()
    }));
    let refused = db
        .define_built(1, 20)
        .await
        .expect_err("a result tagged with another epoch is not this request's");
    assert!(refused.is_invalid(), "{refused}");
    assert_eq!(db.last_defined().await.expect("last defined"), 0);
}

#[tokio::test]
async fn a_released_session_stops_its_abandoned_rebuild_within_a_record() {
    let w = world().await;
    let (mut db, _, trace) = appended(&w, 400).await;
    db.plant_rebuilds_for_test(slow(RebuildPlant {
        parse_each: Duration::from_millis(20),
        ..RebuildPlant::default()
    }));
    assert!(
        tokio::time::timeout(B / 5, db.define_built(1, 400))
            .await
            .is_err(),
        "the caller is dropped while its rebuild parses"
    );
    db.release().await.expect("release");
    let released = Instant::now();
    wait_until("the abandoned rebuild ends", || {
        trace
            .rebuild_steps()
            .iter()
            .any(|(step, _)| matches!(step, Off::End(_)))
    })
    .await;
    assert!(
        released.elapsed() < Duration::from_secs(1),
        "it stopped at its next record, not after 400 at 20 ms: {:?}",
        released.elapsed()
    );
    assert!(
        trace
            .rebuild_steps()
            .iter()
            .any(|(step, _)| *step == Off::End(false)),
        "it returned nothing: {:?}",
        trace.rebuild_steps()
    );
}

#[tokio::test]
async fn a_rebuild_queued_when_its_session_is_released_does_nothing() {
    let w = world().await;
    let (mut db, _, trace) = appended(&w, 20).await;
    let gate = RebuildGate::default();
    let _opens = Opens(gate.clone());
    db.plant_rebuilds_for_test(slow(RebuildPlant {
        queued: Some(gate.clone()),
        ..RebuildPlant::default()
    }));
    assert!(
        tokio::time::timeout(B / 5, db.define_built(1, 20))
            .await
            .is_err(),
        "the caller is dropped while its rebuild is queued"
    );
    db.release().await.expect("release");
    gate.open();
    wait_until("the queued rebuild is let go", || {
        !trace.rebuild_steps().is_empty()
    })
    .await;
    assert_eq!(
        trace
            .rebuild_steps()
            .into_iter()
            .map(|(step, _)| step)
            .collect::<Vec<_>>(),
        [Off::Skipped],
        "it started no work"
    );
}

#[tokio::test]
async fn the_bucket_refuses_a_segment_body_that_does_not_match_its_checksum() {
    use base64::Engine;
    let w = world().await;
    let other: [u8; 32] = sha2::Sha256::digest(b"other bytes").into();
    let refused =
        w.s3.put_object()
            .bucket(&w.bucket)
            .key("a-body-and-a-checksum-that-disagree")
            .if_none_match("*")
            .checksum_sha256(base64::engine::general_purpose::STANDARD.encode(other))
            .body(ByteStream::from(b"these bytes".to_vec()))
            .customize()
            .disable_payload_signing()
            .send()
            .await;
    assert!(
        refused.is_err(),
        "the store checks the supplied SHA-256 against the body"
    );
}

#[tokio::test]
async fn a_late_definition_reads_the_records_done_without_waiting_for_its_worker() {
    let w = world().await;
    let (mut db, _, _) = appended(&w, 400).await;
    db.plant_rebuilds_for_test(slow(RebuildPlant {
        hold_parse_at: Some((100, B + B)),
        ..RebuildPlant::default()
    }));
    let asked = Instant::now();
    let late = db.define_built(1, 400).await.expect_err("late");
    assert!(
        asked.elapsed() < B + fbx_budget::TICK,
        "{:?}",
        asked.elapsed()
    );
    assert_eq!(late.late_done(), Some(100), "{late}");
}

#[tokio::test]
async fn a_late_rebuild_at_one_record_lets_the_pace_double_again() {
    let w = world().await;
    let store = w.store();
    let (mut db, r, _) = appended(&w, 40).await;
    let mut archiver = Archiver::reconcile(&mut db, &store, trusted_now())
        .await
        .expect("reconcile");
    db.plant_rebuilds_for_test(vec![
        RebuildPlant {
            parse_each: Duration::from_secs(2),
            ..RebuildPlant::default()
        },
        RebuildPlant {
            fixed: Duration::from_millis(650),
            ..RebuildPlant::default()
        },
    ]);
    while archiver.acknowledged() != Some(head(&r)) {
        let _ = archiver.step(&mut db, &store).await;
    }
    let mut sizes = Vec::new();
    let mut first = 1;
    while let Some((_, last)) = db.segment_row(first).await.expect("the row") {
        sizes.push(last - first + 1);
        first = last + 1;
    }
    assert_eq!(
        sizes,
        [1, 1, 2, 4, 8, 16, 8],
        "after a late rebuild at one record, each definition under a third of the bound doubles the pace"
    );
}

#[tokio::test]
async fn a_pace_cut_to_one_record_grows_again_while_each_definition_takes_over_a_third_of_the_bound()
 {
    let w = world().await;
    let store = w.store();
    let (mut db, r, _) = appended(&w, 20).await;
    let mut archiver = Archiver::reconcile(&mut db, &store, trusted_now())
        .await
        .expect("reconcile");
    db.plant_rebuilds_for_test(vec![
        RebuildPlant {
            parse_each: Duration::from_secs(2),
            ..RebuildPlant::default()
        },
        RebuildPlant {
            fixed: B / 3 + fbx_budget::TICK,
            ..RebuildPlant::default()
        },
    ]);
    while archiver.acknowledged() != Some(head(&r)) {
        let _ = archiver.step(&mut db, &store).await;
    }
    let mut sizes = Vec::new();
    let mut first = 1;
    while let Some((_, last)) = db.segment_row(first).await.expect("the row") {
        sizes.push(last - first + 1);
        first = last + 1;
    }
    assert!(
        sizes.len() < r.len() / 2,
        "after a late rebuild at one record, definitions that each commit in over a third but \
         under half of the bound grow the pace again, so 20 records take fewer than 10 \
         definitions: {sizes:?}"
    );
}

#[tokio::test]
async fn the_rebuilt_metadata_is_that_of_the_segment_bytes() {
    let v: serde_json::Value = serde_json::from_str(include_str!(
        "../../fbx-journal/tests/record_lines_format2.json"
    ))
    .expect("vector file");
    let lines: Vec<Vec<String>> = vec![
        v["journals"][0]["lines"]
            .as_array()
            .expect("lines")
            .iter()
            .map(|l| l["line"].as_str().expect("a line").to_owned())
            .collect(),
    ];
    let mut seen = Vec::new();
    for journal in lines {
        let records: Vec<Record> = journal
            .iter()
            .map(|l| Record::parse_line(l).expect("a record"))
            .collect();
        let w = world().await;
        let store = w.store();
        let mut db = w.writer("a", Duration::from_mins(1)).await;
        db.append(&records).await.expect("append");
        let mut archiver = Archiver::reconcile(&mut db, &store, trusted_now())
            .await
            .expect("reconcile");
        let mut stops = |built: &fbx_io::Built| {
            seen.push(built.clone());
            false
        };
        let mut acked = |_: u64| {};
        while archiver.acknowledged() != Some(head(&records)) {
            archiver
                .step_until(&mut db, &store, &mut stops, &mut acked)
                .await
                .expect("the bucket takes every segment with its checksum");
        }
        db.release().await.expect("release");
        let mut again = w.writer("b", Duration::from_mins(1)).await;
        let mut first = 1;
        while let Some(built) = again.segment_built(first).await.expect("read back") {
            first = built.segment().last() + 1;
            seen.push(built);
        }
    }
    assert!(
        seen.iter().any(fbx_io::Built::holds_outcome),
        "a segment with an outcome"
    );
    for built in &seen {
        let segment = built.segment();
        let parsed = Segment::parse(&segment.key(), segment.bytes()).expect("parse");
        let sha256: [u8; 32] = sha2::Sha256::digest(segment.bytes()).into();
        assert_eq!(
            (
                built.last_time(),
                built.sha256(),
                built.holds_outcome(),
                built.body().as_ref()
            ),
            (
                parsed.last().expect("a record").time,
                sha256,
                parsed.iter().any(
                    |r| r.format == RecordFormat::Two && matches!(r.body, Body::Outcome { .. })
                ),
                segment.bytes()
            ),
            "segment {}",
            segment.key()
        );
    }
}
