#![doc = "The journal database against a real `PostgreSQL` 17 (spec 1 Records 3: the writer lease, write-once rows, segments)."]

use std::time::{Duration, Instant};

use fbx_core::AccountId;
use fbx_io::{JournalDb, install};
use fbx_journal::{Body, Chain, Generation, Record, Segment, UtcMicros};
use rand::Rng;
use tokio_postgres::{Client, NoTls};

const G1: Generation = Generation::new(0x6f1c_3e2a_9b8d_4f7e_0a1b_2c3d_4e5f_6071);
const T0: u64 = 1_793_836_800_000_000;

struct Db {
    admin_url: String,
    writer_url: String,
}

fn admin_base() -> String {
    std::env::var("FBX_TEST_DATABASE_URL").expect(
        "FBX_TEST_DATABASE_URL must name a PostgreSQL 17 superuser URL, for example \
         postgres://postgres:fbxtest@127.0.0.1:55432/postgres",
    )
}

async fn connect(url: &str) -> Client {
    let (client, connection) = tokio_postgres::connect(url, NoTls)
        .await
        .expect("PostgreSQL accepts the connection");
    tokio::spawn(connection);
    client
}

fn with_database(url: &str, name: &str) -> String {
    let (base, _) = url.rsplit_once('/').expect("a URL with a database");
    format!("{base}/{name}")
}

fn with_user(url: &str, user: &str, password: &str) -> String {
    let (scheme, rest) = url.split_once("://").expect("a URL");
    let (_, host) = rest.split_once('@').expect("a URL with credentials");
    format!("{scheme}://{user}:{password}@{host}")
}

