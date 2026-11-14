#![doc = "Bounded active-chain segment-definition pages over `PostgreSQL` (spec 1n section 3)."]

use std::time::Duration;

use aws_sdk_s3::Client as S3;
use aws_sdk_s3::config::{BehaviorVersion, Credentials, Region};
use aws_sdk_s3::types::{
    DefaultRetention, ObjectLockConfiguration, ObjectLockEnabled, ObjectLockRetentionMode,
    ObjectLockRule,
};
use fbx_core::AccountId;
use fbx_io::{JournalDb, install};
use fbx_journal::{Body, Chain, Checkpoint, Generation, Record, RecordFormat, UtcMicros};
use fbx_test_db::Dropped;
use rand::Rng;
use tokio_postgres::{Client, NoTls};

const G1: Generation = Generation::new(0x6f1c_3e2a_9b8d_4f7e_0a1b_2c3d_4e5f_6071);
const G2: Generation = Generation::new(0xc0ff_ee00_1122_3344_5566_7788_99aa_bbcc);
const T0: u64 = 1_793_836_800_000_000;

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
    _s3: S3,
    _bucket: String,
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
    World {
        writer_url: format!("{scheme}://{role}:{password}@{host}"),
        _s3: s3,
        _bucket: bucket,
        _database: database,
    }
}

impl World {
    async fn writer(&self) -> JournalDb {
        JournalDb::connect(
            &self.writer_url,
            "segment-definitions",
            Duration::from_secs(30),
        )
        .await
        .expect("the lease is free")
    }
}

