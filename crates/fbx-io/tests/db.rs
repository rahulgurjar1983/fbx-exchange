#![doc = "The journal database against a real `PostgreSQL` 17 (spec 1 Records 3: the writer lease, write-once rows, segments)."]

use std::time::{Duration, Instant};

use fbx_budget::{MAX_LEASE, TICK};
use fbx_core::AccountId;
use fbx_io::{JournalBounds, JournalDb, install};
use fbx_journal::{
    Asset, Body, Chain, Custody, CustodyBalance, Generation, OperatorKey, Rail, Record,
    RecordFormat, Segment, UtcMicros,
};
use fbx_test_db::{
    Dropped, advance_lease_clock, freeze_lease_clock, hold_lease_clock, journal_rows_read,
};
use rand::Rng;
use serde_json::json;
use tokio_postgres::{Client, NoTls};

#[path = "support/append_cases.rs"]
mod append_cases;

use append_cases::{AppendHead, append_fixtures, generated_append_array};

const G1: Generation = Generation::new(0x6f1c_3e2a_9b8d_4f7e_0a1b_2c3d_4e5f_6071);
const T0: u64 = 1_793_836_800_000_000;
const SHORT: Duration = Duration::from_secs(2);
const PAST_SHORT: Duration = Duration::from_millis(2500);

struct Db {
    admin_url: String,
    writer_url: String,
    role: String,
    _database: Dropped,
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
    let tag: u64 = rand::rng().random();
    fresh_named(
        &format!("fbx_test_{tag:016x}"),
        &format!("fbx_writer_{tag:016x}"),
        &format!("pw{tag:016x}"),
    )
    .await
}

async fn fresh_named(name: &str, role: &str, password: &str) -> Db {
    let base = admin_base();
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
    let quoted: String = root
        .query_one("SELECT quote_ident($1)", &[&name])
        .await
        .expect("quote")
        .get(0);
    root.batch_execute(&format!("CREATE DATABASE {quoted}"))
        .await
        .expect("a test database");
    let database = Dropped::new(&base, name);
    let admin_url = with_database(&base, &encode(name));
    let mut admin = connect(&admin_url).await;
    install(&mut admin, role, password).await.expect("install");
    Db {
        writer_url: with_user(&admin_url, &encode(role), &encode(password)),
        admin_url,
        role: role.to_owned(),
        _database: database,
    }
}

fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b == b'_' {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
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

async fn wait_on_lock(admin: &Client, application: &str) {
    let waiting = async {
        loop {
            let n: i64 = admin
                .query_one(
                    "SELECT count(*) FROM pg_stat_activity \
                     WHERE application_name = $1 AND wait_event_type = 'Lock'",
                    &[&application],
                )
                .await
                .expect("activity")
                .get(0);
            if n > 0 {
                break;
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "polls every 20 ms until the session waits on the lock"
            )]
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), waiting)
        .await
        .expect("the session waits on the lease row's lock");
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
        "INSERT INTO journal SELECT seq + 100, generation, line, sha256(hash), epoch FROM journal",
        "INSERT INTO segment VALUES (11, 12, decode(repeat('00', 16), 'hex'), decode(repeat('00', 32), 'hex'), 1)",
        "UPDATE lease SET epoch = epoch + 1",
        "SELECT * FROM lease FOR SHARE",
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
    let mut a = writer(&db, "a", SHORT).await;
    a.append(&r[..10]).await.expect("append");
    #[expect(
        clippy::disallowed_methods,
        reason = "lets writer a's 2 s lease lapse in real time (`PAST_SHORT`) before b takes over"
    )]
    tokio::time::sleep(PAST_SHORT).await;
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
    let mut a = writer(&db, "a", SHORT).await;
    #[expect(
        clippy::disallowed_methods,
        reason = "lets writer a's 2 s lease lapse in real time (`PAST_SHORT`) with no takeover"
    )]
    tokio::time::sleep(PAST_SHORT).await;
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
    let mut held = connect(&db.writer_url).await;
    held.batch_execute("SET transaction_timeout = '20s'")
        .await
        .expect("a longer bound for this stand-in for a slow writer, set before it begins");
    let a = writer(&db, "a", SHORT).await;
    let txn = held.transaction().await.expect("begin");
    txn.execute("SELECT fbx_append($1, ARRAY[]::text[])", &[&a.epoch()])
        .await
        .expect("the writer's lease check");
    #[expect(
        clippy::disallowed_methods,
        reason = "lets writer a's 2 s lease lapse while its transaction holds the lease row"
    )]
    tokio::time::sleep(PAST_SHORT).await;
    let url = format!("{}?application_name=takeover_b", db.writer_url);
    let takeover = tokio::spawn(async move {
        JournalDb::connect(&url, "b", Duration::from_secs(30))
            .await
            .expect("takeover")
            .epoch()
    });
    let admin = connect(&db.admin_url).await;
    wait_on_lock(&admin, "takeover_b").await;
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
    let mut a = writer(&db, "a", SHORT).await;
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
    #[expect(
        clippy::disallowed_methods,
        reason = "lets writer a's 2 s lease lapse in real time (`PAST_SHORT`) before b takes over"
    )]
    tokio::time::sleep(PAST_SHORT).await;
    let mut b = writer(&db, "b", Duration::from_secs(30)).await;
    let again = b.segment(1).await.expect("read").expect("defined");
    assert_eq!(again.bytes(), defined.bytes());
    assert_eq!(b.segments().await.expect("list"), vec![defined.key()]);
}

#[tokio::test]
async fn a_writer_session_that_overrides_the_timeout_cannot_block_a_takeover() {
    let db = fresh().await;
    let mut held = connect(&db.writer_url).await;
    held.batch_execute("SET transaction_timeout = 0")
        .await
        .expect("a session may lift its own default before it begins");
    let a = writer(&db, "a", SHORT).await;
    let txn = held.transaction().await.expect("begin");
    txn.execute("SELECT fbx_append($1, ARRAY[]::text[])", &[&a.epoch()])
        .await
        .expect("holds the lease row");
    #[expect(
        clippy::disallowed_methods,
        reason = "lets writer a's 2 s lease lapse while its session holds the lease row"
    )]
    tokio::time::sleep(PAST_SHORT).await;
    let started = Instant::now();
    let b = writer(&db, "b", Duration::from_secs(30)).await;
    assert_eq!(b.epoch(), 2);
    assert!(
        started.elapsed() < Duration::from_secs(12),
        "{:?}",
        started.elapsed()
    );
    txn.commit()
        .await
        .expect_err("the blocking session was ended");
}

#[tokio::test]
async fn a_renewal_that_waits_past_expiry_is_fenced() {
    let db = fresh().await;
    let mut held = connect(&db.writer_url).await;
    held.batch_execute("SET transaction_timeout = '20s'")
        .await
        .expect("a longer bound for this stand-in for a slow writer, set before it begins");
    let admin = connect(&db.admin_url).await;
    let url = format!("{}?application_name=renewer", db.writer_url);
    let mut a = JournalDb::connect(&url, "a", SHORT).await.expect("lease");
    let leased = Instant::now();
    #[expect(
        clippy::disallowed_methods,
        reason = "starts the held transaction 1.3 s into the 2 s lease, so the renewal waits past expiry"
    )]
    tokio::time::sleep(Duration::from_millis(1300).saturating_sub(leased.elapsed())).await;
    let txn = held.transaction().await.expect("begin");
    txn.execute("SELECT fbx_append($1, ARRAY[]::text[])", &[&a.epoch()])
        .await
        .expect("holds the lease row");
    let release = async {
        wait_on_lock(&admin, "renewer").await;
        #[expect(
            clippy::disallowed_methods,
            reason = "holds the lease row until 2.4 s, past the 2 s lease, before the commit"
        )]
        tokio::time::sleep(Duration::from_millis(2400).saturating_sub(leased.elapsed())).await;
        txn.commit().await.expect("commit");
    };
    let (renewed, ()) = tokio::join!(a.renew(), release);
    assert!(
        renewed
            .expect_err("the lease expired while the renewal waited")
            .is_fenced()
    );
}

#[tokio::test]
async fn a_fenced_writer_cannot_write_through_its_own_connection_either() {
    let db = fresh().await;
    let r = records(12);
    let mut a = writer(&db, "a", SHORT).await;
    a.append(&r[..10]).await.expect("append");
    #[expect(
        clippy::disallowed_methods,
        reason = "lets writer a's 2 s lease lapse in real time (`PAST_SHORT`) before b takes over"
    )]
    tokio::time::sleep(PAST_SHORT).await;
    let _b = writer(&db, "b", Duration::from_secs(30)).await;
    let raw = connect(&db.writer_url).await;
    let lines: Vec<String> = r[10..].iter().map(|x| x.to_line().expect("line")).collect();
    let err = raw
        .execute("SELECT fbx_append($1, $2)", &[&a.epoch(), &lines])
        .await
        .expect_err("fenced");
    assert_eq!(
        err.code().map(tokio_postgres::error::SqlState::code),
        Some("FB002")
    );
    let err = raw
        .execute("SELECT fbx_define_segment($1, 1, 10)", &[&a.epoch()])
        .await
        .expect_err("fenced");
    assert_eq!(
        err.code().map(tokio_postgres::error::SqlState::code),
        Some("FB002")
    );
}

#[tokio::test]
async fn the_database_refuses_generation_rule_breaks() {
    let db = fresh().await;
    let r = records(10);
    let mut w = writer(&db, "a", Duration::from_secs(30)).await;
    let raw = connect(&db.writer_url).await;
    let late_launch = r[0]
        .to_line()
        .expect("line")
        .replace("\"seq\":1,", "\"seq\":100,");
    let err = raw
        .execute(
            "SELECT fbx_append($1, $2)",
            &[&w.epoch(), &vec![late_launch]],
        )
        .await
        .expect_err("an empty journal starts at a launch numbered 1");
    assert_eq!(
        err.code().map(tokio_postgres::error::SqlState::code),
        Some("FB003")
    );
    w.append(&r).await.expect("append");
    let tail = w.tail().await.expect("tail").expect("a tail");
    let other_generation = Record {
        position: fbx_journal::Position::new(Generation::new(7), 11),
        prev: tail.hash,
        ..r[9].clone()
    };
    assert!(
        w.append(&[other_generation])
            .await
            .expect_err("only a recovery changes generation")
            .is_chain_break()
    );
    let second_launch = format!(
        "{{\"account\":null,\"body\":{{\"rule_version\":1}},\"fmt\":1,\"gen\":\"{:032x}\",\"kind\":\"launch\",\"prev\":\"{}\",\"seq\":11,\"time\":\"2026-11-05T00:00:01.000000Z\"}}",
        G1.get(),
        tail.hash
    );
    let err = raw
        .execute(
            "SELECT fbx_append($1, $2)",
            &[&w.epoch(), &vec![second_launch]],
        )
        .await
        .expect_err("a launch after the first record");
    assert_eq!(
        err.code().map(tokio_postgres::error::SqlState::code),
        Some("FB003")
    );
    assert!(
        err.as_db_error()
            .is_some_and(|e| e.message().contains("a launch after the first record")),
        "{err}"
    );
}

#[tokio::test]
async fn install_quotes_unusual_database_and_role_names() {
    let tag: u64 = rand::rng().random();
    let db = fresh_named(
        &format!("fbx-Test {tag:016x}\"x"),
        &format!("Fbx-Writer {tag:016x}"),
        &format!("p'w {tag:016x}"),
    )
    .await;
    let mut w = writer(&db, "a", Duration::from_secs(30)).await;
    w.append(&records(3)).await.expect("the quoted role works");
}

#[tokio::test]
async fn two_first_writers_at_once_get_one_lease_and_one_held() {
    let db = fresh().await;
    let (x, y) = tokio::join!(
        JournalDb::connect(&db.writer_url, "x", Duration::from_secs(30)),
        JournalDb::connect(&db.writer_url, "y", Duration::from_secs(30)),
    );
    let held = [&x, &y]
        .iter()
        .filter(|r| r.as_ref().is_err_and(fbx_io::IoError::is_held))
        .count();
    let won = [&x, &y].iter().filter(|r| r.is_ok()).count();
    assert_eq!((won, held), (1, 1));
}

#[tokio::test]
async fn a_temporary_lease_table_does_not_fool_the_lease_check() {
    let db = fresh().await;
    let r = records(12);
    let mut a = writer(&db, "a", SHORT).await;
    a.append(&r[..10]).await.expect("append");
    #[expect(
        clippy::disallowed_methods,
        reason = "lets writer a's 2 s lease lapse in real time (`PAST_SHORT`) before b takes over"
    )]
    tokio::time::sleep(PAST_SHORT).await;
    let _b = writer(&db, "b", Duration::from_secs(30)).await;
    let admin = connect(&db.admin_url).await;
    let grant: String = admin
        .query_one(
            "SELECT format('GRANT TEMPORARY ON DATABASE %I TO %I', current_database(), $1::text)",
            &[&db.role],
        )
        .await
        .expect("format")
        .get(0);
    admin
        .batch_execute(&grant)
        .await
        .expect("let this writer make temporary tables");
    let raw = connect(&db.writer_url).await;
    raw.batch_execute(
        "CREATE TEMP TABLE lease (id smallint, epoch bigint, holder text, expires_at timestamptz); \
         INSERT INTO lease VALUES (1, 1, 'a', now() + interval '1 hour')",
    )
    .await
    .expect("a temporary lease table that would pass an unqualified check");
    let shadow: i64 = raw
        .query_one("SELECT epoch FROM lease WHERE id = 1", &[])
        .await
        .expect("the session sees its temporary lease first")
        .get(0);
    assert_eq!(shadow, a.epoch());
    let lines: Vec<String> = r[10..].iter().map(|x| x.to_line().expect("line")).collect();
    let err = raw
        .execute("SELECT fbx_append($1, $2)", &[&a.epoch(), &lines])
        .await
        .expect_err("fenced");
    assert_eq!(
        err.code().map(tokio_postgres::error::SqlState::code),
        Some("FB002")
    );
}

fn sqlstate(err: &tokio_postgres::Error) -> Option<&str> {
    err.code().map(tokio_postgres::error::SqlState::code)
}

async fn new_login_role(db: &Db, create_on_public: bool) -> String {
    let tag: u64 = rand::rng().random();
    let role = format!("fbx_other_{tag:016x}");
    let password = format!("pw{tag:016x}");
    let admin = connect(&db.admin_url).await;
    let statements: String = admin
        .query_one(
            "SELECT format('CREATE ROLE %I LOGIN PASSWORD %L; GRANT CONNECT ON DATABASE %I TO %I', \
                           $1::text, $2::text, current_database(), $1::text)",
            &[&role, &password],
        )
        .await
        .expect("format")
        .get(0);
    admin
        .batch_execute(&statements)
        .await
        .expect("a new login role");
    if create_on_public {
        let grant: String = admin
            .query_one(
                "SELECT format('GRANT CREATE ON SCHEMA public TO %I', $1::text)",
                &[&role],
            )
            .await
            .expect("format")
            .get(0);
        admin.batch_execute(&grant).await.expect("CREATE on public");
    }
    with_user(&db.admin_url, &encode(&role), &encode(&password))
}

fn micros(row: &tokio_postgres::Row) -> i64 {
    row.get(0)
}

#[tokio::test]
async fn the_lease_clock_reads_the_database_clock() {
    let db = fresh().await;
    let admin = connect(&db.admin_url).await;
    let read = "SELECT (extract(epoch FROM pg_catalog.clock_timestamp()) * 1000000)::bigint";
    let before = micros(&admin.query_one(read, &[]).await.expect("the clock"));
    let lease = micros(
        &admin
            .query_one(
                "SELECT (extract(epoch FROM public.fbx_now()) * 1000000)::bigint",
                &[],
            )
            .await
            .expect("the lease clock"),
    );
    let after = micros(&admin.query_one(read, &[]).await.expect("the clock"));
    assert!(
        before <= lease && lease <= after,
        "the lease clock {lease} lies between {before} and {after}"
    );
}

#[tokio::test]
async fn an_expired_lease_is_taken_once_the_lease_clock_passes_it() {
    let db = fresh().await;
    let mut a = writer(&db, "a", MAX_LEASE).await;
    let admin = connect(&db.admin_url).await;
    let t0 = micros(
        &admin
            .query_one(
                "SELECT (extract(epoch FROM pg_catalog.clock_timestamp()) * 1000000)::bigint",
                &[],
            )
            .await
            .expect("the clock"),
    );
    let before = lease_row(&admin).await;
    advance_lease_clock(&db.admin_url, MAX_LEASE).await;
    assert_eq!(
        lease_row(&admin).await,
        before,
        "the lease row is untouched"
    );
    let moved = micros(
        &admin
            .query_one(
                "SELECT (extract(epoch FROM public.fbx_now()) * 1000000)::bigint",
                &[],
            )
            .await
            .expect("the lease clock"),
    );
    let step = i64::try_from(MAX_LEASE.as_micros()).expect("microseconds");
    assert!(
        moved >= t0 + step,
        "the lease clock {moved} is at least {step} past {t0}"
    );
    let b = writer(&db, "b", MAX_LEASE).await;
    assert_eq!(b.epoch(), a.epoch() + 1);
    assert!(a.append(&records(3)).await.expect_err("fenced").is_fenced());
}

#[tokio::test]
async fn a_moved_lease_clock_is_seen_by_a_session_that_read_it_before() {
    let db = fresh().await;
    let mut a = writer(&db, "a", MAX_LEASE).await;
    a.renew().await.expect("a renewal while the lease is live");
    let admin = connect(&db.admin_url).await;
    let before = lease_row(&admin).await;
    advance_lease_clock(&db.admin_url, MAX_LEASE).await;
    assert_eq!(
        lease_row(&admin).await,
        before,
        "the lease row is untouched"
    );
    assert!(
        a.renew()
            .await
            .expect_err("the moved clock has passed the lease")
            .is_fenced()
    );
}

#[tokio::test]
async fn a_released_lease_is_taken_at_once_by_the_next_writer() {
    let db = fresh().await;
    let a = writer(&db, "a", MAX_LEASE).await;
    let epoch = a.epoch();
    a.release().await.expect("a live lease is released");
    assert_eq!(
        lease_row(&connect(&db.admin_url).await).await,
        (epoch, "a".to_owned(), "-infinity".to_owned())
    );
    let b = writer(&db, "b", MAX_LEASE).await;
    assert_eq!(b.epoch(), epoch + 1);
}

#[tokio::test]
async fn a_writer_that_released_its_lease_cannot_write() {
    let db = fresh().await;
    let r = records(12);
    let mut a = writer(&db, "a", MAX_LEASE).await;
    a.append(&r[..10]).await.expect("append");
    let epoch = a.epoch();
    a.release().await.expect("a live lease is released");
    let raw = connect(&db.writer_url).await;
    let lines: Vec<String> = r[10..].iter().map(|x| x.to_line().expect("line")).collect();
    let err = raw
        .execute("SELECT fbx_append($1, $2)", &[&epoch, &lines])
        .await
        .expect_err("a released epoch is fenced");
    assert_eq!(sqlstate(&err), Some("FB002"), "{err}");
    let ttl = i64::try_from(MAX_LEASE.as_millis()).expect("milliseconds");
    let err = raw
        .execute("SELECT fbx_renew($1, $2)", &[&epoch, &ttl])
        .await
        .expect_err("a released lease is not renewed");
    assert_eq!(sqlstate(&err), Some("FB002"), "{err}");
}

#[tokio::test]
async fn a_release_after_a_takeover_is_fenced_and_leaves_the_new_lease() {
    let db = fresh().await;
    let a = writer(&db, "a", MAX_LEASE).await;
    advance_lease_clock(&db.admin_url, MAX_LEASE).await;
    let mut b = writer(&db, "b", MAX_LEASE).await;
    assert!(
        a.release()
            .await
            .expect_err("a lost lease is not released")
            .is_fenced()
    );
    b.append(&records(3)).await.expect("the new writer appends");
}

#[tokio::test]
async fn a_release_after_its_lease_lapsed_is_fenced_and_changes_nothing() {
    let db = fresh().await;
    let a = writer(&db, "a", MAX_LEASE).await;
    let epoch = a.epoch();
    advance_lease_clock(&db.admin_url, MAX_LEASE).await;
    let admin = connect(&db.admin_url).await;
    let before = lease_row(&admin).await;
    assert!(
        a.release()
            .await
            .expect_err("a lapsed lease is not released")
            .is_fenced()
    );
    let after = lease_row(&admin).await;
    assert_eq!(after, before, "the lease row is untouched");
    assert_ne!(after.2, "-infinity");
    let b = writer(&db, "b", MAX_LEASE).await;
    assert_eq!(b.epoch(), epoch + 1);
}

