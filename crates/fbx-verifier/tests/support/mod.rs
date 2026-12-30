use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aws_sdk_s3::Client as S3;
use aws_sdk_s3::config::{BehaviorVersion, Credentials, Region};
use aws_sdk_s3::primitives::{ByteStream, DateTime};
use aws_sdk_s3::types::{
    DefaultRetention, ObjectLockConfiguration, ObjectLockEnabled, ObjectLockMode,
    ObjectLockRetentionMode, ObjectLockRule,
};
use fbx_core::AccountId;
use fbx_io::{IoError, JournalDb, install};
use fbx_journal::{Body, Chain, Checkpoint, Generation, Record, RecordFormat, Segment, UtcMicros};
use fbx_test_db::Dropped;
use fbx_verifier::{
    Bucket, Config, Definitions, PageRequest, SegmentDefinition, SegmentSource, SourceError,
    Verifier,
};
use rand::Rng;
use tokio_postgres::{Client, NoTls};

pub const G1: Generation = Generation::new(0x6f1c_3e2a_9b8d_4f7e_0a1b_2c3d_4e5f_6071);
pub const G2: Generation = Generation::new(0xc0ff_ee00_1122_3344_5566_7788_99aa_bbcc);
pub const G3: Generation = Generation::new(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
pub const T0: u64 = 1_793_836_800_000_000;
pub const DAY: Duration = Duration::from_hours(24);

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

fn client() -> S3 {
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

pub struct Storage {
    pub s3: S3,
    pub primary: String,
    pub backup: String,
}

pub async fn storage() -> Storage {
    let tag: u64 = rand::rng().random();
    let s3 = client();
    let primary = format!("fbx-test-p-{tag:016x}");
    let backup = format!("fbx-test-b-{tag:016x}");
    for bucket in [&primary, &backup] {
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
    Storage {
        s3,
        primary,
        backup,
    }
}

impl Storage {
    pub fn verifier(&self, config: Config) -> Verifier {
        Verifier::new(
            Bucket::new(self.s3.clone(), self.primary.clone()),
            Bucket::new(self.s3.clone(), self.backup.clone()),
            config,
        )
        .expect("a valid verifier configuration")
    }

    pub async fn put(&self, bucket: &str, key: &str, bytes: &[u8]) {
        self.s3
            .put_object()
            .bucket(bucket)
            .key(key)
            .body(ByteStream::from(bytes.to_vec()))
            .object_lock_mode(ObjectLockMode::Compliance)
            .object_lock_retain_until_date(DateTime::from_millis(retain_until()))
            .send()
            .await
            .expect("an object under compliance retention");
    }

    pub async fn put_primary(&self, key: &str, bytes: &[u8]) {
        self.put(&self.primary, key, bytes).await;
    }

    pub async fn put_both(&self, key: &str, bytes: &[u8]) {
        self.put(&self.primary, key, bytes).await;
        self.put(&self.backup, key, bytes).await;
    }

    pub async fn copy_to_backup(&self, key: &str) {
        let object = self
            .s3
            .get_object()
            .bucket(&self.primary)
            .key(key)
            .send()
            .await
            .expect("the primary object");
        let bytes = object
            .body
            .collect()
            .await
            .expect("the primary body")
            .into_bytes();
        self.put(&self.backup, key, &bytes).await;
    }

    pub async fn delete_marker(&self, bucket: &str, key: &str) {
        self.s3
            .delete_object()
            .bucket(bucket)
            .key(key)
            .send()
            .await
            .expect("a delete marker");
    }
}

fn retain_until() -> i64 {
    let pinned_last = T0.checked_add(60_000).expect("record time fits");
    let millis = pinned_last.checked_div(1_000).expect("milliseconds");
    let until = millis
        .checked_add(
            u64::try_from(
                fbx_budget::RECORD_RETENTION
                    .checked_sub(DAY)
                    .expect("retention exceeds a day")
                    .as_millis(),
            )
            .expect("retention fits"),
        )
        .expect("retention fits");
    i64::try_from(until).expect("a representable time")
}

pub struct World {
    pub storage: Storage,
    pub db: JournalDb,
    admin_url: String,
    _database: Dropped,
}

pub async fn world() -> World {
    let storage = storage().await;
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
    let writer_url = format!("{scheme}://{role}:{password}@{host}");
    let db = JournalDb::connect(&writer_url, "verifier", Duration::from_secs(30))
        .await
        .expect("the lease is free");
    World {
        storage,
        db,
        admin_url,
        _database: database,
    }
}

impl World {
    pub async fn append_format_3_fixture(&self, lines: &[String]) {
        let admin = connect(&self.admin_url).await;
        admin
            .batch_execute(
                "CREATE TABLE public.schema_floor (release integer PRIMARY KEY);
                 INSERT INTO public.schema_floor (release) VALUES (27)",
            )
            .await
            .expect("fixture reader floor");
        admin
            .execute(
                "SELECT public.fbx_append_format_3_decimal($1, $2)",
                &[&self.db.epoch(), &lines],
            )
            .await
            .expect("append format-3 fixture");
    }

    pub async fn append(&mut self, records: &[Record]) {
        self.db.append(records).await.expect("records appended");
    }

    pub async fn define(&mut self, first: u64, last: u64) {
        self.db
            .define_segment(first, last)
            .await
            .expect("a defined segment");
    }

    pub async fn append_and_define(&mut self, records: &[Record], segments: &[(u64, u64)]) {
        self.append(records).await;
        for (first, last) in segments {
            self.define(*first, *last).await;
        }
    }

    pub async fn upload(&self, records: &[Record], first: u64, last: u64) -> Segment {
        let segment = cut(records, first, last);
        self.storage
            .put_primary(&segment.key().to_string(), segment.bytes())
            .await;
        self.storage
            .copy_to_backup(&segment.key().to_string())
            .await;
        segment
    }
}

pub fn cut(records: &[Record], first: u64, last: u64) -> Segment {
    let first = usize::try_from(first).expect("a small sequence number");
    let last = usize::try_from(last).expect("a small sequence number");
    Segment::cut(&records[first - 1..last]).expect("a cut segment")
}

pub fn head(records: &[Record]) -> Checkpoint {
    let last = records.last().expect("a record");
    Checkpoint::new(last.position, last.hash().expect("a hash"))
}

pub fn g1(n: u64) -> Vec<Record> {
    g1_at(T0, n)
}

pub fn g1_at(start: u64, n: u64) -> Vec<Record> {
    let (mut chain, launch) = Chain::launch(G1, UtcMicros::new(start), 1).expect("launch");
    let mut out = vec![launch];
    for i in 1..n {
        out.push(
            chain
                .append(
                    UtcMicros::new(start + i * 1_000),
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

pub fn recover(parent: &[Record], generation: Generation, n: u64) -> Vec<Record> {
    let parent_head = head(parent);
    let at = parent_head
        .position
        .seq()
        .checked_mul(1_000)
        .and_then(|offset| T0.checked_add(offset))
        .and_then(|time| time.checked_add(10_000))
        .expect("a recovery time");
    let (mut chain, recovery) = Chain::recover(
        generation,
        parent_head,
        RecordFormat::One,
        vec![],
        UtcMicros::new(at),
        None,
    )
    .expect("recover");
    let mut out = vec![recovery];
    for i in 1..n {
        out.push(
            chain
                .append(
                    UtcMicros::new(
                        at.checked_add(i.checked_mul(1_000).expect("a time"))
                            .expect("a time"),
                    ),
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

pub fn now() -> UtcMicros {
    UtcMicros::new(
        u64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("after the epoch")
                .as_micros(),
        )
        .expect("microseconds fit"),
    )
}

pub fn later(by: Duration) -> UtcMicros {
    let micros = u64::try_from(by.as_micros()).expect("microseconds fit");
    UtcMicros::new(
        now()
            .get()
            .checked_add(micros)
            .expect("a representable time"),
    )
}

pub fn config() -> Config {
    Config {
        retention: DAY,
        page: 100,
        audit_page: 1,
        segment_body_max: fbx_budget::SEGMENT_BODY_MAX,
        replacement: None,
    }
}

pub fn weak_config() -> Config {
    Config {
        retention: fbx_budget::RECORD_RETENTION,
        ..config()
    }
}

pub struct Source<'a> {
    db: &'a JournalDb,
    asked: Mutex<Vec<PageRequest>>,
    fail_after: Option<usize>,
}

impl<'a> Source<'a> {
    pub fn new(db: &'a JournalDb) -> Self {
        Self {
            db,
            asked: Mutex::new(Vec::new()),
            fail_after: None,
        }
    }

    pub fn failing(db: &'a JournalDb, after: usize) -> Self {
        Self {
            fail_after: Some(after),
            ..Self::new(db)
        }
    }

    pub fn asked(&self) -> Vec<PageRequest> {
        self.asked.lock().expect("an unpoisoned lock").clone()
    }
}

impl SegmentSource for Source<'_> {
    async fn page(&self, request: PageRequest) -> Result<Definitions, SourceError> {
        let count = {
            let mut asked = self.asked.lock().expect("an unpoisoned lock");
            asked.push(request);
            asked.len()
        };
        if self.fail_after.is_some_and(|limit| count > limit) {
            return Err(SourceError::Unavailable("the source is down".to_owned()));
        }
        let limit = i64::from(request.limit);
        let page = self
            .db
            .segment_definitions(request.generation, request.after, request.through, limit)
            .await
            .map_err(|error| problem(&error))?;
        Ok(Definitions {
            generation: page.generation,
            head: page.head,
            segments: page
                .segments
                .into_iter()
                .map(|segment| SegmentDefinition {
                    generation: segment.generation,
                    first_seq: segment.first_seq,
                    last_seq: segment.last_seq,
                    end_hash: segment.end_hash,
                })
                .collect(),
            next: page.next,
        })
    }
}

fn problem(error: &IoError) -> SourceError {
    if error.is_generation_changed() {
        SourceError::GenerationChanged
    } else if error.is_invalid() {
        SourceError::Malformed(format!("{error}"))
    } else {
        SourceError::Unavailable(format!("{error}"))
    }
}
