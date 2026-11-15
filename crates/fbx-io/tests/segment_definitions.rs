#![doc = "Bounded active-chain segment-definition pages over `PostgreSQL` (spec 1n section 3)."]

use std::time::Duration;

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
    std::env::var(name)
        .unwrap_or_else(|_| panic!("{name} must be set to a PostgreSQL 17 superuser URL"))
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
    World {
        writer_url: format!("{scheme}://{role}:{password}@{host}"),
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
    client
        .batch_execute("SET enable_seqscan = off; ANALYZE segment")
        .await
        .expect("settings");
    client
        .batch_execute(&format!(
            "PREPARE definitions AS {}",
            fbx_io::SEGMENT_DEFINITIONS
        ))
        .await
        .expect("prepare");
    let plan = client
        .query("EXPLAIN EXECUTE definitions(10, 20, 100)", &[])
        .await
        .expect("plan")
        .iter()
        .map(|row| row.get::<_, String>(0))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        plan.contains("segment_last_idx") && !plan.contains("Seq Scan on segment"),
        "{plan}"
    );
}

#[tokio::test]
async fn generation_end_walk_uses_the_journal_sequence_index() {
    let w = world().await;
    let client = connect(&w.writer_url).await;
    client
        .batch_execute("SET enable_seqscan = off; ANALYZE journal")
        .await
        .expect("settings");
    // This is the ordered cursor query in fbx_generation_end.
    let plan = client
        .query("EXPLAIN SELECT seq, generation, octet_length(line) AS line_bytes FROM public.journal WHERE seq >= 1 ORDER BY seq", &[])
        .await
        .expect("plan")
        .iter()
        .map(|row| row.get::<_, String>(0))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        plan.contains("journal_pkey") && !plan.contains("Seq Scan on journal"),
        "{plan}"
    );
}

#[tokio::test]
async fn generation_end_cuts_before_a_segment_exceeds_the_body_limit() {
    const LIMIT: usize = 16 * 1024;
    let w = world().await;
    let (mut chain, launch) = Chain::launch(G1, UtcMicros::new(T0), 1).expect("launch");
    let mut bytes = launch.to_line().expect("line").len();
    let mut records = vec![launch];
    while bytes <= LIMIT.checked_add(512).expect("size") {
        let record = chain
            .append(
                UtcMicros::new(T0),
                None,
                Body::ClockSample {
                    offset_ns: 0,
                    error_ns: 0,
                },
            )
            .expect("record");
        bytes = bytes
            .checked_add(record.to_line().expect("line").len())
            .and_then(|n| n.checked_add(1))
            .expect("size");
        records.push(record);
    }
    let mut db = w
        .writer()
        .await
        .with_segment_body_max(LIMIT)
        .expect("limit");
    for chunk in records.chunks(500) {
        db.renew().await.expect("renew");
        db.append(chunk).await.expect("append");
    }
    let last = db.generation_end(1).await.expect("end");
    let count = usize::try_from(last).expect("count");
    let under = fbx_journal::Segment::cut(&records[..count]).expect("segment");
    let over = fbx_journal::Segment::cut(&records[..count.checked_add(1).expect("count")])
        .expect("segment");
    assert!(under.bytes().len() <= LIMIT);
    assert!(over.bytes().len() > LIMIT);
    db.define_segment(1, last.checked_add(1).expect("next"))
        .await
        .expect_err("oversized segment");
    let defined = db.define_segment(1, last).await.expect("define");
    assert_eq!(defined.bytes(), under.bytes());
    let next = last.checked_add(1).expect("next");
    assert!(db.generation_end(next).await.expect("second segment") >= next);
}