#[tokio::test]
async fn a_held_or_frozen_lease_clock_only_moves_forward() {
    let db = fresh().await;
    let _a = writer(&db, "a", MAX_LEASE).await;
    let admin = connect(&db.admin_url).await;
    let read = "SELECT (extract(epoch FROM public.fbx_now()) * 1000000)::bigint";
    let expiry = micros(
        &admin
            .query_one(
                "SELECT (extract(epoch FROM expires_at) * 1000000)::bigint FROM lease WHERE id = 1",
                &[],
            )
            .await
            .expect("the lease expiry"),
    );
    hold_lease_clock(&db.admin_url).await;
    let held = micros(&admin.query_one(read, &[]).await.expect("the held clock"));
    assert_eq!(held, expiry - 1_000, "held a millisecond inside the lease");
    advance_lease_clock(&db.admin_url, Duration::from_millis(1)).await;
    let moved = micros(&admin.query_one(read, &[]).await.expect("the moved clock"));
    assert_eq!(
        moved,
        held + 1_000,
        "one step on from the held time, not back to the real clock"
    );
    freeze_lease_clock(&db.admin_url).await;
    let frozen = micros(&admin.query_one(read, &[]).await.expect("the frozen clock"));
    assert_eq!(frozen, moved, "a freeze keeps the time it finds");
    advance_lease_clock(&db.admin_url, Duration::from_millis(5)).await;
    let later = micros(&admin.query_one(read, &[]).await.expect("the stepped clock"));
    assert_eq!(
        later,
        frozen + 5_000,
        "a frozen clock moves by its steps only"
    );
}

#[tokio::test]
async fn no_role_but_the_owner_can_replace_the_lease_clock() {
    let db = fresh().await;
    let replace = "CREATE OR REPLACE FUNCTION public.fbx_now() RETURNS timestamptz \
                   LANGUAGE sql AS $$ SELECT 'infinity'::timestamptz $$";
    let err = connect(&db.writer_url)
        .await
        .batch_execute(replace)
        .await
        .expect_err("the writer role cannot replace the lease clock");
    assert_eq!(sqlstate(&err), Some("42501"), "{err}");
    let other = new_login_role(&db, true).await;
    let err = connect(&other)
        .await
        .batch_execute(replace)
        .await
        .expect_err("a role with CREATE on the schema cannot replace it either");
    assert_eq!(sqlstate(&err), Some("42501"), "{err}");
    assert!(
        err.as_db_error()
            .is_some_and(|e| e.message() == "must be owner of function fbx_now"),
        "{err}"
    );
    let row = connect(&db.admin_url)
        .await
        .query_one(
            "SELECT pg_get_userbyid(proowner)::text = current_user::text, prosrc FROM pg_proc \
             WHERE oid = 'public.fbx_now()'::regprocedure",
            &[],
        )
        .await
        .expect("the lease clock is still there");
    assert!(
        row.get::<_, bool>(0),
        "the admin still owns the lease clock"
    );
    assert_eq!(
        row.get::<_, String>(1).trim(),
        "SELECT pg_catalog.clock_timestamp()"
    );
}

#[tokio::test]
async fn a_temporary_fbx_now_does_not_fool_the_lease_check() {
    let db = fresh().await;
    let a = writer(&db, "a", MAX_LEASE).await;
    advance_lease_clock(&db.admin_url, MAX_LEASE).await;
    let admin = connect(&db.admin_url).await;
    let grant: String = admin
        .query_one(
            "SELECT format('GRANT TEMPORARY ON DATABASE %I TO %I', current_database(), $1::text)",
            &[&db.role],
        )
        .await
        .expect("format")
        .get(0);
    admin
        .batch_execute(&grant)
        .await
        .expect("let this writer make temporary objects");
    let raw = connect(&db.writer_url).await;
    raw.batch_execute(
        "CREATE FUNCTION pg_temp.fbx_now() RETURNS timestamptz LANGUAGE sql \
         AS $$ SELECT '-infinity'::timestamptz $$",
    )
    .await
    .expect("a temporary lease clock that would keep any lease live");
    let shadow: bool = raw
        .query_one("SELECT pg_temp.fbx_now() = '-infinity'", &[])
        .await
        .expect("the session has its temporary lease clock")
        .get(0);
    assert!(shadow);
    let lines: Vec<String> = records(3)
        .iter()
        .map(|x| x.to_line().expect("line"))
        .collect();
    let err = raw
        .execute("SELECT fbx_append($1, $2)", &[&a.epoch(), &lines])
        .await
        .expect_err("fenced");
    assert_eq!(sqlstate(&err), Some("FB002"), "{err}");
}

#[tokio::test]
async fn a_role_that_is_not_the_writer_cannot_release_the_lease() {
    let db = fresh().await;
    let mut w = writer(&db, "a", MAX_LEASE).await;
    let other = new_login_role(&db, false).await;
    let err = connect(&other)
        .await
        .execute("SELECT public.fbx_release($1)", &[&w.epoch()])
        .await
        .expect_err("only the writer role may release");
    assert_eq!(sqlstate(&err), Some("42501"), "{err}");
    w.append(&records(3))
        .await
        .expect("the writer still appends");
}

#[tokio::test]
async fn the_lease_functions_keep_definer_rights_and_a_fixed_search_path() {
    let db = fresh().await;
    let rows = connect(&db.admin_url)
        .await
        .query(
            "SELECT proname::text, prosecdef, proconfig FROM pg_proc \
             WHERE pronamespace = 'public'::regnamespace AND proname = ANY($1) ORDER BY proname",
            &[&vec![
                "fbx_check_lease",
                "fbx_acquire",
                "fbx_renew",
                "fbx_release",
            ]],
        )
        .await
        .expect("the lease functions");
    let found: Vec<(String, bool, Option<Vec<String>>)> = rows
        .iter()
        .map(|row| (row.get(0), row.get(1), row.get(2)))
        .collect();
    let fixed = Some(vec!["search_path=pg_catalog, pg_temp".to_owned()]);
    assert_eq!(
        found,
        ["fbx_acquire", "fbx_check_lease", "fbx_release", "fbx_renew"]
            .into_iter()
            .map(|name| (name.to_owned(), true, fixed.clone()))
            .collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn malformed_lines_are_refused_and_every_accepted_line_segments() {
    let db = fresh().await;
    let r = records(10);
    let mut w = writer(&db, "a", Duration::from_secs(30)).await;
    w.append(&r[..5]).await.expect("append");
    let tail = w.tail().await.expect("tail").expect("a tail");
    let generation = format!("{:032x}", G1.get());
    let prev = tail.hash.to_string();
    let raw = connect(&db.writer_url).await;
    let bad = [
        format!(
            "{{\"account\":null,\"body\":{{}},\"fmt\":1,\"gen\":\"{generation}\",\"kind\":\"mystery\",\"prev\":\"{prev}\",\"seq\":6,\"time\":\"2026-11-05T00:00:01.000000Z\"}}"
        ),
        format!(
            "{{\"account\":null,\"body\":{{}},\"fmt\":1,\"gen\":\"{:032x}\",\"kind\":\"region_loss_recovery\",\"prev\":\"{prev}\",\"seq\":6,\"time\":\"2026-11-05T00:00:01.000000Z\"}}",
            9
        ),
        format!(
            "{{\"account\":null,\"body\":{{\"error_ns\":1,\"offset_ns\":0}},\"fmt\":1,\"gen\":\"{generation}\",\"kind\":\"clock_sample\",\"prev\":\"{prev}\",\"seq\":null,\"time\":\"2026-11-05T00:00:01.000000Z\"}}"
        ),
        format!(
            "{{\"account\":null,\"body\":{{\"error_ns\":1,\"offset_ns\":0}},\"fmt\":1,\"gen\":\"{generation}\",\"kind\":\"clock_sample\",\"seq\":6,\"time\":\"2026-11-05T00:00:01.000000Z\"}}"
        ),
        "not json".to_owned(),
        r[5].to_line().expect("line").replacen("\"fmt\":1,", "", 1),
    ];
    for line in bad {
        let err = raw
            .execute(
                "SELECT fbx_append($1, $2)",
                &[&w.epoch(), &vec![line.clone()]],
            )
            .await
            .expect_err(&line);
        assert_eq!(
            err.code().map(tokio_postgres::error::SqlState::code),
            Some("FB003"),
            "{line}: {err}"
        );
    }
    w.append(&r[5..]).await.expect("append");
    w.define_segment(1, 10)
        .await
        .expect("every accepted line segments");
}

#[tokio::test]
async fn the_database_refuses_an_envelope_that_breaks_record_format_1() {
    let db = fresh().await;
    let r = records(6);
    let mut w = writer(&db, "a", Duration::from_secs(30)).await;
    w.append(&r[..5]).await.expect("append");
    let raw = connect(&db.writer_url).await;
    let next: serde_json::Value =
        serde_json::from_str(&r[5].to_line().expect("line")).expect("JSON");
    let with = |key: &str, value: Option<serde_json::Value>| {
        let mut v = next.clone();
        let map = v.as_object_mut().expect("an object");
        match value {
            Some(x) => map.insert(key.to_owned(), x),
            None => map.remove(key),
        };
        v.to_string()
    };
    let bad = [
        ("no fmt", with("fmt", None)),
        ("fmt 0", with("fmt", Some(json!(0)))),
        ("fmt -1", with("fmt", Some(json!(-1)))),
        ("fmt 1.5", with("fmt", Some(json!(1.5)))),
        ("fmt 1.0", with("fmt", Some(json!(1.0)))),
        ("fmt \"1\"", with("fmt", Some(json!("1")))),
        ("fmt true", with("fmt", Some(json!(true)))),
        ("fmt null", with("fmt", Some(serde_json::Value::Null))),
        ("fmt 2", with("fmt", Some(json!(2)))),
        ("an extra key", with("extra", Some(json!(1)))),
        (
            "a 31-hex account",
            with("account", Some(json!("0".repeat(31)))),
        ),
        (
            "a 33-hex account",
            with("account", Some(json!("0".repeat(33)))),
        ),
        (
            "an upper-case account",
            with("account", Some(json!("A".repeat(32)))),
        ),
        ("a numeric account", with("account", Some(json!(1)))),
        ("seq 1.5", with("seq", Some(json!(1.5)))),
        ("seq true", with("seq", Some(json!(true)))),
        ("seq \"6\"", with("seq", Some(json!("6")))),
    ];
    for (what, line) in bad {
        let err = raw
            .execute(
                "SELECT fbx_append($1, $2)",
                &[&w.epoch(), &vec![line.clone()]],
            )
            .await
            .expect_err(what);
        assert_eq!(
            err.code().map(tokio_postgres::error::SqlState::code),
            Some("FB003"),
            "{what}: {err}"
        );
    }
    w.append(&r[5..])
        .await
        .expect("the unchanged line is taken");
    let tail = w.tail().await.expect("tail").expect("a tail");
    let released = format!(
        "{{\"account\":\"{:032x}\",\"body\":{{}},\"fmt\":1,\"gen\":\"{:032x}\",\"kind\":\"segment_confirmed\",\"prev\":\"{}\",\"seq\":7,\"time\":\"2026-11-05T00:00:07.000000Z\"}}",
        1,
        G1.get(),
        tail.hash
    );
    let err = raw
        .execute("SELECT fbx_append($1, $2)", &[&w.epoch(), &vec![released]])
        .await
        .expect_err("a kind Rust cannot read yet");
    assert_eq!(
        err.code().map(tokio_postgres::error::SqlState::code),
        Some("FB003"),
        "{err}"
    );
}

#[tokio::test]
async fn the_database_refuses_an_envelope_spelled_other_than_canonically() {
    let db = fresh().await;
    let r = records(6);
    let mut w = writer(&db, "a", Duration::from_secs(30)).await;
    w.append(&r[..5]).await.expect("append");
    let raw = connect(&db.writer_url).await;
    let line = r[5].to_line().expect("line");
    let fmt_last = format!(
        "{},\"fmt\":1}}",
        line.replacen(",\"fmt\":1", "", 1)
            .strip_suffix('}')
            .expect("a JSON object")
    );
    let spelled = [
        ("fmt 1e0", line.replacen("\"fmt\":1,", "\"fmt\":1e0,", 1)),
        ("seq 6e0", line.replacen("\"seq\":6,", "\"seq\":6e0,", 1)),
        (
            "a repeated key",
            line.replacen("\"fmt\":1,", "\"fmt\":1,\"fmt\":1,", 1),
        ),
        (
            "a space in the envelope",
            line.replacen("\"fmt\":1,", "\"fmt\": 1,", 1),
        ),
        (
            "an escaped hex digit",
            line.replacen("\"gen\":\"6", "\"gen\":\"\\u0036", 1),
        ),
        ("fmt after the other keys", fmt_last),
    ];
    for (what, bad) in spelled {
        assert_ne!(bad, line, "{what} changes the line");
        let err = raw
            .execute("SELECT fbx_append($1, $2)", &[&w.epoch(), &vec![bad]])
            .await
            .expect_err(what);
        assert_eq!(
            err.code().map(tokio_postgres::error::SqlState::code),
            Some("FB003"),
            "{what}: {err}"
        );
    }
    w.append(&r[5..])
        .await
        .expect("the canonical line is taken");
}

#[tokio::test]
async fn the_database_refuses_a_launch_that_names_an_account() {
    let db = fresh().await;
    let r = records(1);
    let w = writer(&db, "a", Duration::from_secs(30)).await;
    let raw = connect(&db.writer_url).await;
    let launch = r[0].to_line().expect("line").replacen(
        "\"account\":null",
        &format!("\"account\":\"{:032x}\"", 1),
        1,
    );
    let err = raw
        .execute("SELECT fbx_append($1, $2)", &[&w.epoch(), &vec![launch]])
        .await
        .expect_err("a generation's first record concerns no account");
    assert_eq!(
        err.code().map(tokio_postgres::error::SqlState::code),
        Some("FB003"),
        "{err}"
    );
}

#[tokio::test]
async fn the_database_takes_a_book_listing() {
    let db = fresh().await;
    let r = records(1);
    let mut w = writer(&db, "a", Duration::from_secs(30)).await;
    w.append(&r).await.expect("the launch");
    let tail = w.tail().await.expect("tail").expect("a tail");
    let mut chain = Chain::resume(tail, RecordFormat::One, None);
    let listed = chain
        .append(UtcMicros::new(T0), None, Body::BookListed)
        .expect("the listing");
    w.append(&[listed])
        .await
        .expect("the database takes book_listed");
}

#[tokio::test]
async fn the_database_refuses_a_time_that_is_not_a_real_instant_from_1970() {
    let db = fresh().await;
    let r = records(6);
    let mut w = writer(&db, "a", Duration::from_secs(30)).await;
    w.append(&r[..5]).await.expect("append");
    let raw = connect(&db.writer_url).await;
    let line = r[5].to_line().expect("line");
    for (what, time) in [
        ("month 13", "2026-13-05T00:00:07.000000Z"),
        ("before 1970", "1969-12-31T23:59:59.000000Z"),
        ("day 32", "2026-11-32T00:00:07.000000Z"),
    ] {
        let at = line.find("\"time\":\"").expect("a time") + 8;
        let bad = format!("{}{time}{}", &line[..at], &line[at + 27..]);
        let err = raw
            .execute(
                "SELECT fbx_append($1, $2)",
                &[&w.epoch(), &vec![bad.clone()]],
            )
            .await
            .expect_err(what);
        assert_eq!(
            err.code().map(tokio_postgres::error::SqlState::code),
            Some("FB003"),
            "{what}: {bad}: {err}"
        );
        assert!(
            err.as_db_error()
                .is_some_and(|e| e.message().contains("time")),
            "{what} is refused for its time: {err}"
        );
    }
    w.append(&r[5..])
        .await
        .expect("the line with its real time is taken");
}

#[tokio::test]
async fn the_database_refuses_a_recovery_that_names_an_account() {
    let db = fresh().await;
    let r = records(3);
    let mut w = writer(&db, "a", Duration::from_secs(30)).await;
    w.append(&r).await.expect("append");
    let tail = w.tail().await.expect("tail").expect("a tail");
    let raw = connect(&db.writer_url).await;
    let recovery = |account: &str| {
        format!(
            "{{\"account\":{account},\"body\":{{\"orphaned\":[],\"parent_gen\":\"{:032x}\",\"parent_hash\":\"{}\",\"parent_seq\":3}},\"fmt\":1,\"gen\":\"{:032x}\",\"kind\":\"region_loss_recovery\",\"prev\":\"{}\",\"seq\":4,\"time\":\"2026-11-05T01:00:00.000000Z\"}}",
            G1.get(),
            tail.hash,
            0x0bad_cafe_u128,
            tail.hash
        )
    };
    let err = raw
        .execute(
            "SELECT fbx_append($1, $2)",
            &[&w.epoch(), &vec![recovery(&format!("\"{:032x}\"", 1))]],
        )
        .await
        .expect_err("a generation's first record concerns no account");
    assert!(
        err.as_db_error()
            .is_some_and(|e| e.message().contains("concerns no account")),
        "{err}"
    );
    raw.execute(
        "SELECT fbx_append($1, $2)",
        &[&w.epoch(), &vec![recovery("null")]],
    )
    .await
    .expect("the same recovery with no account is taken");
}

#[tokio::test]
async fn install_refuses_a_foreign_role_before_it_touches_the_database() {
    let tag: u64 = rand::rng().random();
    let base = admin_base();
    let root = connect(&base).await;
    let role = format!("fbx_foreign_{tag:016x}");
    root.batch_execute(&format!("CREATE ROLE {role} LOGIN PASSWORD 'x'"))
        .await
        .expect("a role install did not make");
    let name = format!("fbx_test_{tag:016x}");
    root.batch_execute(&format!("CREATE DATABASE {name}"))
        .await
        .expect("a test database");
    let _database = Dropped::new(&base, &name);
    let mut admin = connect(&with_database(&base, &name)).await;
    install(&mut admin, &role, "pw")
        .await
        .expect_err("a role install did not make");
    let migrated: bool = admin
        .query_one("SELECT to_regclass('public.journal') IS NOT NULL", &[])
        .await
        .expect("a lookup")
        .get(0);
    assert!(!migrated, "the refusal came before any migration");
}

#[tokio::test]
async fn an_install_that_fails_part_way_leaves_no_role_behind() {
    let tag: u64 = rand::rng().random();
    let base = admin_base();
    let root = connect(&base).await;
    let name = format!("fbx_test_{tag:016x}");
    root.batch_execute(&format!("CREATE DATABASE {name}"))
        .await
        .expect("a test database");
    let _database = Dropped::new(&base, &name);
    let mut admin = connect(&with_database(&base, &name)).await;
    install(&mut admin, &format!("fbx_first_{tag:016x}"), "pw")
        .await
        .expect("a first install");
    admin
        .batch_execute("DROP FUNCTION public.fbx_define_segment(bigint, bigint, bigint)")
        .await
        .expect("a function the grants name is gone, so the last grant fails");
    let role = format!("fbx_second_{tag:016x}");
    install(&mut admin, &role, "pw")
        .await
        .expect_err("the grant fails");
    let exists: bool = admin
        .query_one(
            "SELECT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = $1)",
            &[&role],
        )
        .await
        .expect("a lookup")
        .get(0);
    assert!(
        !exists,
        "a failed install leaves no role that a retry would refuse"
    );
}

#[tokio::test]
async fn install_refuses_a_role_that_already_exists() {
    let tag: u64 = rand::rng().random();
    let base = admin_base();
    let root = connect(&base).await;
    let role = format!("fbx_existing_{tag:016x}");
    root.batch_execute(&format!("CREATE ROLE {role} LOGIN SUPERUSER PASSWORD 'x'"))
        .await
        .expect("a pre-existing privileged role");
    let name = format!("fbx_test_{tag:016x}");
    root.batch_execute(&format!("CREATE DATABASE {name}"))
        .await
        .expect("a test database");
    let _database = Dropped::new(&base, &name);
    let mut admin = connect(&with_database(&base, &name)).await;
    let err = install(&mut admin, &role, "pw")
        .await
        .expect_err("an existing role");
    assert!(err.to_string().contains("already exists"), "{err}");
}

#[tokio::test]
async fn a_contender_facing_a_live_lease_is_refused_at_once_and_ends_nothing() {
    let db = fresh().await;
    let mut held = connect(&db.writer_url).await;
    held.batch_execute("SET transaction_timeout = '20s'")
        .await
        .expect("a longer bound");
    let a = writer(&db, "a", Duration::from_secs(30)).await;
    let txn = held.transaction().await.expect("begin");
    txn.execute("SELECT fbx_append($1, ARRAY[]::text[])", &[&a.epoch()])
        .await
        .expect("a live writer's transaction");
    let started = Instant::now();
    let err = JournalDb::connect(&db.writer_url, "b", Duration::from_secs(30))
        .await
        .expect_err("held");
    assert!(err.is_held(), "{err}");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    txn.commit()
        .await
        .expect("the live writer's transaction was not ended");
}

#[tokio::test]
async fn the_database_accepts_every_published_record_kind() {
    #[derive(serde::Deserialize)]
    struct Line {
        line: String,
    }
    let published: Vec<Line> =
        serde_json::from_str(include_str!("../../fbx-journal/tests/record_lines.json"))
            .expect("the published lines");
    let records: Vec<Record> = published
        .iter()
        .map(|l| Record::parse_line(&l.line).expect("parses"))
        .collect();
    let recovery = records
        .iter()
        .position(|r| matches!(r.body, Body::RegionLossRecovery { .. }))
        .expect("a recovery");
    let Body::RegionLossRecovery { parent, .. } = &records[recovery].body else {
        unreachable!()
    };
    let kept: Vec<Record> = records
        .iter()
        .filter(|r| r.position.generation() != G1 || r.position.seq() <= parent.position.seq())
        .cloned()
        .collect();
    let db = fresh().await;
    let mut w = writer(&db, "a", Duration::from_secs(30)).await;
    w.append(&kept).await.expect("every kind is accepted");
    let first_gen_end = parent.position.seq();
    w.define_segment(1, first_gen_end)
        .await
        .expect("the first generation");
    let last = kept.last().expect("records").position.seq();
    let second = w
        .define_segment(first_gen_end + 1, last)
        .await
        .expect("the second generation, every new kind in it");
    assert_eq!(second.last(), last);
}

async fn stalling_proxy(
    to: String,
    stalled: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> std::net::SocketAddr {
    use std::sync::atomic::Ordering;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let addr = listener.local_addr().expect("an address");
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let Ok(server) = tokio::net::TcpStream::connect(&to).await else {
                continue;
            };
            for (mut from, mut into) in [(client.into_split(), server.into_split())]
                .into_iter()
                .flat_map(|((cr, cw), (sr, sw))| [(cr, sw), (sr, cw)])
            {
                let stalled = std::sync::Arc::clone(&stalled);
                tokio::spawn(async move {
                    use tokio::io::{AsyncReadExt, AsyncWriteExt};
                    let mut buf = vec![0; 64 * 1024];
                    while let Ok(n) = from.read(&mut buf).await {
                        if n == 0 {
                            break;
                        }
                        while stalled.load(Ordering::SeqCst) {
                            #[expect(
                                clippy::disallowed_methods,
                                reason = "the stalling proxy holds each chunk in 50 ms steps while it is stalled"
                            )]
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                        let Some(chunk) = buf.get(..n) else { break };
                        if into.write_all(chunk).await.is_err() {
                            break;
                        }
                    }
                });
            }
        }
    });
    addr
}