async fn fresh() -> Db {
    let base = admin_base();
    let tag: u64 = rand::rng().random();
    let name = format!("fbx_test_{tag:016x}");
    let role = format!("fbx_writer_{tag:016x}");
    let password = format!("pw{tag:016x}");
    let root = connect(&base).await;
    let version: String = root
        .query_one("SHOW server_version_num", &[])
        .await
        .expect("a version")
        .get(0);
    assert!(
        version.parse::<u32>().expect("a number") >= 170_000,
        "the tests need PostgreSQL 17 or later for transaction_timeout, got {version}"
    );
    root.batch_execute(&format!("CREATE DATABASE {name}"))
        .await
        .expect("a test database");
    let admin_url = with_database(&base, &name);
    let mut admin = connect(&admin_url).await;
    install(&mut admin, &role, &password)
        .await
        .expect("install");
    Db {
        writer_url: with_user(&admin_url, &role, &password),
        admin_url,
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

async fn writer(db: &Db, holder: &str, ttl: Duration) -> JournalDb {
    JournalDb::connect(&db.writer_url, holder, ttl)
        .await
        .expect("the lease is free")
}

#[tokio::test]
async fn the_writer_role_cannot_change_or_delete_journal_or_segment_rows() {
    let db = fresh().await;
    let mut w = writer(&db, "a", Duration::from_secs(30)).await;
    let r = records(10);
    w.append(&r).await.expect("append");
    w.define_segment(1, 10).await.expect("segment");
    let raw = connect(&db.writer_url).await;
    for sql in [
        "UPDATE journal SET line = line",
        "DELETE FROM journal",
        "UPDATE segment SET last = last",
        "DELETE FROM segment",
        "TRUNCATE journal",
    ] {
        let err = raw.batch_execute(sql).await.expect_err(sql);
        assert_eq!(
            err.code(),
            Some(&tokio_postgres::error::SqlState::INSUFFICIENT_PRIVILEGE),
            "{sql}"
        );
    }
}

#[tokio::test]
async fn a_live_lease_cannot_be_taken() {
    let db = fresh().await;
    let _a = writer(&db, "a", Duration::from_secs(30)).await;
    let err = JournalDb::connect(&db.writer_url, "b", Duration::from_secs(30))
        .await
        .expect_err("the lease is held");
    assert!(err.is_held(), "{err}");
}

#[tokio::test]
async fn a_writer_whose_lease_expired_is_fenced_once_another_takes_over() {
    let db = fresh().await;
    let r = records(20);
    let mut a = writer(&db, "a", Duration::from_secs(1)).await;
    a.append(&r[..10]).await.expect("append");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let mut b = writer(&db, "b", Duration::from_secs(30)).await;
    assert_eq!(b.epoch(), a.epoch() + 1);
    assert!(a.append(&r[10..]).await.expect_err("fenced").is_fenced());
    assert!(a.renew().await.expect_err("fenced").is_fenced());
    assert!(
        a.define_segment(1, 10)
            .await
            .expect_err("fenced")
            .is_fenced()
    );
    b.append(&r[10..]).await.expect("the new writer appends");
    assert_eq!(
        b.tail().await.expect("tail").map(|c| c.position.seq()),
        Some(20)
    );
}

#[tokio::test]
async fn an_expired_lease_fences_its_own_writer_even_before_a_takeover() {
    let db = fresh().await;
    let r = records(10);
    let mut a = writer(&db, "a", Duration::from_secs(1)).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(a.append(&r).await.expect_err("expired").is_fenced());
}

#[tokio::test]
async fn records_must_continue_the_chain_at_the_tail() {
    let db = fresh().await;
    let r = records(10);
    let mut w = writer(&db, "a", Duration::from_secs(30)).await;
    w.append(&r[..5]).await.expect("append");
    assert!(w.append(&r[6..]).await.expect_err("a gap").is_chain_break());
    assert!(
        w.append(&r[..5])
            .await
            .expect_err("a repeat")
            .is_chain_break()
    );
    assert!(
        w.append(&r[1..3])
            .await
            .expect_err("a fork")
            .is_chain_break()
    );
    w.append(&r[5..]).await.expect("the next records");
}

#[tokio::test]
async fn a_takeover_waits_for_an_in_flight_writer_transaction() {
    let db = fresh().await;
    let _a = writer(&db, "a", Duration::from_secs(1)).await;
    let mut held = connect(&db.writer_url).await;
    let txn = held.transaction().await.expect("begin");
    txn.query_one("SELECT epoch FROM lease WHERE id = 1 FOR SHARE", &[])
        .await
        .expect("the writer's lease check");
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let url = db.writer_url.clone();
    let takeover = tokio::spawn(async move {
        JournalDb::connect(&url, "b", Duration::from_secs(30))
            .await
            .expect("takeover")
            .epoch()
    });
    let admin = connect(&db.admin_url).await;
    let waiting = async {
        loop {
            let n: i64 = admin
                .query_one(
                    "SELECT count(*) FROM pg_stat_activity WHERE wait_event_type = 'Lock' \
                     AND datname = current_database()",
                    &[],
                )
                .await
                .expect("activity")
                .get(0);
            if n > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(1), waiting)
        .await
        .expect("the takeover waits on the in-flight transaction's lock");
    assert!(!takeover.is_finished());
    txn.commit().await.expect("commit");
    assert_eq!(takeover.await.expect("joined"), 2);
}

#[tokio::test]
async fn a_stalled_writer_transaction_is_ended_after_two_seconds() {
    let db = fresh().await;
    let raw = connect(&db.writer_url).await;
    let started = Instant::now();
    let err = raw
        .batch_execute("BEGIN; SELECT pg_sleep(10); COMMIT;")
        .await
        .expect_err("transaction_timeout ends it");
    let took = started.elapsed();
    assert!(
        took >= Duration::from_millis(1900) && took < Duration::from_secs(5),
        "ended after {took:?}: {err}"
    );
}

#[tokio::test]
async fn a_segment_is_defined_once_and_its_bytes_come_only_from_its_rows() {
    let db = fresh().await;
    let r = records(20);
    let mut a = writer(&db, "a", Duration::from_secs(1)).await;
    a.append(&r).await.expect("append");
    let defined = a.define_segment(1, 10).await.expect("segment");
    assert_eq!(defined, Segment::cut(&r[..10]).expect("cut"));
    assert!(a.define_segment(1, 10).await.is_err(), "defined once");
    assert!(
        a.define_segment(12, 20)
            .await
            .expect_err("a gap")
            .is_chain_break(),
        "segments follow each other"
    );
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let b = writer(&db, "b", Duration::from_secs(30)).await;
    let again = b.segment(1).await.expect("read").expect("defined");
    assert_eq!(again.bytes(), defined.bytes());
    assert_eq!(b.segments().await.expect("list"), vec![defined.key()]);
}