fn records() -> Vec<Record> {
    let (mut chain, launch) = Chain::launch(G1, UtcMicros::new(T0), 1).expect("launch");
    let mut out = vec![launch];
    for i in 1..30 {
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
    let (mut chain, recovery) = Chain::recover(
        G2,
        Checkpoint::new(
            out.last().expect("a record").position,
            out.last().expect("a record").hash().expect("hash"),
        ),
        RecordFormat::One,
        vec![],
        UtcMicros::new(T0 + 30_000),
    )
    .expect("recover");
    out.push(recovery);
    for i in 0..19 {
        out.push(
            chain
                .append(
                    UtcMicros::new(T0 + 31_000 + i * 1000),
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

async fn journal() -> (World, JournalDb, Vec<Record>) {
    let w = world().await;
    let mut db = w.writer().await;
    let records = records();
    db.append(&records[..30]).await.expect("first generation");
    db.append(&records[30..]).await.expect("recovery");
    for first in [1, 11, 21, 31, 41] {
        db.define_segment(first, first + 9)
            .await
            .expect("a defined segment");
    }
    (w, db, records)
}

#[tokio::test]
async fn segment_definitions_are_served_in_active_chain_order_in_bounded_pages() {
    let (_w, db, records) = journal().await;
    let head = records.last().expect("a record");
    let first = db
        .segment_definitions(None, 0, None, 2)
        .await
        .expect("first page");
    assert_eq!(first.generation, G2);
    assert_eq!(first.head.position.seq(), 50);
    assert_eq!(first.head.hash, head.hash().expect("hash"));
    assert_eq!(first.segments.len(), 2);
    assert_eq!(first.segments[0].generation, G1);
    assert_eq!(
        (first.segments[0].first_seq, first.segments[0].last_seq),
        (1, 10)
    );
    assert_eq!(first.segments[1].generation, G1);
    assert_eq!(
        (first.segments[1].first_seq, first.segments[1].last_seq),
        (11, 20)
    );
    assert_eq!(first.next, Some(20));

    let second = db
        .segment_definitions(Some(G2), 20, Some(50), 2)
        .await
        .expect("second page");
    assert_eq!(second.generation, G2);
    assert_eq!(second.segments.len(), 2);
    assert_eq!(second.segments[0].generation, G1);
    assert_eq!(
        (second.segments[0].first_seq, second.segments[0].last_seq),
        (21, 30)
    );
    assert_eq!(second.segments[1].generation, G2);
    assert_eq!(
        (second.segments[1].first_seq, second.segments[1].last_seq),
        (31, 40)
    );
    assert_eq!(second.next, Some(40));

    let third = db
        .segment_definitions(Some(G2), 40, Some(50), 2)
        .await
        .expect("third page");
    assert_eq!(third.segments.len(), 1);
    assert_eq!(third.segments[0].generation, G2);
    assert_eq!(
        (third.segments[0].first_seq, third.segments[0].last_seq),
        (41, 50)
    );
    assert_eq!(third.segments[0].end_hash, head.hash().expect("hash"));
    assert_eq!(third.next, None);
}

#[tokio::test]
async fn a_generation_change_is_refused_so_the_walk_restarts() {
    let (_w, db, _records) = journal().await;
    let err = db
        .segment_definitions(Some(G1), 0, None, 100)
        .await
        .expect_err("the active generation is G2");
    assert!(err.is_generation_changed(), "{err}");
    let changed = db
        .segment_definitions(None, 40, None, 100)
        .await
        .expect("the active generation is answered");
    assert_eq!(changed.generation, G2);
}

#[tokio::test]
async fn a_cursor_or_through_that_is_not_a_segment_end_is_refused() {
    let (_w, db, _records) = journal().await;
    for (after, through) in [(5, None), (0, Some(15)), (20, Some(10)), (51, None)] {
        let err = db
            .segment_definitions(Some(G2), after, through, 100)
            .await
            .expect_err("not a segment end on the active chain");
        assert!(
            err.is_invalid(),
            "after {after}, through {through:?}: {err}"
        );
    }
}

#[tokio::test]
async fn a_limit_outside_one_to_one_hundred_is_refused() {
    let (_w, db, _records) = journal().await;
    for limit in [0, 101] {
        let err = db
            .segment_definitions(None, 0, None, limit)
            .await
            .expect_err("a page of 1 to 100 segments");
        assert!(err.is_invalid(), "limit {limit}: {err}");
    }
    let page = db
        .segment_definitions(None, 0, None, 1)
        .await
        .expect("one segment");
    assert_eq!(page.segments.len(), 1);
    assert_eq!(page.next, Some(10));
}

#[tokio::test]
async fn the_page_after_the_head_is_empty_and_ends_the_walk() {
    let (_w, db, records) = journal().await;
    let head = records.last().expect("a record");
    let page = db
        .segment_definitions(Some(G2), 50, Some(50), 100)
        .await
        .expect("at the head");
    assert_eq!(page.generation, G2);
    assert_eq!(page.head.position.seq(), 50);
    assert_eq!(page.head.hash, head.hash().expect("hash"));
    assert!(page.segments.is_empty());
    assert_eq!(page.next, None);
}

#[tokio::test]
async fn an_undefined_recovery_is_the_active_generation() {
    let w = world().await;
    let mut db = w.writer().await;
    let records = records();
    db.append(&records[..30]).await.expect("first generation");
    db.define_segment(1, 30).await.expect("defined head");
    db.append(&records[30..31]).await.expect("recovery");
    let page = db
        .segment_definitions(Some(G2), 0, None, 100)
        .await
        .expect("active generation");
    assert_eq!(page.generation, G2);
    assert_eq!(page.head.position.generation(), G1);
    let error = db
        .segment_definitions(Some(G1), 0, None, 100)
        .await
        .expect_err("old generation");
    assert!(error.is_generation_changed());
}

#[tokio::test]
async fn segment_ends_have_an_index_for_definition_paging() {
    let w = world().await;
    let client = connect(&w.writer_url).await;
    let row = client.query_one("SELECT EXISTS (SELECT 1 FROM pg_indexes WHERE schemaname = 'public' AND tablename = 'segment' AND indexdef LIKE '%(last)%')", &[]).await.expect("index catalog");
    assert!(row.get::<_, bool>(0));
}