#[tokio::test]
async fn a_statement_on_a_connection_that_stops_answering_fails_within_its_bound() {
    let db = fresh().await;
    let (scheme, rest) = db.writer_url.split_once("://").expect("a URL");
    let (credentials, rest) = rest.split_once('@').expect("credentials");
    let (host, database) = rest.split_once('/').expect("a database");
    let stalled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let proxy = stalling_proxy(host.to_owned(), std::sync::Arc::clone(&stalled)).await;
    let through = format!("{scheme}://{credentials}@{proxy}/{database}");
    let journal = JournalDb::connect(&through, "a", Duration::from_secs(30))
        .await
        .expect("the lease is free");
    stalled.store(true, std::sync::atomic::Ordering::SeqCst);
    let started = Instant::now();
    let answer = tokio::time::timeout(Duration::from_secs(10), journal.tail())
        .await
        .expect("the statement gives up on its own within 10 s");
    assert!(answer.is_err(), "no answer is an error, not a hang");
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "{:?}",
        started.elapsed()
    );
}

/// A proxy to `to` that, while `armed` is set, holds every chunk the client sends for `hold`
/// before passing it on, and passes everything else straight through: a writer that stalls
/// before each message, as a starved process does.
async fn stalled_writer_proxy(
    to: String,
    armed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    hold: Duration,
) -> std::net::SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let addr = listener.local_addr().expect("an address");
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let Ok(server) = tokio::net::TcpStream::connect(&to).await else {
                continue;
            };
            let ((mut client_read, mut client_write), (mut server_read, mut server_write)) =
                (client.into_split(), server.into_split());
            tokio::spawn(async move {
                let _ = tokio::io::copy(&mut server_read, &mut client_write).await;
            });
            let armed = std::sync::Arc::clone(&armed);
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = vec![0; 64 * 1024];
                while let Ok(n) = client_read.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    if armed.load(std::sync::atomic::Ordering::SeqCst) {
                        #[expect(
                            clippy::disallowed_methods,
                            reason = "the proxy holds each message for `hold`, as a starved writer would"
                        )]
                        tokio::time::sleep(hold).await;
                    }
                    let Some(chunk) = buf.get(..n) else { break };
                    if server_write.write_all(chunk).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    addr
}

#[tokio::test]
async fn a_segment_definition_keeps_no_transaction_open_while_the_writer_stalls() {
    let db = fresh().await;
    let (scheme, rest) = db.writer_url.split_once("://").expect("a URL");
    let (credentials, rest) = rest.split_once('@').expect("credentials");
    let (host, database) = rest.split_once('/').expect("a database");
    let armed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let bounds = JournalBounds {
        statement: MAX_LEASE,
        ..JournalBounds::PRODUCTION
    };
    let hold = bounds.transaction + TICK + TICK;
    let proxy = stalled_writer_proxy(host.to_owned(), std::sync::Arc::clone(&armed), hold).await;
    let through = format!("{scheme}://{credentials}@{proxy}/{database}");
    let mut w = JournalDb::connect_with(&through, "a", Duration::from_secs(30), bounds)
        .await
        .expect("the lease is free");
    w.append(&records(20)).await.expect("append");
    armed.store(true, std::sync::atomic::Ordering::SeqCst);
    let defined = w.define_segment(1, 10).await;
    armed.store(false, std::sync::atomic::Ordering::SeqCst);
    let defined = defined.expect(
        "a writer stalled before each message holds no transaction, so the segment is defined",
    );
    assert_eq!(defined.last(), 10);
    assert_eq!(
        w.tail()
            .await
            .expect("the writer's session is still open")
            .map(|c| c.position.seq()),
        Some(20)
    );
}

#[tokio::test]
async fn a_committed_segments_read_back_outlasts_the_statement_bound() {
    let db = fresh().await;
    let r = records(20);
    let (scheme, rest) = db.writer_url.split_once("://").expect("a URL");
    let (credentials, rest) = rest.split_once('@').expect("credentials");
    let (host, database) = rest.split_once('/').expect("a database");
    let armed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let bounds = JournalBounds {
        statement: Duration::from_millis(400),
        transaction: Duration::from_millis(200),
        ..JournalBounds::PRODUCTION
    };
    let proxy = stalled_writer_proxy(
        host.to_owned(),
        std::sync::Arc::clone(&armed),
        fbx_budget::SEGMENT_READ_BOUND / 7,
    )
    .await;
    let through = format!("{scheme}://{credentials}@{proxy}/{database}");
    let mut w = JournalDb::connect_with(&through, "a", Duration::from_secs(30), bounds)
        .await
        .expect("the lease is free");
    w.append(&r).await.expect("append");
    w.define_segment(1, 20)
        .await
        .expect("the segment is committed");
    let expected = Segment::cut(&r).expect("cut");
    armed.store(true, std::sync::atomic::Ordering::SeqCst);
    let read = w.segment(1).await;
    armed.store(false, std::sync::atomic::Ordering::SeqCst);
    let read = read.expect("the committed read-back has its own bound, over the statement bound");
    assert_eq!(read.expect("defined").bytes(), expected.bytes());
}

#[tokio::test]
async fn a_committed_segments_read_back_outlasts_the_writers_server_bound() {
    let db = fresh().await;
    let r = records(20);
    let bounds = JournalBounds {
        statement: Duration::from_millis(700),
        transaction: Duration::from_millis(500),
        ..JournalBounds::PRODUCTION
    };
    let mut w = JournalDb::connect_with(&db.writer_url, "a", Duration::from_secs(30), bounds)
        .await
        .expect("the lease is free");
    w.append(&r).await.expect("append");
    w.define_segment(1, 20)
        .await
        .expect("the segment is committed");
    let expected = Segment::cut(&r).expect("cut");
    let admin = connect(&db.admin_url).await;
    admin
        .batch_execute("BEGIN; LOCK TABLE public.journal IN ACCESS EXCLUSIVE MODE")
        .await
        .expect("hold the rows the rebuild reads");
    let release = tokio::spawn(async move {
        #[expect(
            clippy::disallowed_methods,
            reason = "holds the rows past the writer's server bound, as a loaded database would"
        )]
        tokio::time::sleep(Duration::from_millis(600)).await;
        admin.batch_execute("COMMIT").await.expect("commit");
    });
    let read = w
        .segment(1)
        .await
        .expect("the committed read-back outlasts the writer's server bound");
    release.await.expect("the rows are released");
    assert_eq!(
        read.expect("defined").bytes(),
        expected.bytes(),
        "the read-back rebuilds the committed segment"
    );
    assert_eq!(
        w.timeout_ms_for_test("transaction_timeout").await,
        i64::try_from(bounds.transaction.as_millis()).expect("milliseconds"),
        "the writer's own server bound is put back after the read"
    );
}

#[tokio::test]
async fn a_maximum_size_committed_segment_reads_back_whole_and_restores_its_session() {
    let db = fresh().await;
    let limit = fbx_budget::SEGMENT_BODY_MAX;
    let (mut chain, launch) = Chain::launch(G1, UtcMicros::new(T0), 1).expect("launch");
    let mut all = vec![launch];
    let mut next = 1_u64;
    for i in 1..=6_u64 {
        let ids: Vec<u64> = (next..next + 100_000).collect();
        next = next.saturating_add(100_000);
        all.push(
            chain
                .append(
                    UtcMicros::new(T0 + i * 1000),
                    Some(AccountId::new(1)),
                    Body::CancelAll {
                        cancelled: ids,
                        queued: vec![],
                    },
                )
                .expect("append"),
        );
    }
    let bytes: usize = all
        .iter()
        .map(|r| r.to_line().expect("line").len() + 1)
        .sum();
    assert!(
        bytes * 10 > limit * 9 && bytes <= limit,
        "the generated segment is near the body limit: {bytes} of {limit}"
    );
    let bounds = JournalBounds {
        statement: Duration::from_secs(20),
        transaction: Duration::from_secs(19),
        ..JournalBounds::PRODUCTION
    };
    let mut w = JournalDb::connect_with(&db.writer_url, "a", Duration::from_secs(30), bounds)
        .await
        .expect("the lease is free");
    w.append(&all).await.expect("append");
    let last = w.generation_end(1).await.expect("generation end");
    assert_eq!(last, 7, "the whole body fits one segment");
    let expected = Segment::cut(&all).expect("the largest segment");
    assert!(expected.bytes().len() <= limit);
    let raw = connect(&db.admin_url).await;
    raw.execute(
        "SELECT public.fbx_define_segment($1, $2, $3)",
        &[&w.epoch(), &1_i64, &7_i64],
    )
    .await
    .expect("the durable definition commits");
    w.set_read_bound_for_test(bounds.statement);
    let settings = ["transaction_timeout", "statement_timeout"];
    let mut before = Vec::new();
    for setting in settings {
        before.push(w.timeout_ms_for_test(setting).await);
    }
    let read = w.segment(1).await.expect("the maximum-size read-back");
    assert_eq!(
        read.expect("defined").bytes(),
        expected.bytes(),
        "the read-back rebuilds the largest committed segment"
    );
    let mut after = Vec::new();
    for setting in settings {
        after.push(w.timeout_ms_for_test(setting).await);
    }
    assert_eq!(
        after, before,
        "the session's own {settings:?} are put back after a maximum-size read-back"
    );
}

#[tokio::test]
async fn a_read_back_whose_read_outlasts_its_share_keeps_the_session_and_its_setting() {
    let db = fresh().await;
    let r = records(20);
    let mut w = writer(&db, "a", Duration::from_secs(30)).await;
    w.append(&r).await.expect("append");
    w.define_segment(1, 20)
        .await
        .expect("the segment is committed");
    let settings = ["transaction_timeout", "statement_timeout"];
    let mut before = Vec::new();
    for setting in settings {
        before.push(w.timeout_ms_for_test(setting).await);
    }
    let admin = connect(&db.admin_url).await;
    admin
        .batch_execute("BEGIN; LOCK TABLE public.journal IN ACCESS EXCLUSIVE MODE")
        .await
        .expect("hold the rows the rebuild reads");
    let bound = fbx_budget::SEGMENT_READ_BOUND;
    let started = Instant::now();
    let read = w.segment(1).await;
    let elapsed = started.elapsed();
    admin.batch_execute("COMMIT").await.expect("commit");
    let cause = read.expect_err("a read held past the whole bound fails");
    assert!(
        cause.is_storage()
            && cause
                .to_string()
                .contains(&format!("{} ms", bound.as_millis())),
        "the read bound's own unanswered refusal: {cause}"
    );
    assert!(
        elapsed < bound + bound / 10,
        "the whole read-back, restoration included, ends at the {bound:?} bound: {elapsed:?}"
    );
    let mut after = Vec::new();
    for setting in settings {
        after.push(w.timeout_ms_for_test(setting).await);
    }
    assert_eq!(
        after, before,
        "the session's own {settings:?} are put back after a slow read"
    );
    let again = w
        .segment(1)
        .await
        .expect("a slow read keeps the session, so the next read-back runs on it");
    assert_eq!(
        again.expect("defined").bytes(),
        Segment::cut(&r).expect("cut").bytes(),
        "the kept session rebuilds the committed segment"
    );
}

async fn a_committed_twenty_record_segment(db: &Db) -> (JournalDb, Vec<Record>) {
    let r = records(20);
    let mut w = writer(db, "a", Duration::from_secs(30)).await;
    w.append(&r).await.expect("append");
    w.define_segment(1, 20)
        .await
        .expect("the segment is committed");
    (w, r)
}

async fn unusable_and_refused_before_sending(w: &mut JournalDb, what: &str) {
    let started = Instant::now();
    let cause = w.segment(1).await.expect_err(&format!(
        "{what}: a session left with raised timeouts is not reused"
    ));
    assert!(cause.is_unavailable(), "{what}: {cause}");
    let checked = w
        .check(Duration::ZERO)
        .await
        .expect_err(&format!("{what}: the lease check refuses the session too"));
    assert!(checked.is_unavailable(), "{what}: {checked}");
    assert!(
        started.elapsed() < fbx_budget::SEGMENT_READ_BOUND / 10,
        "{what}: the unusable session refuses before sending: {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn a_read_back_dropped_mid_read_leaves_the_session_unusable() {
    let db = fresh().await;
    let (mut w, _) = a_committed_twenty_record_segment(&db).await;
    let admin = connect(&db.admin_url).await;
    admin
        .batch_execute("BEGIN; LOCK TABLE public.journal IN ACCESS EXCLUSIVE MODE")
        .await
        .expect("hold the rows the rebuild reads");
    let dropped = tokio::time::timeout(fbx_budget::SEGMENT_READ_BOUND / 5, w.segment(1)).await;
    assert!(dropped.is_err(), "the caller drops the read-back mid-read");
    admin.batch_execute("COMMIT").await.expect("commit");
    unusable_and_refused_before_sending(&mut w, "dropped mid-read").await;
}

async fn journal_and_segment_rows(admin: &Client) -> (i64, i64) {
    let row = admin
        .query_one(
            "SELECT (SELECT count(*) FROM public.journal), (SELECT count(*) FROM public.segment)",
            &[],
        )
        .await
        .expect("the row counts");
    (row.get(0), row.get(1))
}

#[tokio::test]
async fn a_dropped_read_back_refuses_an_append_and_a_definition_before_sending() {
    let db = fresh().await;
    let (mut w, _) = a_committed_twenty_record_segment(&db).await;
    let tail = w.tail().await.expect("tail").expect("a tail");
    let mut chain = Chain::resume(tail, RecordFormat::One, None);
    let more = [sample(&mut chain, 21)];
    let bound = fbx_budget::SEGMENT_READ_BOUND;
    let admin = connect(&db.admin_url).await;
    admin
        .batch_execute("BEGIN; LOCK TABLE public.journal IN ACCESS EXCLUSIVE MODE")
        .await
        .expect("hold the rows the rebuild reads");
    let dropped = tokio::time::timeout(bound / 5, w.segment(1)).await;
    assert!(dropped.is_err(), "the caller drops the read-back mid-read");
    admin.batch_execute("COMMIT").await.expect("commit");
    let before = journal_and_segment_rows(&admin).await;
    let started = Instant::now();
    let appended = w
        .append(&more)
        .await
        .expect_err("an append on a session left with raised timeouts is refused");
    assert!(appended.is_unavailable(), "{appended}");
    let defined = w
        .define_segment(21, 21)
        .await
        .expect_err("a definition on a session left with raised timeouts is refused");
    assert!(defined.is_unavailable(), "{defined}");
    assert!(
        started.elapsed() < bound / 10,
        "both refuse before sending: {:?}",
        started.elapsed()
    );
    assert_eq!(
        journal_and_segment_rows(&admin).await,
        before,
        "nothing reached the server"
    );
}

#[tokio::test]
async fn a_rebuild_that_finishes_past_the_bound_is_refused_on_a_restored_session() {
    let db = fresh().await;
    let (mut w, r) = a_committed_twenty_record_segment(&db).await;
    let settings = ["transaction_timeout", "statement_timeout"];
    let mut before = Vec::new();
    for setting in settings {
        before.push(w.timeout_ms_for_test(setting).await);
    }
    let bound = fbx_budget::SEGMENT_READ_BOUND;
    w.delay_next_rebuild_for_test(bound);
    let cause = w
        .segment(1)
        .await
        .expect_err("a segment rebuilt past the bound is refused, not returned late");
    assert!(
        cause.is_storage()
            && cause
                .to_string()
                .contains(&format!("{} ms", bound.as_millis())),
        "the read bound's own unanswered refusal: {cause}"
    );
    let mut after = Vec::new();
    for setting in settings {
        after.push(w.timeout_ms_for_test(setting).await);
    }
    assert_eq!(
        after, before,
        "the session's own {settings:?} were put back before the rebuild"
    );
    let again = w.segment(1).await.expect("the restored session is reused");
    assert_eq!(
        again.expect("defined").bytes(),
        Segment::cut(&r).expect("cut").bytes(),
        "the reused session rebuilds the committed segment"
    );
}

#[tokio::test]
async fn a_rebuild_that_outlasts_the_bound_is_abandoned_at_it_and_the_session_reused() {
    let db = fresh().await;
    let (mut w, r) = a_committed_twenty_record_segment(&db).await;
    let settings = ["transaction_timeout", "statement_timeout"];
    let mut before = Vec::new();
    for setting in settings {
        before.push(w.timeout_ms_for_test(setting).await);
    }
    let bound = fbx_budget::SEGMENT_READ_BOUND;
    w.delay_next_rebuild_for_test(bound + bound / 5);
    let started = Instant::now();
    let cause = w
        .segment(1)
        .await
        .expect_err("a rebuild that outlasts the bound is refused");
    let elapsed = started.elapsed();
    assert!(
        cause.is_storage()
            && cause
                .to_string()
                .contains(&format!("{} ms", bound.as_millis())),
        "the read bound's own unanswered refusal: {cause}"
    );
    assert!(
        elapsed < bound + bound / 10,
        "the call returns at the {bound:?} bound, not when the rebuild ends: {elapsed:?}"
    );
    let mut after = Vec::new();
    for setting in settings {
        after.push(w.timeout_ms_for_test(setting).await);
    }
    assert_eq!(
        after, before,
        "the session's own {settings:?} were put back before the rebuild"
    );
    let again = w
        .segment(1)
        .await
        .expect("the session is reused once the abandoned rebuild ends inside this call's bound");
    assert_eq!(
        again.expect("defined").bytes(),
        Segment::cut(&r).expect("cut").bytes(),
        "the reused session rebuilds the committed segment"
    );
}

#[tokio::test]
async fn a_second_read_back_refuses_while_an_abandoned_rebuild_still_runs() {
    let db = fresh().await;
    let (mut w, _) = a_committed_twenty_record_segment(&db).await;
    let bound = fbx_budget::SEGMENT_READ_BOUND;
    w.delay_next_rebuild_for_test(bound * 2 + bound / 10);
    let started = Instant::now();
    let first = w
        .segment(1)
        .await
        .expect_err("a rebuild that outlasts the bound is refused");
    assert!(first.is_storage(), "{first}");
    assert!(
        started.elapsed() < bound + bound / 10,
        "the first call returns at the bound: {:?}",
        started.elapsed()
    );
    let started = Instant::now();
    let second = w
        .segment(1)
        .await
        .expect_err("a second read-back refuses while the first's rebuild still runs");
    assert!(
        second.is_storage()
            && second
                .to_string()
                .contains(&format!("{} ms", bound.as_millis())),
        "the read bound's own unanswered refusal: {second}"
    );
    assert!(
        started.elapsed() < bound + bound / 10,
        "the second call also ends within the {bound:?} bound: {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn a_read_back_dropped_while_its_rebuild_runs_still_holds_back_the_next() {
    let db = fresh().await;
    let (mut w, r) = a_committed_twenty_record_segment(&db).await;
    let bound = fbx_budget::SEGMENT_READ_BOUND;
    let dropped_at = bound / 5;
    w.delay_next_rebuild_for_test(dropped_at + bound + bound / 10);
    let dropped = tokio::time::timeout(dropped_at, w.segment(1)).await;
    assert!(
        dropped.is_err(),
        "the caller drops the read-back while its rebuild runs"
    );
    let started = Instant::now();
    let second = w
        .segment(1)
        .await
        .expect_err("the next read-back refuses while the dropped call's rebuild still runs");
    assert!(
        second.is_storage()
            && second
                .to_string()
                .contains(&format!("{} ms", bound.as_millis())),
        "the read bound's own unanswered refusal: {second}"
    );
    assert!(
        started.elapsed() < bound + bound / 10,
        "the refusal comes within the {bound:?} bound: {:?}",
        started.elapsed()
    );
    let third = w
        .segment(1)
        .await
        .expect("once that rebuild ends inside this call's bound, the session reads again");
    assert_eq!(
        third.expect("defined").bytes(),
        Segment::cut(&r).expect("cut").bytes(),
        "the session rebuilds the committed segment"
    );
}

#[tokio::test]
async fn a_read_back_dropped_while_waiting_on_an_abandoned_rebuild_leaves_it_held() {
    let db = fresh().await;
    let (mut w, _) = a_committed_twenty_record_segment(&db).await;
    let bound = fbx_budget::SEGMENT_READ_BOUND;
    let dropped_at = bound / 5;
    w.delay_next_rebuild_for_test(bound * 2 + dropped_at + bound / 10);
    let first = w
        .segment(1)
        .await
        .expect_err("a rebuild that outlasts the bound is refused");
    assert!(first.is_storage(), "{first}");
    let dropped = tokio::time::timeout(dropped_at, w.segment(1)).await;
    assert!(
        dropped.is_err(),
        "the caller drops the next read-back while it waits on the abandoned rebuild"
    );
    let started = Instant::now();
    let third = w
        .segment(1)
        .await
        .expect_err("the abandoned rebuild is still held, so the next read-back waits and refuses");
    assert!(
        third.is_storage()
            && third
                .to_string()
                .contains(&format!("{} ms", bound.as_millis())),
        "the read bound's own unanswered refusal: {third}"
    );
    assert!(
        started.elapsed() < bound + bound / 10,
        "the refusal comes within the {bound:?} bound: {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn a_read_back_dropped_mid_restore_leaves_the_session_unusable() {
    let db = fresh().await;
    let (mut w, _) = a_committed_twenty_record_segment(&db).await;
    let bound = fbx_budget::SEGMENT_READ_BOUND;
    w.delay_next_read_back_for_test(Duration::ZERO, bound / 2);
    let dropped = tokio::time::timeout(bound / 5, w.segment(1)).await;
    assert!(
        dropped.is_err(),
        "the caller drops the read-back mid-restore"
    );
    unusable_and_refused_before_sending(&mut w, "dropped mid-restore").await;
}

#[tokio::test]
async fn a_read_back_whose_rebuild_starts_late_is_cancelled_at_the_share_and_keeps_the_session() {
    let db = fresh().await;
    let (mut w, r) = a_committed_twenty_record_segment(&db).await;
    let settings = ["transaction_timeout", "statement_timeout"];
    let mut before = Vec::new();
    for setting in settings {
        before.push(w.timeout_ms_for_test(setting).await);
    }
    let bound = fbx_budget::SEGMENT_READ_BOUND;
    let admin = connect(&db.admin_url).await;
    admin
        .batch_execute("BEGIN; LOCK TABLE public.journal IN ACCESS EXCLUSIVE MODE")
        .await
        .expect("hold the rows the rebuild reads");
    w.delay_next_read_back_for_test(bound / 5, Duration::ZERO);
    let started = Instant::now();
    let read = w.segment(1).await;
    let elapsed = started.elapsed();
    admin.batch_execute("COMMIT").await.expect("commit");
    let cause = read.expect_err("a rebuild held past the read share fails");
    assert!(
        cause.is_storage()
            && cause
                .to_string()
                .contains(&format!("{} ms", bound.as_millis())),
        "the read bound's own unanswered refusal: {cause}"
    );
    assert!(
        elapsed < bound + bound / 10,
        "the whole read-back ends at the {bound:?} bound though its rebuild started late: {elapsed:?}"
    );
    let mut after = Vec::new();
    for setting in settings {
        after.push(w.timeout_ms_for_test(setting).await);
    }
    assert_eq!(after, before, "the session's own {settings:?} are put back");
    let again = w
        .segment(1)
        .await
        .expect("the late rebuild is cancelled at the share, so the session is kept");
    assert_eq!(
        again.expect("defined").bytes(),
        Segment::cut(&r).expect("cut").bytes(),
        "the kept session rebuilds the committed segment"
    );
}

/// A proxy that forwards the first `sessions` connections as they are and treats every later one,
/// such as a cancel request's own connection, as `later` says: refused when `None`, or with its
/// first bytes held for the given time.
async fn later_connections_proxy(
    to: String,
    sessions: usize,
    later: Option<Duration>,
) -> std::net::SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let addr = listener.local_addr().expect("an address");
    tokio::spawn(async move {
        let mut accepted = 0_usize;
        while let Ok((client, _)) = listener.accept().await {
            accepted = accepted.saturating_add(1);
            if accepted > sessions && later.is_none() {
                drop(client);
                continue;
            }
            let held = later.filter(|_| accepted > sessions);
            let Ok(server) = tokio::net::TcpStream::connect(&to).await else {
                continue;
            };
            let ((mut client_read, mut client_write), (mut server_read, mut server_write)) =
                (client.into_split(), server.into_split());
            tokio::spawn(async move {
                let _ = tokio::io::copy(&mut server_read, &mut client_write).await;
            });
            tokio::spawn(async move {
                if let Some(hold) = held {
                    #[expect(
                        clippy::disallowed_methods,
                        reason = "holds a later connection's bytes, as a slow network would"
                    )]
                    tokio::time::sleep(hold).await;
                }
                let _ = tokio::io::copy(&mut client_read, &mut server_write).await;
            });
        }
    });
    addr
}

async fn through_proxy(db: &Db, later: Option<Duration>) -> JournalDb {
    let (scheme, rest) = db.writer_url.split_once("://").expect("a URL");
    let (credentials, rest) = rest.split_once('@').expect("credentials");
    let (host, database) = rest.split_once('/').expect("a database");
    let proxy = later_connections_proxy(host.to_owned(), 2, later).await;
    JournalDb::connect(
        &format!("{scheme}://{credentials}@{proxy}/{database}"),
        "a",
        Duration::from_secs(30),
    )
    .await
    .expect("the lease is free")
}

#[tokio::test]
async fn a_read_back_whose_rebuild_starts_late_ends_in_band_when_no_cancel_can_reach_the_server() {
    let db = fresh().await;
    let mut w = through_proxy(&db, None).await;
    let r = records(20);
    w.append(&r).await.expect("append");
    w.define_segment(1, 20)
        .await
        .expect("the segment is committed");
    let settings = ["transaction_timeout", "statement_timeout"];
    let mut before = Vec::new();
    for setting in settings {
        before.push(w.timeout_ms_for_test(setting).await);
    }
    let bound = fbx_budget::SEGMENT_READ_BOUND;
    let admin = connect(&db.admin_url).await;
    admin
        .batch_execute("BEGIN; LOCK TABLE public.journal IN ACCESS EXCLUSIVE MODE")
        .await
        .expect("hold the rows the rebuild reads");
    w.delay_next_read_back_for_test(bound / 5, Duration::ZERO);
    let started = Instant::now();
    let read = w.segment(1).await;
    let elapsed = started.elapsed();
    admin.batch_execute("COMMIT").await.expect("commit");
    let cause = read.expect_err("a rebuild held past the read share fails");
    assert!(
        cause.is_storage()
            && cause
                .to_string()
                .contains(&format!("{} ms", bound.as_millis())),
        "the read bound's own unanswered refusal: {cause}"
    );
    assert!(
        elapsed < bound + bound / 10,
        "the whole read-back ends at the {bound:?} bound: {elapsed:?}"
    );
    let mut after = Vec::new();
    for setting in settings {
        after.push(w.timeout_ms_for_test(setting).await);
    }
    assert_eq!(after, before, "the session's own {settings:?} are put back");
    let again = w
        .segment(1)
        .await
        .expect("the server ended the late rebuild by the share itself, so the session is kept");
    assert_eq!(
        again.expect("defined").bytes(),
        Segment::cut(&r).expect("cut").bytes(),
        "the kept session rebuilds the committed segment"
    );
}

#[tokio::test]
async fn the_statements_after_any_read_back_run_uncancelled() {
    let db = fresh().await;
    let reserve = fbx_budget::SEGMENT_RESTORE_RESERVE;
    let held_cancel = reserve * 2;
    let release_after = reserve * 3;
    assert!(
        release_after > held_cancel && release_after < fbx_budget::WRITER_TRANSACTION_BOUND,
        "the next append is still waiting when a held cancel would arrive, and inside its own bound"
    );
    let mut w = through_proxy(&db, Some(held_cancel)).await;
    let r = records(20);
    w.append(&r).await.expect("append");
    w.define_segment(1, 20)
        .await
        .expect("the segment is committed");
    let tail = w.tail().await.expect("tail").expect("a tail");
    let mut chain = Chain::resume(tail, RecordFormat::One, None);
    w.segment(1)
        .await
        .expect("a read-back that succeeds")
        .expect("defined");
    w.check(Duration::ZERO)
        .await
        .expect("the lease check right after a read-back that succeeded");
    w.append(&[sample(&mut chain, 21)])
        .await
        .expect("the append right after a read-back that succeeded");
    for round in 1..=3_u64 {
        let admin = connect(&db.admin_url).await;
        admin
            .batch_execute("BEGIN; LOCK TABLE public.journal IN ACCESS EXCLUSIVE MODE")
            .await
            .expect("hold the rows the rebuild reads");
        let cause = w
            .segment(1)
            .await
            .expect_err("a read-back whose rows are held is refused");
        assert!(cause.is_storage(), "round {round}: {cause}");
        let release = tokio::spawn(async move {
            #[expect(
                clippy::disallowed_methods,
                reason = "keeps the next append waiting past the time a held cancel would arrive"
            )]
            tokio::time::sleep(release_after).await;
            admin.batch_execute("COMMIT").await.expect("commit");
        });
        w.check(Duration::ZERO)
            .await
            .unwrap_or_else(|e| panic!("round {round}: the lease check after a slow read: {e}"));
        w.append(&[sample(&mut chain, 21 + round)])
            .await
            .unwrap_or_else(|e| {
                panic!("round {round}: the append after a slow read is not cancelled: {e}")
            });
        release.await.expect("the rows are released");
    }
}

#[tokio::test]
async fn a_read_back_whose_read_and_restoration_together_outlast_the_read_bound_ends_at_it() {
    let db = fresh().await;
    let r = records(20);
    let mut w = writer(&db, "a", Duration::from_secs(30)).await;
    w.append(&r).await.expect("append");
    w.define_segment(1, 20)
        .await
        .expect("the segment is committed");
    let bound = fbx_budget::SEGMENT_READ_BOUND;
    let each = bound / 5 * 3;
    assert!(
        each < bound && each + each > bound,
        "each delay is inside the bound and the two together are past it: {each:?} of {bound:?}"
    );
    w.delay_next_read_back_for_test(each, each);
    let started = Instant::now();
    let read = w.segment(1).await;
    let elapsed = started.elapsed();
    let cause = read.expect_err("a read and a restoration that together outlast the bound fail");
    assert!(
        cause.is_storage()
            && cause
                .to_string()
                .contains(&format!("{} ms", bound.as_millis())),
        "the read bound's own unanswered refusal: {cause}"
    );
    assert!(
        elapsed < bound + bound / 10,
        "the whole read-back, restoration included, ends at the {bound:?} bound: {elapsed:?}"
    );
    let started = Instant::now();
    let cause = w
        .segment(1)
        .await
        .expect_err("a session whose setting was not put back is not reused");
    assert!(cause.is_unavailable(), "{cause}");
    assert!(
        started.elapsed() < bound / 10,
        "the unusable session refuses before sending: {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn a_read_back_whose_restoration_gets_no_answer_is_not_used_again() {
    let db = fresh().await;
    let r = records(20);
    let (scheme, rest) = db.writer_url.split_once("://").expect("a URL");
    let (credentials, rest) = rest.split_once('@').expect("credentials");
    let (host, database) = rest.split_once('/').expect("a database");
    let stalled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let proxy = stalling_proxy(host.to_owned(), std::sync::Arc::clone(&stalled)).await;
    let through = format!("{scheme}://{credentials}@{proxy}/{database}");
    let bounds = JournalBounds {
        statement: Duration::from_millis(400),
        transaction: Duration::from_millis(200),
        ..JournalBounds::PRODUCTION
    };
    let mut w = JournalDb::connect_with(&through, "a", Duration::from_secs(30), bounds)
        .await
        .expect("the lease is free");
    w.append(&r).await.expect("append");
    w.define_segment(1, 20)
        .await
        .expect("the segment is committed");
    stalled.store(true, std::sync::atomic::Ordering::SeqCst);
    let started = Instant::now();
    let read = tokio::time::timeout(Duration::from_secs(20), w.segment(1))
        .await
        .expect("the read-back gives up when its restoration gets no answer");
    let _ = read.expect_err("no answer is an error, not a hang");
    assert!(
        started.elapsed() < fbx_budget::SEGMENT_READ_BOUND * 2 + Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    let started = Instant::now();
    let reused = tokio::time::timeout(Duration::from_secs(2), w.segment(1))
        .await
        .expect("a session whose setting could not be restored is not reused");
    let cause = reused.expect_err("the unusable session refuses the read-back");
    assert!(cause.is_unavailable(), "{cause}");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "the unusable session refuses before sending: {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn the_database_takes_a_fee_release() {
    let db = fresh().await;
    let r = records(1);
    let mut w = writer(&db, "a", Duration::from_secs(30)).await;
    w.append(&r).await.expect("the launch");
    let tail = w.tail().await.expect("tail").expect("a tail");
    let mut chain = Chain::resume(tail, RecordFormat::One, None);
    let released = chain
        .append(
            UtcMicros::new(T0),
            Some(AccountId::new(1)),
            Body::FeeReleased {
                order: 1,
                released: 4_000,
            },
        )
        .expect("a fee release");
    w.append(&[released])
        .await
        .expect("the database takes fee_released");
}

fn custody() -> Custody {
    Custody::new(
        vec![Rail {
            id: "BTC/bitcoin-regtest".to_owned(),
            minimum: 10_000,
            token: None,
        }],
        [
            OperatorKey::from_bytes([1; 32]),
            OperatorKey::from_bytes([3; 32]),
        ],
    )
    .expect("custody terms")
}

fn sample(chain: &mut Chain, i: u64) -> Record {
    chain
        .append(
            UtcMicros::new(T0 + i * 1000),
            Some(AccountId::new(1)),
            Body::ClockSample {
                offset_ns: 0,
                error_ns: i,
            },
        )
        .expect("append")
}

async fn refused(db: &Db, w: &JournalDb, lines: Vec<String>, what: &str) {
    let raw = connect(&db.writer_url).await;
    let err = raw
        .execute("SELECT fbx_append($1, $2)", &[&w.epoch(), &lines])
        .await
        .expect_err(what);
    assert_eq!(
        err.code().map(tokio_postgres::error::SqlState::code),
        Some("FB003"),
        "{what}: {err}"
    );
}

#[tokio::test]
async fn the_database_takes_an_upgrade_from_the_tail_and_format_2_records_after_it() {
    let db = fresh().await;
    let r = records(5);
    let mut w = writer(&db, "a", Duration::from_secs(30)).await;
    w.append(&r).await.expect("format 1");
    let tail = w.tail().await.expect("tail").expect("a tail");
    let chain = Chain::resume(tail, RecordFormat::One, None);
    let (mut upgraded, upgrade) = chain
        .upgrade(Generation::new(2), UtcMicros::new(T0 + 10_000), custody())
        .expect("upgrade");
    let after = vec![
        upgrade,
        sample(&mut upgraded, 11),
        sample(&mut upgraded, 12),
    ];
    w.append(&after)
        .await
        .expect("the upgrade and format-2 records");
    let (_, recovery) = Chain::recover(
        Generation::new(3),
        upgraded.head(),
        RecordFormat::Two,
        vec![],
        UtcMicros::new(T0 + 20_000),
        None,
    )
    .expect("recover");
    w.append(&[recovery])
        .await
        .expect("a format-2 recovery after the upgrade");
}

#[tokio::test]
async fn the_database_takes_a_format_2_launch() {
    let db = fresh().await;
    let mut w = writer(&db, "a", Duration::from_secs(30)).await;
    let (mut chain, launch) =
        Chain::launch_format_2(G1, UtcMicros::new(T0), 2, custody()).expect("launch");
    let listing = chain
        .append(UtcMicros::new(T0), None, Body::BookListed)
        .expect("listing");
    let next = sample(&mut chain, 1);
    w.append(&[launch, listing, next])
        .await
        .expect("a format-2 launch");
}

#[tokio::test]
async fn the_database_refuses_record_format_breaks() {
    let db = fresh().await;
    let r = records(5);
    let mut w = writer(&db, "a", Duration::from_secs(30)).await;
    w.append(&r).await.expect("format 1");
    let tail = w.tail().await.expect("tail").expect("a tail");
    let mut wrong = Chain::resume(tail, RecordFormat::Two, None);
    let line = sample(&mut wrong, 6).to_line().expect("line");
    refused(
        &db,
        &w,
        vec![line.clone()],
        "a format-2 record in a format-1 generation",
    )
    .await;
    for (from, to) in [
        ("\"fmt\":2", "\"fmt\":3"),
        ("\"fmt\":2", "\"fmt\":\"2\""),
        ("\"fmt\":2", "\"fmt\":2.0"),
    ] {
        refused(&db, &w, vec![line.replacen(from, to, 1)], to).await;
    }
    let chain = Chain::resume(tail, RecordFormat::One, None);
    let (_, upgrade) = chain
        .upgrade(Generation::new(2), UtcMicros::new(T0 + 10_000), custody())
        .expect("upgrade");
    let upgrade_line = upgrade.to_line().expect("line");
    refused(
        &db,
        &w,
        vec![upgrade_line.replacen("\"fmt\":2", "\"fmt\":1", 1)],
        "a format_upgrade with fmt 1",
    )
    .await;
    let mut not_from_tail: serde_json::Value = serde_json::from_str(&upgrade_line).expect("JSON");
    not_from_tail["body"]["parent_seq"] = r[2].position.seq().into();
    not_from_tail["body"]["parent_hash"] = r[2].hash().expect("hash").to_string().into();
    refused(
        &db,
        &w,
        vec![not_from_tail.to_string()],
        "an upgrade that follows the tail but names an earlier record as its parent",
    )
    .await;
    let (mut upgraded, upgrade) = chain
        .upgrade(Generation::new(2), UtcMicros::new(T0 + 10_000), custody())
        .expect("upgrade");
    w.append(&[upgrade]).await.expect("the upgrade");
    let head = upgraded.head();
    let mut back = Chain::resume(head, RecordFormat::One, None);
    refused(
        &db,
        &w,
        vec![sample(&mut back, 7).to_line().expect("line")],
        "a format-1 record after the upgrade",
    )
    .await;
    let (_, recovery_1) = Chain::recover(
        Generation::new(3),
        head,
        RecordFormat::One,
        vec![],
        UtcMicros::new(T0 + 20_000),
        None,
    )
    .expect("recover");
    refused(
        &db,
        &w,
        vec![recovery_1.to_line().expect("line")],
        "a format-1 recovery after the upgrade",
    )
    .await;
    w.append(&[sample(&mut upgraded, 8)])
        .await
        .expect("format 2 goes on");
}

#[tokio::test]
async fn the_database_refuses_an_upgrade_on_an_empty_journal_or_into_a_used_generation() {
    let db = fresh().await;
    let w = writer(&db, "a", Duration::from_secs(30)).await;
    let r = records(3);
    let chain = Chain::resume(
        fbx_journal::Checkpoint::new(r[2].position, r[2].hash().expect("hash")),
        RecordFormat::One,
        None,
    );
    let (_, upgrade) = chain
        .upgrade(Generation::new(2), UtcMicros::new(T0 + 10_000), custody())
        .expect("upgrade");
    refused(
        &db,
        &w,
        vec![upgrade.to_line().expect("line")],
        "an upgrade on an empty journal",
    )
    .await;

    let db = fresh().await;
    let mut w = writer(&db, "a", Duration::from_secs(30)).await;
    let r = records(3);
    w.append(&r).await.expect("format 1");
    let tail = w.tail().await.expect("tail").expect("a tail");
    let (recovered, recovery) = Chain::recover(
        Generation::new(9),
        tail,
        RecordFormat::One,
        vec![],
        UtcMicros::new(T0 + 5_000),
        None,
    )
    .expect("recover");
    w.append(&[recovery])
        .await
        .expect("a recovery into generation 9");
    let (_, into_used) = recovered
        .upgrade(G1, UtcMicros::new(T0 + 10_000), custody())
        .expect("upgrade");
    refused(
        &db,
        &w,
        vec![into_used.to_line().expect("line")],
        "an upgrade into the launch's generation",
    )
    .await;
    let (_, into_new) = recovered
        .upgrade(Generation::new(10), UtcMicros::new(T0 + 10_000), custody())
        .expect("upgrade");
    w.append(&[into_new])
        .await
        .expect("an upgrade into a generation never used");
}

#[tokio::test]
async fn the_database_refuses_a_recovery_into_a_generation_already_used() {
    let db = fresh().await;
    let mut w = writer(&db, "a", Duration::from_secs(30)).await;
    w.append(&records(3)).await.expect("format 1");
    let tail = w.tail().await.expect("tail").expect("a tail");
    let (upgraded, upgrade) = Chain::resume(tail, RecordFormat::One, None)
        .upgrade(Generation::new(2), UtcMicros::new(T0 + 10_000), custody())
        .expect("upgrade");
    w.append(&[upgrade]).await.expect("the upgrade");
    let (_, back) = Chain::recover(
        G1,
        upgraded.head(),
        RecordFormat::Two,
        vec![],
        UtcMicros::new(T0 + 20_000),
        None,
    )
    .expect("recover");
    refused(
        &db,
        &w,
        vec![back.to_line().expect("line")],
        "a format-2 recovery into the format-1 launch's generation",
    )
    .await;
    let (_, onward) = Chain::recover(
        Generation::new(3),
        upgraded.head(),
        RecordFormat::Two,
        vec![],
        UtcMicros::new(T0 + 20_000),
        None,
    )
    .expect("recover");
    w.append(&[onward])
        .await
        .expect("a recovery into a new generation");

    let db = fresh().await;
    let mut w = writer(&db, "a", Duration::from_secs(30)).await;
    w.append(&records(3)).await.expect("format 1");
    let tail = w.tail().await.expect("tail").expect("a tail");
    let (recovered, recovery) = Chain::recover(
        Generation::new(2),
        tail,
        RecordFormat::One,
        vec![],
        UtcMicros::new(T0 + 5_000),
        None,
    )
    .expect("recover");
    w.append(&[recovery]).await.expect("a recovery");
    let (_, back) = Chain::recover(
        G1,
        recovered.head(),
        RecordFormat::One,
        vec![],
        UtcMicros::new(T0 + 6_000),
        None,
    )
    .expect("recover");
    refused(
        &db,
        &w,
        vec![back.to_line().expect("line")],
        "a recovery into the launch's generation",
    )
    .await;
}

#[tokio::test]
async fn the_database_lists_every_generation_it_holds() {
    let db = fresh().await;
    let mut w = writer(&db, "a", Duration::from_secs(30)).await;
    w.append(&records(3)).await.expect("format 1");
    let tail = w.tail().await.expect("tail").expect("a tail");
    let (_, recovery) = Chain::recover(
        Generation::new(2),
        tail,
        RecordFormat::One,
        vec![],
        UtcMicros::new(T0 + 5_000),
        None,
    )
    .expect("recover");
    w.append(&[recovery]).await.expect("a recovery");
    assert_eq!(
        w.generations_through(4).await.expect("generations"),
        std::collections::BTreeSet::from([G1, Generation::new(2)])
    );
    assert_eq!(
        w.generations_through(3).await.expect("generations"),
        std::collections::BTreeSet::from([G1]),
        "only the generations at or before the position"
    );
}

const PADDING: u64 = 3_000;
const G2: Generation = Generation::new(2);

async fn padded_then_recovered(db: &Db) -> u64 {
    let mut w = writer(db, "a", Duration::from_secs(30)).await;
    for chunk in records(PADDING).chunks(500) {
        w.append(chunk).await.expect("format 1");
    }
    let tail = w.tail().await.expect("tail").expect("a tail");
    let (_, recovery) = Chain::recover(
        G2,
        tail,
        RecordFormat::One,
        vec![],
        UtcMicros::new(T0 + PADDING * 1000),
        None,
    )
    .expect("recover");
    let head = recovery.position.seq();
    w.append(&[recovery]).await.expect("a recovery");
    w.release().await.expect("released");
    head
}

async fn analyzed(db: &Db) -> i64 {
    connect(&db.admin_url)
        .await
        .batch_execute("ANALYZE public.journal")
        .await
        .expect("analyze");
    journal_rows_read(&db.admin_url).await
}

#[tokio::test]
async fn generations_through_is_a_bounded_read_of_each_generations_first_record() {
    let db = fresh().await;
    let head = padded_then_recovered(&db).await;
    let before = analyzed(&db).await;
    let w = writer(&db, "b", Duration::from_secs(30)).await;
    let generations = w.generations_through(head).await.expect("generations");
    w.release().await.expect("released");
    let read = journal_rows_read(&db.admin_url).await - before;
    assert_eq!(generations, std::collections::BTreeSet::from([G1, G2]));
    assert_eq!(
        read, 2,
        "the launch and the recovery, read with no bound on seq the planner could walk \
         `journal_pkey` for, not the {head} rows of the journal"
    );
}

#[tokio::test]
async fn a_recoverys_new_generation_check_is_a_bounded_read() {
    let db = fresh().await;
    padded_then_recovered(&db).await;
    let before = analyzed(&db).await;
    let mut w = writer(&db, "b", Duration::from_secs(30)).await;
    let tail = w.tail().await.expect("tail").expect("a tail");
    let (_, recovery) = Chain::recover(
        Generation::new(3),
        tail,
        RecordFormat::One,
        vec![],
        UtcMicros::new(T0 + PADDING * 1000 + 1000),
        None,
    )
    .expect("recover");
    w.append(&[recovery])
        .await
        .expect("a recovery into a new generation");
    w.release().await.expect("released");
    let read = journal_rows_read(&db.admin_url).await - before;
    assert_eq!(
        read,
        2 + 2,
        "the tail twice (the writer's and the append's) and the two generation starts, not the \
         {PADDING} rows before them"
    );
}

#[tokio::test]
async fn the_first_record_of_a_generation_is_a_bounded_read() {
    let db = fresh().await;
    padded_then_recovered(&db).await;
    let before = analyzed(&db).await;
    let client = connect(&db.writer_url).await;
    let first = fbx_io::generation_first_kind(&client, G2)
        .await
        .expect("the generation's first record");
    let launch = fbx_io::generation_first_kind(&client, G1)
        .await
        .expect("the launch");
    let none = fbx_io::generation_first_kind(&client, Generation::new(9))
        .await
        .expect("no record");
    drop(client);
    let read = journal_rows_read(&db.admin_url).await - before;
    assert_eq!(first.as_deref(), Some("region_loss_recovery"));
    assert_eq!(launch.as_deref(), Some("launch"));
    assert_eq!(none, None);
    assert!(
        read <= 3 * 2,
        "each lookup reads at most the two generation starts, not the {PADDING} rows before the \
         recovery: read {read}"
    );
}

fn balance(asset: Asset, available: i128) -> Body {
    Body::CustodyBalance(CustodyBalance {
        asset,
        available,
        held: 0,
        reserved: 0,
        book: false,
    })
}

/// A format-2 journal of 2,500 clock samples, then balances of two accounts in BTC and USDT,
/// interleaved, each sample's `error_ns` its sequence number. The writer that appends it holds
/// the lease as the server's writer does: it renews the lease before each chunk it commits.
async fn restore_journal(db: &Db) -> (JournalDb, Vec<Record>) {
    restore_journal_on_a_slow_box(db, Duration::ZERO).await
}

/// [`restore_journal`] with the lease clock moved on by `between` after each chunk, as a slow,
/// busy box spends time between the chunks.
async fn restore_journal_on_a_slow_box(db: &Db, between: Duration) -> (JournalDb, Vec<Record>) {
    let (mut chain, launch) =
        Chain::launch_format_2(G1, UtcMicros::new(T0), 2, custody()).expect("launch");
    let mut all = vec![launch];
    for i in 1..2_500_u64 {
        all.push(
            chain
                .append(
                    UtcMicros::new(T0 + i),
                    None,
                    Body::ClockSample {
                        offset_ns: 0,
                        error_ns: i + 1,
                    },
                )
                .expect("a sample"),
        );
    }
    for (account, asset, available) in [
        (1_u128, Asset::Btc, 10),
        (2, Asset::Btc, 20),
        (1, Asset::Usdt, 30),
        (1, Asset::Btc, 11),
        (2, Asset::Usdt, 40),
    ] {
        all.push(
            chain
                .append(
                    UtcMicros::new(T0 + 3_000),
                    Some(AccountId::new(account)),
                    balance(asset, available),
                )
                .expect("a balance"),
        );
    }
    let mut w = writer(db, "w", MAX_LEASE).await;
    for chunk in all.chunks(500) {
        w.renew()
            .await
            .expect("renewed before each chunk, as the writer checks its lease before a commit");
        w.append(chunk).await.expect("appended");
        if !between.is_zero() {
            advance_lease_clock(&db.admin_url, between).await;
        }
    }
    (w, all)
}

#[tokio::test]
async fn the_restore_journal_is_written_whole_however_long_the_box_takes_between_chunks() {
    let db = fresh().await;
    let (mut w, all) = restore_journal_on_a_slow_box(&db, MAX_LEASE / 2).await;
    assert_eq!(
        w.tail().await.expect("tail").map(|c| c.position.seq()),
        all.last().map(|r| r.position.seq()),
        "every chunk appended"
    );
    w.renew()
        .await
        .expect("the setup's writer still holds its lease");
}

fn seqs(records: &[Record]) -> Vec<u64> {
    records.iter().map(|r| r.position.seq()).collect()
}

#[tokio::test]
async fn a_restore_reads_a_kind_in_pages_of_at_most_a_chunk_within_its_bounds() {
    let db = fresh().await;
    let (w, _) = restore_journal(&db).await;
    let first = w.kind_page("clock_sample", 0, 2_400).await.expect("a page");
    assert_eq!(
        seqs(&first),
        (2..=1_001).collect::<Vec<_>>(),
        "at most 1,000, by seq"
    );
    let second = w
        .kind_page("clock_sample", 1_001, 2_400)
        .await
        .expect("a page");
    assert_eq!(seqs(&second), (1_002..=2_001).collect::<Vec<_>>());
    let last = w
        .kind_page("clock_sample", 2_001, 2_400)
        .await
        .expect("a page");
    assert_eq!(
        seqs(&last),
        (2_002..=2_400).collect::<Vec<_>>(),
        "never past the bound"
    );
    assert!(
        w.kind_page("clock_sample", 2_400, 2_400)
            .await
            .expect("a page")
            .is_empty()
    );
    assert!(
        w.kind_page("seal", 0, 2_505)
            .await
            .expect("a page")
            .is_empty()
    );
}

#[tokio::test]
async fn a_restore_reads_the_newest_and_oldest_of_a_kind_between_two_positions() {
    let db = fresh().await;
    let (w, _) = restore_journal(&db).await;
    let newest = w
        .newest_of_kind("clock_sample", 10, 1_500)
        .await
        .expect("read")
        .expect("one");
    assert_eq!(
        newest.position.seq(),
        1_500,
        "at the upper bound, inclusive"
    );
    let oldest = w
        .oldest_of_kind("clock_sample", 10, 1_500)
        .await
        .expect("read")
        .expect("one");
    assert_eq!(
        oldest.position.seq(),
        11,
        "after the lower bound, exclusive"
    );
    assert!(
        w.newest_of_kind("clock_sample", 2_500, 2_505)
            .await
            .expect("read")
            .is_none(),
        "none of the kind in range"
    );
    assert!(
        w.oldest_of_kind("seal", 0, 2_505)
            .await
            .expect("read")
            .is_none()
    );
}

#[tokio::test]
async fn a_restore_reads_an_accounts_newest_balance_in_one_asset_up_to_a_position() {
    let db = fresh().await;
    let (w, all) = restore_journal(&db).await;
    let at = |n: usize| all[n].position.seq();
    let one = AccountId::new(1);
    let newest = w
        .newest_balance(one, "BTC", at(2_504))
        .await
        .expect("read")
        .expect("one");
    assert_eq!(
        newest.body,
        balance(Asset::Btc, 11),
        "the newest, not the USDT after it"
    );
    let earlier = w
        .newest_balance(one, "BTC", at(2_502))
        .await
        .expect("read")
        .expect("one");
    assert_eq!(
        earlier.body,
        balance(Asset::Btc, 10),
        "up to the position only"
    );
    assert!(
        w.newest_balance(AccountId::new(3), "BTC", at(2_504))
            .await
            .expect("read")
            .is_none()
    );
    assert!(
        w.newest_balance(AccountId::new(2), "USDT", at(2_503))
            .await
            .expect("read")
            .is_none(),
        "before its first USDT balance"
    );
}

#[tokio::test]
async fn every_restore_read_has_an_index_path() {
    let db = fresh().await;
    let (_w, _) = restore_journal(&db).await;
    let admin = connect(&db.admin_url).await;
    admin
        .batch_execute("SET enable_seqscan = off; ANALYZE journal")
        .await
        .expect("planner settings");
    for (n, (name, sql, args, index)) in fbx_io::RESTORE_READS.iter().enumerate() {
        admin
            .batch_execute(&format!("PREPARE restore_read_{n} AS {sql}"))
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let plan: String = admin
            .query(&format!("EXPLAIN EXECUTE restore_read_{n}({args})"), &[])
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"))
            .iter()
            .map(|r| r.get::<_, String>(0))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            plan.contains(index) && !plan.contains("Seq Scan"),
            "{name} has no path through {index}:\n{plan}"
        );
    }
}

#[tokio::test]
async fn a_published_page_outside_one_to_a_thousand_is_refused_by_the_database_layer() {
    let db = fresh().await;
    let w = writer(&db, "a", SHORT).await;
    for limit in [0, -1, 1_001] {
        assert!(
            w.published_page((0, 0), limit).await.is_err(),
            "a page of {limit}"
        );
    }
    assert!(
        w.published_page((0, 0), 1_000)
            .await
            .expect("a page")
            .is_empty()
    );
}

#[tokio::test]
async fn an_append_with_under_a_millisecond_left_after_its_margin_is_not_sent() {
    let db = fresh().await;
    let r = records(5);
    let mut w = writer(&db, "a", Duration::from_secs(30)).await;
    let margin = Duration::from_millis(100);
    let deadline = Instant::now() + margin + Duration::from_micros(900);
    assert!(
        !w.append_by(&r, deadline, margin)
            .await
            .expect("a refusal, not an error")
    );
    assert!(w.tail().await.expect("tail").is_none());
    w.append(&r).await.expect("the same records still append");
}

/// The kinds spec 1c section 4 adds in format 2, typed from its table.
const SECTION_4_KINDS: [&str; 29] = [
    "key_created",
    "key_scopes_changed",
    "key_revoked",
    "format_upgrade",
    "deposit_address",
    "house_address",
    "house_funded",
    "foreign_received",
    "deposit_quarantined",
    "deposit_credited",
    "deposit_suspense",
    "deposit_removed",
    "suspense_credited",
    "withdrawal_requested",
    "withdrawal_cancelled",
    "withdrawal_prepared",
    "withdrawal_sent",
    "withdrawal_broadcast",
    "withdrawal_completed",
    "withdrawal_reopened",
    "withdrawal_paid_twice",
    "withdrawal_paid_twice_reversed",
    "withdrawal_failed",
    "withdrawal_failure_reversed",
    "house_adjusted",
    "limits_changed",
    "custody_cursor",
    "reconciliation",
    "segment_confirmed",
];

#[tokio::test]
async fn the_database_refuses_every_format_2_kind_in_a_format_1_generation() {
    #[derive(serde::Deserialize)]
    struct Line {
        line: String,
    }
    #[derive(serde::Deserialize)]
    struct Journal {
        lines: Vec<Line>,
    }
    #[derive(serde::Deserialize)]
    struct Vectors {
        journals: Vec<Journal>,
    }
    let format_2: Vectors = serde_json::from_str(include_str!(
        "../../fbx-journal/tests/record_lines_format2.json"
    ))
    .expect("the format-2 lines");
    let kind = |line: &str| -> String {
        let v: serde_json::Value = serde_json::from_str(line).expect("JSON");
        v["kind"].as_str().expect("a kind").to_owned()
    };
    let firsts: Vec<(&str, String)> = SECTION_4_KINDS
        .iter()
        .map(|k| {
            let line = format_2.journals[0]
                .lines
                .iter()
                .find(|l| kind(&l.line) == *k)
                .unwrap_or_else(|| panic!("{k}: a vector"));
            (*k, line.line.clone())
        })
        .collect();
    let db = fresh().await;
    let r = records(3);
    let mut w = writer(&db, "a", Duration::from_secs(30)).await;
    w.append(&r).await.expect("format 1");
    let tail: serde_json::Value =
        serde_json::from_str(&r[2].to_line().expect("line")).expect("JSON");
    let prev = r[2].hash().expect("hash").to_string();
    let raw = connect(&db.writer_url).await;
    for (k, line) in &firsts {
        let mut v: serde_json::Value = serde_json::from_str(line).expect("JSON");
        v["fmt"] = json!(1);
        v["gen"] = tail["gen"].clone();
        v["seq"] = json!(4);
        v["prev"] = json!(prev);
        let err = raw
            .execute(
                "SELECT fbx_append($1, $2)",
                &[&w.epoch(), &vec![v.to_string()]],
            )
            .await
            .expect_err(k);
        assert_eq!(
            err.code().map(tokio_postgres::error::SqlState::code),
            Some("FB003"),
            "{k}: {err}"
        );
        assert!(
            err.as_db_error().is_some_and(|e| e
                .message()
                .contains(&format!("a {k} record is a format-2 kind"))),
            "{k}: refused by the kind check, not another: {err}"
        );
    }
    assert_eq!(
        w.tail()
            .await
            .expect("tail")
            .expect("a tail")
            .position
            .seq(),
        3
    );
}

#[tokio::test]
async fn custody_lease_row_starts_without_a_holder() {
    let db = fresh().await;
    let mut w = writer(&db, "a", Duration::from_secs(30)).await;
    assert_eq!(w.custody_lease(None, false).await.expect("read"), (0, None));
    let raw = connect(&db.writer_url).await;
    for sql in [
        "SELECT * FROM custody_lease",
        "UPDATE custody_lease SET token = 9",
        "DELETE FROM custody_lease",
        "INSERT INTO custody_lease VALUES (1, 0, NULL)",
    ] {
        assert_eq!(
            raw.batch_execute(sql).await.expect_err(sql).code(),
            Some(&tokio_postgres::error::SqlState::INSUFFICIENT_PRIVILEGE)
        );
    }
}

#[tokio::test]
async fn a_grant_advances_the_persisted_token() {
    let db = fresh().await;
    let mut w = writer(&db, "a", Duration::from_secs(30)).await;
    assert_eq!(
        w.custody_lease(Some(1), true).await.expect("grant"),
        (1, Some(1))
    );
    assert_eq!(
        w.custody_lease(Some(2), true).await.expect("grant"),
        (2, Some(2))
    );
    assert_eq!(
        w.custody_lease(None, false).await.expect("read"),
        (2, Some(2))
    );
    let admin = connect(&db.admin_url).await;
    admin
        .execute("UPDATE custody_lease SET token = 9223372036854775807", &[])
        .await
        .expect("set maximum");
    w.custody_lease(Some(3), true).await.unwrap_err();
    assert_eq!(
        w.custody_lease(None, false).await.expect("unchanged"),
        (i64::MAX, Some(2))
    );
}

#[tokio::test]
async fn a_renewal_keeps_the_persisted_token() {
    let db = fresh().await;
    let mut w = writer(&db, "a", Duration::from_secs(30)).await;
    w.custody_lease(Some(42), true).await.expect("grant");
    assert_eq!(
        w.custody_lease(Some(42), false).await.expect("renew"),
        (1, Some(42))
    );
    w.custody_lease(Some(43), false).await.unwrap_err();
    assert_eq!(
        w.custody_lease(None, false).await.expect("read"),
        (1, Some(42))
    );
}

#[tokio::test]
async fn a_fenced_writer_cannot_change_the_custody_row() {
    let db = fresh().await;
    let mut a = writer(&db, "a", SHORT).await;
    a.custody_lease(Some(1), true).await.expect("grant");
    let admin = connect(&db.admin_url).await;
    admin
        .execute("UPDATE lease SET expires_at = '-infinity'", &[])
        .await
        .expect("expire");
    let mut b = writer(&db, "b", Duration::from_secs(30)).await;
    assert!(
        a.custody_lease(Some(2), true)
            .await
            .expect_err("grant fenced")
            .is_fenced()
    );
    assert!(
        a.custody_lease(Some(1), false)
            .await
            .expect_err("renew fenced")
            .is_fenced()
    );
    assert!(
        a.custody_lease(None, false)
            .await
            .expect_err("read fenced")
            .is_fenced()
    );
    assert_eq!(
        b.custody_lease(None, false).await.expect("unchanged"),
        (1, Some(1))
    );
}

const PILOT_KINDS: [&str; 10] = [
    "pilot_account_enrolled",
    "owner_wallet_added",
    "owner_wallet_removed",
    "owner_wallet_confirmed",
    "attempt_authorized",
    "attempt_resolved",
    "rail_paused",
    "rail_resumed",
    "rail_closing",
    "funding_stop",
];

fn pilot_lines() -> Vec<serde_json::Value> {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../fbx-journal/tests/record_lines_mainnet.json"
    ))
    .expect("mainnet fixture");
    let lines: Vec<serde_json::Value> = fixture["journals"]
        .as_array()
        .expect("journals")
        .iter()
        .flat_map(|journal| journal["lines"].as_array().expect("lines"))
        .map(|line| serde_json::from_str(line["line"].as_str().expect("line")).expect("record"))
        .collect();
    PILOT_KINDS
        .iter()
        .map(|kind| {
            lines
                .iter()
                .find(|line| line["kind"] == *kind)
                .unwrap_or_else(|| panic!("missing {kind}"))
                .clone()
        })
        .collect()
}

fn pilot_line(mut value: serde_json::Value, tail: fbx_journal::Checkpoint, fmt: u8) -> String {
    value["fmt"] = json!(fmt);
    value["gen"] = json!(format!("{:032x}", tail.position.generation().get()));
    value["seq"] = json!(tail.position.seq().checked_add(1).expect("next sequence"));
    value["prev"] = json!(tail.hash.to_string());
    value.to_string()
}

#[tokio::test]
async fn database_accepts_pilot_kinds_in_format_two() {
    let db = fresh().await;
    let mut w = writer(&db, "pilot", Duration::from_secs(30)).await;
    let (_, launch) = Chain::launch_format_2(G1, UtcMicros::new(T0), 2, custody()).expect("launch");
    w.append(&[launch]).await.expect("format-2 launch");
    let raw = connect(&db.writer_url).await;
    for value in pilot_lines() {
        let kind = value["kind"].as_str().expect("kind").to_owned();
        let tail = w.tail().await.expect("tail").expect("a tail");
        let line = pilot_line(value, tail, 2);
        raw.execute("SELECT fbx_append($1, $2)", &[&w.epoch(), &vec![line]])
            .await
            .unwrap_or_else(|e| panic!("{kind}: {e}"));
    }
    assert_eq!(
        w.tail()
            .await
            .expect("tail")
            .expect("a tail")
            .position
            .seq(),
        11
    );
}

/// The three plan 1zr S3 kinds' lines, from the pilot-eth vectors' mainnet journal.
fn house_operation_lines() -> Vec<serde_json::Value> {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../fbx-journal/tests/record_lines_pilot_eth.json"
    ))
    .expect("pilot-eth fixture");
    let lines: Vec<serde_json::Value> = fixture["journals"][0]["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .map(|line| serde_json::from_str(line["line"].as_str().expect("line")).expect("record"))
        .collect();
    [
        "sweep_requested",
        "top_up_requested",
        "attempt_execution_failed",
    ]
    .iter()
    .map(|kind| {
        lines
            .iter()
            .find(|line| line["kind"] == *kind)
            .unwrap_or_else(|| panic!("missing {kind}"))
            .clone()
    })
    .collect()
}

#[tokio::test]
async fn database_accepts_the_three_house_operation_kinds_in_format_two() {
    let db = fresh().await;
    let mut w = writer(&db, "pilot", Duration::from_secs(30)).await;
    let (_, launch) = Chain::launch_format_2(G1, UtcMicros::new(T0), 2, custody()).expect("launch");
    w.append(&[launch]).await.expect("format-2 launch");
    let raw = connect(&db.writer_url).await;
    for value in house_operation_lines() {
        let kind = value["kind"].as_str().expect("kind").to_owned();
        let tail = w.tail().await.expect("tail").expect("a tail");
        let line = pilot_line(value, tail, 2);
        raw.execute("SELECT fbx_append($1, $2)", &[&w.epoch(), &vec![line]])
            .await
            .unwrap_or_else(|e| panic!("{kind}: {e}"));
    }
    assert_eq!(
        w.tail()
            .await
            .expect("tail")
            .expect("a tail")
            .position
            .seq(),
        4
    );
}

#[tokio::test]
async fn database_refuses_the_three_house_operation_kinds_in_format_one() {
    let db = fresh().await;
    let mut w = writer(&db, "pilot", Duration::from_secs(30)).await;
    w.append(&records(3)).await.expect("format-1 records");
    let tail = w.tail().await.expect("tail").expect("a tail");
    let raw = connect(&db.writer_url).await;
    for value in house_operation_lines() {
        let kind = value["kind"].as_str().expect("kind").to_owned();
        let line = pilot_line(value, tail, 1);
        let err = raw
            .execute("SELECT fbx_append($1, $2)", &[&w.epoch(), &vec![line]])
            .await
            .expect_err(&kind);
        assert_eq!(
            err.code().map(tokio_postgres::error::SqlState::code),
            Some("FB003"),
            "{kind}: {err}"
        );
        assert!(
            err.as_db_error().is_some_and(|e| e
                .message()
                .contains(&format!("a {kind} record is a format-2 kind"))),
            "{kind}: {err}"
        );
    }
    assert_eq!(w.tail().await.expect("tail").expect("a tail"), tail);
}

#[tokio::test]
async fn database_refuses_pilot_kinds_in_format_one() {
    let db = fresh().await;
    let mut w = writer(&db, "pilot", Duration::from_secs(30)).await;
    w.append(&records(3)).await.expect("format-1 records");
    let tail = w.tail().await.expect("tail").expect("a tail");
    let raw = connect(&db.writer_url).await;
    for value in pilot_lines() {
        let kind = value["kind"].as_str().expect("kind").to_owned();
        let line = pilot_line(value, tail, 1);
        let err = raw
            .execute("SELECT fbx_append($1, $2)", &[&w.epoch(), &vec![line]])
            .await
            .expect_err(&kind);
        assert_eq!(
            err.code().map(tokio_postgres::error::SqlState::code),
            Some("FB003"),
            "{kind}: {err}"
        );
        assert!(
            err.as_db_error().is_some_and(|e| e
                .message()
                .contains(&format!("a {kind} record is a format-2 kind"))),
            "{kind}: {err}"
        );
    }
    assert_eq!(w.tail().await.expect("tail").expect("a tail"), tail);
}

fn mainnet_launch() -> serde_json::Value {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../fbx-journal/tests/record_lines_mainnet.json"
    ))
    .expect("mainnet fixture");
    serde_json::from_str(
        fixture["journals"][0]["lines"][0]["line"]
            .as_str()
            .expect("the launch line"),
    )
    .expect("launch JSON")
}

async fn refused_by(db: &Db, w: &JournalDb, line: String, rule: &str) {
    let raw = connect(&db.writer_url).await;
    let err = raw
        .execute("SELECT fbx_append($1, $2)", &[&w.epoch(), &vec![line]])
        .await
        .expect_err(rule);
    assert_eq!(
        err.code().map(tokio_postgres::error::SqlState::code),
        Some("FB003"),
        "{rule}: {err}"
    );
    assert!(
        err.as_db_error()
            .is_some_and(|e| e.message().contains(rule)),
        "{rule}: refused by another rule: {err}"
    );
}

#[tokio::test]
async fn database_refuses_a_mainnet_launch_that_is_not_the_pilot_launch() {
    let db = fresh().await;
    let w = writer(&db, "pilot", Duration::from_secs(30)).await;

    let mut mixed = mainnet_launch();
    mixed["body"]["rails"]
        .as_array_mut()
        .expect("rails")
        .push(json!({ "minimum": "10000", "rail": "BTC/bitcoin-regtest", "token": null }));
    refused_by(
        &db,
        &w,
        mixed.to_string(),
        "a launch cannot mix mainnet and other rails",
    )
    .await;

    let mut format_one = mainnet_launch();
    format_one["fmt"] = json!(1);
    refused_by(
        &db,
        &w,
        format_one.to_string(),
        "a format-1 launch cannot hold a mainnet rail",
    )
    .await;

    let mut token = mainnet_launch();
    token["body"]["rails"][2]["token"] = json!("0x1111111111111111111111111111111111111111");
    refused_by(
        &db,
        &w,
        token.to_string(),
        "USDT/ethereum takes the pinned Tether contract",
    )
    .await;

    let raw = connect(&db.writer_url).await;
    raw.execute(
        "SELECT fbx_append($1, $2)",
        &[&w.epoch(), &vec![mainnet_launch().to_string()]],
    )
    .await
    .expect("the pilot launch itself");
}

#[tokio::test]
async fn database_refuses_a_format_2_launch_or_upgrade_with_malformed_rails() {
    let rule = "a format-2 launch or an upgrade needs rails as an array of rail objects";
    let db = fresh().await;
    let mut w = writer(&db, "pilot", Duration::from_secs(30)).await;

    for rails in [
        json!("BTC/bitcoin"),
        json!([["BTC/bitcoin"]]),
        json!([{ "rail": 5 }]),
    ] {
        let mut launch = mainnet_launch();
        launch["body"]["rails"] = rails;
        refused_by(&db, &w, launch.to_string(), rule).await;
    }

    let r = records(3);
    w.append(&r).await.expect("format 1");
    let tail = w.tail().await.expect("tail").expect("a tail");
    let chain = Chain::resume(tail, RecordFormat::One, None);
    let (_, upgrade) = chain
        .upgrade(Generation::new(2), UtcMicros::new(T0 + 10_000), custody())
        .expect("upgrade");
    let mut value: serde_json::Value =
        serde_json::from_str(&upgrade.to_line().expect("line")).expect("JSON");
    value["body"]["rails"] = json!("BTC/bitcoin");
    refused_by(&db, &w, value.to_string(), rule).await;
    assert_eq!(w.tail().await.expect("tail").expect("a tail"), tail);
}

#[tokio::test]
async fn database_refuses_a_format_upgrade_naming_mainnet_rails() {
    let db = fresh().await;
    let r = records(3);
    let mut w = writer(&db, "pilot", Duration::from_secs(30)).await;
    w.append(&r).await.expect("format 1");
    let tail = w.tail().await.expect("tail").expect("a tail");
    let chain = Chain::resume(tail, RecordFormat::One, None);
    let (_, upgrade) = chain
        .upgrade(Generation::new(2), UtcMicros::new(T0 + 10_000), custody())
        .expect("upgrade");
    let mut value: serde_json::Value =
        serde_json::from_str(&upgrade.to_line().expect("line")).expect("JSON");
    value["body"]["rails"] = mainnet_launch()["body"]["rails"].clone();
    refused_by(
        &db,
        &w,
        value.to_string(),
        "a format_upgrade cannot name a mainnet rail",
    )
    .await;
    assert_eq!(w.tail().await.expect("tail").expect("a tail"), tail);
}

fn millis(bound: Duration) -> i64 {
    i64::try_from(bound.as_millis()).expect("a bound in milliseconds fits i64")
}

async fn lease_row(admin: &Client) -> (i64, String, String) {
    let row = admin
        .query_one(
            "SELECT epoch, holder, expires_at::text FROM lease WHERE id = 1",
            &[],
        )
        .await
        .expect("the lease row");
    (row.get(0), row.get(1), row.get(2))
}

#[tokio::test]
async fn a_journal_session_runs_under_the_production_bounds_by_default() {
    let db = fresh().await;
    let w = writer(&db, "a", Duration::from_secs(30)).await;
    assert_eq!(w.bounds(), JournalBounds::PRODUCTION);
    assert_eq!(
        w.timeout_ms_for_test("transaction_timeout").await,
        millis(fbx_budget::WRITER_TRANSACTION_BOUND)
    );
}

#[tokio::test]
async fn a_set_transaction_bound_is_the_sessions_own_and_survives_a_confirmation_append() {
    let db = fresh().await;
    let bounds = JournalBounds::patient();
    let mut w = JournalDb::connect_with(&db.writer_url, "a", Duration::from_secs(30), bounds)
        .await
        .expect("the lease is free");
    assert_eq!(w.bounds(), bounds);
    assert_eq!(
        w.timeout_ms_for_test("transaction_timeout").await,
        millis(bounds.transaction),
        "after connect"
    );
    let margin = bounds.transaction / 2;
    let deadline = std::time::Instant::now() + bounds.transaction;
    assert!(
        w.append_by(&records(3), deadline, margin)
            .await
            .expect("the confirmation append"),
        "appended"
    );
    assert_eq!(
        w.timeout_ms_for_test("transaction_timeout").await,
        millis(bounds.transaction),
        "after the confirmation append"
    );
}

#[tokio::test]
async fn an_append_past_the_transaction_bound_is_reported_as_a_timeout_not_a_lost_lease() {
    let db = fresh().await;
    let batch = records(2_000);
    let bounds = JournalBounds {
        transaction: Duration::from_millis(1),
        ..JournalBounds::PRODUCTION
    };
    let mut w = JournalDb::connect_with(&db.writer_url, "a", MAX_LEASE, bounds)
        .await
        .expect("the lease is free");
    let err = w.append(&batch).await.expect_err("the append times out");
    assert_eq!(
        err.to_string(),
        "the writer's transaction outlasted its transaction_timeout"
    );
    assert!(!err.is_fenced() && !err.is_connection(), "{err}");
    let admin = connect(&db.admin_url).await;
    assert_eq!(lease_row(&admin).await.0, w.epoch());
    assert!(
        admin
            .query("SELECT seq FROM journal", &[])
            .await
            .expect("journal")
            .is_empty()
    );
}

#[tokio::test]
async fn an_append_by_that_times_out_reports_the_timeout_when_the_session_ends() {
    let db = fresh().await;
    let mut w = writer(&db, "a", MAX_LEASE).await;
    let mut admin = connect(&db.admin_url).await;
    let held = admin.transaction().await.expect("begin");
    held.query_one("SELECT id FROM lease FOR UPDATE", &[])
        .await
        .expect("hold the lease row past the append deadline");
    let bound = JournalBounds::PRODUCTION.transaction;
    let err = w
        .append_by(&records(3), Instant::now() + bound, bound / 2)
        .await
        .expect_err("the server ends the append's session");
    assert_eq!(
        err.to_string(),
        "the writer's transaction outlasted its transaction_timeout"
    );
    assert!(!err.is_fenced() && !err.is_connection(), "{err}");
    held.rollback().await.expect("release the lease row");
    assert!(
        admin
            .query("SELECT seq FROM journal", &[])
            .await
            .expect("journal")
            .is_empty()
    );
}

#[tokio::test]
async fn a_transaction_bound_under_productions_is_the_sessions_own() {
    let db = fresh().await;
    let bounds = JournalBounds {
        transaction: JournalBounds::PRODUCTION
            .transaction
            .checked_sub(TICK)
            .expect("production's transaction bound is longer than a tick"),
        ..JournalBounds::PRODUCTION
    };
    let w = JournalDb::connect_with(&db.writer_url, "a", Duration::from_secs(30), bounds)
        .await
        .expect("the lease is free");
    assert_eq!(
        w.timeout_ms_for_test("transaction_timeout").await,
        millis(bounds.transaction)
    );
}

#[tokio::test]
async fn a_statement_past_its_set_bound_fails_with_no_answer_naming_that_bound() {
    let db = fresh().await;
    let (scheme, rest) = db.writer_url.split_once("://").expect("a URL");
    let (credentials, rest) = rest.split_once('@').expect("credentials");
    let (host, database) = rest.split_once('/').expect("a database");
    let stalled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let proxy = stalling_proxy(host.to_owned(), std::sync::Arc::clone(&stalled)).await;
    let through = format!("{scheme}://{credentials}@{proxy}/{database}");
    let bounds = JournalBounds {
        statement: JournalBounds::PRODUCTION.statement * 2,
        transaction: JournalBounds::PRODUCTION.transaction * 2,
        ..JournalBounds::patient()
    };
    let journal = JournalDb::connect_with(&through, "a", Duration::from_secs(30), bounds)
        .await
        .expect("the lease is free");
    stalled.store(true, std::sync::atomic::Ordering::SeqCst);
    let asked = Instant::now();
    let err = tokio::time::timeout(JournalBounds::PRODUCTION.statement * 8, journal.tail())
        .await
        .expect("the statement gives up on its own")
        .expect_err("no answer is an error");
    let waited = asked.elapsed();
    assert_eq!(
        err.to_string(),
        format!(
            "storage: the journal database gave no answer in {} ms",
            bounds.statement.as_millis()
        )
    );
    assert!(
        waited >= bounds.statement,
        "gave up after {waited:?}, before the set bound {:?}",
        bounds.statement
    );
}

#[tokio::test]
async fn journal_bounds_out_of_range_are_refused_before_connecting() {
    let db = fresh().await;
    let admin = connect(&db.admin_url).await;
    let before = lease_row(&admin).await;
    let patient = JournalBounds::patient();
    let past = MAX_LEASE + TICK;
    for (what, bounds) in [
        (
            "a zero statement bound",
            JournalBounds {
                statement: Duration::ZERO,
                ..patient
            },
        ),
        (
            "a zero transaction bound",
            JournalBounds {
                transaction: Duration::ZERO,
                ..patient
            },
        ),
        (
            "a zero acquire bound",
            JournalBounds {
                acquire: Duration::ZERO,
                ..patient
            },
        ),
        (
            "a transaction bound under 1 ms",
            JournalBounds {
                transaction: TICK / 100,
                ..patient
            },
        ),
        (
            "a statement bound above the longest lease",
            JournalBounds {
                statement: past,
                ..patient
            },
        ),
        (
            "a transaction bound above the longest lease",
            JournalBounds {
                statement: past + TICK,
                transaction: past,
                ..patient
            },
        ),
        (
            "an acquire bound above the longest lease",
            JournalBounds {
                acquire: past,
                ..patient
            },
        ),
        (
            "a transaction bound equal to the statement bound",
            JournalBounds {
                transaction: patient.statement,
                ..patient
            },
        ),
        (
            "a transaction bound above the statement bound",
            JournalBounds {
                statement: patient.transaction,
                transaction: patient.statement,
                ..patient
            },
        ),
    ] {
        let err = JournalDb::connect_with(&db.writer_url, "a", Duration::from_secs(30), bounds)
            .await
            .expect_err(what);
        assert!(err.is_invalid(), "{what}: {err}");
    }
    let (scheme, rest) = db.writer_url.split_once("://").expect("a URL");
    let (credentials, rest) = rest.split_once('@').expect("credentials");
    let (_, database) = rest.split_once('/').expect("a database");
    let closed = format!("{scheme}://{credentials}@127.0.0.1:1/{database}");
    let err = JournalDb::connect_with(
        &closed,
        "a",
        Duration::from_secs(30),
        JournalBounds {
            statement: Duration::ZERO,
            ..patient
        },
    )
    .await
    .expect_err("a zero statement bound on a closed port");
    assert!(err.is_invalid(), "refused before connecting: {err}");
    assert_eq!(lease_row(&admin).await, before);
}

async fn an_expired_lease_held_by_a_writer_session(db: &Db) -> tokio_postgres::Client {
    let held = connect(&db.writer_url).await;
    held.batch_execute("SET transaction_timeout = 0")
        .await
        .expect("a session may lift its own default before it begins");
    let a = writer(db, "a", SHORT).await;
    held.batch_execute("BEGIN").await.expect("begin");
    held.execute("SELECT fbx_append($1, ARRAY[]::text[])", &[&a.epoch()])
        .await
        .expect("holds the lease row");
    #[expect(
        clippy::disallowed_methods,
        reason = "lets writer a's 2 s lease lapse while its session holds the lease row"
    )]
    tokio::time::sleep(PAST_SHORT).await;
    held
}

#[tokio::test]
async fn a_takeover_leaves_a_blocking_session_younger_than_its_own_transaction_bound() {
    let db = fresh().await;
    let held = an_expired_lease_held_by_a_writer_session(&db).await;
    let admin = connect(&db.admin_url).await;
    let before = lease_row(&admin).await;
    let bounds = JournalBounds {
        acquire: fbx_budget::LEASE_ACQUIRE_BOUND * 2,
        ..JournalBounds::patient()
    };
    let asked = Instant::now();
    let err = tokio::time::timeout(
        fbx_budget::LEASE_ACQUIRE_BOUND * 4,
        JournalDb::connect_with(&db.writer_url, "b", Duration::from_secs(30), bounds),
    )
    .await
    .expect("the contender's connect ends within the outer wait")
    .expect_err("the contender's acquire bound ends its wait");
    let waited = asked.elapsed();
    assert_eq!(
        err.to_string(),
        "the writer's transaction outlasted its transaction_timeout"
    );
    assert!(!err.is_fenced() && !err.is_connection(), "{err}");
    assert!(
        waited >= bounds.acquire,
        "the acquire ended after {waited:?}, before its own bound"
    );
    held.execute("SELECT 1", &[])
        .await
        .expect("the blocking session is still alive");
    assert_eq!(lease_row(&admin).await, before);
    held.batch_execute("COMMIT")
        .await
        .expect("the blocking session's transaction commits");
}

#[tokio::test]
async fn a_takeover_ends_a_blocker_older_than_its_transaction_bound_whatever_its_statement_bound() {
    let db = fresh().await;
    let held = an_expired_lease_held_by_a_writer_session(&db).await;
    let bounds = JournalBounds {
        statement: MAX_LEASE,
        transaction: fbx_budget::BLOCKER_GRACE * 2,
        acquire: fbx_budget::LEASE_ACQUIRE_BOUND * 2,
    };
    let b = JournalDb::connect_with(&db.writer_url, "b", Duration::from_secs(30), bounds)
        .await
        .expect("the takeover ends the blocker and takes the lease");
    assert_eq!(b.epoch(), 2);
    held.batch_execute("COMMIT")
        .await
        .expect_err("the blocking session was ended");
}

#[tokio::test]
async fn only_a_lost_or_refused_connection_is_a_connection_error() {
    let root = connect(&admin_base()).await;
    for (state, lost) in [
        ("08006", true),
        ("57P01", true),
        ("57P02", true),
        ("57P03", true),
        ("53300", true),
        ("57P04", false),
        ("57P05", false),
        ("28P01", false),
        ("42P01", false),
        ("40001", false),
    ] {
        let raised = root
            .batch_execute(&format!(
                "DO $$ BEGIN RAISE EXCEPTION 'raised for the test' USING ERRCODE = '{state}'; END $$"
            ))
            .await
            .expect_err(state);
        assert_eq!(
            raised.code().map(tokio_postgres::error::SqlState::code),
            Some(state)
        );
        let error = fbx_io::IoError::from(raised);
        assert_eq!(error.is_connection(), lost, "{state}: {error}");
    }
    let closed = fbx_test_db::own_loopback();
    let Err(refused) =
        tokio_postgres::connect(&format!("postgres://nobody:none@{closed}/none"), NoTls).await
    else {
        panic!("nothing listens there");
    };
    assert_eq!(refused.code(), None, "a refused socket has no SQLSTATE");
    assert!(fbx_io::IoError::from(refused).is_connection());
}

/// The newest journal migration this build carries, read from its migrations directory.
fn release_journal_version() -> u32 {
    std::fs::read_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations"))
        .expect("the migrations directory")
        .filter_map(|entry| {
            let name = entry.expect("an entry").file_name().into_string().ok()?;
            name.strip_prefix('V')?.split_once("__")?.0.parse().ok()
        })
        .max()
        .expect("a migration")
}

/// A journal this release installed, its role's password, and an admin client on it that `sql`
/// then changed, as another release's migration or a damaged history would (plan 1zn).
async fn changed_journal(sql: &str) -> (Db, String, Client) {
    let tag: u64 = rand::rng().random();
    let password = format!("pw{tag:016x}");
    let db = fresh_named(
        &format!("fbx_test_{tag:016x}"),
        &format!("fbx_writer_{tag:016x}"),
        &password,
    )
    .await;
    let admin = connect(&db.admin_url).await;
    admin.batch_execute(sql).await.expect("the journal changed");
    (db, password, admin)
}

#[tokio::test]
async fn install_on_a_journal_the_next_release_migrated_goes_on_and_says_so() {
    let (db, password, mut admin) = changed_journal(
        "CREATE TABLE public.future_note (id bigint PRIMARY KEY); \
         INSERT INTO refinery_schema_history (version, name, applied_on, checksum) \
         VALUES (1000, 'future_note', '2026-12-04T00:00:00Z', '1')",
    )
    .await;
    let schema = install(&mut admin, &db.role, &password)
        .await
        .expect("an install one release back goes on");
    assert_eq!(
        schema.ahead_line("journal"),
        Some(format!(
            "journal schema is at V1000; this release knows up to V{}; continuing",
            release_journal_version()
        ))
    );
    let mut w = writer(&db, "a", Duration::from_secs(30)).await;
    w.append(&records(3))
        .await
        .expect("the writer works on the newer schema");
}

#[tokio::test]
async fn install_says_nothing_of_a_journal_at_its_own_version() {
    let (db, password, mut admin) = changed_journal("SELECT 1").await;
    let schema = install(&mut admin, &db.role, &password)
        .await
        .expect("install again");
    assert_eq!(schema.ahead_line("journal"), None);
}

#[tokio::test]
async fn install_refuses_a_journal_whose_known_migration_changed() {
    let (db, password, mut admin) =
        changed_journal("UPDATE refinery_schema_history SET checksum = '1' WHERE version = 1")
            .await;
    let refused = install(&mut admin, &db.role, &password)
        .await
        .expect_err("a changed migration is refused")
        .to_string();
    assert!(
        refused.contains("V1") && refused.contains("divergent"),
        "{refused}"
    );
}

#[tokio::test]
async fn install_refuses_a_journal_missing_an_older_migration() {
    let (db, password, mut admin) = changed_journal(
        "DELETE FROM refinery_schema_history WHERE version = 2; \
         INSERT INTO refinery_schema_history (version, name, applied_on, checksum) \
         VALUES (1000, 'future_note', '2026-12-04T00:00:00Z', '1')",
    )
    .await;
    let refused = install(&mut admin, &db.role, &password)
        .await
        .expect_err("a hole is refused even when the journal is ahead")
        .to_string();
    assert!(
        refused.contains("V2") && refused.contains("hole"),
        "{refused}"
    );
}

#[tokio::test]
async fn install_refuses_a_journal_with_a_version_this_release_lacks_below_its_newest() {
    let (db, password, mut admin) = changed_journal(
        "INSERT INTO refinery_schema_history (version, name, applied_on, checksum) \
         VALUES (0, 'ghost', '2026-12-04T00:00:00Z', '1')",
    )
    .await;
    let refused = install(&mut admin, &db.role, &password)
        .await
        .expect_err("an unknown older migration is refused")
        .to_string();
    assert!(
        refused.contains("V0__ghost") && refused.contains("does not have it"),
        "{refused}"
    );
}

#[tokio::test]
async fn install_refuses_a_journal_whose_floor_is_above_this_release() {
    let (db, password, mut admin) = changed_journal(
        "CREATE TABLE public.schema_floor (release integer NOT NULL); \
         INSERT INTO public.schema_floor (release) VALUES (1000); \
         INSERT INTO refinery_schema_history (version, name, applied_on, checksum) \
         VALUES (1000, 'contract', '2026-12-04T00:00:00Z', '1')",
    )
    .await;
    let refused = install(&mut admin, &db.role, &password)
        .await
        .expect_err("a release below the floor is refused")
        .to_string();
    assert!(
        refused.contains("floor") && refused.contains("V1000"),
        "{refused}"
    );
}

/// The named differences between V22 and V21's answers; each has its own test of that name.
const INTENDED_DIFFERENCES: &[&str] =
    &["an_array_v21_refuses_at_its_first_line_and_too_large_to_check_in_the_bound_times_out"];
const APPEND_FUZZ_SEED: u64 = 0x375_0021_0022;
const APPEND_FUZZ_ARRAYS: i32 = 20_000;
const APPEND_FUZZ_V21_ACCEPTS: i64 = 6_169;
const APPEND_FUZZ_V21_MULTI_LINE_ACCEPTS: i64 = 4_261;

#[tokio::test]
async fn v22_and_v21_agree_on_generated_lines() {
    use rand::SeedableRng;
    let db = fresh().await;
    freeze_lease_clock(&db.admin_url).await;
    let w = writer(&db, "a", MAX_LEASE).await;
    let admin = connect(&db.admin_url).await;
    let installed: bool = admin
        .query_one(
            "SELECT EXISTS (SELECT 1 FROM refinery_schema_history WHERE version = 22)",
            &[],
        )
        .await
        .expect("read the installed migrations")
        .get(0);
    assert!(installed, "the differential requires V22 to be installed");
    let (_, released_append) = include_str!("../migrations/V21__house_operation_kinds.sql")
        .split_once("CREATE OR REPLACE FUNCTION public.fbx_append(")
        .expect("released V21 append");
    admin
        .batch_execute(&format!(
            "CREATE FUNCTION public.fbx_append_reference({released_append}"
        ))
        .await
        .expect("install the independent V21 oracle");
    admin
        .batch_execute(include_str!("fixtures/compare_appends.sql"))
        .await
        .expect("install the test's transaction driver");
    let kinds: Vec<String> = admin
        .query("SELECT kind FROM public.record_kind ORDER BY kind", &[])
        .await
        .expect("V21 kinds")
        .iter()
        .map(|row| row.get(0))
        .collect();
    let fixtures = append_fixtures();
    let mut rng = rand::rngs::StdRng::seed_from_u64(APPEND_FUZZ_SEED);
    let mut head = AppendHead::empty();
    let mut prefix: Vec<String> = Vec::new();
    let states = [
        (0, 2_000),
        (2_000, 10_500),
        (10_500, 19_000),
        (19_000, APPEND_FUZZ_ARRAYS),
    ];
    let mut database_time = Duration::ZERO;
    for (state, (first, end)) in states.into_iter().enumerate() {
        seed_append_fuzz_journal(&admin, w.epoch(), state, &mut head, &mut prefix).await;
        for start in (first..end).step_by(250) {
            let cases: Vec<_> = (start..end.min(start + 250))
                .map(|id| json!({
                    "id": id,
                    "lines": generated_append_array(
                        usize::try_from(id - first).expect("slot"), &head, &fixtures, &kinds, &mut rng,
                    ),
                }))
                .collect();
            admin
                .execute(
                    "INSERT INTO pg_temp.append_cases (id, lines) \
                 SELECT (c->>'id')::integer, CASE WHEN jsonb_typeof(c->'lines') = 'array' \
                     THEN ARRAY(SELECT jsonb_array_elements_text(c->'lines')) END \
                 FROM jsonb_array_elements($1::text::jsonb) AS c",
                    &[&serde_json::to_string(&cases).expect("cases serialize")],
                )
                .await
                .expect("load generated arrays");
        }
        let began = Instant::now();
        admin
            .batch_execute(&format!(
                "CALL pg_temp.compare_appends({}, {})",
                w.epoch(),
                head.seq
            ))
            .await
            .expect("compare V21 and V22, rolling back each call");
        database_time += began.elapsed();
    }
    assert_append_fuzz_results(&admin, database_time).await;
}

async fn seed_append_fuzz_journal(
    admin: &Client,
    epoch: i64,
    state: usize,
    head: &mut AppendHead,
    prefix: &mut Vec<String>,
) {
    if state == 1 {
        prefix.push(head.push("launch", "{}"));
        let generation = "20000000000000000000000000000000";
        let line = head.transition("region_loss_recovery", generation, 1, "");
        head.extend(&line, generation, 1);
        prefix.push(line);
    } else if state == 2 {
        let generation = "40000000000000000000000000000000";
        let line = head.transition("format_upgrade", generation, 2, r#","rails":[]"#);
        head.extend(&line, generation, 2);
        prefix.push(line);
    }
    admin
        .batch_execute("TRUNCATE public.journal, pg_temp.append_cases")
        .await
        .expect("start a fresh journal");
    admin
        .execute(
            "SELECT public.fbx_append_reference($1, $2)",
            &[&epoch, prefix],
        )
        .await
        .expect("seed the journal with V21");
    if state == 3 {
        head.seq = 9_007_199_254_740_989;
        let line = head.push("clock_sample", "{}");
        admin
            .execute(
                "INSERT INTO public.journal (seq, generation, line, hash, epoch) \
                 VALUES ($1, decode($2, 'hex'), $3, decode($4, 'hex'), $5)",
                &[
                    &i64::try_from(head.seq).expect("sequence"),
                    &head.generation,
                    &line,
                    &head.hash,
                    &epoch,
                ],
            )
            .await
            .expect("seed a tail just below the sequence ceiling");
    }
}

async fn assert_append_fuzz_results(admin: &Client, database_time: Duration) {
    let counts = admin
        .query_one(
            "SELECT sum(compared), sum(v21_accepted), sum(v21_accepted_multi) \
             FROM pg_temp.append_counts",
            &[],
        )
        .await
        .expect("the number of arrays actually compared");
    let compared: i64 = counts.get(0);
    let accepted: i64 = counts.get(1);
    let multi: i64 = counts.get(2);
    eprintln!(
        "seed {APPEND_FUZZ_SEED:#x}, {compared} arrays, {accepted} V21 accepts, \
         {multi} of them of more than one line, database {database_time:?}"
    );
    assert_eq!(compared, i64::from(APPEND_FUZZ_ARRAYS));
    assert_eq!(
        (accepted, multi),
        (APPEND_FUZZ_V21_ACCEPTS, APPEND_FUZZ_V21_MULTI_LINE_ACCEPTS),
        "the seeded generator still reaches the same accepted arrays"
    );
    let differences: Vec<_> = admin
        .query(
            "SELECT id, v21, v22 FROM pg_temp.append_differences ORDER BY id",
            &[],
        )
        .await
        .expect("comparison results")
        .iter()
        .map(|row| {
            (
                row.get::<_, i32>(0),
                row.get::<_, String>(1),
                row.get::<_, String>(2),
            )
        })
        .collect();
    assert!(
        differences.is_empty(),
        "the fuzz runs without a transaction bound and so meets none of {INTENDED_DIFFERENCES:?}: \
         {:?}",
        differences.get(..differences.len().min(12))
    );
}

fn raw_append_lines(records: &[Record]) -> Vec<String> {
    records
        .iter()
        .map(|record| record.to_line().expect("line"))
        .collect()
}

fn append_error(err: &tokio_postgres::Error) -> (&str, &str) {
    let err = err.as_db_error().expect("a PostgreSQL error");
    (err.code().code(), err.message())
}

async fn journal_lines(admin: &Client) -> Vec<String> {
    admin
        .query("SELECT line FROM journal ORDER BY seq", &[])
        .await
        .expect("read the journal")
        .iter()
        .map(|row| row.get(0))
        .collect()
}

#[tokio::test]
async fn a_set_append_inserts_in_array_order_with_each_rows_predecessor() {
    let db = fresh().await;
    let w = writer(&db, "a", MAX_LEASE).await;
    let raw = connect(&db.writer_url).await;
    let admin = connect(&db.admin_url).await;
    admin.batch_execute(
        "CREATE TABLE inserted_rows (ord bigint GENERATED ALWAYS AS IDENTITY, seq bigint); \
         CREATE TABLE insert_batches (n bigint); \
         CREATE FUNCTION record_inserted_row() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN INSERT INTO public.inserted_rows(seq) VALUES (NEW.seq); RETURN NEW; END $$; \
         CREATE FUNCTION record_insert_batch() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN INSERT INTO public.insert_batches SELECT count(*) FROM appended; RETURN NULL; END $$; \
         CREATE TRIGGER row_order BEFORE INSERT ON journal FOR EACH ROW EXECUTE FUNCTION record_inserted_row(); \
         CREATE TRIGGER whole_batch AFTER INSERT ON journal REFERENCING NEW TABLE AS appended \
         FOR EACH STATEMENT EXECUTE FUNCTION record_insert_batch();",
    ).await.expect("observe real insert order and statement boundaries");
    let mut head = AppendHead::empty();
    let mut lines = vec![head.push("launch", "{}"), head.push("clock_sample", "{}")];
    for (kind, generation, fmt, rails) in [
        (
            "region_loss_recovery",
            "20000000000000000000000000000000",
            1,
            "",
        ),
        (
            "format_upgrade",
            "30000000000000000000000000000000",
            2,
            r#","rails":[]"#,
        ),
    ] {
        let line = head.transition(kind, generation, fmt, rails);
        head.extend(&line, generation, fmt);
        lines.extend([
            line,
            head.push("clock_sample", r#"{"b": 1, "a":"\/","b":1e3}"#),
        ]);
    }
    raw.execute(
        "SELECT fbx_append($1, ('[0:' || (cardinality($2::text[]) - 1) || ']=' || $2::text)::text[])",
        &[&w.epoch(), &lines],
    )
        .await.expect("append the whole array");
    let ordered: Vec<i64> = admin
        .query("SELECT seq FROM inserted_rows ORDER BY ord", &[])
        .await
        .expect("physical insertion order")
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert_eq!(
        ordered,
        (1..=i64::try_from(lines.len()).expect("length")).collect::<Vec<_>>()
    );
    assert_eq!(journal_lines(&admin).await, lines);
    let broken = admin
        .query(
            "SELECT seq FROM (SELECT seq, line, hash, lag(hash) OVER (ORDER BY seq) AS prev, \
             row_number() OVER (ORDER BY seq) AS ord FROM journal) AS chain \
         WHERE seq <> ord OR (line::jsonb)->>'seq' <> seq::text \
           OR (line::jsonb)->>'prev' <> coalesce(encode(prev, 'hex'), repeat('0', 64)) \
           OR hash <> sha256(convert_to(line, 'UTF8'))",
            &[],
        )
        .await
        .expect("check each predecessor, sequence and line hash");
    assert!(broken.is_empty());
    let batches: Vec<i64> = admin
        .query("SELECT n FROM insert_batches", &[])
        .await
        .expect("insert statements")
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert_eq!(batches, [i64::try_from(lines.len()).expect("length")]);

    let generation = head.generation.clone();
    let duplicate = head
        .line("clock_sample", "{}", &generation, head.format)
        .replacen(r#""body":{}"#, r#""body":{},"body":{}"#, 1);
    head.extend(&duplicate, &generation, head.format);
    let extra = vec![duplicate, head.push("clock_sample", "{}")];
    raw.execute("SELECT fbx_append($1, $2)", &[&w.epoch(), &extra])
        .await
        .expect("V21 accepts a duplicate top-level body key");
    let rows = journal_lines(&admin).await;
    assert_eq!(&rows[lines.len()..], extra);
    let inserts: i64 = admin
        .query_one("SELECT count(*) FROM insert_batches WHERE n = 1", &[])
        .await
        .expect("V21's inserts for the two fallback rows")
        .get(0);
    assert_eq!(inserts, 2);
    let err = raw
        .execute("SELECT fbx_append_v21($1, ARRAY[]::text[])", &[&w.epoch()])
        .await
        .expect_err("the fallback is internal to the wrapper");
    assert_eq!(append_error(&err).0, "42501");
}

async fn append_wait_event(admin: &Client, application: &str) -> String {
    wait_on_lock(admin, application).await;
    admin
        .query_one(
            "SELECT wait_event FROM pg_stat_activity WHERE application_name = $1",
            &[&application],
        )
        .await
        .expect("the waiting session")
        .get(0)
}

#[tokio::test]
async fn two_appends_under_one_epoch_commit_one_and_refuse_the_other() {
    let db = fresh().await;
    let w = writer(&db, "a", MAX_LEASE).await;
    let mut first = connect(&db.writer_url).await;
    let second = connect(&db.writer_url).await;
    second
        .batch_execute("SET application_name = 'same_epoch_append'")
        .await
        .expect("name");
    let admin = connect(&db.admin_url).await;
    let lines = raw_append_lines(&records(3));
    let epoch = w.epoch();
    let txn = first.transaction().await.expect("begin");
    txn.execute("SELECT fbx_append($1, $2)", &[&epoch, &lines])
        .await
        .expect("first append");
    let contender_lines = lines.clone();
    let competing = tokio::spawn(async move {
        second
            .execute("SELECT fbx_append($1, $2)", &[&epoch, &contender_lines])
            .await
    });
    let waited_on = append_wait_event(&admin, "same_epoch_append").await;
    assert!(
        journal_lines(&admin).await.is_empty(),
        "the first append is uncommitted"
    );
    txn.commit().await.expect("commit the first append");
    let err = competing
        .await
        .expect("the second call completes")
        .expect_err("the second append is refused");
    assert_eq!(
        append_error(&err),
        ("FB003", "chain break at 1: does not follow 3")
    );
    assert_eq!(waited_on, "advisory");
    assert_eq!(journal_lines(&admin).await, lines);
}

async fn journal_advisory_locks(admin: &Client, application: &str) -> i64 {
    admin.query_one(
        "SELECT count(*) FROM pg_locks JOIN pg_stat_activity USING (pid) \
         WHERE datname = current_database() AND application_name = $1 AND locktype = 'advisory' AND granted",
        &[&application],
    ).await.expect("the session's locks").get(0)
}

#[tokio::test]
async fn a_takeover_waits_for_an_append_then_fences_it() {
    let db = fresh().await;
    freeze_lease_clock(&db.admin_url).await;
    let w = writer(&db, "a", SHORT).await;
    let epoch = w.epoch();
    let mut blocker = connect(&db.admin_url).await;
    let lease = blocker.transaction().await.expect("begin");
    lease
        .query_one("SELECT id FROM lease FOR UPDATE", &[])
        .await
        .expect("hold the lease row");
    let old = connect(&db.writer_url).await;
    old.batch_execute("SET application_name = 'append_before_takeover'; BEGIN")
        .await
        .expect("name and begin");
    let lines = raw_append_lines(&records(3));
    let writer_lines = lines.clone();
    let appending = tokio::spawn(async move {
        old.execute("SELECT fbx_append($1, $2)", &[&epoch, &writer_lines])
            .await
            .expect("append");
        old
    });
    let admin = connect(&db.admin_url).await;
    append_wait_event(&admin, "append_before_takeover").await;
    assert_eq!(
        journal_advisory_locks(&admin, "append_before_takeover").await,
        0
    );
    lease
        .commit()
        .await
        .expect("let the append take the lease row");
    let old = appending.await.expect("the append completes");
    assert_eq!(
        journal_advisory_locks(&admin, "append_before_takeover").await,
        1
    );
    advance_lease_clock(&db.admin_url, SHORT).await;
    let takeover = connect(&db.writer_url).await;
    takeover
        .batch_execute("SET application_name = 'takeover_during_append'")
        .await
        .expect("name");
    let taking = tokio::spawn(async move {
        takeover
            .query_one("SELECT fbx_acquire('b', $1)", &[&millis(MAX_LEASE)])
            .await
    });
    append_wait_event(&admin, "takeover_during_append").await;
    assert!(journal_lines(&admin).await.is_empty());
    old.batch_execute("COMMIT")
        .await
        .expect("commit the append before the takeover");
    let next_epoch: i64 = taking
        .await
        .expect("the takeover finishes")
        .expect("the takeover succeeds")
        .get(0);
    assert_eq!(next_epoch, epoch + 1);
    let err = old
        .execute("SELECT fbx_append($1, $2)", &[&epoch, &lines])
        .await
        .expect_err("old epoch is fenced");
    assert_eq!(
        append_error(&err),
        ("FB002", "fenced: epoch 1 is not the live lease")
    );
    assert_eq!(journal_lines(&admin).await, lines);
}

#[tokio::test]
async fn a_bad_line_in_the_middle_writes_nothing() {
    let db = fresh().await;
    let w = writer(&db, "a", MAX_LEASE).await;
    let raw = connect(&db.writer_url).await;
    let admin = connect(&db.admin_url).await;
    admin.batch_execute(
        "CREATE SEQUENCE observed_prefix; \
         CREATE FUNCTION record_prefix() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
           IF NOT EXISTS (SELECT 1 FROM pg_locks WHERE pid = pg_backend_pid() \
                          AND locktype = 'advisory' AND granted) THEN \
             RAISE EXCEPTION 'append wrote without the journal lock'; \
           END IF; \
           PERFORM nextval('public.observed_prefix'); RETURN NEW; END $$; \
         CREATE TRIGGER observe_prefix BEFORE INSERT ON journal FOR EACH ROW EXECUTE FUNCTION record_prefix();",
    ).await.expect("observe the row loop inside the journal lock even across rollback");
    let lines = raw_append_lines(&records(3));
    let mut bad = lines.clone();
    bad[1] = "{".to_owned();
    bad[2] = "[]".to_owned();
    let err = raw
        .execute("SELECT fbx_append($1, $2)", &[&w.epoch(), &bad])
        .await
        .expect_err("the middle line is invalid");
    assert_eq!(
        append_error(&err),
        ("FB003", "chain break: a line is not JSON")
    );
    let observed = admin
        .query_one("SELECT last_value, is_called FROM observed_prefix", &[])
        .await
        .expect("the invalid array replayed its first row under the lock");
    assert_eq!(
        (observed.get::<_, i64>(0), observed.get::<_, bool>(1)),
        (1, true)
    );
    assert!(journal_lines(&admin).await.is_empty());
    raw.execute("SELECT fbx_append($1, $2)", &[&w.epoch(), &lines])
        .await
        .expect("a later valid append commits");
    assert_eq!(journal_lines(&admin).await, lines);
}

#[tokio::test]
async fn the_installed_append_is_planned_once_not_per_call() {
    let db = fresh().await;
    let admin = connect(&db.admin_url).await;
    let settings: Option<Vec<String>> = admin
        .query_one(
            "SELECT proconfig FROM pg_proc \
             WHERE oid = 'public.fbx_append(bigint, text[])'::regprocedure",
            &[],
        )
        .await
        .expect("the installed append")
        .get(0);
    assert!(
        settings
            .unwrap_or_default()
            .iter()
            .any(|setting| setting == "plan_cache_mode=force_generic_plan"),
        "fbx_append plans its set query once for any array size"
    );
}

async fn connect_hearing_notices(
    url: &str,
) -> (Client, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    let (client, mut connection) = tokio_postgres::connect(url, NoTls)
        .await
        .expect("PostgreSQL accepts the connection");
    let heard = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = std::sync::Arc::clone(&heard);
    tokio::spawn(async move {
        while let Some(message) = std::future::poll_fn(|cx| connection.poll_message(cx)).await {
            if let Ok(tokio_postgres::AsyncMessage::Notice(notice)) = message {
                sink.lock()
                    .expect("the notices")
                    .push(notice.message().to_owned());
            }
        }
    });
    (client, heard)
}

#[tokio::test]
async fn a_small_and_a_large_append_in_one_session_run_one_plan_that_holds_neither_calls_lines() {
    let db = fresh().await;
    let w = writer(&db, "a", MAX_LEASE).await;
    let (admin, heard) = connect_hearing_notices(&db.admin_url).await;
    admin
        .batch_execute(
            "LOAD 'auto_explain'; \
             SET auto_explain.log_min_duration = 0; \
             SET auto_explain.log_nested_statements = on; \
             SET auto_explain.log_verbose = on; \
             SET auto_explain.log_parameter_max_length = 0; \
             SET auto_explain.log_level = notice",
        )
        .await
        .expect("PostgreSQL shows each plan it runs");
    let lines = raw_append_lines(&records(500));
    let (small, large) = lines.split_at(2);
    for part in [small, large] {
        admin
            .execute("SELECT fbx_append($1, $2)", &[&w.epoch(), &part])
            .await
            .expect("a valid append");
    }
    assert_eq!(journal_lines(&admin).await, lines);
    let plans: Vec<String> = heard
        .lock()
        .expect("the notices")
        .iter()
        .filter(|notice| notice.contains("WITH parsed AS MATERIALIZED"))
        .map(|notice| {
            notice
                .split_once("plan:")
                .map_or_else(|| notice.clone(), |(_, plan)| plan.to_owned())
        })
        .collect();
    assert_eq!(plans.len(), 2, "one set query a call");
    assert_eq!(plans[0], plans[1], "both calls ran the same plan");
    for line in [&small[1], &large[large.len() - 1]] {
        let line: serde_json::Value = serde_json::from_str(line).expect("a line");
        let prev = line["prev"].as_str().expect("a predecessor hash");
        assert!(
            plans.iter().all(|plan| !plan.contains(prev)),
            "no plan carries a value of either call"
        );
    }
}

/// An append's SQLSTATE and message when refused, and the time to its answer.
type Answer = (Option<(String, String)>, Duration);

async fn append_under(
    url: &str,
    append: &str,
    epoch: i64,
    lines: &[String],
    bound: Duration,
) -> Answer {
    let session = connect(url).await;
    session
        .batch_execute(&format!("SET transaction_timeout = {}", millis(bound)))
        .await
        .expect("the bound");
    let started = Instant::now();
    let answer = session.execute(append, &[&epoch, &lines]).await;
    let took = started.elapsed();
    let refused = answer.err().and_then(|e| {
        e.as_db_error()
            .map(|d| (d.code().code().to_owned(), d.message().to_owned()))
    });
    (refused, took)
}

/// V22's and V21's answers to `lines` lines whose first has a wrong seq, each in a session under
/// `bound`; zero is no bound.
async fn first_line_refused(
    db: &Db,
    epoch: i64,
    lines: usize,
    bound: Duration,
) -> (Answer, Answer) {
    let mut lines = raw_append_lines(&records(u64::try_from(lines).expect("a count")));
    lines[0] = lines[0].replacen(r#""seq":1,"#, r#""seq":2,"#, 1);
    let v22 = "SELECT fbx_append($1, $2)";
    let v21 = "SELECT fbx_append_v21($1, $2)";
    (
        append_under(&db.writer_url, v22, epoch, &lines, bound).await,
        append_under(&db.admin_url, v21, epoch, &lines, bound).await,
    )
}

/// The least ratio of V22's time to V21's that leaves room for a bound between them: the bound is
/// their geometric mean, so each side has at least this ratio's square root as its margin.
const V22_OVER_V21_MIN: f64 = 6.0;

/// The large array's bound comes from both functions' times on this server: the product's bound
/// would make the answer depend on how fast the machine is.
#[tokio::test]
async fn an_array_v21_refuses_at_its_first_line_and_too_large_to_check_in_the_bound_times_out() {
    assert_eq!(
        INTENDED_DIFFERENCES,
        ["an_array_v21_refuses_at_its_first_line_and_too_large_to_check_in_the_bound_times_out"]
    );
    let db = fresh().await;
    let w = writer(&db, "a", MAX_LEASE).await;
    let product = fbx_budget::WRITER_TRANSACTION_BOUND;
    let ((v22, _), (v21, _)) = first_line_refused(&db, w.epoch(), 1_000, product).await;
    let first_line = Some((
        "FB003".to_owned(),
        "chain break at 2: an empty journal starts with a launch".to_owned(),
    ));
    assert_eq!(v21, first_line);
    assert_eq!(
        v22, v21,
        "an array above the pilot's largest outcome gets V21's answer"
    );
    let ((v22, v22_took), (v21, v21_took)) =
        first_line_refused(&db, w.epoch(), 60_000, Duration::ZERO).await;
    assert_eq!(
        (&v22, &v21),
        (&first_line, &first_line),
        "without a bound both name the first line's error"
    );
    let ratio = v22_took.div_duration_f64(v21_took);
    assert!(
        ratio >= V22_OVER_V21_MIN,
        "V22 checks every line and V21 only the first: V22 took {v22_took:?}, V21 {v21_took:?}"
    );
    let bound = v21_took.mul_f64(ratio.sqrt());
    let ((v22, _), (v21, _)) = first_line_refused(&db, w.epoch(), 60_000, bound).await;
    assert_eq!(
        (v22.map(|(code, _)| code), v21.map(|(code, _)| code)),
        (Some("25P04".to_owned()), Some("FB003".to_owned())),
        "V22 checks the whole array before V21's loop finds the first line's error: the bound \
         {bound:?} is between V21's {v21_took:?} and V22's {v22_took:?}"
    );
    let admin = connect(&db.admin_url).await;
    assert!(journal_lines(&admin).await.is_empty());
}

#[tokio::test]
async fn a_definition_whose_deadline_passes_while_its_rows_are_fetched_starts_no_rebuild() {
    let db = fresh().await;
    let (scheme, rest) = db.writer_url.split_once("://").expect("a URL");
    let (credentials, rest) = rest.split_once('@').expect("credentials");
    let (host, database) = rest.split_once('/').expect("a database");
    let stalled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let proxy = stalling_proxy(host.to_owned(), std::sync::Arc::clone(&stalled)).await;
    let through = format!("{scheme}://{credentials}@{proxy}/{database}");
    let trace = fbx_io::trace::Trace::default();
    let mut w = JournalDb::connect(&through, "a", Duration::from_secs(30))
        .await
        .expect("the lease is free")
        .traced(trace.clone());
    w.append(&records(20)).await.expect("append");
    stalled.store(true, std::sync::atomic::Ordering::SeqCst);
    let unanswered = w.define_built(1, 20).await.expect_err("no rows in time");
    stalled.store(false, std::sync::atomic::Ordering::SeqCst);
    assert!(
        unanswered.is_storage() && !unanswered.is_late() && !unanswered.is_waited(),
        "the statement path's unanswered refusal: {unanswered}"
    );
    assert!(
        trace.rebuild_steps().is_empty(),
        "no rebuild started: {:?}",
        trace.rebuild_steps()
    );
}

mod prior_journal_migrations {
    refinery::embed_migrations!("migrations");
}

fn format_3_fixture() -> serde_json::Value {
    serde_json::from_str(include_str!(
        "../../fbx-journal/tests/record_lines_format3.json"
    ))
    .expect("format-3 fixture")
}

fn format_3_lines() -> Vec<String> {
    format_3_fixture()["lines"]
        .as_array()
        .expect("fixture lines")
        .iter()
        .map(|row| row["line"].as_str().expect("line").to_owned())
        .collect()
}

fn amended_format_3_lines(lines: &[String], amendment: &str) -> Vec<String> {
    use sha2::{Digest, Sha256};

    let change: serde_json::Value = serde_json::from_str(amendment).expect("amended line");
    let seq = usize::try_from(change["seq"].as_u64().expect("sequence")).expect("index");
    let mut amended = lines[2..seq - 1].to_vec();
    amended.push(amendment.to_owned());
    let mut prev = fbx_journal::RecordHash::from_bytes(Sha256::digest(amendment.as_bytes()).into());
    for line in &lines[seq..] {
        let mut row: serde_json::Value = serde_json::from_str(line).expect("fixture line");
        row["prev"] = json!(prev.to_string());
        let line = row.to_string();
        prev = fbx_journal::RecordHash::from_bytes(Sha256::digest(line.as_bytes()).into());
        amended.push(line);
    }
    amended
}

#[tokio::test]
async fn journal_append_paths_use_v27_after_migrating_from_v26() {
    let tag: u64 = rand::rng().random();
    let base = admin_base();
    let root = connect(&base).await;
    let name = format!("fbx_test_{tag:016x}");
    root.batch_execute(&format!("CREATE DATABASE {name}"))
        .await
        .expect("disposable database");
    let _database = Dropped::new(&base, &name);
    let admin_url = with_database(&base, &name);
    let mut admin = connect(&admin_url).await;
    let runner = prior_journal_migrations::migrations::runner();
    runner
        .set_target(refinery::Target::Version(26))
        .run_async(&mut admin)
        .await
        .expect("apply through V26");
    let role = format!("fbx_writer_{tag:016x}");
    let password = format!("pw{tag:016x}");
    let schema = install(&mut admin, &role, &password)
        .await
        .expect("migrate the V26 database forward");
    assert_eq!(schema.database, Some(26));
    let runner = prior_journal_migrations::migrations::runner();
    let upgraded = fbx_io::schema_against(&admin, runner.get_migrations())
        .await
        .expect("the upgraded migration history matches");
    assert_eq!(upgraded.database, Some(27));
    let writer_url = with_user(&admin_url, &role, &password);
    let mut writer = JournalDb::connect(&writer_url, "s1", MAX_LEASE)
        .await
        .expect("lease");
    let lines = format_3_lines();
    let records: Vec<_> = lines
        .iter()
        .map(|line| Record::parse_line(line).expect("fixture record"))
        .collect();
    writer.append(&records[..2]).await.expect("format-2 launch");
    admin
        .batch_execute(&format!(
            "GRANT EXECUTE ON FUNCTION public.fbx_append_format_3_s1(bigint,text[]) TO {role};
             CREATE TABLE public.schema_floor (release integer PRIMARY KEY);
             INSERT INTO public.schema_floor (release) VALUES (28)"
        ))
        .await
        .expect("disposable-only floor and grant");
    writer
        .append(&records[2..3])
        .await
        .expect("normal append commits format-3 upgrade through V27");
    assert!(
        writer
            .append_by(
                &records[3..],
                Instant::now() + fbx_budget::WRITER_TRANSACTION_BOUND,
                fbx_budget::COMMIT_MARGIN,
            )
            .await
            .expect("deadline append commits V27 records")
    );
    assert_eq!(journal_lines(&admin).await, lines);
}

#[tokio::test]
async fn format_3_migration_allows_rollback_while_format_2_is_active() {
    let db = fresh().await;
    let admin = connect(&db.admin_url).await;
    let runner = prior_journal_migrations::migrations::runner();
    let previous: Vec<_> = runner
        .get_migrations()
        .iter()
        .filter(|migration| migration.version() <= 24)
        .cloned()
        .collect();
    let schema = fbx_io::schema_against(&admin, &previous)
        .await
        .expect("the previous release can use the upgraded schema");
    assert_eq!(schema.database, Some(27));
    assert_eq!(schema.release, 24);
    let mut writer = writer(&db, "a", MAX_LEASE).await;
    let records: Vec<_> = format_3_lines()[..2]
        .iter()
        .map(|line| Record::parse_line(line).expect("format-2 fixture"))
        .collect();
    writer
        .append(&records)
        .await
        .expect("format 2 still appends");
    assert_eq!(journal_lines(&admin).await, format_3_lines()[..2]);
    assert!(
        !admin
            .query_one(
                "SELECT has_function_privilege($1, 'public.fbx_append_format_3_s1(bigint,text[])', 'EXECUTE')",
                &[&db.role],
            )
            .await
            .expect("append privilege")
            .get::<_, bool>(0)
    );
    admin
        .batch_execute(
            "CREATE TABLE public.schema_floor (release integer PRIMARY KEY);
             INSERT INTO public.schema_floor (release) VALUES (26)",
        )
        .await
        .expect("a fixture crossing the future reader floor");
    let refused = fbx_io::schema_against(&admin, &previous)
        .await
        .expect_err("the previous release must stop at the floor");
    assert!(refused.contains("schema floor is V26"), "{refused}");
}

#[tokio::test]
async fn format_3_append_checks_the_floor_scope_and_atomic_end() {
    let db = fresh().await;
    let admin = connect(&db.admin_url).await;
    let mut writer = writer(&db, "a", MAX_LEASE).await;
    let lines = format_3_lines();
    let records: Vec<_> = lines[..2]
        .iter()
        .map(|line| Record::parse_line(line).expect("format-2 fixture"))
        .collect();
    writer.append(&records).await.expect("format-2 launch");
    let append = "SELECT public.fbx_append_format_3_s1($1, $2)";
    let epoch = writer.epoch();
    let refused = admin
        .execute(append, &[&epoch, &&lines[2..3]])
        .await
        .expect_err("format 3 needs the reader floor");
    assert_eq!(append_error(&refused).0, "FB003");
    admin
        .batch_execute(
            "CREATE TABLE public.schema_floor (release integer PRIMARY KEY);
             INSERT INTO public.schema_floor (release) VALUES (28)",
        )
        .await
        .expect("the future reader floor");
    for bad in [
        lines[4].replace("btc-20270108-0800-100000-c", "BTC-USDT"),
        lines[4].replace("2027-01-08T08:00:00.000000Z", "2027-01-08T08:00Z"),
        lines[4].replace("\"fmt\":3", "\"fmt\":2"),
        lines[26].replace("2027-01-08T08:00:00.000000Z", "2027-01-08T08:00:01.000000Z"),
    ] {
        let broken = amended_format_3_lines(&lines, &bad);
        let refused = admin
            .execute(append, &[&epoch, &broken])
            .await
            .expect_err("bad scope or group member");
        assert_eq!(append_error(&refused).0, "FB003");
        assert_eq!(journal_lines(&admin).await, lines[..2]);
    }
    let refused = admin
        .execute(append, &[&epoch, &&lines[2..27]])
        .await
        .expect_err("incomplete settlement");
    assert_eq!(append_error(&refused).0, "FB003");
    assert_eq!(journal_lines(&admin).await, lines[..2]);
    admin
        .execute(append, &[&epoch, &&lines[2..]])
        .await
        .expect("append every format-3 fixture");
    let read = writer.records_page(0, lines.len()).await.expect("read");
    assert_eq!(read.len(), lines.len());
    assert_eq!(journal_lines(&admin).await, lines);
}

#[tokio::test]
async fn format_3_s1_validator_requires_its_grant_and_checks_the_wire_vectors() {
    let db = fresh().await;
    let admin = connect(&db.admin_url).await;
    let mut raw = connect(&db.writer_url).await;
    let mut writer = writer(&db, "a", MAX_LEASE).await;
    let lines = format_3_lines();
    let records: Vec<_> = lines[..2]
        .iter()
        .map(|line| Record::parse_line(line).expect("format-2 fixture"))
        .collect();
    writer.append(&records).await.expect("format-2 launch");
    let append = "SELECT public.fbx_append_format_3_s1($1, $2)";
    let epoch = writer.epoch();
    let refused = raw
        .execute(append, &[&epoch, &&lines[2..3]])
        .await
        .expect_err("S1 append is private");
    assert_eq!(append_error(&refused).0, "42501");
    admin
        .batch_execute(&format!(
            "GRANT EXECUTE ON FUNCTION public.fbx_append_format_3_s1(bigint,text[]) TO {};
             CREATE TABLE public.schema_floor (release integer PRIMARY KEY);
             INSERT INTO public.schema_floor (release) VALUES (27)",
            db.role,
        ))
        .await
        .expect("disposable grant and old format-3 reader floor");
    let refused = raw
        .execute(append, &[&epoch, &&lines[2..3]])
        .await
        .expect_err("the old reader floor is insufficient");
    assert_eq!(append_error(&refused).0, "FB003");
    assert_eq!(journal_lines(&admin).await, lines[..2]);
    admin
        .execute("INSERT INTO public.schema_floor (release) VALUES (28)", &[])
        .await
        .expect("raise only the fixture reader floor");
    let runner = prior_journal_migrations::migrations::runner();
    let previous: Vec<_> = runner
        .get_migrations()
        .iter()
        .filter(|migration| migration.version() <= 26)
        .cloned()
        .collect();
    let refused = fbx_io::schema_against(&admin, &previous)
        .await
        .expect_err("the old reader must stop at the floor");
    assert!(refused.contains("schema floor is V28"), "{refused}");

    let fixture = format_3_fixture();
    for row in fixture["refused"].as_array().expect("refused vectors") {
        let bad = row["line"].as_str().expect("invalid line");
        let case = row["case"].as_str().expect("case");
        let amended = amended_format_3_lines(&lines, bad);
        let refused = raw
            .execute(append, &[&epoch, &amended])
            .await
            .expect_err(case);
        assert_eq!(append_error(&refused).0, "FB003", "{case}: {refused}");
        assert_eq!(journal_lines(&admin).await, lines[..2]);
    }
    for key in ["accepted", "fixings"] {
        for row in fixture[key].as_array().expect("accepted vectors") {
            let line = row["line"].as_str().expect("valid line");
            let amended = amended_format_3_lines(&lines, line);
            let transaction = raw.transaction().await.expect("transaction");
            transaction
                .execute(append, &[&epoch, &amended])
                .await
                .unwrap_or_else(|error| panic!("{line}: {error:?}"));
            transaction.rollback().await.expect("rollback vector");
        }
    }
    let wide: Vec<_> = fixture["wide_amounts"]
        .as_array()
        .expect("wide amount rows")
        .iter()
        .map(|row| row["line"].as_str().expect("line").to_owned())
        .collect();
    let expected = [&lines[..22], &wide].concat();
    raw.execute(append, &[&epoch, &&expected[2..]])
        .await
        .expect("append the max fixing and wide balance through the leased writer grant");
    assert_eq!(journal_lines(&admin).await, expected);
    let read = writer.records_page(0, expected.len()).await.expect("read");
    assert_eq!(raw_append_lines(&read), expected);
}
