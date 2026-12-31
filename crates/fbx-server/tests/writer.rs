#![doc = "The writer against `PostgreSQL` 17 and `MinIO`: journaling, restart by replay, and the outcome after a crash (spec 1 Records 3 and 4)."]

use std::time::Duration;

use aws_sdk_s3::Client as S3;
use aws_sdk_s3::config::{BehaviorVersion, Credentials, Region};
use aws_sdk_s3::types::{
    DefaultRetention, ObjectLockConfiguration, ObjectLockEnabled, ObjectLockRetentionMode,
    ObjectLockRule,
};
use ed25519_dalek::{Signer, SigningKey};
use fbx_budget::{COMMIT_MARGIN, CONFIRMED_WITHIN, MAX_LEASE, RECORDS_PAGE, SKIPS_PER_TRANSACTION};
use fbx_core::engine::{
    BTC_FAUCET_SATS, Funds, Place, Reject, Reply, TimeInForce, USDT_FAUCET_MICROS,
};
use fbx_core::{AccountId, Lots, OrderId, Price, Rotation, Side};
use fbx_io::trace::{Event, Trace};
use fbx_io::{ArchiveReader, Archiver, JournalBounds, JournalDb, SegmentStore, install};
use fbx_journal::{
    AdjustReason, Asset, AssetLimits, AttemptKind, Block, Body, BroadcastResult, Chain, Checkpoint,
    Credit, Custody, CustodyBalance, CustodyEvent, Feed, FinalOut, Generation, Identity, Ledger,
    Limits, MarketLimits, Opening, OperatorKey, OperatorSignature, PerAsset, PilotEvent, PilotKind,
    PilotSignature, Position, ProofAttempt, QuarantineReason, Rail, RailHeight, Record,
    RecordFormat, SealedState, SegmentKey, SkipReason, Spender, SuspenseReason, UtcMicros,
    ledger_id, walk,
};
use fbx_server::{
    AccountOpenMax, AddressAsk, AttemptView, BookOpenMax, ChainReading, Cut, DepositState,
    DepositView, Disposed, Final, KeyView, Landing, Markets, QueuedMax, Reason, Request, Resume,
    SNAPSHOT_FORMAT, Watch, WithdrawalState, Writer, WriterError,
};
use fbx_test_db::{
    Dropped, RowCounter, advance_lease_clock, freeze_lease_clock, journal_rows_read,
};
use rand::Rng;
use tokio_postgres::{Client, NoTls};

const TEST_CLOCK_ERROR_NS: u64 = 1_000;
const G1: Generation = Generation::new(0x6f1c_3e2a_9b8d_4f7e_0a1b_2c3d_4e5f_6071);
const T0: u64 = 1_793_836_800_000_000;
const REF: Option<Price> = Some(Price::new(10_000_000));
const A: AccountId = AccountId::new(1);
const B: AccountId = AccountId::new(2);
const LEASE: Duration = Duration::from_secs(5);
const PAST_LEASE: Duration = Duration::from_millis(5500);

type Outcome = (bool, u64, u64, [u8; 32], Block, u128, bool);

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
    store: SegmentStore,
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
    freeze_lease_clock(&admin_url).await;
    World {
        writer_url: format!("{scheme}://{role}:{password}@{host}"),
        admin_url: admin_url.clone(),
        store: SegmentStore::new(s3, &bucket),
        bucket,
        _database: database,
    }
}

impl World {
    async fn forge(&self, bodies: Vec<(Option<AccountId>, Body)>) {
        self.forge_in(RecordFormat::One, bodies).await;
    }

    async fn forge_in(&self, format: RecordFormat, bodies: Vec<(Option<AccountId>, Body)>) {
        let mut db = JournalDb::connect(&self.writer_url, "forger", LEASE)
            .await
            .expect("the lease is free");
        let mut chain = Chain::resume(
            db.tail().await.expect("tail").expect("a journal"),
            format,
            None,
        );
        let records: Vec<_> = bodies
            .into_iter()
            .map(|(account, body)| {
                chain
                    .append(UtcMicros::new(T0 + 9_000_000), account, body)
                    .expect("a chained record")
            })
            .collect();
        db.append(&records)
            .await
            .expect("the database takes any chained record");
        db.release().await.expect("the forger gives the lease back");
    }

    /// Replaces `from`, found once in the journal's last line, with `to`, and its hash with the new
    /// line's, as only a database owner could: a line no chain would write, for replay to refuse.
    async fn rewrite_last_line(&self, from: &str, to: &str) {
        let admin = connect(&self.admin_url).await;
        let line: String = admin
            .query_one(
                "SELECT line FROM public.journal ORDER BY seq DESC LIMIT 1",
                &[],
            )
            .await
            .expect("the last line")
            .get(0);
        assert_eq!(line.matches(from).count(), 1, "{from} once in {line}");
        let changed = admin
            .execute(
                "UPDATE public.journal SET line = $1, hash = sha256(convert_to($1, 'UTF8')) \
                 WHERE seq = (SELECT max(seq) FROM public.journal)",
                &[&line.replace(from, to)],
            )
            .await
            .expect("the owner rewrites the last line");
        assert_eq!(changed, 1, "one line rewritten");
    }

    async fn forge_seal(&self, book: &str) {
        self.forge_seal_as(book, RecordFormat::One, 1, T0 + 60_000_000)
            .await;
    }

    async fn forge_seal_as(
        &self,
        book: &str,
        format: RecordFormat,
        rule_version: u32,
        scheduled: u64,
    ) {
        let mut db = JournalDb::connect(&self.writer_url, "forger", LEASE)
            .await
            .expect("the lease is free");
        let mut chain = Chain::resume(
            db.tail().await.expect("tail").expect("a journal"),
            format,
            None,
        );
        let head = chain.head().position;
        let batch = Position::new(head.generation(), head.seq().saturating_add(1));
        let scheduled = UtcMicros::new(scheduled);
        let commitment = SealedState {
            book,
            batch,
            scheduled,
            rule_version,
            reference: None,
            rotation: &Rotation::new(),
            orders: &[],
        }
        .commitment()
        .expect("a sealed state with no orders encodes");
        let record = chain
            .append(
                UtcMicros::new(T0 + 9_000_000),
                None,
                Body::Seal {
                    scheduled,
                    rule_version,
                    reference: None,
                    commitment,
                },
            )
            .expect("a chained record");
        db.append(&[record])
            .await
            .expect("the database takes any chained record");
        db.release().await.expect("the forger gives the lease back");
    }

    async fn start_format_2(&self, holder: &str, generation: Generation) -> Writer {
        let db = JournalDb::connect(&self.writer_url, holder, LEASE)
            .await
            .expect("the lease is free");
        Writer::start_format_2(
            db,
            self.store.clone(),
            generation,
            UtcMicros::new(T0 + 100_000_000),
            TEST_CLOCK_ERROR_NS,
            custody(),
        )
        .await
        .expect("a format-2 start")
    }

    async fn start(&self, holder: &str) -> Writer {
        self.start_leased(holder, LEASE).await
    }

    async fn start_leased(&self, holder: &str, lease: Duration) -> Writer {
        let db = JournalDb::connect(&self.writer_url, holder, lease)
            .await
            .expect("the lease is free");
        Writer::start(
            db,
            self.store.clone(),
            G1,
            UtcMicros::new(T0),
            TEST_CLOCK_ERROR_NS,
        )
        .await
        .expect("start")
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

async fn handle(w: &mut Writer, request: Request) -> Reply {
    w.handle(request, UtcMicros::new(T0 + 1_000), REF)
        .await
        .expect("handled")
        .answer
        .reply
}

async fn accepted(w: &mut Writer, request: Request) -> OrderId {
    match handle(w, request).await {
        Reply::Accepted { order } => order,
        other => panic!("expected accepted, got {other:?}"),
    }
}

async fn session(w: &mut Writer) {
    for account in [A, B] {
        handle(w, Request::OpenAccount(account)).await;
        handle(w, Request::Faucet(account, 0)).await;
    }
    let buy = accepted(w, place(A, 1, Side::Buy, 10_500_000, 10)).await;
    accepted(w, place(B, 1, Side::Sell, 10_000_000, 4)).await;
    let gone = accepted(w, place(A, 2, Side::Buy, 9_900_000, 1)).await;
    handle(
        w,
        Request::Cancel {
            account: A,
            order: gone,
        },
    )
    .await;
    assert_eq!(
        handle(w, place(A, 3, Side::Buy, 12_000_000, 1)).await,
        Reply::Rejected(Reject::Collar)
    );
    w.seal(
        UtcMicros::new(T0 + 60_000_000),
        UtcMicros::new(T0 + 60_000_100),
        REF,
    )
    .await
    .expect("seal");
    handle(
        w,
        Request::Modify {
            account: A,
            order: buy,
            price: Price::new(10_500_000),
            lots: Lots::new(5),
            expected: Lots::new(10),
        },
    )
    .await;
    w.outcome(UtcMicros::new(T0 + 60_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("outcome");
    accepted(w, place(B, 2, Side::Sell, 10_400_000, 3)).await;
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
async fn a_restart_replays_the_journal_into_the_same_engine() {
    let w = world().await;
    let mut first = w.start("a").await;
    session(&mut first).await;
    let before = first.engine().clone();
    drop(first);
    advance_lease_clock(&w.admin_url, LEASE).await;
    let second = w.start("b").await;
    assert_eq!(second.engine(), &before);
}

#[tokio::test]
async fn a_released_writer_restarts_at_once_into_the_same_engine() {
    let w = world().await;
    let mut first = w.start_leased("a", MAX_LEASE).await;
    session(&mut first).await;
    let before = first.engine().clone();
    first
        .release()
        .await
        .expect("a running writer gives its lease back");
    let second = w.start("b").await;
    assert_eq!(second.engine(), &before);
}

#[tokio::test]
async fn a_stopped_writer_does_not_release_its_lease() {
    let w = world().await;
    let mut writer = w.start_leased("a", MAX_LEASE).await;
    connect(&w.admin_url)
        .await
        .batch_execute(
            "CREATE FUNCTION refuse_journal() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN RAISE EXCEPTION 'no journal insert'; END $$; \
             CREATE TRIGGER refuse_journal BEFORE INSERT ON public.journal FOR EACH ROW EXECUTE FUNCTION refuse_journal();",
        )
        .await
        .expect("a trigger that refuses any journal insert");
    writer
        .handle(Request::OpenAccount(A), UtcMicros::new(T0 + 1_000), REF)
        .await
        .expect_err("the commit fails");
    assert!(writer.is_stopped(), "a failed commit stops the writer");
    let error = writer
        .release()
        .await
        .expect_err("a stopped writer keeps its lease");
    assert!(error.is_stopped(), "{error}");
    let held = JournalDb::connect(&w.writer_url, "b", LEASE)
        .await
        .expect_err("the stopped writer's lease is still live");
    assert!(held.is_held(), "{held}");
}

#[tokio::test]
async fn a_sealed_batch_with_no_outcome_record_gets_its_outcome_on_restart_once() {
    let w = world().await;
    let mut crashed = w.start("a").await;
    for account in [A, B] {
        handle(&mut crashed, Request::OpenAccount(account)).await;
        handle(&mut crashed, Request::Faucet(account, 0)).await;
    }
    accepted(&mut crashed, place(A, 1, Side::Buy, 10_000_000, 5)).await;
    accepted(&mut crashed, place(B, 1, Side::Sell, 10_000_000, 5)).await;
    crashed
        .seal(
            UtcMicros::new(T0 + 60_000_000),
            UtcMicros::new(T0 + 60_000_100),
            REF,
        )
        .await
        .expect("seal, then the writer dies before the outcome");
    drop(crashed);
    advance_lease_clock(&w.admin_url, LEASE).await;
    let restarted = w.start("b").await;
    assert!(
        !restarted.engine().is_sealed(),
        "the restart computed the outcome"
    );
    assert_eq!(restarted.engine().funds(A).btc_available, 10_050_000);
    restarted
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let again = w.start("c").await;
    assert_eq!(
        again.engine().funds(A).btc_available,
        10_050_000,
        "each fill exactly once"
    );
    let fills = again
        .records()
        .await
        .expect("records")
        .iter()
        .filter(|r| matches!(r.body, Body::Fill { .. }))
        .count();
    assert_eq!(fills, 2);
}

#[tokio::test]
async fn a_repeated_client_order_id_after_a_restart_places_one_order() {
    let w = world().await;
    let mut first = w.start("a").await;
    handle(&mut first, Request::OpenAccount(A)).await;
    handle(&mut first, Request::Faucet(A, 0)).await;
    let order = accepted(&mut first, place(A, 7, Side::Buy, 10_000_000, 5)).await;
    assert_eq!(
        handle(&mut first, place(A, 8, Side::Buy, 10_000_000, 100_000)).await,
        Reply::Rejected(Reject::Funds)
    );
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut second = w.start("b").await;
    assert_eq!(
        handle(&mut second, place(A, 7, Side::Buy, 10_000_000, 5)).await,
        Reply::Accepted { order },
        "the accepted client id is remembered across the restart"
    );
    assert_eq!(second.engine().open_orders(A).len(), 1);
    let eight = accepted(&mut second, place(A, 8, Side::Buy, 10_000_000, 1)).await;
    assert_eq!(
        handle(&mut second, place(A, 8, Side::Buy, 10_000_000, 1)).await,
        Reply::Accepted { order: eight },
        "the refusal was not remembered, so its client id placed once here"
    );
    assert_eq!(second.engine().open_orders(A).len(), 2);
}

#[tokio::test]
async fn the_archived_records_walk_back_to_the_journal() {
    let w = world().await;
    let mut writer = w.start("a").await;
    session(&mut writer).await;
    let acknowledged = writer.archive().await.expect("archive").expect("records");
    let records = writer.records().await.expect("records");
    assert_eq!(
        acknowledged.position,
        records.last().expect("records").position
    );
    let walked = walk(
        &w.store.list().await.expect("list"),
        Checkpoint::before_launch(G1),
        None,
    );
    assert_eq!(walked.records, records);
}

#[tokio::test]
async fn a_tie_won_before_a_restart_passes_the_next_tie_to_the_other_account() {
    let w = world().await;
    let c = AccountId::new(3);
    let ioc_sell = |account, client_id| {
        Request::Place(Place {
            account,
            client_id,
            side: Side::Sell,
            price: Price::new(10_000_000),
            lots: Lots::new(1),
            tif: TimeInForce::ImmediateOrCancel,
        })
    };
    let mut first = w.start("a").await;
    for account in [A, B, c] {
        handle(&mut first, Request::OpenAccount(account)).await;
        handle(&mut first, Request::Faucet(account, 0)).await;
    }
    first
        .seal(
            UtcMicros::new(T0 + 30_000_000),
            UtcMicros::new(T0 + 30_000_100),
            REF,
        )
        .await
        .expect("the batch the accounts opened in");
    first
        .outcome(UtcMicros::new(T0 + 30_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("outcome");
    accepted(&mut first, ioc_sell(A, 1)).await;
    accepted(&mut first, ioc_sell(B, 1)).await;
    accepted(&mut first, place(c, 1, Side::Buy, 10_000_000, 1)).await;
    first
        .seal(
            UtcMicros::new(T0 + 60_000_000),
            UtcMicros::new(T0 + 60_000_100),
            REF,
        )
        .await
        .expect("seal");
    first
        .outcome(UtcMicros::new(T0 + 60_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("outcome");
    assert_eq!(
        first.engine().funds(A).btc_available,
        9_990_000,
        "A wins the first tie"
    );
    assert_eq!(first.engine().funds(B).btc_available, 10_000_000);
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut second = w.start("b").await;
    accepted(&mut second, ioc_sell(A, 2)).await;
    accepted(&mut second, ioc_sell(B, 2)).await;
    accepted(&mut second, place(c, 2, Side::Buy, 10_000_000, 1)).await;
    second
        .seal(
            UtcMicros::new(T0 + 120_000_000),
            UtcMicros::new(T0 + 120_000_100),
            REF,
        )
        .await
        .expect("seal");
    second
        .outcome(UtcMicros::new(T0 + 120_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("outcome");
    assert_eq!(
        second.engine().funds(B).btc_available,
        9_990_000,
        "the replayed rotation gives B the second tie"
    );
    assert_eq!(second.engine().funds(A).btc_available, 9_990_000);
}

#[tokio::test]
async fn a_number_the_journal_cannot_hold_is_refused_before_the_engine_with_no_record() {
    let w = world().await;
    let mut writer = w.start("a").await;
    handle(&mut writer, Request::OpenAccount(A)).await;
    handle(&mut writer, Request::Faucet(A, 0)).await;
    let before = writer.records().await.expect("records");
    let big = 1_u64 << 53;
    for request in [
        place(A, big, Side::Buy, 10_000_000, 1),
        place(A, 1, Side::Buy, big, 1),
        place(A, 1, Side::Buy, 10_000_000, big),
        Request::Cancel {
            account: A,
            order: OrderId::new(u128::from(big)),
        },
        Request::Modify {
            account: A,
            order: OrderId::new(7),
            price: Price::new(10_000_000),
            lots: Lots::new(1),
            expected: Lots::new(big),
        },
    ] {
        let e = writer
            .handle(request, UtcMicros::new(T0 + 1_000), REF)
            .await
            .expect_err("refused at the edge");
        assert!(e.is_input(), "{e}");
    }
    assert_eq!(writer.records().await.expect("records"), before);
    assert_eq!(
        handle(&mut writer, place(A, 1, Side::Buy, 10_000_000, 1)).await,
        Reply::Accepted {
            order: OrderId::new(u128::from(
                before.last().expect("records").position.seq() + 1
            ))
        },
        "the refused client id was never cached"
    );
}

async fn lease_expiry(admin: &Client) -> i64 {
    admin
        .query_one(
            "SELECT (extract(epoch FROM expires_at) * 1000000)::bigint FROM lease WHERE id = 1",
            &[],
        )
        .await
        .expect("the lease expiry")
        .get(0)
}

fn micros_of(d: Duration) -> i64 {
    i64::try_from(d.as_micros()).expect("microseconds in i64")
}

#[tokio::test]
async fn a_writer_busy_for_longer_than_its_lease_keeps_it() {
    let w = world().await;
    let mut writer = w.start("a").await;
    handle(&mut writer, Request::OpenAccount(A)).await;
    let admin = connect(&w.admin_url).await;
    let before = lease_expiry(&admin).await;
    for day in 0..4 {
        #[expect(
            clippy::disallowed_methods,
            reason = "keeps the writer busy half a lease at a time, four times over"
        )]
        tokio::time::sleep(LEASE / 2).await;
        advance_lease_clock(&w.admin_url, LEASE / 2).await;
        assert_eq!(
            handle(&mut writer, Request::Faucet(A, day)).await,
            Reply::Done
        );
    }
    let moved = lease_expiry(&admin).await.saturating_sub(before);
    assert!(
        moved >= micros_of(LEASE).saturating_mul(2),
        "the clock moved two leases and every step renewed: the expiry moved {moved} us"
    );
}

#[tokio::test]
async fn a_dropped_request_stops_the_writer() {
    let w = world().await;
    let mut writer = w.start("a").await;
    handle(&mut writer, Request::OpenAccount(A)).await;
    let dropped = tokio::time::timeout(
        Duration::ZERO,
        writer.handle(Request::Faucet(A, 0), UtcMicros::new(T0 + 1_000), REF),
    )
    .await;
    assert!(dropped.is_err(), "dropped while it waited on the database");
    let e = writer
        .handle(Request::Faucet(A, 1), UtcMicros::new(T0 + 2_000), REF)
        .await
        .expect_err("a writer whose engine may be ahead of its journal takes no more requests");
    assert!(e.is_stopped(), "{e}");
}

#[tokio::test]
async fn a_writer_that_lost_its_lease_gives_no_reply_even_from_memory() {
    let w = world().await;
    let mut old = w.start("a").await;
    handle(&mut old, Request::OpenAccount(A)).await;
    handle(&mut old, Request::Faucet(A, 0)).await;
    accepted(&mut old, place(A, 1, Side::Buy, 10_000_000, 1)).await;
    advance_lease_clock(&w.admin_url, LEASE).await;
    let _new = w.start("b").await;
    for request in [place(A, 1, Side::Buy, 10_000_000, 1), Request::Faucet(A, 0)] {
        let e = old
            .handle(request, UtcMicros::new(T0 + 5_000_000), REF)
            .await
            .expect_err("fenced");
        assert!(e.is_fenced() || e.is_stopped(), "{e}");
    }
}

#[tokio::test]
async fn a_queued_request_gets_its_final_answer_from_the_outcome() {
    let w = world().await;
    let mut writer = w.start("a").await;
    for account in [A, B] {
        handle(&mut writer, Request::OpenAccount(account)).await;
        handle(&mut writer, Request::Faucet(account, 0)).await;
    }
    let buy = accepted(&mut writer, place(A, 1, Side::Buy, 10_000_000, 10)).await;
    accepted(&mut writer, place(B, 1, Side::Sell, 10_000_000, 4)).await;
    writer
        .seal(
            UtcMicros::new(T0 + 60_000_000),
            UtcMicros::new(T0 + 60_000_100),
            REF,
        )
        .await
        .expect("seal");
    let queued = writer
        .handle(
            Request::Modify {
                account: A,
                order: buy,
                price: Price::new(10_000_000),
                lots: Lots::new(5),
                expected: Lots::new(10),
            },
            UtcMicros::new(T0 + 60_000_150),
            REF,
        )
        .await
        .expect("queued");
    assert_eq!(queued.answer.reply, Reply::Queued { order: buy });
    let settled = writer
        .outcome(UtcMicros::new(T0 + 60_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("outcome");
    let records = writer.records().await.expect("records");
    let at = |p: fbx_journal::Position| {
        records
            .iter()
            .find(|r| r.position == p)
            .expect("a record")
            .body
            .clone()
    };
    assert!(matches!(at(settled.outcome), Body::Outcome { .. }));
    assert_eq!(settled.answers.len(), 1);
    let last = &settled.answers[0];
    assert_eq!(last.request.get(), queued.position.seq());
    assert_eq!(last.account, A);
    assert_eq!(last.order, buy);
    assert_eq!(last.reply, Reply::Rejected(Reject::ChangedByFill));
    assert!(matches!(
        at(last.position),
        Body::RequestRefused {
            queued_at: Some(_),
            ..
        }
    ));
}

#[tokio::test]
async fn a_write_reports_the_record_it_created_and_a_retry_the_same_one() {
    let w = world().await;
    let mut first = w.start("a").await;
    handle(&mut first, Request::OpenAccount(A)).await;
    handle(&mut first, Request::Faucet(A, 0)).await;
    let request = place(A, 1, Side::Buy, 10_000_000, 1);
    let placed = first
        .handle(request, UtcMicros::new(T0 + 1_000), REF)
        .await
        .expect("placed");
    let Reply::Accepted { order } = placed.answer.reply else {
        panic!("accepted")
    };
    assert_eq!(u128::from(placed.position.seq()), order.get());
    let retry = first
        .handle(request, UtcMicros::new(T0 + 2_000), REF)
        .await
        .expect("retry");
    assert_eq!(retry.position, placed.position);
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut second = w.start("b").await;
    let after = second
        .handle(request, UtcMicros::new(T0 + 3_000), REF)
        .await
        .expect("retry after a restart");
    assert_eq!(after, placed);
}

#[tokio::test]
async fn a_journal_missing_a_balance_record_is_refused_at_restart() {
    let w = world().await;
    let mut writer = w.start("a").await;
    handle(&mut writer, Request::OpenAccount(A)).await;
    handle(&mut writer, Request::Faucet(A, 0)).await;
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    w.forge(vec![(
        Some(A),
        Body::OrderAccepted {
            client_id: 1,
            side: Side::Buy,
            price: Price::new(10_000_000),
            lots: Lots::new(1),
            tif: TimeInForce::GoodTillCancelled,
            reference: REF,
        },
    )])
    .await;
    let db = JournalDb::connect(&w.writer_url, "b", LEASE)
        .await
        .expect("the lease is free");
    let e = Writer::start(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect_err("an order with no balance record is not what the writer writes");
    assert!(e.is_replay(), "{e}");
}

#[tokio::test]
async fn a_journal_with_a_balance_record_the_writer_did_not_write_is_refused_at_restart() {
    let w = world().await;
    let mut writer = w.start("a").await;
    handle(&mut writer, Request::OpenAccount(A)).await;
    handle(&mut writer, Request::Faucet(A, 0)).await;
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    w.forge(vec![(
        Some(A),
        Body::Balance {
            asset: Asset::Usdt,
            available: USDT_FAUCET_MICROS,
            reserved: 0,
            book: false,
        },
    )])
    .await;
    let db = JournalDb::connect(&w.writer_url, "b", LEASE)
        .await
        .expect("the lease is free");
    let e = Writer::start(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect_err("a second balance record that agrees with the engine but was never written by it");
    assert!(e.is_replay(), "{e}");
}

#[tokio::test]
async fn a_seal_whose_commitment_was_made_for_another_book_is_refused_on_replay() {
    for (book, fits) in [("BTC-USDT", true), ("ETH-USDT", false)] {
        let w = world().await;
        let mut writer = w.start("a").await;
        handle(&mut writer, Request::OpenAccount(A)).await;
        writer
            .release()
            .await
            .expect("a clean stop gives the lease back");
        w.forge_seal(book).await;
        let db = JournalDb::connect(&w.writer_url, "b", LEASE)
            .await
            .expect("the lease is free");
        let started = Writer::start(
            db,
            w.store.clone(),
            G1,
            UtcMicros::new(T0),
            TEST_CLOCK_ERROR_NS,
        )
        .await;
        match started {
            Ok(_) => assert!(fits, "a seal committed to {book} replayed"),
            Err(e) => assert!(!fits && e.is_replay(), "{book}: {e}"),
        }
    }
}

#[tokio::test]
async fn a_writer_that_lost_its_lease_reports_no_archive_acknowledgement() {
    let w = world().await;
    let mut old = w.start("a").await;
    handle(&mut old, Request::OpenAccount(A)).await;
    old.archive().await.expect("archive").expect("records");
    advance_lease_clock(&w.admin_url, LEASE).await;
    let _new = w.start("b").await;
    let e = old
        .archive()
        .await
        .expect_err("an acknowledgement could release a reply");
    assert!(e.is_fenced() || e.is_stopped(), "{e}");
}

#[tokio::test]
async fn every_final_answer_since_a_point_is_rebuilt_from_the_journal_after_a_restart() {
    let w = world().await;
    let mut first = w.start("a").await;
    for account in [A, B] {
        handle(&mut first, Request::OpenAccount(account)).await;
        handle(&mut first, Request::Faucet(account, 0)).await;
    }
    let mut written = Vec::new();
    let mut from = None;
    for (n, minute) in [(1_u64, 1_u64), (2, 2)] {
        let buy = accepted(&mut first, place(A, n, Side::Buy, 10_000_000, 10)).await;
        accepted(&mut first, place(B, n, Side::Sell, 10_000_000, 4)).await;
        let seal = first
            .seal(
                UtcMicros::new(T0 + minute * 60_000_000),
                UtcMicros::new(T0 + minute * 60_000_000 + 100),
                REF,
            )
            .await
            .expect("seal");
        from.get_or_insert(seal.seq());
        handle(
            &mut first,
            Request::Cancel {
                account: A,
                order: buy,
            },
        )
        .await;
        if minute == 1 {
            written.extend(
                first
                    .outcome(
                        UtcMicros::new(T0 + minute * 60_000_000 + 200),
                        TEST_CLOCK_ERROR_NS,
                    )
                    .await
                    .expect("outcome")
                    .answers,
            );
        }
    }
    assert_eq!(written.len(), 1);
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut second = w.start("b").await;
    let from = from.expect("a seal");
    assert_eq!(
        second.finals_since(from).await.expect("finals"),
        vec![],
        "nothing is in the bucket yet, so nothing may be sent"
    );
    second.archive().await.expect("archive").expect("records");
    let finals = second.finals_since(from).await.expect("finals");
    assert_eq!(
        finals.len(),
        2,
        "one from before the restart, one from the restart"
    );
    assert_eq!(finals[0], written[0]);
    assert_eq!(finals[1].account, A);
    assert!(matches!(finals[1].reply, Reply::Cancelled { .. }));
}

#[tokio::test]
async fn a_writer_that_lost_its_lease_sends_no_recovered_answer() {
    let w = world().await;
    let mut old = w.start("a").await;
    handle(&mut old, Request::OpenAccount(A)).await;
    old.archive().await.expect("archive").expect("records");
    advance_lease_clock(&w.admin_url, LEASE).await;
    let _new = w.start("b").await;
    let e = old.finals_since(1).await.expect_err("fenced");
    assert!(e.is_fenced() || e.is_stopped(), "{e}");
}

#[tokio::test]
async fn each_fill_record_carries_the_fee_charged_and_a_restart_rebuilds_the_fee_account() {
    let w = world().await;
    let mut first = w.start("a").await;
    for account in [A, B] {
        handle(&mut first, Request::OpenAccount(account)).await;
        handle(&mut first, Request::Faucet(account, 0)).await;
    }
    accepted(&mut first, place(A, 1, Side::Buy, 10_000_000, 5)).await;
    accepted(&mut first, place(B, 1, Side::Sell, 10_000_000, 5)).await;
    first
        .seal(
            UtcMicros::new(T0 + 60_000_000),
            UtcMicros::new(T0 + 60_000_100),
            REF,
        )
        .await
        .expect("seal");
    first
        .outcome(UtcMicros::new(T0 + 60_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("outcome");
    let fees: Vec<u64> = first
        .records()
        .await
        .expect("records")
        .iter()
        .filter_map(|r| match r.body {
            Body::Fill { fee, .. } => Some(fee),
            _ => None,
        })
        .collect();
    assert_eq!(
        fees,
        vec![4_000, 4_000],
        "both orders were new, so both pay"
    );
    assert_eq!(first.engine().fee_account(), 8_000);
    assert_eq!(
        first.engine().funds(A).usdt_available,
        USDT_FAUCET_MICROS - 5 * 10_000_000 - 4_000
    );
    let before = first.engine().clone();
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let second = w.start("b").await;
    assert_eq!(second.engine(), &before);
    assert_eq!(second.engine().fee_account(), 8_000);
}

/// What a start through a [`RowCounter`] did: the most rows one transaction returned, every
/// row returned, the transactions, and the journal rows Postgres counts as read.
struct Measured {
    most: u64,
    returned: u64,
    transactions: u64,
    read: i64,
}

async fn samples(writer: &mut Writer, from: u64, count: u64) {
    for i in from..from + count {
        writer
            .clock_sample(UtcMicros::new(T0 + i * 1_000), 0, i)
            .await
            .expect("a clock sample");
    }
}

async fn measured_start(w: &World, holder: &str) -> (Measured, Option<Position>) {
    connect(&w.admin_url)
        .await
        .batch_execute("ANALYZE public.journal")
        .await
        .expect("analyze");
    let before = journal_rows_read(&w.admin_url).await;
    let counter = RowCounter::start(&w.writer_url).await;
    let db = JournalDb::connect(counter.url(), holder, LEASE)
        .await
        .expect("the lease is free");
    let second = Writer::start(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start");
    let restored = second.restored_from();
    second.release().await.expect("released");
    let read = journal_rows_read(&w.admin_url).await - before;
    let ended = counter.take();
    (
        Measured {
            most: ended.iter().copied().max().unwrap_or(0),
            returned: ended.iter().sum(),
            transactions: u64::try_from(ended.len()).expect("a count"),
            read,
        },
        restored,
    )
}

fn page() -> u64 {
    u64::try_from(RECORDS_PAGE).expect("a page in u64")
}

/// The journal rows a start reads besides its tail, whatever the tail's length: the newest
/// snapshot record, the generation starts, the head, and the planner's probes of each paged
/// read's bound.
const BESIDES_THE_TAIL: u64 = 64;

fn assert_paged(m: &Measured, tail: u64) {
    assert!(
        m.returned >= tail,
        "the proxy saw the tail: {} rows returned for a {tail}-row tail",
        m.returned
    );
    assert!(
        u64::try_from(m.read).expect("a count") <= tail + BESIDES_THE_TAIL,
        "the start reads its tail and a bounded number of other journal rows: read {} for a \
         {tail}-row tail",
        m.read
    );
    assert!(
        m.most <= page(),
        "no transaction of the start returns more than {} rows; the largest returned {} of a \
         {tail}-row tail",
        RECORDS_PAGE,
        m.most
    );
    assert!(
        u64::try_from(m.read).expect("a count") <= m.returned + 2 * m.transactions,
        "no statement reads more journal rows than it returns, but for the planner's probes: \
         read {}, returned {} in {} transactions",
        m.read,
        m.returned,
        m.transactions
    );
}

#[tokio::test]
async fn a_restart_from_a_recent_snapshot_reads_the_tail_in_bounded_transactions() {
    let w = world().await;
    let mut first = w.start("a").await;
    samples(&mut first, 1, 100).await;
    let covers = first
        .snapshot(UtcMicros::new(T0 + 100 * 1_000))
        .await
        .expect("a snapshot");
    samples(&mut first, 101, 700).await;
    first.release().await.expect("released");
    let (m, restored) = measured_start(&w, "b").await;
    assert_eq!(restored, Some(covers), "it starts from the snapshot");
    assert_paged(&m, 700);
}

#[tokio::test]
async fn a_takeover_from_a_snapshot_far_behind_reads_the_tail_in_bounded_transactions() {
    let w = world().await;
    let mut first = w.start("a").await;
    samples(&mut first, 1, 100).await;
    let covers = first
        .snapshot(UtcMicros::new(T0 + 100 * 1_000))
        .await
        .expect("a snapshot");
    samples(&mut first, 101, SAMPLES).await;
    drop(first);
    advance_lease_clock(&w.admin_url, LEASE).await;
    let (m, restored) = measured_start(&w, "b").await;
    assert_eq!(restored, Some(covers), "it starts from the old snapshot");
    assert_paged(&m, SAMPLES);
}

#[tokio::test]
async fn a_restart_with_no_snapshot_reads_the_journal_in_bounded_transactions() {
    let w = world().await;
    let mut first = w.start("a").await;
    samples(&mut first, 1, SAMPLES).await;
    first.release().await.expect("released");
    let (m, restored) = measured_start(&w, "b").await;
    assert_eq!(restored, None, "there is no snapshot");
    assert_paged(&m, SAMPLES);
}

#[tokio::test]
async fn a_long_outage_backlog_is_journaled_in_bounded_transactions() {
    let w = world().await;
    let mut first = w.start("a").await;
    let head = first.head().seq();
    let missed: Vec<UtcMicros> = (1..=1_000_u64)
        .map(|i| UtcMicros::new(T0 + i * 500_000))
        .collect();
    first
        .seals_skipped(
            UtcMicros::new(T0 + 1_001 * 500_000),
            &missed,
            SkipReason::Records,
        )
        .await
        .expect("the missed seals are journaled");
    first.release().await.expect("released");
    let admin = connect(&w.admin_url).await;
    let row = admin
        .query_one(
            "SELECT count(*), coalesce(max(n), 0) FROM (SELECT count(*) AS n FROM journal \
             WHERE seq > $1 GROUP BY xmin::text) AS t",
            &[&i64::try_from(head).expect("a seq")],
        )
        .await
        .expect("rows per writing transaction");
    let (transactions, most): (i64, i64) = (row.get(0), row.get(1));
    assert_eq!(
        admin
            .query_one(
                "SELECT count(*) FROM journal WHERE kind = 'seal_skipped'",
                &[]
            )
            .await
            .expect("count")
            .get::<_, i64>(0),
        1_000,
        "every missed seal is journaled"
    );
    assert!(
        most <= i64::try_from(SKIPS_PER_TRANSACTION).expect("a count"),
        "no transaction writes more than {SKIPS_PER_TRANSACTION} rows; the largest wrote {most} \
         in {transactions} transactions"
    );
    let second = w.start("b").await;
    assert_eq!(
        second.last_scheduled(),
        missed.last().copied(),
        "a restart replays every skipped seal"
    );
}

#[tokio::test]
async fn a_backlog_cut_by_a_lost_lease_keeps_its_journaled_prefix_and_resumes_after_it() {
    let w = world().await;
    let mut first = w.start("a").await;
    let missed: Vec<UtcMicros> = (1..=1_000_u64)
        .map(|i| UtcMicros::new(T0 + i * 500_000))
        .collect();
    let cut = i64::try_from(SKIPS_PER_TRANSACTION).expect("a count");
    connect(&w.admin_url)
        .await
        .batch_execute(&format!(
            "CREATE FUNCTION public.fbx_test_fence() RETURNS trigger LANGUAGE plpgsql \
             SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$ BEGIN \
             IF (SELECT count(*) FROM public.journal WHERE kind = 'seal_skipped') = {cut} THEN \
             UPDATE public.lease SET epoch = epoch + 1; END IF; RETURN NULL; END $$; \
             CREATE TRIGGER fbx_test_fence AFTER INSERT ON public.journal \
             FOR EACH ROW EXECUTE FUNCTION public.fbx_test_fence()"
        ))
        .await
        .expect("a trigger that fences the writer once its first transaction of skips lands");
    let e = first
        .seals_skipped(
            UtcMicros::new(T0 + 1_001 * 500_000),
            &missed,
            SkipReason::Records,
        )
        .await
        .expect_err("the second transaction of skips is fenced");
    assert!(e.is_fenced(), "fenced: {e}");
    let admin = connect(&w.admin_url).await;
    admin
        .batch_execute("DROP TRIGGER fbx_test_fence ON public.journal")
        .await
        .expect("drop the trigger");
    let journaled: i64 = admin
        .query_one(
            "SELECT count(*) FROM journal WHERE kind = 'seal_skipped'",
            &[],
        )
        .await
        .expect("count")
        .get(0);
    assert_eq!(
        journaled, cut,
        "the transaction before the lost lease stays, the one after it never lands"
    );
    drop(first);
    advance_lease_clock(&w.admin_url, LEASE).await;
    let mut second = w.start("b").await;
    let done = usize::try_from(cut).expect("a count");
    assert_eq!(
        second.last_scheduled(),
        missed.get(done - 1).copied(),
        "a restart resumes after the last skipped seal the journal holds"
    );
    second
        .seals_skipped(
            UtcMicros::new(T0 + 1_001 * 500_000),
            missed.get(done..).expect("the rest"),
            SkipReason::Records,
        )
        .await
        .expect("the rest of the backlog");
    assert_eq!(second.last_scheduled(), missed.last().copied());
}

const SAMPLES: u64 = 3_000;
const SNAPSHOT_EVERY: u64 = 100;
const AFTER: u64 = 5;
/// The one `journal_pkey` entry the planner reads for each range bound on `seq` it plans
/// (`get_actual_variable_range`), which Postgres counts with the rows a statement reads.
const PROBE: i64 = 1;

async fn sampled_with_snapshots(w: &World) -> (Writer, u64) {
    let mut first = w.start("a").await;
    let mut covers = 0;
    for i in 1..=SAMPLES {
        let now = UtcMicros::new(T0 + i * 1_000);
        first.clock_sample(now, 0, i).await.expect("a clock sample");
        if i % SNAPSHOT_EVERY == 0 {
            covers = first.snapshot(now).await.expect("a snapshot").seq();
        }
    }
    for i in 1..=AFTER {
        let now = UtcMicros::new(T0 + (SAMPLES + i) * 1_000);
        first
            .clock_sample(now, 0, i)
            .await
            .expect("a sample after the snapshot");
    }
    (first, covers)
}

async fn rows_read_by_the_start(w: &World, holder: &str, covers: u64) -> (i64, u64) {
    connect(&w.admin_url)
        .await
        .batch_execute("ANALYZE public.journal")
        .await
        .expect("analyze");
    let before = journal_rows_read(&w.admin_url).await;
    let second = w.start(holder).await;
    assert_eq!(
        second.restored_from().map(Position::seq),
        Some(covers),
        "it starts from the newest snapshot"
    );
    let head = second.head().seq();
    second.release().await.expect("released");
    (journal_rows_read(&w.admin_url).await - before, head)
}

fn tail_rows(covers: u64, head: u64) -> i64 {
    i64::try_from(head - covers + 1).expect("a small tail")
}

#[tokio::test]
async fn a_restart_from_a_snapshot_is_a_bounded_read_of_the_journal_after_it() {
    let w = world().await;
    let (first, covers) = sampled_with_snapshots(&w).await;
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let (read, head) = rows_read_by_the_start(&w, "b", covers).await;
    assert_eq!(
        read,
        tail_rows(covers, head) + 1 + 1 + 3 * PROBE,
        "the rows from the snapshot's record to the head, the newest snapshot record, the launch \
         and one `journal_pkey` entry the planner reads for each of the three bounds on seq, not \
         the {head} rows of the journal nor its {} snapshot records",
        SAMPLES / SNAPSHOT_EVERY
    );
}

#[tokio::test]
async fn a_takeover_from_a_snapshot_is_a_bounded_read_of_the_journal_after_it() {
    let w = world().await;
    let (first, covers) = sampled_with_snapshots(&w).await;
    drop(first);
    advance_lease_clock(&w.admin_url, LEASE).await;
    let (read, head) = rows_read_by_the_start(&w, "b", covers).await;
    assert_eq!(
        read,
        tail_rows(covers, head) + 1 + 1 + 3 * PROBE,
        "the rows from the snapshot's record to the head, the newest snapshot record, the launch \
         and one `journal_pkey` entry the planner reads for each of the three bounds on seq, not \
         the {head} rows of the journal nor its {} snapshot records",
        SAMPLES / SNAPSHOT_EVERY
    );
}

const SNAP: UtcMicros = UtcMicros::new(T0 + 3_600_000_000);

async fn snapshot_after_a_session(w: &World) -> (Writer, fbx_journal::Position) {
    let mut writer = w.start("a").await;
    session(&mut writer).await;
    let at = writer.snapshot(SNAP).await.expect("snapshot");
    (writer, at)
}

fn digest(bytes: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).into()
}

#[tokio::test]
async fn a_snapshot_is_named_in_the_journal_by_its_digest_right_after_the_state_it_covers() {
    let w = world().await;
    let (writer, at) = snapshot_after_a_session(&w).await;
    let records = writer.records().await.expect("records");
    let last = records.last().expect("records");
    let bytes = w.store.snapshot(at).await.expect("get").expect("there");
    assert_eq!(last.position.seq(), at.seq() + 1);
    assert_eq!(
        last.body,
        Body::Snapshot {
            covers: at,
            digest: digest(&bytes),
            format: 3,
        }
    );
    assert_eq!(w.store.snapshots().await.expect("list"), vec![at]);
}

#[tokio::test]
async fn a_restart_loads_the_newest_snapshot_the_journal_names_and_replays_after_it() {
    let w = world().await;
    let (mut first, at) = snapshot_after_a_session(&w).await;
    accepted(&mut first, place(A, 9, Side::Buy, 10_000_000, 2)).await;
    let before = first.engine().clone();
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let second = w.start("b").await;
    assert_eq!(second.restored_from(), Some(at));
    assert!(second.passed_over().is_empty());
    assert_eq!(second.engine(), &before);
}

#[tokio::test]
async fn the_same_state_gives_the_same_snapshot_bytes_including_after_a_restore() {
    let restored = world().await;
    let (first, at) = snapshot_after_a_session(&restored).await;
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut second = restored.start("b").await;
    assert_eq!(second.restored_from(), Some(at));
    let next = second
        .snapshot(UtcMicros::new(SNAP.get() + 1))
        .await
        .expect("snapshot");
    let straight = world().await;
    let (mut never, at_too) = snapshot_after_a_session(&straight).await;
    assert_eq!(at_too, at);
    let next_too = never
        .snapshot(UtcMicros::new(SNAP.get() + 1))
        .await
        .expect("snapshot");
    assert_eq!(next_too, next);
    assert_eq!(
        restored.store.snapshot(next).await.expect("get"),
        straight.store.snapshot(next).await.expect("get"),
        "a restored writer's state encodes to the bytes of one that never restarted"
    );
}

#[tokio::test]
async fn a_snapshot_object_the_journal_does_not_name_is_never_used() {
    let w = world().await;
    let other = world().await;
    let mut theirs = other.start("a").await;
    handle(&mut theirs, Request::OpenAccount(AccountId::new(4))).await;
    session(&mut theirs).await;
    let at = theirs.snapshot(SNAP).await.expect("snapshot");
    theirs
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut mine = w.start("a").await;
    handle(&mut mine, Request::OpenAccount(AccountId::new(3))).await;
    session(&mut mine).await;
    let foreign = other.store.snapshot(at).await.expect("get").expect("there");
    w.store
        .put_snapshot(at, &foreign, UtcMicros::new(T0))
        .await
        .expect("put");
    let before = mine.engine().clone();
    mine.release()
        .await
        .expect("a clean stop gives the lease back");
    let restarted = w.start("b").await;
    assert_eq!(restarted.restored_from(), None);
    assert_eq!(restarted.engine(), &before);
}

#[tokio::test]
async fn a_named_snapshot_that_is_missing_is_passed_over_reported_and_an_older_one_used() {
    let w = world().await;
    let twin = world().await;
    let (mut first, at) = snapshot_after_a_session(&w).await;
    let (mut same, at_too) = snapshot_after_a_session(&twin).await;
    assert_eq!(at_too, at);
    accepted(&mut first, place(A, 9, Side::Buy, 10_000_000, 2)).await;
    accepted(&mut same, place(A, 9, Side::Buy, 10_000_000, 2)).await;
    let later = UtcMicros::new(SNAP.get() + 5);
    let tail = same.snapshot(later).await.expect("the twin's snapshot");
    let named = same
        .records()
        .await
        .expect("records")
        .last()
        .expect("records")
        .body
        .clone();
    let before = first.engine().clone();
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    same.release()
        .await
        .expect("a clean stop gives the lease back");
    w.forge(vec![(None, named)]).await;
    let second = w.start("b").await;
    assert_eq!(
        second.restored_from(),
        Some(at),
        "the newest named snapshot's object is not in this bucket"
    );
    assert_eq!(second.passed_over().len(), 1);
    assert_eq!(second.passed_over()[0].0, tail);
    assert_eq!(second.engine(), &before);
}

#[tokio::test]
async fn records_after_a_snapshot_are_still_checked_on_replay() {
    let w = world().await;
    let (first, _) = snapshot_after_a_session(&w).await;
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    w.forge(vec![(
        Some(A),
        Body::Balance {
            asset: Asset::Usdt,
            available: 1,
            reserved: 0,
            book: false,
        },
    )])
    .await;
    let db = JournalDb::connect(&w.writer_url, "b", LEASE)
        .await
        .expect("the lease is free");
    let e = Writer::start(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect_err("a record the writer would not write, after the snapshot");
    assert!(e.is_replay(), "{e}");
}

#[tokio::test]
async fn a_replay_from_the_launch_checks_every_named_snapshot_against_the_state_it_covers() {
    let w = world().await;
    let (first, at) = snapshot_after_a_session(&w).await;
    let real = w.store.snapshot(at).await.expect("get").expect("there");
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut db = JournalDb::connect(&w.writer_url, "forger", LEASE)
        .await
        .expect("the lease is free");
    let tail = db.tail().await.expect("tail").expect("a journal");
    let mut chain = Chain::resume(tail, RecordFormat::One, None);
    let crafted = {
        let mut b = real.clone();
        let last = b.len() - 1;
        b[last] ^= 1;
        b
    };
    w.store
        .put_snapshot(tail.position, &crafted, UtcMicros::new(T0))
        .await
        .expect("put");
    let named = chain
        .append(
            UtcMicros::new(SNAP.get() + 1),
            None,
            Body::Snapshot {
                covers: tail.position,
                digest: digest(&crafted),
                format: SNAPSHOT_FORMAT,
            },
        )
        .expect("a chained record");
    db.append(&[named]).await.expect("append");
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    let db = JournalDb::connect(&w.writer_url, "auditor", LEASE)
        .await
        .expect("the lease is free");
    let e = Writer::start_from_launch(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect_err("the named snapshot is not the state it covers");
    assert!(e.is_replay(), "{e}");
}

#[tokio::test]
async fn a_snapshot_record_must_follow_the_record_it_covers() {
    let w = world().await;
    let (mut first, at) = snapshot_after_a_session(&w).await;
    accepted(&mut first, place(A, 9, Side::Buy, 10_000_000, 2)).await;
    let real = w.store.snapshot(at).await.expect("get").expect("there");
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    w.forge(vec![(
        None,
        Body::Snapshot {
            covers: at,
            digest: digest(&real),
            format: 2,
        },
    )])
    .await;
    let db = JournalDb::connect(&w.writer_url, "b", LEASE)
        .await
        .expect("the lease is free");
    let e = Writer::start(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect_err("a snapshot record far from what it covers is not one the writer writes");
    assert!(e.is_replay(), "{e}");
}

#[tokio::test]
async fn the_drill_reads_every_named_snapshot_and_reports_one_that_is_missing() {
    let w = world().await;
    let twin = world().await;
    let (mut first, _) = snapshot_after_a_session(&w).await;
    let (mut same, _) = snapshot_after_a_session(&twin).await;
    let later = UtcMicros::new(SNAP.get() + 5);
    first.snapshot(later).await.expect("snapshot");
    same.snapshot(later).await.expect("snapshot");
    assert_eq!(first.check_snapshots().await.expect("check"), vec![]);
    accepted(&mut first, place(A, 9, Side::Buy, 10_000_000, 2)).await;
    accepted(&mut same, place(A, 9, Side::Buy, 10_000_000, 2)).await;
    let tail = same
        .snapshot(UtcMicros::new(SNAP.get() + 9))
        .await
        .expect("the twin's snapshot");
    let named = same
        .records()
        .await
        .expect("records")
        .last()
        .expect("records")
        .body
        .clone();
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    same.release()
        .await
        .expect("a clean stop gives the lease back");
    w.forge(vec![(None, named)]).await;
    let db = JournalDb::connect(&w.writer_url, "drill", LEASE)
        .await
        .expect("the lease is free");
    let drill = Writer::start_from_launch(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("the journal replays");
    let found = drill.check_snapshots().await.expect("check");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].0, tail);
}

fn zstd3(bytes: &[u8]) -> Vec<u8> {
    zstd::encode_all(bytes, 3).expect("zstd compresses")
}

fn compressed_key(at: Position) -> String {
    format!(
        "snapshots/{:032x}/{:020}.z",
        at.generation().get(),
        at.seq()
    )
}

async fn start_on(w: &World, store: &SegmentStore, holder: &str) -> Writer {
    let db = JournalDb::connect(&w.writer_url, holder, LEASE)
        .await
        .expect("the lease is free");
    Writer::start(
        db,
        store.clone(),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start")
}

/// A world whose journal is `w`'s record for record, so a test can start a writer at the same
/// head and write a record there without appending to `w`'s journal.
async fn journal_copy(w: &World) -> World {
    let copy = world().await;
    let source = JournalDb::connect(&w.writer_url, "scan", LEASE)
        .await
        .expect("the lease is free");
    let records = source.records(1).await.expect("records");
    source
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut target = JournalDb::connect(&copy.writer_url, "copy", LEASE)
        .await
        .expect("the lease is free");
    target
        .append(&records)
        .await
        .expect("the copy takes the journal");
    target
        .release()
        .await
        .expect("a clean stop gives the lease back");
    copy
}

/// Two snapshots of one journal, both with the old key, and the engine at its head, the writer
/// gone.
async fn two_plain_snapshots(w: &World) -> (Position, Position, fbx_core::engine::Engine) {
    let (mut first, older) = snapshot_after_a_session(w).await;
    accepted(&mut first, place(A, 9, Side::Buy, 10_000_000, 2)).await;
    let newer = first
        .snapshot(UtcMicros::new(SNAP.get() + 5))
        .await
        .expect("a newer snapshot");
    accepted(&mut first, place(B, 9, Side::Sell, 10_400_000, 1)).await;
    let engine = first.engine().clone();
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    (older, newer, engine)
}

fn names(found: &[(Position, String)]) -> Vec<(Position, bool, bool)> {
    found
        .iter()
        .map(|(at, why)| {
            (
                *at,
                why.contains(&compressed_key(*at)),
                why.contains("the object is missing"),
            )
        })
        .collect()
}

#[tokio::test]
async fn a_start_restores_from_a_compressed_object_when_the_old_key_is_absent() {
    let w = world().await;
    let other = world().await;
    let (mut first, at) = snapshot_after_a_session(&w).await;
    accepted(&mut first, place(A, 9, Side::Buy, 10_000_000, 2)).await;
    let before = first.engine().clone();
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let plain = w.store.snapshot(at).await.expect("get").expect("there");
    other
        .store
        .put_compressed_snapshot(at, &zstd3(&plain), UtcMicros::new(T0))
        .await
        .expect("put");
    let second = start_on(&w, &other.store, "b").await;
    assert_eq!(
        second.restored_from(),
        Some(at),
        "the journal names the digest of the bytes the compressed object holds"
    );
    assert!(
        second.passed_over().is_empty(),
        "{:?}",
        second.passed_over()
    );
    assert_eq!(second.engine(), &before);
    assert_eq!(second.check_snapshots().await.expect("check"), vec![]);
}

#[tokio::test]
async fn a_corrupt_compressed_object_falls_back_to_the_old_key_at_the_same_position() {
    let w = world().await;
    let (mut first, at) = snapshot_after_a_session(&w).await;
    accepted(&mut first, place(A, 9, Side::Buy, 10_000_000, 2)).await;
    let before = first.engine().clone();
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    w.store
        .put_compressed_snapshot(at, b"not a zstd frame", UtcMicros::new(T0))
        .await
        .expect("put");
    let second = w.start("b").await;
    assert_eq!(
        second.restored_from(),
        Some(at),
        "the old key at the same position"
    );
    assert_eq!(
        names(second.passed_over()),
        vec![(at, true, false)],
        "{:?}",
        second.passed_over()
    );
    assert_eq!(second.engine(), &before);
    let found = second.check_snapshots().await.expect("check");
    assert_eq!(names(&found), vec![(at, true, false)], "{found:?}");
}

#[tokio::test]
async fn a_corrupt_compressed_object_falls_back_to_the_old_key_then_to_the_older_snapshot() {
    let w = world().await;
    let other = world().await;
    let (older, newer, before) = two_plain_snapshots(&w).await;
    let plain_older = w.store.snapshot(older).await.expect("get").expect("there");
    other
        .store
        .put_snapshot(older, &plain_older, UtcMicros::new(T0))
        .await
        .expect("put");
    other
        .store
        .put_compressed_snapshot(newer, &zstd3(&plain_older), UtcMicros::new(T0))
        .await
        .expect("put");
    let second = start_on(&w, &other.store, "b").await;
    assert_eq!(second.restored_from(), Some(older));
    assert_eq!(
        names(second.passed_over()),
        vec![(newer, true, false), (newer, false, true)],
        "{:?}",
        second.passed_over()
    );
    assert!(
        second.passed_over()[0].1.contains("digest"),
        "the compressed object decompresses to bytes the journal does not name: {:?}",
        second.passed_over()
    );
    assert_eq!(second.engine(), &before);
    let found = second.check_snapshots().await.expect("check");
    assert_eq!(
        names(&found),
        vec![(newer, true, false), (newer, false, true)],
        "{found:?}"
    );
}

#[tokio::test]
async fn a_snapshot_whose_decompressed_bytes_pass_the_ceiling_is_passed_over_by_name() {
    let w = world().await;
    let (mut first, at) = snapshot_after_a_session(&w).await;
    accepted(&mut first, place(A, 9, Side::Buy, 10_000_000, 2)).await;
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let past = fbx_budget::SNAPSHOT_BYTES_MAX + 1;
    let mut bomb = Vec::new();
    zstd::stream::copy_encode(
        std::io::Read::take(std::io::repeat(0), u64::try_from(past).expect("fits")),
        &mut bomb,
        3,
    )
    .expect("zstd compresses");
    w.store
        .put_compressed_snapshot(at, &bomb, UtcMicros::new(T0))
        .await
        .expect("put");
    let second = w.start("b").await;
    assert_eq!(second.restored_from(), Some(at));
    assert_eq!(names(second.passed_over()), vec![(at, true, false)]);
    assert!(
        second.passed_over()[0].1.contains("ceiling"),
        "{:?}",
        second.passed_over()
    );
}

#[tokio::test]
async fn a_compressed_object_past_its_read_bound_falls_back_to_the_old_key_at_the_same_position() {
    let w = world().await;
    let (mut first, at) = snapshot_after_a_session(&w).await;
    accepted(&mut first, place(A, 9, Side::Buy, 10_000_000, 2)).await;
    let before = first.engine().clone();
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let plain = w.store.snapshot(at).await.expect("get").expect("there");
    let packed = zstd3(&plain);
    w.store
        .put_compressed_snapshot(at, &packed, UtcMicros::new(T0))
        .await
        .expect("put");
    let bounded = w
        .store
        .clone()
        .with_snapshot_read_bounds(fbx_budget::SNAPSHOT_BYTES_MAX, packed.len() - 1);
    let second = start_on(&w, &bounded, "b").await;
    assert_eq!(
        second.restored_from(),
        Some(at),
        "the old key at the same position"
    );
    assert_eq!(
        names(second.passed_over()),
        vec![(at, true, false)],
        "{:?}",
        second.passed_over()
    );
    assert!(
        second.passed_over()[0].1.contains("read bound"),
        "{:?}",
        second.passed_over()
    );
    assert_eq!(second.engine(), &before);
    let found = second.check_snapshots().await.expect("check");
    assert_eq!(names(&found), vec![(at, true, false)], "{found:?}");
    assert!(found[0].1.contains("read bound"), "{found:?}");
}

#[tokio::test]
async fn a_plain_object_past_its_read_bound_is_passed_over_to_the_older_snapshot() {
    let w = world().await;
    let (older, newer, before) = two_plain_snapshots(&w).await;
    let older_len = w
        .store
        .snapshot(older)
        .await
        .expect("get")
        .expect("there")
        .len();
    let newer_len = w
        .store
        .snapshot(newer)
        .await
        .expect("get")
        .expect("there")
        .len();
    assert!(newer_len > older_len, "{newer_len} {older_len}");
    let bounded = w
        .store
        .clone()
        .with_snapshot_read_bounds(older_len, fbx_budget::SNAPSHOT_COMPRESSED_BYTES_MAX);
    let second = start_on(&w, &bounded, "b").await;
    assert_eq!(second.restored_from(), Some(older));
    assert_eq!(second.passed_over().len(), 1, "{:?}", second.passed_over());
    assert_eq!(second.passed_over()[0].0, newer);
    assert!(
        second.passed_over()[0].1.contains("read bound"),
        "{:?}",
        second.passed_over()
    );
    assert_eq!(second.engine(), &before);
    let found = second.check_snapshots().await.expect("check");
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].0 == newer && found[0].1.contains("read bound"),
        "{found:?}"
    );
}

#[tokio::test]
async fn a_start_with_every_snapshot_unusable_names_each_one_it_passed_over() {
    let w = world().await;
    let other = world().await;
    let (older, newer, before) = two_plain_snapshots(&w).await;
    for at in [older, newer] {
        other
            .store
            .put_compressed_snapshot(at, b"not a zstd frame", UtcMicros::new(T0))
            .await
            .expect("put");
    }
    let second = start_on(&w, &other.store, "b").await;
    assert_eq!(second.restored_from(), None, "it replays from the launch");
    assert_eq!(
        names(second.passed_over()),
        vec![
            (newer, true, false),
            (newer, false, true),
            (older, true, false),
            (older, false, true)
        ],
        "{:?}",
        second.passed_over()
    );
    assert_eq!(second.engine(), &before);
}

async fn last_line(w: &Writer) -> String {
    w.records()
        .await
        .expect("records")
        .last()
        .expect("a record")
        .to_line()
        .expect("a line")
}

#[tokio::test]
async fn a_compressed_snapshots_journal_record_is_the_uncompressed_ones() {
    let plain = world().await;
    let packed = world().await;
    let mut p = plain.start("a").await;
    let mut z = packed.start("a").await;
    z.set_compressed_snapshots(true);
    session(&mut p).await;
    session(&mut z).await;
    let at = p.snapshot(SNAP).await.expect("the old key");
    assert_eq!(z.snapshot(SNAP).await.expect("the .z key"), at);
    assert_eq!(
        last_line(&z).await,
        last_line(&p).await,
        "the record line, the digest it names and its format are the same bytes"
    );
    let bytes = plain.store.snapshot(at).await.expect("get").expect("there");
    assert_eq!(
        plain.store.compressed_snapshot(at).await.expect("get"),
        None
    );
    assert_eq!(packed.store.snapshot(at).await.expect("get"), None);
    let stored = packed
        .store
        .compressed_snapshot(at)
        .await
        .expect("get")
        .expect("there");
    assert_eq!(
        zstd::decode_all(stored.as_slice()).expect("a zstd stream"),
        bytes,
        "the compressed object holds the bytes the record names"
    );
    assert!(stored.len() < bytes.len());
}

#[tokio::test]
async fn a_compressed_snapshot_restores_to_the_state_the_uncompressed_one_restores() {
    let plain = world().await;
    let packed = world().await;
    let mut at = Vec::new();
    for (w, compressed) in [(&plain, false), (&packed, true)] {
        let mut first = w.start("a").await;
        first.set_compressed_snapshots(compressed);
        session(&mut first).await;
        at.push(first.snapshot(SNAP).await.expect("a snapshot"));
        accepted(&mut first, place(A, 9, Side::Buy, 10_000_000, 2)).await;
        first
            .release()
            .await
            .expect("a clean stop gives the lease back");
    }
    assert_eq!(at[0], at[1]);
    let mut p = plain.start("b").await;
    let mut z = packed.start("b").await;
    assert_eq!(p.restored_from(), Some(at[0]));
    assert_eq!(z.restored_from(), Some(at[0]));
    assert!(z.passed_over().is_empty(), "{:?}", z.passed_over());
    assert_eq!(z.engine(), p.engine());
    accepted(&mut p, place(B, 9, Side::Sell, 10_400_000, 1)).await;
    accepted(&mut z, place(B, 9, Side::Sell, 10_400_000, 1)).await;
    let later = UtcMicros::new(SNAP.get() + 5);
    p.snapshot(later).await.expect("the next snapshot");
    z.snapshot(later).await.expect("the next snapshot");
    assert_eq!(
        last_line(&z).await,
        last_line(&p).await,
        "both books, restored from either form, replay the same tail to the same state"
    );
}

#[tokio::test]
async fn a_start_that_finds_only_the_old_key_still_restores() {
    let w = world().await;
    let (mut first, at) = snapshot_after_a_session(&w).await;
    accepted(&mut first, place(A, 9, Side::Buy, 10_000_000, 2)).await;
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut second = w.start("b").await;
    second.set_compressed_snapshots(true);
    assert_eq!(
        second.restored_from(),
        Some(at),
        "the old key the last release wrote"
    );
    accepted(&mut second, place(B, 9, Side::Sell, 10_400_000, 1)).await;
    let next = second
        .snapshot(UtcMicros::new(SNAP.get() + 5))
        .await
        .expect("a compressed snapshot");
    assert_eq!(w.store.snapshot(next).await.expect("get"), None);
    assert!(
        w.store
            .compressed_snapshot(next)
            .await
            .expect("get")
            .is_some()
    );
    let before = second.engine().clone();
    second
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let third = w.start("c").await;
    assert_eq!(
        third.restored_from(),
        Some(next),
        "a writer that writes the old key reads the compressed one"
    );
    assert!(third.passed_over().is_empty(), "{:?}", third.passed_over());
    assert_eq!(third.engine(), &before);
    assert_eq!(third.check_snapshots().await.expect("check"), vec![]);
}

/// A journal of twelve batches of random places and cancels (seed pinned), a snapshot after
/// every third batch, the forms alternating from compressed, and a place after the last; the
/// snapshots with their form, and the time of the last outcome.
async fn mixed_snapshots(w: &World) -> (Vec<(Position, bool)>, u64) {
    use rand::SeedableRng;
    let mut rng = rand::rngs::StdRng::seed_from_u64(0x0001_2025_1211);
    let mut writer = w.start("a").await;
    for account in [A, B] {
        handle(&mut writer, Request::OpenAccount(account)).await;
        handle(&mut writer, Request::Faucet(account, 0)).await;
    }
    let mut placed: Vec<(AccountId, OrderId)> = Vec::new();
    let mut snapshots = Vec::new();
    let mut client = 0;
    let mut t = T0;
    for round in 0..12_u64 {
        for _ in 0..rng.random_range(1..6_u32) {
            client += 1;
            let account = if rng.random_bool(0.5) { A } else { B };
            let side = if rng.random_bool(0.5) {
                Side::Buy
            } else {
                Side::Sell
            };
            let price = 9_900_000 + 10_000 * rng.random_range(0..20_u64);
            let lots = rng.random_range(1..4_u64);
            if let Reply::Accepted { order } =
                handle(&mut writer, place(account, client, side, price, lots)).await
            {
                placed.push((account, order));
            }
        }
        if !placed.is_empty() && rng.random_bool(0.4) {
            let (account, order) = placed[rng.random_range(0..placed.len())];
            handle(&mut writer, Request::Cancel { account, order }).await;
        }
        t += 60_000_000;
        writer
            .seal(UtcMicros::new(t), UtcMicros::new(t + 100), REF)
            .await
            .expect("seal");
        writer
            .outcome(UtcMicros::new(t + 200), TEST_CLOCK_ERROR_NS)
            .await
            .expect("outcome");
        if round % 3 == 2 {
            let compressed = (round / 3) % 2 == 0;
            writer.set_compressed_snapshots(compressed);
            let at = writer
                .snapshot(UtcMicros::new(t + 300))
                .await
                .expect("a snapshot");
            snapshots.push((at, compressed));
        }
    }
    accepted(&mut writer, place(A, client + 1, Side::Buy, 9_800_000, 1)).await;
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    (snapshots, t)
}

/// A bucket that holds only the snapshot at `at`, in the form `w`'s bucket holds it.
async fn bucket_with_only(w: &World, at: Position, compressed: bool) -> World {
    let only = world().await;
    if compressed {
        let stored = w
            .store
            .compressed_snapshot(at)
            .await
            .expect("get")
            .expect("there");
        only.store
            .put_compressed_snapshot(at, &stored, UtcMicros::new(T0))
            .await
            .expect("put");
    } else {
        let stored = w.store.snapshot(at).await.expect("get").expect("there");
        only.store
            .put_snapshot(at, &stored, UtcMicros::new(T0))
            .await
            .expect("put");
    }
    only
}

#[tokio::test]
async fn a_restore_from_each_snapshot_of_either_form_equals_a_full_replay() {
    let w = world().await;
    let (snapshots, t) = mixed_snapshots(&w).await;
    assert!(
        snapshots.iter().any(|s| s.1) && snapshots.iter().any(|s| !s.1),
        "{snapshots:?}"
    );
    let db = JournalDb::connect(&w.writer_url, "full", LEASE)
        .await
        .expect("the lease is free");
    let mut full = Writer::start_from_launch(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("the whole journal replays");
    let engine = full.engine().clone();
    let end = full
        .snapshot(UtcMicros::new(t + 1_000))
        .await
        .expect("the full replay names its state at the head");
    full.release()
        .await
        .expect("a clean stop gives the lease back");
    for (k, (at, compressed)) in snapshots.iter().enumerate() {
        let only = bucket_with_only(&w, *at, *compressed).await;
        let restored = start_on(&w, &only.store, &format!("r{k}")).await;
        assert_eq!(
            restored.restored_from(),
            Some(*at),
            "snapshot {k}, compressed {compressed}: {:?}",
            restored.passed_over()
        );
        let newer: Vec<Position> = std::iter::once(end)
            .chain(snapshots[k + 1..].iter().rev().map(|s| s.0))
            .collect();
        assert_eq!(
            restored
                .passed_over()
                .iter()
                .map(|p| p.0)
                .collect::<Vec<_>>(),
            newer,
            "every newer snapshot, missing from this bucket, is passed over"
        );
        assert_eq!(
            restored.engine(),
            &engine,
            "snapshot {k}: its tail crossed the full replay's snapshot record, whose digest the \
             restored state matched"
        );
        restored
            .release()
            .await
            .expect("a clean stop gives the lease back");
    }
}

#[tokio::test]
async fn clock_samples_and_skipped_seals_are_journaled_and_replay() {
    let w = world().await;
    let mut first = w.start("a").await;
    let sample = first
        .clock_sample(UtcMicros::new(T0 + 1_000), -3_500, 120_000)
        .await
        .expect("sample");
    let skipped = first
        .seal_skipped(
            UtcMicros::new(T0 + 60_000_100),
            UtcMicros::new(T0 + 60_000_000),
            fbx_journal::SkipReason::Clock,
        )
        .await
        .expect("skipped");
    assert_eq!(skipped.seq(), sample.seq() + 1);
    let records = first.records().await.expect("records");
    assert_eq!(
        records[records.len() - 2].body,
        Body::ClockSample {
            offset_ns: -3_500,
            error_ns: 120_000
        }
    );
    assert_eq!(
        records[records.len() - 1].body,
        Body::SealSkipped {
            scheduled: UtcMicros::new(T0 + 60_000_000),
            reason: fbx_journal::SkipReason::Clock
        }
    );
    assert_eq!(first.head(), skipped);
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let second = w.start("b").await;
    assert_eq!(second.head(), skipped);
}

#[tokio::test]
async fn the_last_clearing_price_and_its_time_survive_a_restart() {
    let w = world().await;
    let mut first = w.start("a").await;
    assert_eq!(first.last_clear(), None);
    for account in [A, B] {
        handle(&mut first, Request::OpenAccount(account)).await;
        handle(&mut first, Request::Faucet(account, 0)).await;
    }
    accepted(&mut first, place(A, 1, Side::Buy, 10_000_000, 2)).await;
    accepted(&mut first, place(B, 1, Side::Sell, 10_000_000, 2)).await;
    first
        .seal(
            UtcMicros::new(T0 + 60_000_000),
            UtcMicros::new(T0 + 60_000_100),
            REF,
        )
        .await
        .expect("seal");
    first
        .outcome(UtcMicros::new(T0 + 60_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("outcome");
    let clear = Some((Price::new(10_000_000), UtcMicros::new(T0 + 60_000_200)));
    assert_eq!(first.last_clear(), clear);
    let snapshot_at = UtcMicros::new(T0 + 60_000_300);
    first.snapshot(snapshot_at).await.expect("snapshot");
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let from_snapshot = w.start("b").await;
    assert_eq!(from_snapshot.last_clear(), clear);
    from_snapshot
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let db = JournalDb::connect(&w.writer_url, "c", LEASE)
        .await
        .expect("the lease is free");
    let from_launch = Writer::start_from_launch(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start");
    assert_eq!(from_launch.last_clear(), clear);
}

#[tokio::test]
async fn a_snapshot_record_of_an_older_format_is_kept_unchecked_and_passed_over() {
    for format in [1, 2] {
        Box::pin(a_snapshot_record_of_encoding_is_passed_over(format)).await;
    }
}

async fn a_snapshot_record_of_encoding_is_passed_over(format: u32) {
    let w = world().await;
    let mut first = w.start("a").await;
    session(&mut first).await;
    let head = first.head();
    let before = first.engine().clone();
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    w.forge(vec![(
        None,
        Body::Snapshot {
            covers: head,
            digest: [7; 32],
            format,
        },
    )])
    .await;
    let second = w.start("b").await;
    assert_eq!(second.restored_from(), None);
    assert_eq!(second.engine(), &before);
    assert_eq!(second.passed_over().len(), 1);
    assert_eq!(second.passed_over()[0].0, head);
    assert!(
        second.passed_over()[0]
            .1
            .contains(&format!("encoding {format}")),
        "{}",
        second.passed_over()[0].1
    );
    second
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let db = JournalDb::connect(&w.writer_url, "c", LEASE)
        .await
        .expect("the lease is free");
    Writer::start_from_launch(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("an older snapshot record does not stop the drill's replay");
}

#[tokio::test]
async fn a_scheduled_time_never_goes_back() {
    let w = world().await;
    let mut first = w.start("a").await;
    session(&mut first).await;
    let e = first
        .seal_skipped(
            UtcMicros::new(T0 + 70_000_000),
            UtcMicros::new(T0 + 30_000_000),
            SkipReason::Late,
        )
        .await
        .expect_err("a time before the last scheduled one");
    assert!(e.is_out_of_order(), "{e}");
    assert!(!e.is_input(), "{e}");
    let e = first
        .seal(
            UtcMicros::new(T0 + 60_000_000),
            UtcMicros::new(T0 + 70_000_000),
            REF,
        )
        .await
        .expect_err("the same time again");
    assert!(e.is_out_of_order(), "{e}");
    assert!(!first.is_stopped());
    assert_eq!(
        first.last_scheduled(),
        Some(UtcMicros::new(T0 + 60_000_000))
    );
}

#[tokio::test]
async fn after_a_region_loss_recovery_no_seal_is_claimed_skipped_and_times_still_go_forward() {
    let w = world().await;
    let mut first = w.start("a").await;
    session(&mut first).await;
    let parent = Checkpoint::new(
        first.head(),
        first
            .records()
            .await
            .expect("records")
            .last()
            .expect("a record")
            .hash()
            .expect("a hash"),
    );
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut db = JournalDb::connect(&w.writer_url, "recovery", LEASE)
        .await
        .expect("the lease is free");
    let g2 = Generation::new(0x7a2c_4f3b_0c9e_5a8f_1b2c_3d4e_5f60_7182);
    let (_, record) = Chain::recover(
        g2,
        parent,
        RecordFormat::One,
        Vec::new(),
        UtcMicros::new(T0 + 90_000_000),
        None,
    )
    .expect("a recovery record");
    db.append(&[record]).await.expect("append");
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    let mut second = w.start("b").await;
    assert_eq!(
        second.resume(),
        Resume::Recovered(UtcMicros::new(T0 + 90_000_000)),
        "nothing before the recovery is claimed; times after it are the new writer's"
    );
    assert_eq!(
        second.last_scheduled(),
        Some(UtcMicros::new(T0 + 60_000_000))
    );
    let e = second
        .seal_skipped(
            UtcMicros::new(T0 + 100_000_000),
            UtcMicros::new(T0 + 30_000_000),
            SkipReason::Late,
        )
        .await
        .expect_err("still not before the last scheduled time");
    assert!(e.is_out_of_order(), "{e}");
    let e = second
        .seal_skipped(
            UtcMicros::new(T0 + 100_000_000),
            UtcMicros::new(T0 + 80_000_000),
            SkipReason::Late,
        )
        .await
        .expect_err("after the last scheduled time but before the recovery");
    assert!(e.is_out_of_order(), "{e}");
    second
        .seal_skipped(
            UtcMicros::new(T0 + 100_000_000),
            UtcMicros::new(T0 + 90_000_000),
            SkipReason::Late,
        )
        .await
        .expect("the recovery's own time is the new writer's");
}

#[tokio::test]
async fn a_clock_sample_beyond_what_the_journal_holds_is_refused_without_stopping() {
    let w = world().await;
    let mut first = w.start("a").await;
    let e = first
        .clock_sample(UtcMicros::new(T0 + 1_000), 0, 1 << 53)
        .await
        .expect_err("2^53 is beyond the journal");
    assert!(e.is_input(), "{e}");
    let e = first
        .clock_sample(UtcMicros::new(T0 + 1_000), -(1 << 53), 0)
        .await
        .expect_err("-2^53 is beyond the journal");
    assert!(e.is_input(), "{e}");
    assert!(!first.is_stopped());
}

#[tokio::test]
async fn a_snapshot_record_of_a_format_that_never_was_is_refused() {
    let w = world().await;
    let mut first = w.start("a").await;
    session(&mut first).await;
    let head = first.head();
    let records = first.records().await.expect("records");
    let last = records.last().expect("a record");
    let mut chain = Chain::resume(
        Checkpoint::new(head, last.hash().expect("a hash")),
        RecordFormat::One,
        None,
    );
    for format in [0, 4] {
        chain
            .append(
                UtcMicros::new(T0 + 9_000_000),
                None,
                Body::Snapshot {
                    covers: head,
                    digest: [7; 32],
                    format,
                },
            )
            .expect_err("a snapshot encoding that never was is not written");
    }
}

#[tokio::test]
async fn the_drill_check_does_not_decode_a_snapshot_of_an_older_format() {
    let w = world().await;
    let mut first = w.start("a").await;
    session(&mut first).await;
    let head = first.head();
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let old = b"a format 1 object".to_vec();
    w.store
        .put_snapshot(head, &old, UtcMicros::new(T0))
        .await
        .expect("put");
    w.forge(vec![(
        None,
        Body::Snapshot {
            covers: head,
            digest: digest(&old),
            format: 1,
        },
    )])
    .await;
    let second = w.start("b").await;
    assert_eq!(
        second.check_snapshots().await.expect("check"),
        vec![],
        "its bytes are the ones named; its encoding is not this writer's to read"
    );
}

#[tokio::test]
async fn a_record_time_the_journal_cannot_write_is_refused_and_the_writer_runs_on() {
    let w = world().await;
    let db = JournalDb::connect(&w.writer_url, "a", LEASE)
        .await
        .expect("the lease is free");
    let mut writer = Writer::start(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start");
    writer
        .clock_sample(UtcMicros::new(u64::MAX), 0, 0)
        .await
        .expect_err("a time no record can hold");
    assert!(!writer.is_stopped(), "nothing was sent, so nothing failed");
    assert_eq!(
        handle(&mut writer, Request::OpenAccount(A)).await,
        Reply::Done
    );
}

#[tokio::test]
async fn a_queued_modify_is_checked_against_the_price_its_batch_just_cleared_at() {
    let w = world().await;
    let mut writer = w.start("a").await;
    for account in [A, B] {
        handle(&mut writer, Request::OpenAccount(account)).await;
        handle(&mut writer, Request::Faucet(account, 0)).await;
    }
    accepted(&mut writer, place(A, 1, Side::Buy, 11_000_000, 1)).await;
    accepted(&mut writer, place(B, 1, Side::Sell, 11_000_000, 1)).await;
    let resting = accepted(&mut writer, place(B, 2, Side::Sell, 12_000_000, 1)).await;
    writer
        .seal(
            UtcMicros::new(T0 + 60_000_000),
            UtcMicros::new(T0 + 60_000_100),
            REF,
        )
        .await
        .expect("seal");
    let queued = writer
        .handle(
            Request::Modify {
                account: B,
                order: resting,
                price: Price::new(9_600_000),
                lots: Lots::new(1),
                expected: Lots::new(1),
            },
            UtcMicros::new(T0 + 60_000_150),
            REF,
        )
        .await
        .expect("queued");
    assert_eq!(queued.answer.reply, Reply::Queued { order: resting });
    let settled = writer
        .outcome(UtcMicros::new(T0 + 60_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("outcome");
    assert_eq!(
        writer.last_clear().map(|(price, _)| price),
        Some(Price::new(11_000_000)),
        "the batch cleared at 110"
    );
    assert_eq!(settled.answers.len(), 1);
    assert_eq!(
        settled.answers[0].reply,
        Reply::Rejected(Reject::Collar),
        "a sell at 96 is 4% under the frozen 100 but 12.7% under the 110 in force once the batch cleared"
    );
    let records = writer.records().await.expect("records");
    let refused = records
        .iter()
        .find(|r| r.position == settled.answers[0].position)
        .expect("the refusal")
        .body
        .clone();
    assert!(
        matches!(
            refused,
            Body::RequestRefused {
                reason: Reject::Collar,
                reference: Some(p),
                ..
            } if p == Price::new(11_000_000)
        ),
        "{refused:?}"
    );
}

#[tokio::test]
async fn a_snapshot_at_a_time_no_record_can_hold_is_refused_and_the_writer_runs_on() {
    let w = world().await;
    let mut writer = w.start("a").await;
    handle(&mut writer, Request::OpenAccount(A)).await;
    writer
        .snapshot(UtcMicros::new(u64::MAX))
        .await
        .expect_err("a time no record can hold");
    assert!(!writer.is_stopped(), "the record was never sent");
    assert_eq!(
        handle(&mut writer, Request::Faucet(A, 0)).await,
        Reply::Done
    );
}

#[tokio::test]
async fn a_writer_knows_when_its_lease_may_have_lapsed() {
    let w = world().await;
    let mut first = w.start("a").await;
    assert!(first.lease_valid(), "just renewed");
    let left = first.lease_remaining();
    assert!(
        left > Duration::from_secs(4) && left <= LEASE,
        "just renewed, nearly the whole lease is left: {left:?}"
    );
    #[expect(
        clippy::disallowed_methods,
        reason = "lets the 5 s lease pass in real time, so the writer is shown to know it may have lapsed"
    )]
    tokio::time::sleep(PAST_LEASE).await;
    advance_lease_clock(&w.admin_url, PAST_LEASE).await;
    assert!(
        !first.lease_valid(),
        "not renewed for longer than the lease"
    );
    assert_eq!(first.lease_remaining(), Duration::ZERO);
    first
        .renew()
        .await
        .expect_err("another may hold it now; this writer stops");
}

struct SteppedClock {
    admin_url: String,
    advanced: tokio::sync::Mutex<Duration>,
}

impl SteppedClock {
    fn new(admin_url: &str) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            admin_url: admin_url.to_owned(),
            advanced: tokio::sync::Mutex::new(Duration::ZERO),
        })
    }

    async fn step(&self, delay: Duration) {
        let started = std::time::Instant::now();
        let mut advanced = self.advanced.lock().await;
        #[expect(
            clippy::disallowed_methods,
            reason = "the slow proxy delays a request by its set delay"
        )]
        tokio::time::sleep(delay).await;
        let by = Duration::from_millis(
            u64::try_from(started.elapsed().as_millis()).expect("a step in u64 milliseconds"),
        );
        advance_lease_clock(&self.admin_url, by).await;
        *advanced = advanced.saturating_add(by);
    }

    async fn advanced(&self) -> Duration {
        *self.advanced.lock().await
    }
}

fn renewed_between_gets(trace: &Trace) -> bool {
    let events = trace.events();
    let gets: Vec<usize> = events
        .iter()
        .enumerate()
        .filter(|(_, e)| **e == Event::Op(fbx_budget::Op::BucketGet))
        .map(|(i, _)| i)
        .collect();
    let (Some(&first), Some(&last)) = (gets.first(), gets.last()) else {
        return false;
    };
    events.get(first..last).is_some_and(|between| {
        between
            .iter()
            .any(|e| matches!(e, Event::Check { renewed: true, .. }))
    })
}

fn renewals(trace: &Trace) -> usize {
    trace
        .events()
        .iter()
        .filter(|e| matches!(e, Event::Check { threshold, renewed: true } if !threshold.is_zero()))
        .count()
}

async fn slow_proxy(to: &str, delay: Duration, clock: std::sync::Arc<SteppedClock>) -> String {
    let target = to
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_owned();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let addr = listener.local_addr().expect("an address");
    tokio::spawn(async move {
        loop {
            let Ok((client, _)) = listener.accept().await else {
                return;
            };
            let target = target.clone();
            let clock = std::sync::Arc::clone(&clock);
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let Ok(server) = tokio::net::TcpStream::connect(&target).await else {
                    return;
                };
                let (mut client_read, mut client_write) = client.into_split();
                let (mut server_read, mut server_write) = server.into_split();
                tokio::spawn(async move {
                    let mut buf = vec![0; 64 * 1024];
                    while let Ok(n) = client_read.read(&mut buf).await {
                        if n == 0 {
                            break;
                        }
                        clock.step(delay).await;
                        let Some(chunk) = buf.get(..n) else { break };
                        if server_write.write_all(chunk).await.is_err() {
                            break;
                        }
                    }
                });
                tokio::io::copy(&mut server_read, &mut client_write)
                    .await
                    .unwrap_or_default();
            });
        }
    });
    format!("http://{addr}")
}

fn store_at(endpoint: &str, bucket: &str) -> SegmentStore {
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
            .force_path_style(true)
            .build(),
    );
    SegmentStore::new(s3, bucket)
}

#[tokio::test]
async fn a_restart_whose_archive_check_outlasts_the_lease_keeps_the_lease() {
    let w = world().await;
    let short = Duration::from_secs(1);
    let db = JournalDb::connect(&w.writer_url, "a", short)
        .await
        .expect("the lease is free");
    let mut writer = Writer::start(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start");
    handle(&mut writer, Request::OpenAccount(A)).await;
    for day in 0..30 {
        handle(&mut writer, Request::Faucet(A, day)).await;
        writer.archive().await.expect("a segment each time");
    }
    drop(writer);
    advance_lease_clock(&w.admin_url, short).await;
    let clock = SteppedClock::new(&w.admin_url);
    let slow = slow_proxy(
        &env("FBX_TEST_S3_ENDPOINT"),
        Duration::from_millis(600),
        std::sync::Arc::clone(&clock),
    )
    .await;
    let lease = Trace::default();
    let db = JournalDb::connect(&w.writer_url, "b", short)
        .await
        .expect("the lease has run out")
        .traced(lease.clone());
    let mut writer = Writer::start(
        db,
        store_at(&slow, &w.bucket).traced(lease.clone()),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a start reading the last two segments at 600 ms each keeps its 1 s lease");
    let advanced = clock.advanced().await;
    assert!(
        advanced > short,
        "the start's bucket reads outlast the lease: {advanced:?}"
    );
    assert!(
        renewed_between_gets(&lease),
        "the start renewed its lease between its slow bucket reads"
    );
    assert_eq!(
        handle(&mut writer, Request::Faucet(A, 30)).await,
        Reply::Done
    );
}

#[tokio::test]
async fn a_restart_whose_snapshot_search_outlasts_the_lease_keeps_the_lease() {
    let w = world().await;
    let empty = world().await;
    let short = Duration::from_secs(1);
    let db = JournalDb::connect(&w.writer_url, "a", short)
        .await
        .expect("the lease is free");
    let mut writer = Writer::start(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start");
    handle(&mut writer, Request::OpenAccount(A)).await;
    for day in 0..15 {
        handle(&mut writer, Request::Faucet(A, day)).await;
        writer
            .snapshot(UtcMicros::new(T0 + 1 + u64::from(day)))
            .await
            .expect("a snapshot");
    }
    drop(writer);
    advance_lease_clock(&w.admin_url, short).await;
    let clock = SteppedClock::new(&w.admin_url);
    let slow = slow_proxy(
        &env("FBX_TEST_S3_ENDPOINT"),
        Duration::from_millis(600),
        std::sync::Arc::clone(&clock),
    )
    .await;
    let lease = Trace::default();
    let db = JournalDb::connect(&w.writer_url, "b", short)
        .await
        .expect("the lease has run out")
        .traced(lease.clone());
    let mut writer = Writer::start(
        db,
        store_at(&slow, &empty.bucket).traced(lease.clone()),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a start that looks for 15 snapshots at 600 ms each keeps its 1 s lease");
    let advanced = clock.advanced().await;
    assert!(
        advanced > short,
        "the start's snapshot search outlasts the lease: {advanced:?}"
    );
    assert!(
        renewed_between_gets(&lease),
        "the start renewed its lease between its slow bucket reads"
    );
    assert_eq!(writer.passed_over().len(), 15, "none is in this bucket");
    assert_eq!(
        handle(&mut writer, Request::Faucet(A, 15)).await,
        Reply::Done
    );
}

#[tokio::test]
async fn an_archive_that_catches_up_for_longer_than_the_lease_keeps_the_lease() {
    let w = world().await;
    let short = Duration::from_secs(1);
    let db = JournalDb::connect(&w.writer_url, "a", short)
        .await
        .expect("the lease is free");
    let mut writer = Writer::start(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start");
    handle(&mut writer, Request::OpenAccount(A)).await;
    for day in 0..30 {
        handle(&mut writer, Request::Faucet(A, day)).await;
        writer.archive().await.expect("a segment each time");
    }
    for day in 30..60 {
        handle(&mut writer, Request::Faucet(A, day)).await;
    }
    let records = writer.records().await.expect("records");
    let one_each = records[records.len() - 30..]
        .iter()
        .map(|r| {
            fbx_journal::Segment::cut(std::slice::from_ref(r))
                .expect("a segment")
                .bytes()
                .len()
        })
        .max()
        .expect("30 records");
    drop(writer);
    advance_lease_clock(&w.admin_url, short).await;
    let clock = SteppedClock::new(&w.admin_url);
    let slow = slow_proxy(
        &env("FBX_TEST_S3_ENDPOINT"),
        Duration::from_millis(100),
        std::sync::Arc::clone(&clock),
    )
    .await;
    let lease = Trace::default();
    let db = JournalDb::connect(&w.writer_url, "b", short)
        .await
        .expect("the lease has run out")
        .with_segment_body_max(one_each)
        .expect("a limit of one record a segment")
        .traced(lease.clone());
    let trace = Trace::default();
    let mut writer = Writer::start(
        db,
        store_at(&slow, &w.bucket).traced(trace.clone()),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a start over 30 archived segments behind a slow bucket");
    let gets = trace
        .events()
        .iter()
        .filter(|e| **e == Event::Op(fbx_budget::Op::BucketGet))
        .count();
    assert!(
        gets <= 2,
        "the start reads the archive's last two segments, not all 30: {gets} gets"
    );
    let (clock_before, renewed_before) = (clock.advanced().await, renewals(&lease));
    writer
        .archive()
        .await
        .expect("an archive that puts 30 segments at 100 ms each keeps its 1 s lease");
    let advanced = clock.advanced().await.saturating_sub(clock_before);
    assert!(
        advanced > short,
        "the archive outlasts the lease: {advanced:?}"
    );
    assert!(
        renewals(&lease) > renewed_before,
        "the archive renewed its lease on the way"
    );
    assert_eq!(
        handle(&mut writer, Request::Faucet(A, 60)).await,
        Reply::Done
    );
}

#[tokio::test]
async fn a_start_over_an_empty_bucket_with_a_journal_is_refused_as_a_chain_break() {
    let w = world().await;
    let empty = world().await;
    let short = Duration::from_secs(1);
    let db = JournalDb::connect(&w.writer_url, "a", short)
        .await
        .expect("the lease is free");
    let mut writer = Writer::start(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start");
    handle(&mut writer, Request::OpenAccount(A)).await;
    for day in 0..3 {
        handle(&mut writer, Request::Faucet(A, day)).await;
        writer.archive().await.expect("a segment each time");
    }
    drop(writer);
    advance_lease_clock(&w.admin_url, short).await;
    let db = JournalDb::connect(&w.writer_url, "b", short)
        .await
        .expect("the lease has run out");
    let trace = Trace::default();
    let e = Writer::start(
        db,
        empty.store.clone().traced(trace.clone()),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect_err("a journal whose last two segments are not in the bucket");
    assert!(e.is_chain_break(), "a chain break, not {e}");
    assert!(
        e.to_string().contains("check-archive"),
        "the refusal names check-archive: {e}"
    );
    assert_eq!(
        trace
            .events()
            .iter()
            .filter(|e| **e == Event::Op(fbx_budget::Op::BucketPut))
            .count(),
        0,
        "a start never puts the journal again into a bucket that lost it"
    );
}

async fn slow_puts(to: &str, delay: Duration, clock: std::sync::Arc<SteppedClock>) -> String {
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
            let clock = std::sync::Arc::clone(&clock);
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
                    if chunk.starts_with(b"PUT /") {
                        clock.step(delay).await;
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
async fn an_archive_whose_defined_segment_and_tail_together_outlast_the_lease_keeps_it() {
    let w = world().await;
    let fresh = world().await;
    let short = Duration::from_secs(1);
    let db = JournalDb::connect(&w.writer_url, "a", short)
        .await
        .expect("the lease is free");
    let mut writer = Writer::start(
        db,
        store_at(&env("FBX_TEST_S3_ENDPOINT"), "fbx-no-such-bucket"),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start");
    handle(&mut writer, Request::OpenAccount(A)).await;
    writer
        .archive()
        .await
        .expect_err("the segment is defined but its bucket is missing");
    handle(&mut writer, Request::Faucet(A, 0)).await;
    drop(writer);
    advance_lease_clock(&w.admin_url, short).await;
    let clock = SteppedClock::new(&w.admin_url);
    let slow = slow_puts(
        &env("FBX_TEST_S3_ENDPOINT"),
        Duration::from_millis(600),
        std::sync::Arc::clone(&clock),
    )
    .await;
    let lease = Trace::default();
    let db = JournalDb::connect(&w.writer_url, "b", short)
        .await
        .expect("the lease has run out")
        .traced(lease.clone());
    let mut writer = Writer::start(
        db,
        store_at(&slow, &fresh.bucket),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start");
    let (clock_before, renewed_before) = (clock.advanced().await, renewals(&lease));
    writer
        .archive()
        .await
        .expect("two puts of 600 ms each, the lease renewed between them, keep the 1 s lease");
    let advanced = clock.advanced().await.saturating_sub(clock_before);
    assert!(
        advanced > short,
        "the two puts outlast the lease: {advanced:?}"
    );
    assert!(
        renewals(&lease) > renewed_before,
        "the lease was renewed between the puts"
    );
    assert_eq!(
        handle(&mut writer, Request::Faucet(A, 1)).await,
        Reply::Done
    );
}

#[tokio::test]
async fn a_launch_writes_its_book_listing_in_the_same_transaction() {
    let w = world().await;
    let writer = w.start("a").await;
    let records = writer.records().await.expect("the journal");
    assert!(matches!(
        records[0].body,
        Body::Launch {
            rule_version: 1,
            custody: None
        }
    ));
    assert!(
        matches!(records[1].body, Body::BookListed),
        "{:?}",
        records[1].body
    );
    assert_eq!(records[1].position.seq(), 2);
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let again = w.start("b").await;
    assert_eq!(
        again.records().await.expect("the journal")[..2],
        records[..2],
        "a restart replays from the launch and its listing"
    );
}

#[tokio::test]
async fn a_second_listing_is_refused_at_restart() {
    let w = world().await;
    let writer = w.start("a").await;
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    w.forge(vec![(None, Body::BookListed)]).await;
    let db = JournalDb::connect(&w.writer_url, "b", LEASE)
        .await
        .expect("the lease is free");
    let e = Writer::start(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect_err("a listing anywhere but right after the launch");
    assert!(e.is_replay(), "{e}");
}

#[tokio::test]
async fn a_launch_with_no_listing_is_refused_at_restart() {
    let w = world().await;
    let mut db = JournalDb::connect(&w.writer_url, "forger", LEASE)
        .await
        .expect("the lease is free");
    let (mut chain, launch) = Chain::launch(G1, UtcMicros::new(T0), 1).expect("a launch");
    let sample = chain
        .append(
            UtcMicros::new(T0 + 1),
            None,
            Body::ClockSample {
                offset_ns: 0,
                error_ns: 1,
            },
        )
        .expect("a record");
    db.append(&[launch, sample])
        .await
        .expect("the database takes a launch with no listing");
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    let db = JournalDb::connect(&w.writer_url, "b", LEASE)
        .await
        .expect("the lease is free");
    let e = Writer::start(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect_err("a launch must be followed by its listing");
    assert!(e.is_replay(), "{e}");
}

#[tokio::test]
async fn a_balance_block_goes_btc_before_usdt_and_names_the_book_of_its_cause() {
    let w = world().await;
    let mut writer = w.start("a").await;
    handle(&mut writer, Request::OpenAccount(A)).await;
    handle(&mut writer, Request::Faucet(A, 0)).await;
    accepted(&mut writer, place(A, 1, Side::Sell, 10_000_000, 1)).await;
    handle(&mut writer, Request::CancelAll(A)).await;
    let balances: Vec<(Asset, bool)> = writer
        .records()
        .await
        .expect("the journal")
        .iter()
        .filter_map(|r| match r.body {
            Body::Balance { asset, book, .. } => Some((asset, book)),
            _ => None,
        })
        .collect();
    assert_eq!(
        balances,
        vec![
            (Asset::Btc, false),
            (Asset::Usdt, false),
            (Asset::Btc, true),
            (Asset::Btc, false),
        ],
        "the faucet's block has no book, BTC first; the sell's block names the book; the \
         cancel-all's block has no book"
    );
}

#[tokio::test]
async fn an_outcome_writes_each_fee_release_after_the_order_s_expiry_by_order_id() {
    let w = world().await;
    let mut writer = w.start("a").await;
    handle(&mut writer, Request::OpenAccount(A)).await;
    handle(&mut writer, Request::Faucet(A, 0)).await;
    let gtc = accepted(&mut writer, place(A, 1, Side::Buy, 9_000_000, 2)).await;
    let ioc = accepted(
        &mut writer,
        Request::Place(Place {
            account: A,
            client_id: 2,
            side: Side::Buy,
            price: Price::new(9_000_000),
            lots: Lots::new(1),
            tif: TimeInForce::ImmediateOrCancel,
        }),
    )
    .await;
    writer
        .seal(
            UtcMicros::new(T0 + 60_000_000),
            UtcMicros::new(T0 + 60_000_100),
            REF,
        )
        .await
        .expect("seal");
    writer
        .outcome(UtcMicros::new(T0 + 60_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("outcome");
    let records = writer.records().await.expect("the journal");
    let at = records
        .iter()
        .rposition(|r| matches!(r.body, Body::Outcome { .. }))
        .expect("an outcome");
    let after: Vec<Body> = records[at + 1..].iter().map(|r| r.body.clone()).collect();
    assert_eq!(
        after,
        vec![
            Body::FeeReleased {
                order: u64::try_from(gtc.get()).expect("an id"),
                released: 4_000,
            },
            Body::OrderExpired {
                order: u64::try_from(ioc.get()).expect("an id"),
            },
            Body::FeeReleased {
                order: u64::try_from(ioc.get()).expect("an id"),
                released: 4_000,
            },
            Body::Balance {
                asset: Asset::Usdt,
                available: USDT_FAUCET_MICROS - 18_000_000,
                reserved: 18_000_000,
                book: true,
            },
        ]
    );
}

#[tokio::test]
async fn an_outcome_written_at_start_carries_the_start_s_clock_error() {
    let w = world().await;
    let mut crashed = w.start("a").await;
    handle(&mut crashed, Request::OpenAccount(A)).await;
    handle(&mut crashed, Request::Faucet(A, 0)).await;
    accepted(&mut crashed, place(A, 1, Side::Buy, 10_000_000, 1)).await;
    crashed
        .seal(
            UtcMicros::new(T0 + 60_000_000),
            UtcMicros::new(T0 + 60_000_100),
            REF,
        )
        .await
        .expect("seal, then the writer dies before the outcome");
    drop(crashed);
    advance_lease_clock(&w.admin_url, LEASE).await;
    let db = JournalDb::connect(&w.writer_url, "b", LEASE)
        .await
        .expect("the lease is free");
    let restarted = Writer::start(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0 + 90_000_000),
        777,
    )
    .await
    .expect("start");
    let errors: Vec<u64> = restarted
        .records()
        .await
        .expect("the journal")
        .iter()
        .filter_map(|r| match r.body {
            Body::Outcome { clock_error_ns, .. } => Some(clock_error_ns),
            _ => None,
        })
        .collect();
    assert_eq!(errors, vec![777], "the outcome takes the start's reading");
}

fn cbor(bytes: &[u8]) -> ciborium::Value {
    ciborium::from_reader(bytes).expect("CBOR")
}

fn cbor_bytes(value: &ciborium::Value) -> Vec<u8> {
    let mut out = Vec::new();
    ciborium::into_writer(value, &mut out).expect("CBOR");
    out
}

fn field<'a>(value: &'a mut ciborium::Value, key: &str) -> &'a mut ciborium::Value {
    let ciborium::Value::Map(map) = value else {
        panic!("{key}: not a map")
    };
    &mut map
        .iter_mut()
        .find(|(k, _)| k.as_text() == Some(key))
        .unwrap_or_else(|| panic!("no {key}"))
        .1
}

fn item(value: &mut ciborium::Value, index: usize) -> &mut ciborium::Value {
    let ciborium::Value::Array(items) = value else {
        panic!("not an array")
    };
    &mut items[index]
}

fn int(n: u64) -> ciborium::Value {
    ciborium::Value::Integer(n.into())
}

impl World {
    async fn forge_snapshot(&self, bytes: &[u8], named: [u8; 32], format: u32) -> Position {
        let mut db = JournalDb::connect(&self.writer_url, "forger", LEASE)
            .await
            .expect("the lease is free");
        let mut chain = Chain::resume(
            db.tail().await.expect("tail").expect("a journal"),
            RecordFormat::One,
            None,
        );
        let head = chain.head().position;
        self.store
            .put_snapshot(head, bytes, UtcMicros::new(T0))
            .await
            .expect("put");
        let record = chain
            .append(
                UtcMicros::new(T0 + 9_000_000),
                None,
                Body::Snapshot {
                    covers: head,
                    digest: named,
                    format,
                },
            )
            .expect("a chained record");
        db.append(&[record])
            .await
            .expect("the database takes any chained record");
        db.release().await.expect("the forger gives the lease back");
        head
    }
}

/// The same steps in two worlds: a snapshot after a session, one more order, then the twin
/// takes a snapshot at the head. Its bytes are exactly what a snapshot at `w`'s head would be,
/// so a test can forge them, changed, under `w`'s head.
async fn twin_script(w: &World, twin: &World) -> (Writer, Position, Vec<u8>) {
    let (mut first, at) = snapshot_after_a_session(w).await;
    let (mut same, at_too) = snapshot_after_a_session(twin).await;
    assert_eq!(at_too, at);
    accepted(&mut first, place(A, 9, Side::Buy, 10_000_000, 2)).await;
    accepted(&mut same, place(A, 9, Side::Buy, 10_000_000, 2)).await;
    let head = same
        .snapshot(UtcMicros::new(SNAP.get() + 5))
        .await
        .expect("the twin's snapshot");
    assert_eq!(head, first.head());
    let bytes = twin
        .store
        .snapshot(head)
        .await
        .expect("get")
        .expect("there");
    (first, at, bytes)
}

#[tokio::test]
async fn a_twins_unchanged_snapshot_object_restores_at_the_head() {
    let w = world().await;
    let twin = world().await;
    let (first, _, real) = Box::pin(twin_script(&w, &twin)).await;
    assert_eq!(
        cbor_bytes(&cbor(&real)),
        real,
        "the bytes are canonical CBOR"
    );
    let before = first.engine().clone();
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let head = w
        .forge_snapshot(&real, digest(&real), SNAPSHOT_FORMAT)
        .await;
    let second = w.start("b").await;
    assert_eq!(second.restored_from(), Some(head));
    assert!(
        second.passed_over().is_empty(),
        "{:?}",
        second.passed_over()
    );
    assert_eq!(second.engine(), &before);
}

#[tokio::test]
async fn a_snapshot_object_that_is_not_the_bytes_named_is_passed_over_and_the_older_used() {
    let w = world().await;
    let twin = world().await;
    let (first, at, real) = Box::pin(twin_script(&w, &twin)).await;
    let before = first.engine().clone();
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut other = cbor(&real);
    *field(item(field(&mut other, "assets"), 0), "scale") = int(4);
    let head = w
        .forge_snapshot(&cbor_bytes(&other), digest(&real), SNAPSHOT_FORMAT)
        .await;
    let second = w.start("b").await;
    assert_eq!(
        second.restored_from(),
        Some(at),
        "the older snapshot is used: {:?}",
        second.passed_over()
    );
    assert_eq!(second.engine(), &before);
    assert_eq!(second.passed_over().len(), 1, "{:?}", second.passed_over());
    assert_eq!(second.passed_over()[0].0, head);
    assert!(
        second.passed_over()[0].1.contains("digest"),
        "{}",
        second.passed_over()[0].1
    );
}

#[tokio::test]
async fn a_snapshot_after_an_outcome_keeps_the_last_frozen_reference_and_is_used() {
    let w = world().await;
    let (first, at) = snapshot_after_a_session(&w).await;
    let mut value = cbor(&w.store.snapshot(at).await.expect("get").expect("there"));
    let book = field(&mut value, "book");
    assert_eq!(*field(book, "sealed"), ciborium::Value::Null);
    assert_eq!(*field(book, "reference"), int(10_000_000));
    assert_eq!(
        *field(field(book, "engine"), "sealed"),
        ciborium::Value::Null
    );
    let before = first.engine().clone();
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let second = w.start("b").await;
    assert_eq!(second.restored_from(), Some(at));
    assert_eq!(second.engine(), &before);
}

#[tokio::test]
async fn of_two_snapshots_that_pass_a_restart_uses_the_newer() {
    let w = world().await;
    let (mut first, at) = snapshot_after_a_session(&w).await;
    accepted(&mut first, place(A, 9, Side::Buy, 10_000_000, 2)).await;
    let newer = first
        .snapshot(UtcMicros::new(SNAP.get() + 5))
        .await
        .expect("snapshot");
    assert_ne!(newer, at);
    let before = first.engine().clone();
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let second = w.start("b").await;
    assert_eq!(second.restored_from(), Some(newer));
    assert!(second.passed_over().is_empty());
    assert_eq!(second.engine(), &before);
}

#[tokio::test]
async fn a_snapshot_record_whose_covers_is_not_the_record_before_is_refused_on_replay() {
    for format in [1, 2, 3] {
        let w = world().await;
        let mut first = w.start("a").await;
        session(&mut first).await;
        let head = first.head();
        first
            .release()
            .await
            .expect("a clean stop gives the lease back");
        w.forge(vec![(
            None,
            Body::Snapshot {
                covers: Position::new(head.generation(), head.seq() - 1),
                digest: [7; 32],
                format,
            },
        )])
        .await;
        let db = JournalDb::connect(&w.writer_url, "b", LEASE)
            .await
            .expect("the lease is free");
        let e = Writer::start(
            db,
            w.store.clone(),
            G1,
            UtcMicros::new(T0),
            TEST_CLOCK_ERROR_NS,
        )
        .await
        .expect_err("a snapshot record two records after the one it covers");
        assert!(e.is_replay(), "encoding {format}: {e}");
    }
}

type Bodies = Vec<(Option<AccountId>, Body)>;

fn bodies_after(records: &[fbx_journal::Record], from: u64) -> Bodies {
    records
        .iter()
        .filter(|r| r.position.seq() > from)
        .map(|r| (r.account, r.body.clone()))
        .collect()
}

async fn seal_and_clear_the_next_batch(writer: &mut Writer) {
    accepted(writer, place(B, 3, Side::Sell, 10_300_000, 1)).await;
    writer
        .seal(
            UtcMicros::new(T0 + 120_000_000),
            UtcMicros::new(T0 + 120_000_100),
            Some(Price::new(10_300_000)),
        )
        .await
        .expect("seal");
    writer
        .outcome(UtcMicros::new(T0 + 120_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("outcome");
}

#[tokio::test]
async fn a_restored_writer_seals_and_clears_as_one_that_never_restarted() {
    let w = world().await;
    let twin = world().await;
    let (first, at) = snapshot_after_a_session(&w).await;
    let (mut same, at_too) = snapshot_after_a_session(&twin).await;
    assert_eq!(at_too, at);
    seal_and_clear_the_next_batch(&mut same).await;
    let straight = same.records().await.expect("records");
    let straight_engine = same.engine().clone();
    same.release()
        .await
        .expect("a clean stop gives the lease back");
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut second = w.start("b").await;
    assert_eq!(second.restored_from(), Some(at));
    seal_and_clear_the_next_batch(&mut second).await;
    let restored = second.records().await.expect("records");
    let after = at.seq() + 1;
    assert_eq!(
        bodies_after(&restored, after),
        bodies_after(&straight, after)
    );
    assert!(
        bodies_after(&straight, after)
            .iter()
            .any(|(_, b)| matches!(b, Body::Seal { .. })),
        "the comparison covers a seal, whose C needs every order's batch position"
    );
    assert_eq!(second.engine(), &straight_engine);
}

#[tokio::test]
async fn a_snapshot_taken_while_a_batch_is_sealed_restores_the_sealed_batch() {
    let w = world().await;
    let twin = world().await;
    let mut first = w.start("a").await;
    let mut same = twin.start("a").await;
    for writer in [&mut first, &mut same] {
        session(writer).await;
        accepted(writer, place(A, 9, Side::Buy, 10_000_000, 2)).await;
        writer
            .seal(
                UtcMicros::new(T0 + 120_000_000),
                UtcMicros::new(T0 + 120_000_100),
                REF,
            )
            .await
            .expect("seal");
    }
    let at = first.snapshot(SNAP).await.expect("a snapshot while sealed");
    assert!(first.engine().is_sealed());
    let at_too = same.snapshot(SNAP).await.expect("the twin's snapshot");
    assert_eq!(at_too, at);
    same.outcome(UtcMicros::new(T0 + 120_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("outcome");
    let straight = same.records().await.expect("records");
    let straight_engine = same.engine().clone();
    same.release()
        .await
        .expect("a clean stop gives the lease back");
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let second = w.start("b").await;
    assert_eq!(second.restored_from(), Some(at));
    assert!(
        second.passed_over().is_empty(),
        "{:?}",
        second.passed_over()
    );
    let restored = second.records().await.expect("records");
    let after = at.seq() + 1;
    assert_eq!(
        bodies_after(&restored, after),
        bodies_after(&straight, after),
        "the start settles the restored sealed batch as the twin's outcome did"
    );
    assert!(
        bodies_after(&straight, after)
            .iter()
            .any(|(_, b)| matches!(b, Body::Fill { .. })),
        "the sealed batch's outcome fills"
    );
    assert_eq!(second.engine(), &straight_engine);
}

#[tokio::test]
async fn a_snapshot_before_any_seal_gives_the_same_first_scheduled_time_as_a_replay() {
    let w = world().await;
    let twin = world().await;
    let mut first = w.start("a").await;
    let mut straight = twin.start("a").await;
    for writer in [&mut first, &mut straight] {
        handle(writer, Request::OpenAccount(A)).await;
    }
    let at = first
        .snapshot(UtcMicros::new(T0 + 5_000_000))
        .await
        .expect("snapshot");
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    straight
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let restored = w.start("b").await;
    let replayed = twin.start("b").await;
    assert_eq!(restored.restored_from(), Some(at));
    assert_eq!(replayed.restored_from(), None);
    assert_eq!(restored.resume(), replayed.resume());
    assert_eq!(restored.resume(), Resume::Launched(UtcMicros::new(T0)));
    assert_eq!(restored.last_scheduled(), None);
    assert_eq!(restored.engine(), replayed.engine());
}

async fn recovered_after_a_session(w: &World) -> Writer {
    let mut first = w.start("a").await;
    session(&mut first).await;
    let parent = Checkpoint::new(
        first.head(),
        first
            .records()
            .await
            .expect("records")
            .last()
            .expect("a record")
            .hash()
            .expect("a hash"),
    );
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut db = JournalDb::connect(&w.writer_url, "recovery", LEASE)
        .await
        .expect("the lease is free");
    let g2 = Generation::new(0x7a2c_4f3b_0c9e_5a8f_1b2c_3d4e_5f60_7182);
    let (_, record) = Chain::recover(
        g2,
        parent,
        RecordFormat::One,
        Vec::new(),
        UtcMicros::new(T0 + 90_000_000),
        None,
    )
    .expect("a recovery record");
    db.append(&[record]).await.expect("append");
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    let mut second = w.start("b").await;
    assert_eq!(
        second.resume(),
        Resume::Recovered(UtcMicros::new(T0 + 90_000_000))
    );
    accepted(&mut second, place(B, 3, Side::Sell, 10_300_000, 1)).await;
    second
}

async fn seal_commitment_at(
    writer: &mut Writer,
    scheduled: u64,
    now: u64,
) -> fbx_journal::Commitment {
    let sealed = writer
        .seal(UtcMicros::new(scheduled), UtcMicros::new(now), REF)
        .await
        .expect("a seal needs every open order's batch position");
    let records = writer.records().await.expect("records");
    let seal = records
        .iter()
        .find(|r| r.position == sealed)
        .expect("the seal record");
    let Body::Seal { commitment, .. } = seal.body else {
        panic!("a seal")
    };
    commitment
}

async fn seal_commitment(writer: &mut Writer) -> fbx_journal::Commitment {
    seal_commitment_at(writer, T0 + 120_000_000, T0 + 120_000_100).await
}

#[tokio::test]
async fn the_round_trip_after_a_recovery_keeps_its_time_the_schedule_and_the_batches() {
    let w = world().await;
    let twin = world().await;
    let mut straight = Box::pin(recovered_after_a_session(&twin)).await;
    let at_too = straight.snapshot(SNAP).await.expect("snapshot");
    let never_restarted = seal_commitment(&mut straight).await;
    straight
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut second = Box::pin(recovered_after_a_session(&w)).await;
    let at = second.snapshot(SNAP).await.expect("snapshot");
    assert_eq!(at, at_too);
    assert_ne!(
        at.generation(),
        G1,
        "the snapshot is in the recovery's generation"
    );
    let before = second.engine().clone();
    let resume = second.resume();
    let last = second.last_scheduled();
    second
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut third = w.start("c").await;
    assert_eq!(third.restored_from(), Some(at));
    assert_eq!(third.engine(), &before);
    assert_eq!(third.resume(), resume);
    assert_eq!(third.last_scheduled(), last);
    assert_eq!(
        seal_commitment(&mut third).await,
        never_restarted,
        "the restored writer commits to the same sealed state, batch positions included"
    );
}

#[tokio::test]
async fn the_round_trip_keeps_answers_ties_and_the_fee_account() {
    let w = world().await;
    let mut first = w.start("a").await;
    let c = AccountId::new(3);
    for account in [A, B, c] {
        handle(&mut first, Request::OpenAccount(account)).await;
        handle(&mut first, Request::Faucet(account, 0)).await;
    }
    first
        .seal(
            UtcMicros::new(T0 + 60_000_000),
            UtcMicros::new(T0 + 60_000_100),
            REF,
        )
        .await
        .expect("seal");
    first
        .outcome(UtcMicros::new(T0 + 60_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("outcome");
    accepted(&mut first, place(A, 1, Side::Sell, 10_000_000, 1)).await;
    accepted(&mut first, place(B, 1, Side::Sell, 10_000_000, 1)).await;
    accepted(&mut first, place(c, 1, Side::Buy, 10_000_000, 1)).await;
    assert_eq!(
        handle(&mut first, place(A, 2, Side::Buy, 12_000_000, 1)).await,
        Reply::Rejected(Reject::Collar)
    );
    first
        .seal(
            UtcMicros::new(T0 + 120_000_000),
            UtcMicros::new(T0 + 120_000_100),
            REF,
        )
        .await
        .expect("seal");
    first
        .outcome(UtcMicros::new(T0 + 120_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("outcome");
    let at = first.snapshot(SNAP).await.expect("snapshot");
    let before = first.engine().clone();
    assert!(before.fee_account() > 0, "the aggressive fills paid");
    assert_ne!(
        before.rotation().get(A),
        before.rotation().get(B),
        "the tie moved one seller's rotation number"
    );
    assert!(
        before.remembered(A, 2).is_none(),
        "a place the engine would refuse at admission is not remembered"
    );
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let second = w.start("b").await;
    assert_eq!(second.restored_from(), Some(at));
    assert_eq!(second.engine(), &before);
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

const G2: Generation = Generation::new(0x2222_2222_2222_2222_2222_2222_2222_2222);
const G3: Generation = Generation::new(0x3333_3333_3333_3333_3333_3333_3333_3333);

#[tokio::test]
async fn a_format_2_writer_upgrades_a_format_1_journal_once_and_alone() {
    let w = world().await;
    let mut first = w.start("a").await;
    handle(&mut first, Request::OpenAccount(A)).await;
    handle(&mut first, Request::Faucet(A, 0)).await;
    accepted(&mut first, place(A, 1, Side::Buy, 10_000_000, 5)).await;
    let before = first.records().await.expect("records");
    let tail = before.last().expect("a tail").clone();
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut upgraded = w.start_format_2("b", G2).await;
    let after = upgraded.records().await.expect("records");
    assert_eq!(
        after.len(),
        before.len() + 1,
        "the upgrade is appended alone"
    );
    let upgrade = after.last().expect("the upgrade");
    assert!(
        alone(&transactions(&w).await, upgrade.position.seq()),
        "the upgrade commits in a transaction of its own"
    );
    assert_eq!(upgrade.format, RecordFormat::Two);
    assert_eq!(upgrade.position, Position::new(G2, tail.position.seq() + 1));
    let Body::FormatUpgrade {
        parent,
        from_format,
        ..
    } = &upgrade.body
    else {
        panic!("not an upgrade: {:?}", upgrade.body)
    };
    assert_eq!(*from_format, 1);
    assert_eq!(
        *parent,
        Checkpoint::new(tail.position, tail.hash().expect("a hash"))
    );
    accepted(&mut upgraded, place(A, 2, Side::Buy, 10_000_000, 1)).await;
    let later = upgraded.records().await.expect("records");
    assert!(
        later[after.len()..]
            .iter()
            .all(|r| r.format == RecordFormat::Two && r.position.generation() == G2),
        "records after the upgrade are format 2, in its generation"
    );
    let funds = upgraded.engine().funds(A);
    upgraded
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let again = w.start_format_2("c", G3).await;
    let replayed = again.records().await.expect("records");
    assert_eq!(replayed.len(), later.len(), "no second upgrade");
    assert_eq!(
        again.engine().funds(A),
        funds,
        "the upgraded journal replays"
    );
}

#[tokio::test]
async fn after_the_upgrade_the_writer_writes_format_2_balances_and_replays_them() {
    let w = world().await;
    let mut first = w.start("a").await;
    handle(&mut first, Request::OpenAccount(A)).await;
    handle(&mut first, Request::Faucet(A, 0)).await;
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut upgraded = w.start_format_2("b", G2).await;
    let before = upgraded.records().await.expect("records").len();
    accepted(&mut upgraded, place(A, 1, Side::Buy, 10_000_000, 2)).await;
    let records = upgraded.records().await.expect("records");
    let funds = upgraded.engine().funds(A);
    let balances: Vec<_> = records[before..]
        .iter()
        .filter(|r| matches!(r.body, Body::Balance { .. } | Body::CustodyBalance(_)))
        .map(|r| (r.account, r.body.clone()))
        .collect();
    assert_eq!(
        balances,
        vec![(
            Some(A),
            Body::CustodyBalance(CustodyBalance {
                asset: Asset::Usdt,
                available: i128::try_from(funds.usdt_available).expect("in range"),
                held: 0,
                reserved: funds.usdt_reserved,
                book: true,
            })
        )],
        "a format-2 balance, with held and a signed available"
    );
    upgraded
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let again = w.start_format_2("c", G3).await;
    assert_eq!(again.engine().funds(A), funds, "the balances replay");
}

#[tokio::test]
async fn a_format_2_writer_on_an_empty_journal_launches_at_format_2() {
    let w = world().await;
    let writer = w.start_format_2("a", G1).await;
    let records = writer.records().await.expect("records");
    assert_eq!(records.len(), 2);
    assert!(matches!(
        records[0].body,
        Body::Launch {
            rule_version: 2,
            custody: Some(_)
        }
    ));
    assert!(matches!(records[1].body, Body::BookListed));
    assert!(records.iter().all(|r| r.format == RecordFormat::Two));
    assert!(
        !records
            .iter()
            .any(|r| matches!(r.body, Body::FormatUpgrade { .. })),
        "a format-2 launch needs no upgrade"
    );
    assert!(
        !alone(&transactions(&w).await, 1),
        "the launch and its listing commit together, so the check can tell"
    );
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let again = w.start_format_2("b", G2).await;
    assert_eq!(
        again.records().await.expect("records"),
        records,
        "a format-2 journal replays and is not upgraded"
    );
    again
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let db = JournalDb::connect(&w.writer_url, "c", LEASE)
        .await
        .expect("the lease is free");
    Writer::start_from_launch(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0 + 200_000_000),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a format-2 launch replays from the launch");
}

async fn transactions(w: &World) -> Vec<(i64, String)> {
    let client = connect(&w.writer_url).await;
    client
        .query(
            "SELECT seq, xmin::text FROM public.journal ORDER BY seq",
            &[],
        )
        .await
        .expect("the journal's rows")
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect()
}

fn alone(rows: &[(i64, String)], seq: u64) -> bool {
    let seq = i64::try_from(seq).expect("a seq");
    let Some((_, mine)) = rows.iter().find(|(s, _)| *s == seq) else {
        return false;
    };
    rows.iter().filter(|(_, x)| x == mine).count() == 1
}

#[tokio::test]
async fn a_format_2_writer_restored_from_a_snapshot_upgrades_after_it() {
    let w = world().await;
    let (writer, at) = snapshot_after_a_session(&w).await;
    let before = writer.records().await.expect("records");
    let tail = before.last().expect("a tail").clone();
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let upgraded = w.start_format_2("b", G2).await;
    assert_eq!(
        upgraded.restored_from(),
        Some(at),
        "restored from the snapshot"
    );
    let after = upgraded.records().await.expect("records");
    assert_eq!(after.len(), before.len() + 1);
    let upgrade = after.last().expect("the upgrade");
    let Body::FormatUpgrade { parent, .. } = &upgrade.body else {
        panic!("not an upgrade: {:?}", upgrade.body)
    };
    assert_eq!(
        *parent,
        Checkpoint::new(tail.position, tail.hash().expect("a hash"))
    );
    assert!(
        alone(&transactions(&w).await, upgrade.position.seq()),
        "the upgrade commits in a transaction of its own"
    );
    upgraded
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let again = w.start_format_2("c", G3).await;
    assert_eq!(
        again.restored_from(),
        Some(at),
        "restored from the same snapshot"
    );
    assert_eq!(
        again.records().await.expect("records"),
        after,
        "the upgrade after the snapshot replays, and nothing more is written"
    );
}

#[tokio::test]
async fn an_upgrade_between_a_seal_and_its_outcome_replays_and_the_outcome_names_the_seal() {
    let w = world().await;
    let mut crashed = w.start("a").await;
    for account in [A, B] {
        handle(&mut crashed, Request::OpenAccount(account)).await;
        handle(&mut crashed, Request::Faucet(account, 0)).await;
    }
    accepted(&mut crashed, place(A, 1, Side::Buy, 10_000_000, 5)).await;
    accepted(&mut crashed, place(B, 1, Side::Sell, 10_000_000, 5)).await;
    let batch = crashed
        .seal(
            UtcMicros::new(T0 + 60_000_000),
            UtcMicros::new(T0 + 60_000_100),
            REF,
        )
        .await
        .expect("seal, then the writer dies before the outcome");
    drop(crashed);
    advance_lease_clock(&w.admin_url, LEASE).await;
    let upgraded = w.start_format_2("b", G2).await;
    let records = upgraded.records().await.expect("records");
    let at = records
        .iter()
        .position(|r| matches!(r.body, Body::FormatUpgrade { .. }))
        .expect("an upgrade");
    assert_eq!(
        records[at - 1].position,
        batch,
        "the upgrade follows the seal"
    );
    assert!(
        alone(&transactions(&w).await, records[at].position.seq()),
        "the upgrade commits alone, before the restored batch's outcome"
    );
    let Body::Outcome { batch: named, .. } = &records[at + 1].body else {
        panic!(
            "the outcome follows the upgrade: {:?}",
            records[at + 1].body
        )
    };
    assert_eq!(
        *named, batch,
        "the outcome names the seal across the generation change"
    );
    assert_eq!(records[at + 1].position.generation(), G2);
    assert_eq!(upgraded.engine().funds(A).btc_available, 10_050_000);
    upgraded
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let db = JournalDb::connect(&w.writer_url, "c", LEASE)
        .await
        .expect("the lease is free");
    let replayed = Writer::start_from_launch(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0 + 200_000_000),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("the journal replays from its launch through the upgrade");
    assert_eq!(replayed.engine().funds(A).btc_available, 10_050_000);
}

const OPERATOR_SECRETS: [&str; 2] = [
    "14fccbaaa7255c078b5b5e2f9a5ec60c07203b626d43ca0f45b981142b9b00d8",
    "490f5dbe7691ae36109623d12506fbbd4582b1603ac948d012cd15dbac16104d",
];

fn signing_key(secret: &str) -> SigningKey {
    let bytes: Vec<u8> = (0..secret.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&secret[i..i + 2], 16).expect("hex"))
        .collect();
    SigningKey::from_bytes(&bytes.try_into().expect("32 bytes"))
}

fn operators() -> [SigningKey; 2] {
    let mut keys = OPERATOR_SECRETS.map(signing_key);
    keys.sort_by_key(|k| k.verifying_key().to_bytes());
    keys
}

fn operator_key(key: &SigningKey) -> OperatorKey {
    OperatorKey::from_bytes(key.verifying_key().to_bytes())
}

fn signature_hex(signature: [u8; 64]) -> String {
    use std::fmt::Write;
    signature.iter().fold(String::new(), |mut out, byte| {
        write!(&mut out, "{byte:02x}").expect("hex");
        out
    })
}

/// The flag record's event, signed by the operators over the mainnet message bound to `launch`
/// and `generation`; a service pause and a funding stop carry no signature.
fn flag_event(
    kind: PilotKind,
    launch: fbx_journal::RecordHash,
    generation: Generation,
) -> CustodyEvent {
    let unsigned = CustodyEvent::Pilot(Box::new(PilotEvent::Kind(kind.clone())));
    let operators = match &kind {
        PilotKind::RailResumed { .. } | PilotKind::RailClosing { .. } => {
            let message = unsigned
                .mainnet_signed_message(launch, generation)
                .expect("a signed mainnet kind");
            let mut signatures: Vec<PilotSignature> = operators()
                .iter()
                .map(|key| PilotSignature {
                    operator: operator_key(key).to_string(),
                    signature: signature_hex(key.sign(&message).to_bytes()),
                })
                .collect();
            signatures.sort_by(|a, b| a.operator.cmp(&b.operator));
            signatures
        }
        _ => Vec::new(),
    };
    let pilot = match kind {
        PilotKind::RailPaused {
            cause, nonce, rail, ..
        } => PilotKind::RailPaused {
            cause,
            nonce,
            operators,
            rail,
        },
        PilotKind::RailResumed { nonce, rail, .. } => PilotKind::RailResumed {
            nonce,
            operators,
            rail,
        },
        PilotKind::RailClosing { nonce, rail, .. } => PilotKind::RailClosing {
            nonce,
            operators,
            rail,
        },
        other => other,
    };
    CustodyEvent::Pilot(Box::new(PilotEvent::Kind(pilot)))
}

fn signed_custody(rails: Vec<Rail>) -> Custody {
    let [a, b] = operators();
    Custody::new(rails, [operator_key(&a), operator_key(&b)]).expect("custody terms")
}

fn regtest() -> Vec<Rail> {
    vec![Rail {
        id: "BTC/bitcoin-regtest".to_owned(),
        minimum: 10_000,
        token: None,
    }]
}

fn signed_by(
    keys: &[SigningKey; 2],
    asset: Asset,
    amount: i128,
    reason: AdjustReason,
    nonce: u128,
) -> CustodyEvent {
    let unsigned = CustodyEvent::HouseAdjusted {
        asset,
        amount,
        reason,
        nonce,
        evidence: "the house's test funds".to_owned(),
        operators: [OperatorSignature {
            operator: OperatorKey::from_bytes([0; 32]),
            signature: [0; 64],
        }; 2],
    };
    let message = unsigned.signed_message().expect("a house_adjusted");
    let mut signatures = keys.each_ref().map(|k| OperatorSignature {
        operator: operator_key(k),
        signature: k.sign(&message).to_bytes(),
    });
    signatures.sort_by_key(|s| s.operator);
    let CustodyEvent::HouseAdjusted {
        asset,
        amount,
        reason,
        nonce,
        evidence,
        ..
    } = unsigned
    else {
        unreachable!("built above")
    };
    CustodyEvent::HouseAdjusted {
        asset,
        amount,
        reason,
        nonce,
        evidence,
        operators: signatures,
    }
}

fn adjustment(asset: Asset, amount: i128, reason: AdjustReason, nonce: u128) -> CustodyEvent {
    signed_by(&operators(), asset, amount, reason, nonce)
}

async fn adjust(w: &mut Writer, event: CustodyEvent) -> Result<Position, WriterError> {
    w.adjust_house(event, UtcMicros::new(T0 + 1_000)).await
}

fn btc_faucet() -> i128 {
    i128::from(BTC_FAUCET_SATS)
}

fn usdt_faucet() -> i128 {
    i128::try_from(USDT_FAUCET_MICROS).expect("in range")
}

impl World {
    async fn start_format_2_with(
        &self,
        holder: &str,
        custody: Custody,
    ) -> Result<Writer, WriterError> {
        self.start_format_2_leased(holder, custody, LEASE).await
    }

    async fn start_format_2_leased(
        &self,
        holder: &str,
        custody: Custody,
        lease: Duration,
    ) -> Result<Writer, WriterError> {
        let db = JournalDb::connect(&self.writer_url, holder, lease)
            .await
            .expect("the lease is free");
        Writer::start_format_2_stamped(
            db,
            self.store.clone(),
            G2,
            UtcMicros::new(T0 + 100_000_000),
            TEST_CLOCK_ERROR_NS,
            custody,
            || Some((UtcMicros::new(T0 + 100_000_000), TEST_CLOCK_ERROR_NS)),
        )
        .await
    }
}

fn house(asset: Asset) -> AccountId {
    ledger_id(Ledger::House, asset)
}

fn house_balance(asset: Asset, available: i128) -> Body {
    Body::CustodyBalance(CustodyBalance {
        asset,
        available,
        held: 0,
        reserved: 0,
        book: false,
    })
}

fn new_records(all: &[Record], from: usize) -> Vec<(Option<AccountId>, Body)> {
    all[from..]
        .iter()
        .map(|r| (r.account, r.body.clone()))
        .collect()
}

#[tokio::test]
async fn under_format_2_the_faucet_draws_on_the_house_and_an_empty_house_answers_faucet_empty() {
    let w = world().await;
    let mut writer = w
        .start_format_2_with("a", signed_custody(vec![]))
        .await
        .expect("a format-2 launch with no rails");
    handle(&mut writer, Request::OpenAccount(A)).await;
    let before = writer.records().await.expect("records").len();
    assert_eq!(
        handle(&mut writer, Request::Faucet(A, 0)).await,
        Reply::Rejected(Reject::FaucetEmpty)
    );
    assert_eq!(
        writer.records().await.expect("records").len(),
        before,
        "an empty house writes nothing"
    );
    for (asset, amount, nonce) in [
        (Asset::Btc, btc_faucet(), 1),
        (Asset::Usdt, usdt_faucet(), 2),
    ] {
        let at = writer.records().await.expect("records").len();
        adjust(
            &mut writer,
            adjustment(asset, amount, AdjustReason::Seed, nonce),
        )
        .await
        .expect("a seed in a journal with no rails");
        let records = writer.records().await.expect("records");
        let written = new_records(&records, at);
        assert_eq!(written.len(), 2, "the adjustment and the house's balance");
        assert!(matches!(
            &written[0],
            (account, Body::Custody(CustodyEvent::HouseAdjusted { .. })) if *account == Some(house(asset))
        ));
        assert_eq!(
            written[1],
            (Some(house(asset)), house_balance(asset, amount))
        );
    }
    let at = writer.records().await.expect("records").len();
    assert_eq!(
        handle(&mut writer, Request::Faucet(A, 0)).await,
        Reply::Done
    );
    let records = writer.records().await.expect("records");
    let written = new_records(&records, at);
    assert_eq!(
        written.len(),
        5,
        "the credit, two user balances, two house balances"
    );
    assert!(matches!(written[0], (Some(A), Body::FaucetCredit { .. })));
    assert_eq!(
        written[3],
        (Some(house(Asset::Btc)), house_balance(Asset::Btc, 0))
    );
    assert_eq!(
        written[4],
        (Some(house(Asset::Usdt)), house_balance(Asset::Usdt, 0))
    );
    handle(&mut writer, Request::OpenAccount(B)).await;
    assert_eq!(
        handle(&mut writer, Request::Faucet(B, 0)).await,
        Reply::Rejected(Reject::FaucetEmpty),
        "the house is down by exactly the first claim"
    );
    let funds = writer.engine().funds(A);
    let count = writer.records().await.expect("records").len();
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let again = w
        .start_format_2_with("b", signed_custody(vec![]))
        .await
        .expect("the journal replays");
    assert_eq!(again.engine().funds(A), funds);
    assert_eq!(again.records().await.expect("records").len(), count);
}

fn faucet_terms(rails: Vec<Rail>, assets: Vec<Asset>) -> Custody {
    signed_custody(rails)
        .with_faucet_assets(assets)
        .expect("a faucet list")
}

fn usdt_claim() -> Body {
    Body::FaucetCredit {
        day: 0,
        credits: vec![Credit {
            asset: Asset::Usdt,
            amount: u64::try_from(USDT_FAUCET_MICROS).expect("fits"),
        }],
    }
}

async fn usdt_only_claim(writer: &mut Writer, account: AccountId) {
    let at = writer.records().await.expect("records").len();
    assert_eq!(
        handle(writer, Request::Faucet(account, 0)).await,
        Reply::Done,
        "the BTC house is empty and not needed"
    );
    let records = writer.records().await.expect("records");
    assert_eq!(
        new_records(&records, at),
        vec![
            (Some(account), usdt_claim()),
            (Some(account), house_balance(Asset::Usdt, usdt_faucet())),
            (Some(house(Asset::Usdt)), house_balance(Asset::Usdt, 0)),
        ],
        "the credit, the claimant's USDT and the USDT house; no BTC record"
    );
    assert_eq!(
        writer.engine().funds(account),
        Funds {
            usdt_available: USDT_FAUCET_MICROS,
            ..Funds::default()
        }
    );
}

#[tokio::test]
async fn a_faucet_listing_usdt_pays_usdt_only_and_never_needs_the_btc_house() {
    let w = world().await;
    let terms = || faucet_terms(regtest(), vec![Asset::Usdt]);
    let mut writer = w
        .start_format_2_with("a", terms())
        .await
        .expect("a format-2 launch whose faucet lists USDT");
    handle(&mut writer, Request::OpenAccount(A)).await;
    let before = writer.records().await.expect("records").len();
    assert_eq!(
        handle(&mut writer, Request::Faucet(A, 0)).await,
        Reply::Rejected(Reject::FaucetEmpty),
        "the USDT house is empty"
    );
    assert_eq!(writer.records().await.expect("records").len(), before);
    adjust(
        &mut writer,
        adjustment(Asset::Usdt, usdt_faucet(), AdjustReason::Gain, 1),
    )
    .await
    .expect("a USDT gain");
    usdt_only_claim(&mut writer, A).await;
    adjust(
        &mut writer,
        adjustment(Asset::Usdt, usdt_faucet(), AdjustReason::Gain, 2),
    )
    .await
    .expect("a USDT gain");
    assert_eq!(
        handle(&mut writer, Request::Faucet(A, 0)).await,
        Reply::Rejected(Reject::FaucetUsed),
        "once per account per UTC day"
    );
    handle(&mut writer, Request::OpenAccount(B)).await;
    usdt_only_claim(&mut writer, B).await;
    let funds = (writer.engine().funds(A), writer.engine().funds(B));
    let count = writer.records().await.expect("records").len();
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut replayed = w
        .start_format_2_with("b", terms())
        .await
        .expect("the journal replays from its launch");
    assert_eq!(
        (replayed.engine().funds(A), replayed.engine().funds(B)),
        funds
    );
    assert_eq!(replayed.records().await.expect("records").len(), count);
    let at = replayed.snapshot(SNAP).await.expect("a snapshot");
    replayed
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut restored = w
        .start_format_2_with("c", terms())
        .await
        .expect("the journal restores from its snapshot");
    assert_eq!(restored.restored_from(), Some(at));
    assert_eq!(
        (restored.engine().funds(A), restored.engine().funds(B)),
        funds
    );
    handle(&mut restored, Request::OpenAccount(C)).await;
    adjust(
        &mut restored,
        adjustment(Asset::Usdt, usdt_faucet(), AdjustReason::Gain, 3),
    )
    .await
    .expect("a USDT gain");
    usdt_only_claim(&mut restored, C).await;
}

#[tokio::test]
async fn a_faucet_listing_no_asset_refuses_every_claim_with_a_typed_reason() {
    let w = world().await;
    let terms = || faucet_terms(vec![], vec![]);
    let mut writer = w
        .start_format_2_with("a", terms())
        .await
        .expect("a format-2 launch whose faucet lists nothing");
    for (asset, amount, nonce) in [
        (Asset::Btc, btc_faucet(), 1),
        (Asset::Usdt, usdt_faucet(), 2),
    ] {
        adjust(
            &mut writer,
            adjustment(asset, amount, AdjustReason::Seed, nonce),
        )
        .await
        .expect("a seed in a journal with no rails");
    }
    handle(&mut writer, Request::OpenAccount(A)).await;
    let before = writer.records().await.expect("records").len();
    let refused = writer
        .handle(Request::Faucet(A, 0), UtcMicros::new(T0 + 1_000), REF)
        .await
        .expect_err("the faucet pays nothing");
    assert_eq!(refused.reason(), Some(Reason::FaucetClosed), "{refused}");
    assert_eq!(
        writer.records().await.expect("records").len(),
        before,
        "a refused claim writes nothing"
    );
    assert_eq!(writer.engine().funds(A), Funds::default());
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let again = w
        .start_format_2_with("b", terms())
        .await
        .expect("the journal replays");
    assert_eq!(again.records().await.expect("records").len(), before);
    assert_eq!(again.engine().funds(A), Funds::default());
}

#[tokio::test]
async fn a_house_adjustment_needs_both_operators_on_a_new_nonce_and_a_sign_its_reason_allows() {
    let w = world().await;
    let mut writer = w
        .start_format_2_with("a", signed_custody(regtest()))
        .await
        .expect("a format-2 launch");
    let stranger = signing_key(&"7".repeat(64));
    let [first, _] = operators();
    let tampered = match signed_by(&operators(), Asset::Btc, 5, AdjustReason::Gain, 9) {
        CustodyEvent::HouseAdjusted {
            asset,
            amount,
            reason,
            nonce,
            operators,
            ..
        } => CustodyEvent::HouseAdjusted {
            asset,
            amount,
            reason,
            nonce,
            evidence: "changed after signing".to_owned(),
            operators,
        },
        other => panic!("{other:?}"),
    };
    let before = writer.records().await.expect("records").len();
    for (name, request) in [
        (
            "a seed in a journal with rails",
            adjustment(Asset::Btc, 5, AdjustReason::Seed, 1),
        ),
        (
            "a gain below zero",
            adjustment(Asset::Btc, -5, AdjustReason::Gain, 2),
        ),
        (
            "a loss above zero",
            adjustment(Asset::Btc, 5, AdjustReason::Loss, 3),
        ),
        (
            "a key not the generation's",
            signed_by(&[first, stranger], Asset::Btc, 5, AdjustReason::Gain, 4),
        ),
        ("a body changed after signing", tampered),
    ] {
        let refused = adjust(&mut writer, request).await.expect_err(name);
        assert!(refused.is_refused(), "{name}: {refused:?}");
    }
    assert_eq!(
        writer.records().await.expect("records").len(),
        before,
        "a refused adjustment writes nothing"
    );
    adjust(
        &mut writer,
        adjustment(Asset::Btc, 5, AdjustReason::Gain, 6),
    )
    .await
    .expect("the writer runs on after a refusal");
    let reused = adjust(
        &mut writer,
        adjustment(Asset::Btc, 7, AdjustReason::Gain, 6),
    )
    .await
    .expect_err("a nonce used before");
    assert!(reused.is_refused(), "{reused:?}");
    adjust(
        &mut writer,
        adjustment(Asset::Btc, -5, AdjustReason::Loss, 7),
    )
    .await
    .expect("a loss");
    let records = writer.records().await.expect("records");
    assert_eq!(
        records.last().map(|r| (r.account, r.body.clone())),
        Some((Some(house(Asset::Btc)), house_balance(Asset::Btc, 0)))
    );
    let count = records.len();
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let again = w
        .start_format_2_with("b", signed_custody(regtest()))
        .await
        .expect("the adjustments replay");
    assert_eq!(again.records().await.expect("records").len(), count);
}

#[tokio::test]
async fn after_the_upgrade_the_house_starts_empty_and_format_1_money_is_the_baseline() {
    let w = world().await;
    let mut first = w.start("a").await;
    handle(&mut first, Request::OpenAccount(A)).await;
    handle(&mut first, Request::Faucet(A, 0)).await;
    accepted(&mut first, place(A, 1, Side::Buy, 10_000_000, 2)).await;
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut upgraded = w
        .start_format_2_with("b", signed_custody(regtest()))
        .await
        .expect("the upgrade");
    handle(&mut upgraded, Request::OpenAccount(B)).await;
    assert_eq!(
        handle(&mut upgraded, Request::Faucet(B, 0)).await,
        Reply::Rejected(Reject::FaucetEmpty),
        "format 1's faucet money is not the house's"
    );
    for (asset, amount, nonce) in [
        (Asset::Btc, btc_faucet(), 1),
        (Asset::Usdt, usdt_faucet(), 2),
    ] {
        adjust(
            &mut upgraded,
            adjustment(asset, amount, AdjustReason::Gain, nonce),
        )
        .await
        .expect("a gain");
    }
    assert_eq!(
        handle(&mut upgraded, Request::Faucet(B, 0)).await,
        Reply::Done
    );
    accepted(&mut upgraded, place(B, 1, Side::Sell, 10_000_000, 1)).await;
    let funds = (upgraded.engine().funds(A), upgraded.engine().funds(B));
    upgraded
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let again = w
        .start_format_2_with("c", signed_custody(regtest()))
        .await
        .expect("the upgraded journal replays, conserving every asset");
    assert_eq!((again.engine().funds(A), again.engine().funds(B)), funds);
}

#[tokio::test]
async fn the_upgrade_is_refused_while_an_account_holds_a_ledger_id() {
    let w = world().await;
    let mut first = w.start("a").await;
    let ledger = ledger_id(Ledger::House, Asset::Btc);
    handle(&mut first, Request::OpenAccount(ledger)).await;
    let before = first.records().await.expect("records").len();
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    assert!(
        w.start_format_2_with("b", signed_custody(regtest()))
            .await
            .is_err(),
        "no upgrade while a format-1 account holds a ledger id"
    );
    advance_lease_clock(&w.admin_url, LEASE).await;
    let again = w.start("c").await;
    assert_eq!(
        again.records().await.expect("records").len(),
        before,
        "nothing was written"
    );
}

const BTC_RAIL: &str = "BTC/bitcoin-regtest";
const USDT_RAIL: &str = "USDT/ethereum-anvil";
const ETH_RAIL: &str = "ETH/ethereum-anvil";
const USDT_TOKEN: &str = "0x5FbDB2315678afecb367f032d93F642f64180aa3";
const FOREIGN_TOKEN: &str = "0xe7f1725E7734CE288F8367e1Bb143E90bb3F0512";
const ADDRESS_A: &str = "bcrt1qdepositaddressforaccountaaaaaaaaaa";
const ADDRESS_B: &str = "bcrt1qdepositaddressforaccountbbbbbbbbbb";
const HOUSE_BTC: &str = "bcrt1qhouseaddressforbitcoinregtestxxxxx";
const NOBODY: &str = "bcrt1qaddressboundtonoaccountatallxxxxxx";

fn deposit_rails() -> Vec<Rail> {
    let mut rails = regtest();
    rails.push(Rail {
        id: ETH_RAIL.to_owned(),
        minimum: 0,
        token: None,
    });
    rails.push(Rail {
        id: USDT_RAIL.to_owned(),
        minimum: 1_000_000,
        token: Some(USDT_TOKEN.to_owned()),
    });
    rails
}

fn transfer(to: &str, amount: u128, txid: u8, token: Option<&str>, network: &str) -> Identity {
    Identity {
        amount: amount.into(),
        k: 0,
        network: network.to_owned(),
        to: to.to_owned(),
        token: token.map(str::to_owned),
        txid: [txid; 32],
    }
}

fn btc(to: &str, amount: u128, txid: u8) -> Identity {
    transfer(to, amount, txid, None, "bitcoin-regtest")
}

fn block(height: u64) -> Block {
    Block {
        hash: [u8::try_from(height % 256).expect("a byte"); 32],
        height,
    }
}

async fn credit(
    w: &mut Writer,
    rail: &str,
    identity: Identity,
    at: Block,
) -> Result<Position, WriterError> {
    w.credit(rail, identity, at, UtcMicros::new(T0 + 2_000))
        .await
}

fn ledger_balance(ledger: Ledger, asset: Asset, available: i128) -> (Option<AccountId>, Body) {
    (
        Some(ledger_id(ledger, asset)),
        house_balance(asset, available),
    )
}

async fn deposit_writer(w: &World, accounts: &[AccountId]) -> Writer {
    let mut writer = w
        .start_format_2_with("a", signed_custody(deposit_rails()))
        .await
        .expect("a format-2 launch");
    for account in accounts {
        handle(&mut writer, Request::OpenAccount(*account)).await;
    }
    writer
}

async fn bound_writer(w: &World) -> Writer {
    let mut writer = deposit_writer(w, &[A]).await;
    let now = UtcMicros::new(T0 + 2_000);
    writer.request_address(A, BTC_RAIL).expect("asked");
    writer
        .address(A, BTC_RAIL, ADDRESS_A.to_owned(), now)
        .await
        .expect("bound");
    writer
        .house_address(BTC_RAIL, HOUSE_BTC.to_owned(), now)
        .await
        .expect("a house address");
    writer
}

async fn restarted(w: &World, writer: Writer) -> Writer {
    let count = writer.records().await.expect("records").len();
    let funds = writer.engine().funds(A);
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let again = w
        .start_format_2_with("b", signed_custody(deposit_rails()))
        .await
        .expect("the journal replays, conserving every asset");
    assert_eq!(again.records().await.expect("records").len(), count);
    assert_eq!(again.engine().funds(A), funds);
    again
}

#[tokio::test]
async fn a_deposit_address_is_queued_once_bound_once_and_its_repeat_answers_the_first() {
    let w = world().await;
    let mut writer = deposit_writer(&w, &[A, B]).await;
    let now = UtcMicros::new(T0 + 2_000);
    for _ in 0..2 {
        assert_eq!(
            writer.request_address(A, BTC_RAIL).expect("asked"),
            AddressAsk::Queued
        );
    }
    assert_eq!(writer.address_requests(BTC_RAIL), vec![A], "queued once");
    writer
        .request_address(A, "ETH/ethereum-anvil")
        .expect_err("a gas asset's rail has no deposit address");
    writer
        .request_address(AccountId::new(99), BTC_RAIL)
        .expect_err("no such account");
    let before = writer.records().await.expect("records").len();
    let bound = writer
        .address(A, BTC_RAIL, ADDRESS_A.to_owned(), now)
        .await
        .expect("the queued account's address");
    let records = writer.records().await.expect("records");
    assert_eq!(
        new_records(&records, before),
        vec![(
            Some(A),
            Body::Custody(CustodyEvent::DepositAddress {
                rail: BTC_RAIL.to_owned(),
                address: ADDRESS_A.to_owned(),
            })
        )],
        "one deposit_address, and no balance"
    );
    assert!(
        writer.address_requests(BTC_RAIL).is_empty(),
        "the queue entry is gone"
    );
    assert_eq!(
        writer
            .request_address(A, BTC_RAIL)
            .expect("asked once bound"),
        AddressAsk::Bound(ADDRESS_A.to_owned())
    );
    assert_eq!(
        writer
            .address(A, BTC_RAIL, ADDRESS_A.to_owned(), now)
            .await
            .expect("a repeat"),
        bound,
        "a repeat answers the first record"
    );
    for (name, refused) in [
        (
            "a second address for (account, rail)",
            writer.address(A, BTC_RAIL, ADDRESS_B.to_owned(), now).await,
        ),
        (
            "an account not queued",
            writer.address(B, BTC_RAIL, ADDRESS_B.to_owned(), now).await,
        ),
    ] {
        assert!(refused.expect_err(name).is_refused(), "{name}");
    }
    let mut again = restarted(&w, writer).await;
    assert_eq!(
        again
            .request_address(A, BTC_RAIL)
            .expect("asked after the restart"),
        AddressAsk::Bound(ADDRESS_A.to_owned())
    );
    assert!(
        again.address_requests(BTC_RAIL).is_empty(),
        "the queue is not journaled"
    );
}

#[tokio::test]
async fn a_deposit_address_is_never_a_house_address_or_another_accounts() {
    let w = world().await;
    let mut writer = bound_writer(&w).await;
    handle(&mut writer, Request::OpenAccount(B)).await;
    let now = UtcMicros::new(T0 + 2_000);
    assert_eq!(
        writer.request_address(B, BTC_RAIL).expect("asked"),
        AddressAsk::Queued
    );
    for (name, address) in [
        ("a house address on the same network", HOUSE_BTC),
        ("an address another account holds", ADDRESS_A),
    ] {
        let refused = writer
            .address(B, BTC_RAIL, address.to_owned(), now)
            .await
            .expect_err(name);
        assert!(refused.is_refused(), "{name}: {refused:?}");
    }
    writer
        .address(B, BTC_RAIL, ADDRESS_B.to_owned(), now)
        .await
        .expect("B's own address");
    restarted(&w, writer).await;
}

#[tokio::test]
async fn a_transfer_is_credited_held_in_suspense_or_counted_as_the_houses_by_where_it_went() {
    let w = world().await;
    let mut writer = bound_writer(&w).await;
    let cases = [
        (btc(ADDRESS_A, 50_000, 1), "deposit_credited"),
        (btc(ADDRESS_A, 9_999, 2), "deposit_suspense below_minimum"),
        (
            btc(NOBODY, 70_000, 3),
            "deposit_suspense unassigned_address",
        ),
        (btc(HOUSE_BTC, 2_000_000, 4), "house_funded"),
    ];
    let mut written = Vec::new();
    for (identity, name) in cases {
        let at = writer.records().await.expect("records").len();
        credit(&mut writer, BTC_RAIL, identity.clone(), block(201))
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let records = writer.records().await.expect("records");
        written.push(new_records(&records, at));
    }
    assert_eq!(
        written[0],
        vec![
            (
                Some(A),
                Body::Custody(CustodyEvent::DepositCredited {
                    rail: BTC_RAIL.to_owned(),
                    block: block(201),
                    identity: btc(ADDRESS_A, 50_000, 1),
                    occurrence: 1,
                })
            ),
            (
                Some(A),
                Body::CustodyBalance(CustodyBalance {
                    asset: Asset::Btc,
                    available: 50_000,
                    held: 0,
                    reserved: 0,
                    book: false,
                })
            ),
        ],
        "a credit to a bound address, part lots and all"
    );
    assert!(matches!(
        &written[1][0],
        (account, Body::Custody(CustodyEvent::DepositSuspense { reason: SuspenseReason::BelowMinimum, asset: Asset::Btc, .. }))
            if *account == Some(ledger_id(Ledger::Suspense, Asset::Btc))
    ));
    assert_eq!(
        written[1][1],
        ledger_balance(Ledger::Suspense, Asset::Btc, 9_999)
    );
    assert!(matches!(
        &written[2][0],
        (
            _,
            Body::Custody(CustodyEvent::DepositSuspense {
                reason: SuspenseReason::UnassignedAddress,
                ..
            })
        )
    ));
    assert_eq!(
        written[2][1],
        ledger_balance(Ledger::Suspense, Asset::Btc, 79_999)
    );
    assert!(matches!(
        &written[3][0],
        (account, Body::Custody(CustodyEvent::HouseFunded { asset: Asset::Btc, .. }))
            if *account == Some(ledger_id(Ledger::House, Asset::Btc))
    ));
    assert_eq!(
        written[3][1],
        ledger_balance(Ledger::House, Asset::Btc, 2_000_000)
    );
    assert_eq!(writer.engine().funds(A).btc_available, 50_000);
    restarted(&w, writer).await;
}

#[tokio::test]
async fn a_foreign_token_moves_no_money_and_a_repeat_answers_the_first_record() {
    let w = world().await;
    let mut writer = bound_writer(&w).await;
    let first = credit(&mut writer, BTC_RAIL, btc(ADDRESS_A, 50_000, 1), block(201))
        .await
        .expect("a credit");
    let at = writer.records().await.expect("records").len();
    credit(
        &mut writer,
        USDT_RAIL,
        transfer(
            "0x70997970C51812dc3A010C7d01b50e0d17dc79C8",
            5_000_000,
            5,
            Some(FOREIGN_TOKEN),
            "ethereum-anvil",
        ),
        block(202),
    )
    .await
    .expect("a token that is none of ours");
    let records = writer.records().await.expect("records");
    let foreign = new_records(&records, at);
    assert_eq!(foreign.len(), 1, "a foreign entry moves no money");
    assert!(matches!(
        &foreign[0],
        (None, Body::Custody(CustodyEvent::ForeignReceived { .. }))
    ));
    let repeat = writer.records().await.expect("records").len();
    assert_eq!(
        credit(&mut writer, BTC_RAIL, btc(ADDRESS_A, 50_000, 1), block(201))
            .await
            .expect("a repeat"),
        first,
        "a repeat answers the first record"
    );
    assert_eq!(
        writer.records().await.expect("records").len(),
        repeat,
        "a repeat writes nothing"
    );
    for (name, identity, at) in [
        (
            "the same transfer in another block while its first is live",
            btc(ADDRESS_A, 50_000, 1),
            block(205),
        ),
        (
            "an identity whose network is not the rail's",
            transfer(ADDRESS_A, 50_000, 6, None, "bitcoin-testnet4"),
            block(206),
        ),
    ] {
        let refused = credit(&mut writer, BTC_RAIL, identity, at)
            .await
            .expect_err(name);
        assert!(refused.is_refused(), "{name}: {refused:?}");
    }
    restarted(&w, writer).await;
}

const USDT_CEILING: u128 = 1_000_000_000_000_000_000;
const BTC_CEILING: u128 = 2_100_000_000_000_000;

async fn kind_of_last(w: &Writer) -> String {
    let line = w
        .records()
        .await
        .expect("records")
        .last()
        .expect("a record")
        .to_line()
        .expect("a line");
    let v: serde_json::Value = serde_json::from_str(&line).expect("json");
    format!(
        "{} {}",
        v["kind"].as_str().expect("a kind"),
        v["body"]["reason"].as_str().unwrap_or("")
    )
}

#[tokio::test]
async fn a_transfer_above_its_ceiling_is_quarantined_moving_no_money_and_one_at_it_is_credited() {
    let w = world().await;
    let mut writer = bound_writer(&w).await;
    let now = UtcMicros::new(T0 + 2_000);
    let address = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8";
    writer.request_address(A, USDT_RAIL).expect("asked");
    writer
        .address(A, USDT_RAIL, address.to_owned(), now)
        .await
        .expect("bound");
    let usdt = |amount, txid| transfer(address, amount, txid, Some(USDT_TOKEN), "ethereum-anvil");
    let cases = [
        (USDT_RAIL, usdt(USDT_CEILING + 1, 7), "a credit"),
        (BTC_RAIL, btc(ADDRESS_A, BTC_CEILING + 1, 8), "a BTC credit"),
        (
            BTC_RAIL,
            btc(NOBODY, BTC_CEILING + 1, 9),
            "a suspense entry",
        ),
        (
            BTC_RAIL,
            btc(HOUSE_BTC, BTC_CEILING + 1, 10),
            "house funding",
        ),
    ];
    let mut first = Vec::new();
    for (rail, identity, name) in cases.clone() {
        let before = writer.records().await.expect("records").len();
        let funds = writer.engine().funds(A);
        let at = credit(&mut writer, rail, identity, block(210))
            .await
            .unwrap_or_else(|e| panic!("{name} above its ceiling: {e:?}"));
        assert_eq!(
            kind_of_last(&writer).await,
            "deposit_quarantined over_ceiling",
            "{name}"
        );
        assert_eq!(
            writer.records().await.expect("records").len(),
            before + 1,
            "{name}: the quarantine alone, no balance"
        );
        assert_eq!(writer.engine().funds(A), funds, "{name}: no money moved");
        first.push(at);
    }
    credit(&mut writer, USDT_RAIL, usdt(USDT_CEILING, 11), block(211))
        .await
        .expect("a credit at the ceiling");
    assert_eq!(writer.engine().funds(A).usdt_available, USDT_CEILING);
    let mut writer = restarted(&w, writer).await;
    for ((rail, identity, name), at) in cases.into_iter().zip(first) {
        let again = credit(&mut writer, rail, identity, block(210))
            .await
            .unwrap_or_else(|e| panic!("{name} repeated: {e:?}"));
        assert_eq!(again, at, "{name}: a repeat answers the first record");
    }
}

#[tokio::test]
async fn an_adjustment_above_its_ceiling_is_refused_and_one_at_it_is_taken() {
    let w = world().await;
    let mut writer = bound_writer(&w).await;
    let ceiling = i128::try_from(USDT_CEILING).expect("small");
    let before = writer.records().await.expect("records").len();
    for (amount, reason, nonce) in [
        (-(ceiling + 1), AdjustReason::Loss, 51),
        (ceiling + 1, AdjustReason::Gain, 52),
    ] {
        let refused = adjust(&mut writer, adjustment(Asset::Usdt, amount, reason, nonce))
            .await
            .expect_err("an adjustment above the ceiling");
        assert!(refused.is_refused(), "{refused:?}");
    }
    assert_eq!(
        writer.records().await.expect("records").len(),
        before,
        "nothing written"
    );
    adjust(
        &mut writer,
        adjustment(Asset::Usdt, -ceiling, AdjustReason::Loss, 53),
    )
    .await
    .expect("a loss at the ceiling");
    restarted(&w, writer).await;
}

#[tokio::test]
async fn amounts_past_2_64_are_credited_journaled_and_replayed() {
    let w = world().await;
    let mut writer = bound_writer(&w).await;
    let now = UtcMicros::new(T0 + 2_000);
    let usdt_address = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8";
    let eth_house = "0x90F79bf6EB2c4f870365E785982E1f101E93b906";
    writer.request_address(A, USDT_RAIL).expect("asked");
    writer
        .address(A, USDT_RAIL, usdt_address.to_owned(), now)
        .await
        .expect("bound");
    writer
        .house_address(ETH_RAIL, eth_house.to_owned(), now)
        .await
        .expect("an ETH house address");
    for txid in 1..=19u8 {
        credit(
            &mut writer,
            USDT_RAIL,
            transfer(
                usdt_address,
                USDT_CEILING,
                txid,
                Some(USDT_TOKEN),
                "ethereum-anvil",
            ),
            block(210),
        )
        .await
        .expect("10^12 USDT");
    }
    let usdt_held = 19 * USDT_CEILING;
    assert!(usdt_held > 1u128 << 64);
    let twenty_eth = 20 * 10u128.pow(18);
    assert!(twenty_eth > 1u128 << 64);
    credit(
        &mut writer,
        ETH_RAIL,
        transfer(eth_house, twenty_eth, 30, None, "ethereum-anvil"),
        block(212),
    )
    .await
    .expect("20 ETH to the house");
    assert_eq!(writer.engine().funds(A).usdt_available, usdt_held);
    let lines: Vec<String> = writer
        .records()
        .await
        .expect("records")
        .iter()
        .map(|r| r.to_line().expect("a line"))
        .collect();
    let house_eth = ledger_id(Ledger::House, Asset::Eth);
    for (account, asset, amount) in [(A, "USDT", usdt_held), (house_eth, "ETH", twenty_eth)] {
        let id = format!("\"account\":\"{:032x}\"", account.get());
        let body = format!("\"asset\":\"{asset}\",\"available\":\"{amount}\"");
        assert!(
            lines.iter().any(|l| l.contains(&id) && l.contains(&body)),
            "{asset} balance of {amount}"
        );
    }
    restarted(&w, writer).await;
}

#[tokio::test]
async fn a_foreign_token_claiming_10_24_units_is_journaled_as_foreign_and_replays() {
    let w = world().await;
    let mut writer = bound_writer(&w).await;
    let now = UtcMicros::new(T0 + 2_000);
    let address = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8";
    writer.request_address(A, USDT_RAIL).expect("asked");
    writer
        .address(A, USDT_RAIL, address.to_owned(), now)
        .await
        .expect("bound");
    let spam = "0x1111111111111111111111111111111111111111";
    credit(
        &mut writer,
        USDT_RAIL,
        transfer(address, 10u128.pow(24), 7, Some(spam), "ethereum-anvil"),
        block(210),
    )
    .await
    .expect("a foreign token claiming 10^24 units");
    let line = writer
        .records()
        .await
        .expect("records")
        .last()
        .expect("a record")
        .to_line()
        .expect("a line");
    assert!(line.contains("foreign_received"), "{line}");
    assert!(
        line.contains("\"amount\":\"1000000000000000000000000\""),
        "{line}"
    );
    restarted(&w, writer).await;
}

async fn remove(
    w: &mut Writer,
    identity: &Identity,
    occurrence: u64,
) -> Result<Position, WriterError> {
    w.removed(identity.clone(), occurrence, UtcMicros::new(T0 + 2_000))
        .await
}

async fn lines(w: &Writer) -> Vec<String> {
    w.records()
        .await
        .expect("records")
        .iter()
        .map(|r| r.to_line().expect("a line"))
        .collect()
}

fn last_balance(lines: &[String], account: AccountId, asset: &str) -> (String, String) {
    let id = format!("{:032x}", account.get());
    lines
        .iter()
        .rev()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).expect("json"))
        .find(|v| {
            v["kind"] == "balance" && v["account"] == id.as_str() && v["body"]["asset"] == asset
        })
        .map(|v| {
            (
                v["body"]["available"]
                    .as_str()
                    .expect("available")
                    .to_owned(),
                v["body"]["reserved"].as_str().expect("reserved").to_owned(),
            )
        })
        .expect("a balance")
}

#[tokio::test]
async fn a_removed_credit_is_taken_back_into_debt_and_the_account_is_frozen_until_a_release_pays_it()
 {
    let w = world().await;
    let mut writer = bound_writer(&w).await;
    let deposit = btc(ADDRESS_A, 50_000, 1);
    credit(&mut writer, BTC_RAIL, deposit.clone(), block(210))
        .await
        .expect("a credit");
    let order = accepted(&mut writer, place(A, 1, Side::Sell, 10_000_000, 1)).await;
    remove(&mut writer, &deposit, 1)
        .await
        .expect("the credit's block left the chain");
    assert_eq!(kind_of_last(&writer).await.trim(), "balance");
    let funds = writer.engine().funds(A);
    assert_eq!((funds.btc_available, funds.btc_reserved), (0, 10_000));
    let written = lines(&writer).await;
    assert_eq!(
        last_balance(&written, A, "BTC"),
        ("-10000".to_owned(), "10000".to_owned()),
        "the balance shows the debt"
    );
    let removal = &written[written.len() - 2];
    assert!(
        removal.contains("deposit_removed")
            && removal.contains(&format!("\"account\":\"{:032x}\"", A.get())),
        "the removal names the account the money is taken from: {removal}"
    );
    assert_eq!(
        handle(&mut writer, place(A, 2, Side::Sell, 10_000_000, 1)).await,
        Reply::Rejected(Reject::Frozen),
        "a place is refused while the account owes"
    );
    assert_eq!(
        handle(
            &mut writer,
            Request::Modify {
                account: A,
                order,
                price: Price::new(10_100_000),
                lots: Lots::new(1),
                expected: Lots::new(1),
            }
        )
        .await,
        Reply::Rejected(Reject::Frozen),
        "a modify that changes the price is refused while the account owes"
    );
    assert!(matches!(
        handle(&mut writer, Request::Cancel { account: A, order }).await,
        Reply::Cancelled { .. }
    ));
    let funds = writer.engine().funds(A);
    assert_eq!(
        (funds.btc_available, funds.btc_reserved),
        (0, 0),
        "the release paid the debt"
    );
    assert_eq!(
        last_balance(&lines(&writer).await, A, "BTC"),
        ("0".to_owned(), "0".to_owned()),
        "the release paid the debt"
    );
    assert_eq!(
        handle(&mut writer, place(A, 3, Side::Sell, 10_000_000, 1)).await,
        Reply::Rejected(Reject::Funds),
        "with the debt paid the account is no longer frozen"
    );
    assert_eq!(
        handle(&mut writer, place(A, 2, Side::Sell, 10_000_000, 1)).await,
        Reply::Rejected(Reject::Funds),
        "the refusal at admission was not remembered, so the repeat is judged again"
    );
    credit(&mut writer, BTC_RAIL, deposit.clone(), block(211))
        .await
        .expect("the transfer again, in a new block");
    assert_eq!(writer.engine().funds(A).btc_available, 50_000);
    let lines = lines(&writer).await;
    assert!(
        lines
            .iter()
            .any(|l| l.contains("deposit_credited") && l.contains("\"occurrence\":2")),
        "its second occurrence"
    );
    restarted(&w, writer).await;
}

#[tokio::test]
async fn removing_suspense_house_foreign_and_quarantined_entries_reverses_only_what_each_moved() {
    let w = world().await;
    let mut writer = bound_writer(&w).await;
    let now = UtcMicros::new(T0 + 2_000);
    let usdt_address = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8";
    writer.request_address(A, USDT_RAIL).expect("asked");
    writer
        .address(A, USDT_RAIL, usdt_address.to_owned(), now)
        .await
        .expect("bound");
    let suspense = btc(NOBODY, 70_000, 1);
    let house = btc(HOUSE_BTC, 2_000_000, 2);
    let foreign = transfer(
        usdt_address,
        5_000_000,
        3,
        Some("0x1111111111111111111111111111111111111111"),
        "ethereum-anvil",
    );
    let quarantined = btc(ADDRESS_A, 2_100_000_000_000_001, 4);
    for (rail, identity) in [
        (BTC_RAIL, &suspense),
        (BTC_RAIL, &house),
        (USDT_RAIL, &foreign),
        (BTC_RAIL, &quarantined),
    ] {
        credit(&mut writer, rail, identity.clone(), block(210))
            .await
            .expect("a disposition");
    }
    let funds = writer.engine().funds(A);
    for (identity, name, balance) in [
        (&suspense, "suspense", Some(Ledger::Suspense)),
        (&house, "house funding", Some(Ledger::House)),
        (&foreign, "a foreign entry", None),
        (&quarantined, "a quarantined entry", None),
    ] {
        let before = writer.records().await.expect("records").len();
        remove(&mut writer, identity, 1)
            .await
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let after = writer.records().await.expect("records");
        assert_eq!(
            after.len() - before,
            if balance.is_some() { 2 } else { 1 },
            "{name}: the removal, and a balance only where money moved"
        );
        if let Some(ledger) = balance {
            assert_eq!(
                last_balance(&lines(&writer).await, ledger_id(ledger, Asset::Btc), "BTC").0,
                "0",
                "{name}: the ledger is back to 0"
            );
        }
    }
    assert_eq!(writer.engine().funds(A), funds, "no user money moved");
    restarted(&w, writer).await;
}

#[tokio::test]
async fn a_debt_is_paid_in_part_by_a_cut_and_in_full_by_a_deposit_and_the_freeze_survives_a_restart()
 {
    let w = world().await;
    let mut writer = bound_writer(&w).await;
    let first = btc(ADDRESS_A, 50_000, 1);
    credit(&mut writer, BTC_RAIL, first.clone(), block(210))
        .await
        .expect("a credit");
    let order = accepted(&mut writer, place(A, 1, Side::Sell, 10_000_000, 3)).await;
    remove(&mut writer, &first, 1).await.expect("removed");
    assert_eq!(
        last_balance(&lines(&writer).await, A, "BTC"),
        ("-30000".to_owned(), "30000".to_owned())
    );
    let cut = handle(
        &mut writer,
        Request::Modify {
            account: A,
            order,
            price: Price::new(10_000_000),
            lots: Lots::new(1),
            expected: Lots::new(3),
        },
    )
    .await;
    assert!(
        matches!(cut, Reply::Modified { .. }),
        "a cut passes while the account owes: {cut:?}"
    );
    assert_eq!(
        last_balance(&lines(&writer).await, A, "BTC"),
        ("-10000".to_owned(), "10000".to_owned()),
        "the cut's release paid part of the debt"
    );
    let mut writer = restarted(&w, writer).await;
    assert_eq!(
        handle(&mut writer, place(A, 2, Side::Sell, 10_000_000, 1)).await,
        Reply::Rejected(Reject::Frozen),
        "the replay keeps the freeze"
    );
    credit(&mut writer, BTC_RAIL, btc(ADDRESS_A, 10_000, 2), block(211))
        .await
        .expect("a deposit");
    assert_eq!(
        last_balance(&lines(&writer).await, A, "BTC"),
        ("0".to_owned(), "10000".to_owned()),
        "the deposit paid the rest"
    );
    assert_eq!(
        handle(&mut writer, place(A, 3, Side::Sell, 10_000_000, 1)).await,
        Reply::Rejected(Reject::Funds),
        "paid up, the account is no longer frozen"
    );
    restarted(&w, writer).await;
}

#[tokio::test]
async fn removing_a_zero_amount_suspense_entry_writes_no_balance() {
    let w = world().await;
    let mut writer = bound_writer(&w).await;
    let nothing = btc(NOBODY, 0, 1);
    credit(&mut writer, BTC_RAIL, nothing.clone(), block(210))
        .await
        .expect("a zero transfer to an unassigned address");
    let before = writer.records().await.expect("records").len();
    remove(&mut writer, &nothing, 1).await.expect("removed");
    assert_eq!(
        writer.records().await.expect("records").len(),
        before + 1,
        "the removal alone: no money moved, so no balance"
    );
    restarted(&w, writer).await;
}

#[tokio::test]
async fn a_repeated_removal_answers_the_first_and_writes_nothing() {
    let w = world().await;
    let mut writer = bound_writer(&w).await;
    let deposit = btc(ADDRESS_A, 50_000, 1);
    credit(&mut writer, BTC_RAIL, deposit.clone(), block(210))
        .await
        .expect("a credit");
    let removed = remove(&mut writer, &deposit, 1).await.expect("removed");
    let written = writer.records().await.expect("records").len();
    assert_eq!(
        remove(&mut writer, &deposit, 1).await.expect("a repeat"),
        removed,
        "a repeat answers the first removal"
    );
    assert_eq!(
        writer.records().await.expect("records").len(),
        written,
        "and writes nothing"
    );
    credit(&mut writer, BTC_RAIL, deposit.clone(), block(211))
        .await
        .expect("the transfer again, in a new block");
    assert_eq!(
        remove(&mut writer, &deposit, 1)
            .await
            .expect("a late repeat"),
        removed,
        "a repeat after a later occurrence still answers the first removal"
    );
    let mut writer = restarted(&w, writer).await;
    assert_eq!(
        remove(&mut writer, &deposit, 1)
            .await
            .expect("a repeat after a restart"),
        removed,
        "the replay keeps the removal's position"
    );
}

const ADDRESS_ETH_NOBODY: &str = "0x9965507D1a55bcC2695C58ba16FB37d819B0A4dc";

async fn credit_out(
    w: &mut Writer,
    identity: &Identity,
    occurrence: u64,
    account: AccountId,
) -> Result<Position, WriterError> {
    let [operator, _] = operators();
    w.suspense_credited(
        identity.clone(),
        occurrence,
        account,
        operator_key(&operator),
        "the sender proved the transfer was theirs".to_owned(),
        UtcMicros::new(T0 + 2_000),
    )
    .await
}

#[tokio::test]
async fn a_suspense_entry_credited_out_pays_the_accounts_debt_first_and_its_removal_takes_it_back()
{
    let w = world().await;
    let mut writer = bound_writer(&w).await;
    let deposit = btc(ADDRESS_A, 50_000, 1);
    credit(&mut writer, BTC_RAIL, deposit.clone(), block(210))
        .await
        .expect("a credit");
    accepted(&mut writer, place(A, 1, Side::Sell, 10_000_000, 3)).await;
    remove(&mut writer, &deposit, 1).await.expect("removed");
    let entry = btc(NOBODY, 70_000, 2);
    credit(&mut writer, BTC_RAIL, entry.clone(), block(211))
        .await
        .expect("a suspense entry");
    let first = credit_out(&mut writer, &entry, 1, A)
        .await
        .expect("an operator credits the entry to A");
    let written = lines(&writer).await;
    let n = written.len();
    assert!(
        written[n - 3].contains("suspense_credited"),
        "{}",
        written[n - 3]
    );
    assert_eq!(
        last_balance(&written, A, "BTC"),
        ("40000".to_owned(), "30000".to_owned()),
        "70,000 in, 30,000 of it to the debt"
    );
    assert_eq!(
        last_balance(&written, ledger_id(Ledger::Suspense, Asset::Btc), "BTC").0,
        "0"
    );
    assert!(
        matches!(
            handle(&mut writer, place(A, 2, Side::Sell, 10_000_000, 4)).await,
            Reply::Accepted { .. }
        ),
        "the debt is paid, so the account is not frozen"
    );
    let count = lines(&writer).await.len();
    let mut writer = restarted(&w, writer).await;
    assert_eq!(
        credit_out(&mut writer, &entry, 1, A)
            .await
            .expect("a repeat after a restart"),
        first,
        "a repeat answers the first record"
    );
    assert_eq!(lines(&writer).await.len(), count, "a repeat writes nothing");
    remove(&mut writer, &entry, 1)
        .await
        .expect("the entry's block left the chain");
    let written = lines(&writer).await;
    let removal = serde_json::from_str::<serde_json::Value>(&written[count]).expect("json");
    assert_eq!(removal["kind"], "deposit_removed");
    assert_eq!(
        removal["account"],
        format!("{:032x}", A.get()).as_str(),
        "the removal names the account the entry was credited to"
    );
    assert_eq!(
        written.len(),
        count + 2,
        "one record and A's balance; suspense does not move"
    );
    assert_eq!(
        last_balance(&written, A, "BTC"),
        ("-70000".to_owned(), "70000".to_owned()),
        "the credited-out entry is taken back from A, into debt"
    );
    let gone = btc(NOBODY, 20_000, 3);
    credit(&mut writer, BTC_RAIL, gone.clone(), block(212))
        .await
        .expect("a suspense entry");
    remove(&mut writer, &gone, 1).await.expect("removed");
    let count = lines(&writer).await.len();
    let refused = credit_out(&mut writer, &gone, 1, A)
        .await
        .expect_err("a removed entry is never credited out");
    assert!(refused.is_refused(), "{refused:?}");
    assert_eq!(
        lines(&writer).await.len(),
        count,
        "a refusal writes nothing"
    );
    restarted(&w, writer).await;
}

#[tokio::test]
async fn a_wrong_asset_goes_to_its_tokens_suspense_and_neither_it_nor_a_gas_entry_is_credited_out()
{
    let w = world().await;
    let mut writer = bound_writer(&w).await;
    let now = UtcMicros::new(T0 + 2_000);
    let usdt_address = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8";
    writer.request_address(A, USDT_RAIL).expect("asked");
    writer
        .address(A, USDT_RAIL, usdt_address.to_owned(), now)
        .await
        .expect("bound");
    let two_eth = 2 * 10u128.pow(18);
    let wrong = transfer(usdt_address, two_eth, 1, None, "ethereum-anvil");
    let funds = writer.engine().funds(A);
    credit(&mut writer, USDT_RAIL, wrong.clone(), block(210))
        .await
        .expect("ETH sent to A's USDT address");
    assert_eq!(kind_of_last(&writer).await, "balance ");
    let written = lines(&writer).await;
    let record = &written[written.len() - 2];
    assert!(
        record.contains("deposit_suspense")
            && record.contains("\"reason\":\"wrong_asset\"")
            && record.contains("\"asset\":\"ETH\""),
        "{record}"
    );
    assert_eq!(
        last_balance(&written, ledger_id(Ledger::Suspense, Asset::Eth), "ETH").0,
        two_eth.to_string()
    );
    assert_eq!(writer.engine().funds(A), funds, "A gets nothing");
    let refused = credit_out(&mut writer, &wrong, 1, A)
        .await
        .expect_err("a wrong_asset entry is never credited out");
    assert!(refused.is_refused(), "{refused:?}");
    let count = lines(&writer).await.len();
    let elsewhere = transfer(ADDRESS_ETH_NOBODY, two_eth, 4, None, "ethereum-anvil");
    let refused = credit(&mut writer, USDT_RAIL, elsewhere, block(213))
        .await
        .expect_err("another rail's asset to an address that is not a deposit address");
    assert!(refused.is_refused(), "{refused:?}");
    assert_eq!(
        lines(&writer).await.len(),
        count,
        "a refusal writes nothing"
    );
    let huge = transfer(usdt_address, 10u128.pow(27) + 1, 2, None, "ethereum-anvil");
    credit(&mut writer, USDT_RAIL, huge, block(211))
        .await
        .expect("ETH past its ceiling sent to A's USDT address");
    let last = lines(&writer).await.pop().expect("a line");
    assert!(
        last.contains("deposit_quarantined")
            && last.contains("over_ceiling")
            && last.contains("\"asset\":\"ETH\""),
        "{last}"
    );
    let gas = transfer(ADDRESS_ETH_NOBODY, two_eth, 3, None, "ethereum-anvil");
    credit(&mut writer, ETH_RAIL, gas.clone(), block(212))
        .await
        .expect("ETH to an address of nobody's");
    let refused = credit_out(&mut writer, &gas, 1, A)
        .await
        .expect_err("a gas asset's entry is never credited to an account");
    assert!(refused.is_refused(), "{refused:?}");
    restarted(&w, writer).await;
}

const MILLION_USDT: u128 = 1_000_000_000_000;
const USDT_ADDRESS_A: &str = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8";

fn usdt_limits(ceiling: u128, day: u128) -> Limits {
    Limits::certification().with(
        Asset::Usdt,
        AssetLimits {
            ceiling,
            day: Some(day),
            exchange_day: None,
            net: None,
        },
    )
}

fn limits_signed_by(keys: &[SigningKey; 2], limits: &Limits, nonce: u128) -> CustodyEvent {
    let blank = OperatorSignature {
        operator: OperatorKey::from_bytes([0; 32]),
        signature: [0; 64],
    };
    let message = CustodyEvent::LimitsChanged {
        limits: Box::new(*limits),
        nonce,
        operators: [blank; 2],
    }
    .signed_message()
    .expect("a limits_changed");
    let mut signatures = keys.each_ref().map(|k| OperatorSignature {
        operator: operator_key(k),
        signature: k.sign(&message).to_bytes(),
    });
    signatures.sort_by_key(|s| s.operator);
    CustodyEvent::LimitsChanged {
        limits: Box::new(*limits),
        nonce,
        operators: signatures,
    }
}

fn mainnet_limits_signed_by(
    keys: &[SigningKey; 2],
    limits: &Limits,
    nonce: u128,
    launch: fbx_journal::RecordHash,
    generation: Generation,
) -> CustodyEvent {
    let blank = OperatorSignature {
        operator: OperatorKey::from_bytes([0; 32]),
        signature: [0; 64],
    };
    let message = CustodyEvent::LimitsChanged {
        limits: Box::new(*limits),
        nonce,
        operators: [blank; 2],
    }
    .mainnet_signed_message(launch, generation)
    .expect("a limits_changed");
    let mut signatures = keys.each_ref().map(|k| OperatorSignature {
        operator: operator_key(k),
        signature: k.sign(&message).to_bytes(),
    });
    signatures.sort_by_key(|s| s.operator);
    CustodyEvent::LimitsChanged {
        limits: Box::new(*limits),
        nonce,
        operators: signatures,
    }
}

async fn change(w: &mut Writer, limits: &Limits, nonce: u128) -> Result<Position, WriterError> {
    w.change_limits(
        limits_signed_by(&operators(), limits, nonce),
        UtcMicros::new(T0 + 2_000),
    )
    .await
}

async fn usdt_writer(w: &World) -> Writer {
    let mut writer = deposit_writer(w, &[A]).await;
    writer.request_address(A, USDT_RAIL).expect("asked");
    writer
        .address(
            A,
            USDT_RAIL,
            USDT_ADDRESS_A.to_owned(),
            UtcMicros::new(T0 + 2_000),
        )
        .await
        .expect("bound");
    writer
}

fn usdt(amount: u128, txid: u8) -> Identity {
    transfer(
        USDT_ADDRESS_A,
        amount,
        txid,
        Some(USDT_TOKEN),
        "ethereum-anvil",
    )
}

async fn arrives(w: &mut Writer, amount: u128, txid: u8) -> String {
    credit(
        w,
        USDT_RAIL,
        usdt(amount, txid),
        block(300 + u64::from(txid)),
    )
    .await
    .expect("an arrival is journaled");
    let written = lines(w).await;
    written
        .iter()
        .rev()
        .find(|l| l.contains("\"identity\""))
        .expect("the disposition")
        .clone()
}

#[tokio::test]
async fn a_lowered_ceiling_holds_arrivals_and_adjustments_from_its_record_on_and_a_raise_lifts_it()
{
    let w = world().await;
    let mut writer = usdt_writer(&w).await;
    assert!(
        arrives(&mut writer, 2 * MILLION_USDT, 1)
            .await
            .contains("deposit_credited")
    );
    change(&mut writer, &usdt_limits(MILLION_USDT, 1_000_000_000), 1)
        .await
        .expect("both operators lower USDT's ceiling");
    assert_eq!(kind_of_last(&writer).await, "limits_changed ");
    assert!(
        arrives(&mut writer, MILLION_USDT, 2)
            .await
            .contains("deposit_credited")
    );
    let held = arrives(&mut writer, MILLION_USDT + 1, 3).await;
    assert!(
        held.contains("deposit_quarantined") && held.contains("over_ceiling"),
        "{held}"
    );
    let ceiling = i128::try_from(MILLION_USDT).expect("small");
    let before = lines(&writer).await.len();
    for (amount, reason, nonce) in [
        (ceiling + 1, AdjustReason::Gain, 11),
        (-(ceiling + 1), AdjustReason::Loss, 12),
    ] {
        let refused = adjust(&mut writer, adjustment(Asset::Usdt, amount, reason, nonce))
            .await
            .expect_err("an adjustment above the lowered ceiling");
        assert!(refused.is_refused(), "{refused:?}");
    }
    assert_eq!(lines(&writer).await.len(), before, "nothing written");
    adjust(
        &mut writer,
        adjustment(Asset::Usdt, ceiling, AdjustReason::Gain, 13),
    )
    .await
    .expect("a gain at the lowered ceiling");
    adjust(
        &mut writer,
        adjustment(Asset::Usdt, -ceiling, AdjustReason::Loss, 14),
    )
    .await
    .expect("a loss at the lowered ceiling");
    remove(&mut writer, &usdt(2 * MILLION_USDT, 1), 1)
        .await
        .expect("a credit from before the change is removed");
    assert_eq!(
        last_balance(&lines(&writer).await, A, "USDT").0,
        MILLION_USDT.to_string(),
        "the removal reverses the recorded credit, never reclassifying it"
    );
    let mut writer = restarted(&w, writer).await;
    let held = arrives(&mut writer, MILLION_USDT + 1, 4).await;
    assert!(
        held.contains("over_ceiling"),
        "the lowered ceiling survives a restart: {held}"
    );
    change(&mut writer, &Limits::certification(), 2)
        .await
        .expect("both operators raise it again");
    assert!(
        arrives(&mut writer, MILLION_USDT + 1, 5)
            .await
            .contains("deposit_credited")
    );
    restarted(&w, writer).await;
}

fn signed_over_the_house_tag(limits: &Limits, nonce: u128) -> CustodyEvent {
    let message = limits_signed_by(&operators(), limits, nonce)
        .signed_message()
        .expect("a limits_changed");
    let body = &message[b"fbx-limits-changed-v1".len()..];
    let wrong = [b"fbx-house-adjusted-v1".as_slice(), body].concat();
    let mut signatures = operators().map(|k| OperatorSignature {
        operator: operator_key(&k),
        signature: k.sign(&wrong).to_bytes(),
    });
    signatures.sort_by_key(|s| s.operator);
    CustodyEvent::LimitsChanged {
        limits: Box::new(*limits),
        nonce,
        operators: signatures,
    }
}

#[tokio::test]
async fn a_limits_change_needs_both_keys_a_fresh_nonce_of_either_signed_kind_and_a_valid_new_map() {
    let w = world().await;
    let mut writer = usdt_writer(&w).await;
    let stranger = signing_key(&"7".repeat(64));
    let [first, _] = operators();
    let lowered = usdt_limits(MILLION_USDT, 0);
    let other_map = match limits_signed_by(&operators(), &lowered, 40) {
        CustodyEvent::LimitsChanged {
            nonce, operators, ..
        } => CustodyEvent::LimitsChanged {
            limits: Box::new(usdt_limits(MILLION_USDT, 1)),
            nonce,
            operators,
        },
        other => panic!("{other:?}"),
    };
    let house_tagged = signed_over_the_house_tag(&lowered, 41);
    adjust(
        &mut writer,
        adjustment(Asset::Usdt, 5, AdjustReason::Gain, 7),
    )
    .await
    .expect("an adjustment uses nonce 7");
    let before = lines(&writer).await.len();
    let now = UtcMicros::new(T0 + 2_000);
    for (name, request) in [
        (
            "a key not the generation's",
            limits_signed_by(&[first.clone(), stranger], &lowered, 30),
        ),
        (
            "one key twice",
            limits_signed_by(&[first.clone(), first.clone()], &lowered, 31),
        ),
        ("a valid signature over another map", other_map),
        ("a signature over fbx-house-adjusted-v1", house_tagged),
        (
            "a nonce a house_adjusted used",
            limits_signed_by(&operators(), &lowered, 7),
        ),
        (
            "the limits in force",
            limits_signed_by(&operators(), &Limits::certification(), 32),
        ),
        (
            "a ceiling below the USDT rail's minimum",
            limits_signed_by(&operators(), &usdt_limits(999_999, 0), 33),
        ),
        (
            "a ceiling above the hard maximum",
            limits_signed_by(&operators(), &usdt_limits(10_u128.pow(18) + 1, 0), 34),
        ),
        (
            "a day above the ceiling",
            limits_signed_by(
                &operators(),
                &usdt_limits(MILLION_USDT, MILLION_USDT + 1),
                35,
            ),
        ),
    ] {
        let refused = writer.change_limits(request, now).await.expect_err(name);
        assert!(refused.is_refused(), "{name}: {refused:?}");
    }
    assert_eq!(
        lines(&writer).await.len(),
        before,
        "a refused change writes nothing"
    );
    change(&mut writer, &usdt_limits(1_000_000, 1_000_000), 8)
        .await
        .expect("a ceiling equal to the rail's minimum, and a day equal to it");
    change(&mut writer, &usdt_limits(MILLION_USDT, 0), 9)
        .await
        .expect("a day of 0");
    let reused = adjust(
        &mut writer,
        adjustment(Asset::Usdt, 5, AdjustReason::Gain, 8),
    )
    .await
    .expect_err("a nonce a limits_changed used");
    assert!(reused.is_refused(), "{reused:?}");
    let reused = change(&mut writer, &usdt_limits(MILLION_USDT, 5), 9)
        .await
        .expect_err("a nonce used before, with another map");
    assert!(reused.is_refused(), "{reused:?}");
    let mut writer = restarted(&w, writer).await;
    for nonce in [7, 8, 9] {
        let reused = change(&mut writer, &usdt_limits(MILLION_USDT, 7), nonce)
            .await
            .expect_err("a nonce used before the restart");
        assert!(reused.is_refused(), "{reused:?}");
        let reused = adjust(
            &mut writer,
            adjustment(Asset::Usdt, 5, AdjustReason::Gain, nonce),
        )
        .await
        .expect_err("a nonce used before the restart");
        assert!(reused.is_refused(), "{reused:?}");
    }
    restarted(&w, writer).await;
}

#[tokio::test]
async fn a_recovery_after_a_limits_change_keeps_the_changed_limits() {
    let w = world().await;
    let mut writer = usdt_writer(&w).await;
    change(&mut writer, &usdt_limits(MILLION_USDT, 0), 1)
        .await
        .expect("both operators lower USDT's ceiling");
    let parent = Checkpoint::new(
        writer.head(),
        writer
            .records()
            .await
            .expect("records")
            .last()
            .expect("a record")
            .hash()
            .expect("a hash"),
    );
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut db = JournalDb::connect(&w.writer_url, "recovery", LEASE)
        .await
        .expect("the lease is free");
    let (_, record) = Chain::recover(
        Generation::new(0x3c4d_5e6f_7a8b_9c0d_1e2f_3a4b_5c6d_7e8f),
        parent,
        RecordFormat::Two,
        Vec::new(),
        UtcMicros::new(T0 + 90_000_000),
        None,
    )
    .expect("a recovery record");
    db.append(&[record]).await.expect("append");
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    let mut writer = w
        .start_format_2_with("c", signed_custody(deposit_rails()))
        .await
        .expect("the recovered journal replays");
    let held = arrives(&mut writer, MILLION_USDT + 1, 2).await;
    assert!(
        held.contains("over_ceiling"),
        "the recovery's generation keeps the changed ceiling: {held}"
    );
}

const TO: &str = "bcrt1qtesterwithdrawaladdressxxxxxxxxxxx";
const OTHER_TO: &str = "bcrt1qtesterwithdrawaladdressyyyyyyyyyyy";
const USDT_TO: &str = "0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC";
const DAY: u64 = 86_400_000_000;

async fn withdraw(
    w: &mut Writer,
    account: AccountId,
    amount: u128,
    client_id: u64,
    at: u64,
) -> Result<Position, WriterError> {
    w.request_withdrawal(
        account,
        BTC_RAIL,
        TO.to_owned(),
        amount,
        client_id,
        UtcMicros::new(at),
    )
    .await
}

async fn cancel(w: &mut Writer, account: AccountId, id: u64) -> Result<Position, WriterError> {
    w.cancel_withdrawal(account, id, UtcMicros::new(T0 + 3_000))
        .await
}

async fn off_terms(w: &mut Writer, rail: &str, to: &str, amount: u128) -> Option<Reason> {
    w.request_withdrawal(
        A,
        rail,
        to.to_owned(),
        amount,
        1,
        UtcMicros::new(T0 + 3_000),
    )
    .await
    .expect_err("a client_id reused with other terms")
    .reason()
}

fn btc_balance(available: i128, held: u128) -> (Option<AccountId>, Body) {
    (
        Some(A),
        Body::CustodyBalance(CustodyBalance {
            asset: Asset::Btc,
            available,
            held,
            reserved: 0,
            book: false,
        }),
    )
}

async fn funded_writer(w: &World, sats: u128) -> Writer {
    let mut writer = bound_writer(w).await;
    handle(&mut writer, Request::OpenAccount(B)).await;
    credit(&mut writer, BTC_RAIL, btc(ADDRESS_A, sats, 1), block(201))
        .await
        .expect("a credit");
    writer
}

fn btc_day(day: u128) -> Limits {
    Limits::certification().with(
        Asset::Btc,
        AssetLimits {
            ceiling: 2_100_000_000_000_000,
            day: Some(day),
            exchange_day: None,
            net: None,
        },
    )
}

#[tokio::test]
async fn a_withdrawal_request_holds_its_amount_and_its_cancel_returns_it_once() {
    let w = world().await;
    let mut writer = funded_writer(&w, 50_000).await;
    let at = writer.records().await.expect("records").len();
    let requested = withdraw(&mut writer, A, 30_000, 1, T0 + 3_000)
        .await
        .expect("a request");
    let records = writer.records().await.expect("records");
    assert_eq!(
        new_records(&records, at),
        vec![
            (
                Some(A),
                Body::Custody(CustodyEvent::WithdrawalRequested {
                    rail: BTC_RAIL.to_owned(),
                    to: TO.to_owned(),
                    amount: 30_000,
                    fee: 0,
                    client_id: 1,
                })
            ),
            btc_balance(20_000, 30_000),
        ],
        "the request, then the balance with the hold"
    );
    assert_eq!(records[at].position, requested, "the id is its own record");
    let id = requested.seq();
    let count = records.len();
    assert_eq!(
        withdraw(&mut writer, A, 30_000, 1, T0 + 3_000)
            .await
            .expect("repeat"),
        requested
    );
    assert_eq!(writer.records().await.expect("records").len(), count);
    for (name, rail, to, amount) in [
        ("another amount", BTC_RAIL, TO, 20_000),
        ("another address", BTC_RAIL, OTHER_TO, 30_000),
        ("another rail", USDT_RAIL, TO, 30_000),
    ] {
        assert_eq!(
            off_terms(&mut writer, rail, to, amount).await,
            Some(Reason::ClientId),
            "a client_id reused with {name} is refused"
        );
    }
    for (name, refused) in [
        ("an unknown id", cancel(&mut writer, A, 1).await),
        (
            "another account's withdrawal",
            cancel(&mut writer, B, id).await,
        ),
    ] {
        assert!(refused.expect_err(name).is_refused(), "{name}");
    }
    assert_eq!(
        writer.records().await.expect("records").len(),
        count,
        "a repeat and the refusals write nothing"
    );
    let cancelled = cancel(&mut writer, A, id).await.expect("a cancel");
    let records = writer.records().await.expect("records");
    assert_eq!(
        new_records(&records, count),
        vec![
            (
                Some(A),
                Body::Custody(CustodyEvent::WithdrawalCancelled { id })
            ),
            btc_balance(50_000, 0),
        ],
        "the cancel, then the hold returned"
    );
    assert_eq!(writer.engine().funds(A).btc_available, 50_000);
    let mut writer = restarted(&w, writer).await;
    let count = writer.records().await.expect("records").len();
    assert_eq!(
        cancel(&mut writer, A, id).await.expect("a repeated cancel"),
        cancelled,
        "a repeated cancel answers the first after a restart"
    );
    assert_eq!(writer.engine().funds(A).btc_available, 50_000);
    assert_eq!(
        withdraw(&mut writer, A, 20_000, 1, T0 + 3_000)
            .await
            .expect_err("a client_id reused with another amount after a restart")
            .reason(),
        Some(Reason::ClientId)
    );
    assert_eq!(
        writer.records().await.expect("records").len(),
        count,
        "repeats write nothing"
    );
    restarted(&w, writer).await;
}

#[tokio::test]
async fn a_withdrawal_request_is_refused_below_the_minimum_on_a_gas_rail_above_available_or_frozen()
{
    let w = world().await;
    let mut writer = funded_writer(&w, 50_000).await;
    let count = writer.records().await.expect("records").len();
    let now = UtcMicros::new(T0 + 3_000);
    for (name, refused) in [
        (
            "below the rail's minimum",
            withdraw(&mut writer, A, 9_999, 1, T0 + 3_000).await,
        ),
        (
            "a satoshi above the account's available",
            withdraw(&mut writer, A, 50_001, 2, T0 + 3_000).await,
        ),
        (
            "a gas asset's rail",
            writer
                .request_withdrawal(A, ETH_RAIL, TO.to_owned(), 50_000, 3, now)
                .await,
        ),
        (
            "a rail that is not the journal's",
            writer
                .request_withdrawal(A, "BTC/bitcoin-mainnet", TO.to_owned(), 50_000, 4, now)
                .await,
        ),
        (
            "a client_id of 2^53",
            withdraw(&mut writer, A, 50_000, 1 << 53, T0 + 3_000).await,
        ),
        (
            "an account with nothing",
            withdraw(&mut writer, B, 10_000, 1, T0 + 3_000).await,
        ),
    ] {
        assert!(refused.expect_err(name).is_refused(), "{name}");
    }
    assert_eq!(
        writer.records().await.expect("records").len(),
        count,
        "a refusal writes nothing"
    );
    let all = withdraw(&mut writer, A, 50_000, 1, T0 + 3_000)
        .await
        .expect("exactly the account's available, under a refused request's client_id");
    let records = writer.records().await.expect("records");
    assert_eq!(new_records(&records, count)[1], btc_balance(0, 50_000));
    writer.request_address(A, USDT_RAIL).expect("asked");
    writer
        .address(A, USDT_RAIL, USDT_ADDRESS_A.to_owned(), now)
        .await
        .expect("bound");
    credit(&mut writer, USDT_RAIL, usdt(5_000_000, 7), block(301))
        .await
        .expect("USDT the account may withdraw");
    remove(&mut writer, &btc(ADDRESS_A, 50_000, 1), 1)
        .await
        .expect("the credit is removed, into debt");
    credit(&mut writer, BTC_RAIL, btc(ADDRESS_A, 20_000, 2), block(202))
        .await
        .expect("a credit that pays part of the debt");
    let refused = writer
        .request_withdrawal(A, USDT_RAIL, USDT_TO.to_owned(), 1_000_000, 2, now)
        .await
        .expect_err("frozen by its BTC debt, though its USDT is free");
    assert!(refused.is_refused(), "{refused:?}");
    cancel(&mut writer, A, all.seq())
        .await
        .expect("a frozen account may still cancel, and the hold pays its debt");
    withdraw(&mut writer, A, 10_000, 3, T0 + 3_000)
        .await
        .expect("no debt is left, so the freeze has lifted");
    restarted(&w, writer).await;
}

#[tokio::test]
async fn a_days_withdrawals_stay_within_the_day_in_force_cancels_counted_and_reset_at_utc_midnight()
{
    let w = world().await;
    let mut writer = funded_writer(&w, 7_000_000).await;
    let first = withdraw(&mut writer, A, 3_000_000, 1, T0 + 3_000)
        .await
        .expect("a request");
    cancel(&mut writer, A, first.seq())
        .await
        .expect("cancelled");
    let refused = withdraw(&mut writer, A, 2_000_001, 2, T0 + 3_000)
        .await
        .expect_err("a cancelled request still counts toward the day");
    assert!(refused.is_refused(), "{refused:?}");
    withdraw(&mut writer, A, 2_000_000, 3, T0 + 3_000)
        .await
        .expect("exactly at the certification day, the refusal counting nothing");
    change(&mut writer, &btc_day(4_000_000), 1)
        .await
        .expect("both operators lower BTC's day mid-day");
    let refused = withdraw(&mut writer, A, 10_000, 4, T0 + 3_000)
        .await
        .expect_err("the old day allowed it, the lowered one does not");
    assert!(refused.is_refused(), "{refused:?}");
    let mut writer = restarted(&w, writer).await;
    let refused = withdraw(&mut writer, A, 10_000, 5, T0 + 3_000)
        .await
        .expect_err("the day's sum and the lowered day survive a restart");
    assert!(refused.is_refused(), "{refused:?}");
    change(&mut writer, &btc_day(6_000_000), 2)
        .await
        .expect("a raise");
    withdraw(&mut writer, A, 1_000_000, 6, T0 + 3_000)
        .await
        .expect("the old day refused it, the raised one brings the sum exactly to it");
    withdraw(&mut writer, A, 1_000_000, 7, T0 + DAY)
        .await
        .expect("the next UTC day counts from zero");
    change(&mut writer, &btc_day(0), 3)
        .await
        .expect("a day of 0");
    let refused = withdraw(&mut writer, A, 10_000, 8, T0 + 2 * DAY)
        .await
        .expect_err("a day of 0 refuses every request");
    assert!(refused.is_refused(), "{refused:?}");
    restarted(&w, writer).await;
}

fn requested(amount: u128, client_id: u64) -> (Option<AccountId>, Body) {
    (
        Some(A),
        Body::Custody(CustodyEvent::WithdrawalRequested {
            rail: BTC_RAIL.to_owned(),
            to: TO.to_owned(),
            amount,
            fee: 0,
            client_id,
        }),
    )
}

#[tokio::test]
async fn a_forged_withdrawal_request_or_cancel_is_refused_on_replay_at_its_own_record() {
    for (name, sats, forged) in [
        (
            "a request above the account's available",
            50_000,
            vec![requested(50_001, 1), btc_balance(-1, 50_001)],
        ),
        (
            "a request below the rail's minimum",
            50_000,
            vec![requested(9_999, 1), btc_balance(40_001, 9_999)],
        ),
        (
            "a request past the day's limit",
            7_000_000,
            vec![requested(5_000_001, 1), btc_balance(1_999_999, 5_000_001)],
        ),
        (
            "a second request of one client_id",
            50_000,
            vec![requested(10_000, 9), btc_balance(10_000, 40_000)],
        ),
        (
            "a cancel of another account's withdrawal",
            50_000,
            vec![(
                Some(B),
                Body::Custody(CustodyEvent::WithdrawalCancelled { id: 0 }),
            )],
        ),
        (
            "a second cancel of one withdrawal",
            50_000,
            vec![(
                Some(A),
                Body::Custody(CustodyEvent::WithdrawalCancelled { id: 0 }),
            )],
        ),
    ] {
        let w = world().await;
        let mut writer = funded_writer(&w, sats).await;
        let mut forged = forged;
        if name.contains("cancel") || name.contains("client_id") {
            let id = withdraw(&mut writer, A, 30_000, 9, T0 + 3_000)
                .await
                .expect("a request")
                .seq();
            if name.contains("second") {
                cancel(&mut writer, A, id).await.expect("the first cancel");
            }
            if name.contains("cancel") {
                forged[0].1 = Body::Custody(CustodyEvent::WithdrawalCancelled { id });
            }
        }
        let head = writer.head();
        writer
            .release()
            .await
            .expect("a clean stop gives the lease back");
        w.forge_in(RecordFormat::Two, forged).await;
        let refused = w
            .start_format_2_with("b", signed_custody(deposit_rails()))
            .await
            .expect_err(name);
        let at = Position::new(head.generation(), head.seq() + 1);
        assert!(
            refused.is_replay() && refused.to_string().starts_with(&format!("replay at {at}:")),
            "{name}: {refused}"
        );
    }
}

const USDT_ADDRESS_B: &str = "0x90F79bf6EB2c4f870365E785982E1f101E93b906";

fn usdt_net(net: Option<u128>) -> Limits {
    let base = Limits::certification().get(Asset::Usdt);
    Limits::certification().with(Asset::Usdt, AssetLimits { net, ..base })
}

fn btc_exchange_day(exchange_day: Option<u128>) -> Limits {
    let base = Limits::certification().get(Asset::Btc);
    Limits::certification().with(
        Asset::Btc,
        AssetLimits {
            exchange_day,
            ..base
        },
    )
}

fn usdt_to_b(amount: u128, txid: u8) -> Identity {
    transfer(
        USDT_ADDRESS_B,
        amount,
        txid,
        Some(USDT_TOKEN),
        "ethereum-anvil",
    )
}

async fn pilot_writer(w: &World) -> Writer {
    let mut writer = usdt_writer(w).await;
    handle(&mut writer, Request::OpenAccount(B)).await;
    writer.request_address(B, USDT_RAIL).expect("asked");
    writer
        .address(
            B,
            USDT_RAIL,
            USDT_ADDRESS_B.to_owned(),
            UtcMicros::new(T0 + 2_000),
        )
        .await
        .expect("bound");
    writer
}

/// The kind and reason of the transfer's disposition, once the writer has journaled it.
async fn arrived(w: &mut Writer, identity: Identity) -> String {
    credit(w, USDT_RAIL, identity, block(310))
        .await
        .expect("an arrival is journaled");
    let line = lines(w)
        .await
        .into_iter()
        .rev()
        .find(|l| l.contains("\"identity\""))
        .expect("the disposition");
    let v: serde_json::Value = serde_json::from_str(&line).expect("json");
    format!(
        "{} {}",
        v["kind"].as_str().expect("a kind"),
        v["body"]["reason"].as_str().unwrap_or("")
    )
    .trim_end()
    .to_owned()
}

#[tokio::test]
async fn a_credit_past_the_net_cap_waits_in_suspense_and_is_credited_out_once_there_is_room() {
    let w = world().await;
    let mut writer = pilot_writer(&w).await;
    change(&mut writer, &usdt_net(Some(0)), 1)
        .await
        .expect("a net of 0");
    assert_eq!(
        arrived(&mut writer, usdt(1_000_000, 1)).await,
        "deposit_suspense over_limit",
        "with N at 0 a net of 0 holds every credit"
    );
    let suspense = last_balance(
        &lines(&writer).await,
        ledger_id(Ledger::Suspense, Asset::Usdt),
        "USDT",
    );
    assert_eq!(suspense.0, "1000000", "the over-limit entry is suspense");
    change(&mut writer, &usdt_net(Some(50_000_000)), 2)
        .await
        .expect("the pilot's net");
    assert_eq!(
        arrived(&mut writer, usdt(30_000_000, 2)).await,
        "deposit_credited"
    );
    assert_eq!(
        arrived(&mut writer, usdt_to_b(20_000_000, 3)).await,
        "deposit_credited",
        "B's credit brings the exchange's N exactly to the cap"
    );
    let held = usdt(1_000_000, 4);
    assert_eq!(
        arrived(&mut writer, held.clone()).await,
        "deposit_suspense over_limit"
    );
    assert_eq!(writer.engine().funds(A).usdt_available, 30_000_000);
    assert_eq!(
        arrived(&mut writer, usdt(999_999, 5)).await,
        "deposit_suspense below_minimum"
    );
    assert_eq!(
        arrived(&mut writer, usdt(10_u128.pow(18) + 1, 6)).await,
        "deposit_quarantined over_ceiling"
    );
    let refused = credit_out(&mut writer, &held, 1, A)
        .await
        .expect_err("no room under the cap");
    assert!(refused.is_refused(), "{refused:?}");
    remove(&mut writer, &usdt_to_b(20_000_000, 3), 1)
        .await
        .expect("B's credit is removed");
    credit_out(&mut writer, &held, 1, A)
        .await
        .expect("the removal made room");
    assert_eq!(writer.engine().funds(A).usdt_available, 31_000_000);
    change(&mut writer, &usdt_net(Some(10_000_000)), 3)
        .await
        .expect("a net below N");
    assert_eq!(
        arrived(&mut writer, usdt(1_000_000, 7)).await,
        "deposit_suspense over_limit"
    );
    assert_eq!(
        writer.engine().funds(A).usdt_available,
        31_000_000,
        "what was credited stays"
    );
    let mut writer = restarted(&w, writer).await;
    assert_eq!(
        arrived(&mut writer, usdt(1_000_000, 8)).await,
        "deposit_suspense over_limit",
        "N and the cap survive a restart"
    );
    change(&mut writer, &usdt_net(Some(32_000_000)), 4)
        .await
        .expect("a raise");
    assert_eq!(
        arrived(&mut writer, usdt(1_000_000, 9)).await,
        "deposit_credited",
        "N exactly at the raised cap"
    );
    assert_eq!(
        arrived(&mut writer, usdt(1_000_000, 10)).await,
        "deposit_suspense over_limit"
    );
    change(&mut writer, &usdt_net(None), 5)
        .await
        .expect("no cap");
    assert_eq!(
        arrived(&mut writer, usdt(1_000_000, 11)).await,
        "deposit_credited"
    );
    restarted(&w, writer).await;
}

#[tokio::test]
async fn the_whole_exchanges_withdrawals_per_utc_day_stay_within_exchange_day() {
    let w = world().await;
    let mut writer = funded_writer(&w, 100_000).await;
    let now = UtcMicros::new(T0 + 2_000);
    writer.request_address(B, BTC_RAIL).expect("asked");
    writer
        .address(B, BTC_RAIL, ADDRESS_B.to_owned(), now)
        .await
        .expect("bound");
    credit(
        &mut writer,
        BTC_RAIL,
        btc(ADDRESS_B, 100_000, 2),
        block(201),
    )
    .await
    .expect("B's credit");
    change(&mut writer, &btc_exchange_day(Some(50_000)), 1)
        .await
        .expect("an exchange_day");
    let first = withdraw(&mut writer, A, 30_000, 1, T0 + 3_000)
        .await
        .expect("A's request");
    let refused = withdraw(&mut writer, B, 20_001, 1, T0 + 3_000)
        .await
        .expect_err("past the exchange's day");
    assert!(refused.is_refused(), "{refused:?}");
    withdraw(&mut writer, B, 20_000, 2, T0 + 3_000)
        .await
        .expect("the exchange's sum exactly at its day, the refusal counting nothing");
    cancel(&mut writer, A, first.seq())
        .await
        .expect("cancelled");
    let refused = withdraw(&mut writer, B, 10_000, 3, T0 + 3_000)
        .await
        .expect_err("a cancelled request still counts toward the exchange's day");
    assert!(refused.is_refused(), "{refused:?}");
    change(&mut writer, &btc_exchange_day(Some(40_000)), 2)
        .await
        .expect("an exchange_day below the day's sum");
    let mut writer = restarted(&w, writer).await;
    let refused = withdraw(&mut writer, B, 10_000, 4, T0 + 3_000)
        .await
        .expect_err("the sum and the lowered day survive a restart");
    assert!(refused.is_refused(), "{refused:?}");
    change(&mut writer, &btc_exchange_day(None), 3)
        .await
        .expect("no exchange_day");
    withdraw(&mut writer, B, 10_000, 5, T0 + 3_000)
        .await
        .expect("null is no limit");
    change(&mut writer, &btc_exchange_day(Some(50_000)), 4)
        .await
        .expect("an exchange_day again");
    withdraw(&mut writer, A, 30_000, 6, T0 + DAY)
        .await
        .expect("the next UTC day counts from zero");
    let refused = withdraw(&mut writer, B, 10_000, 6, T0 + 3_000)
        .await
        .expect_err("a request on a UTC day before the newest request's");
    assert!(refused.is_refused(), "{refused:?}");
    restarted(&w, writer).await;
}

fn usdt_balance(account: AccountId, available: i128) -> (Option<AccountId>, Body) {
    (
        Some(account),
        Body::CustodyBalance(CustodyBalance {
            asset: Asset::Usdt,
            available,
            held: 0,
            reserved: 0,
            book: false,
        }),
    )
}

#[tokio::test]
async fn a_forged_credit_past_the_net_cap_or_an_over_limit_that_fits_is_refused_on_replay() {
    let [operator, _] = operators();
    let identity = usdt(1_000_000, 2);
    for (name, net, credited) in [
        ("a credit past the cap", 50_000_000, true),
        ("an over_limit that fits", 50_000_000, false),
        ("a credit out past the cap", 0, true),
    ] {
        let w = world().await;
        let mut writer = pilot_writer(&w).await;
        change(&mut writer, &usdt_net(Some(net)), 1)
            .await
            .expect("a net");
        let forged = if name == "a credit out past the cap" {
            assert_eq!(
                arrived(&mut writer, identity.clone()).await,
                "deposit_suspense over_limit"
            );
            vec![
                (
                    Some(A),
                    Body::Custody(CustodyEvent::SuspenseCredited {
                        identity: identity.clone(),
                        occurrence: 1,
                        operator: operator_key(&operator),
                        evidence: "the sender proved the transfer was theirs".to_owned(),
                    }),
                ),
                usdt_balance(A, 1_000_000),
                ledger_balance(Ledger::Suspense, Asset::Usdt, 0),
            ]
        } else if credited {
            assert_eq!(
                arrived(&mut writer, usdt(50_000_000, 1)).await,
                "deposit_credited"
            );
            vec![
                (
                    Some(A),
                    Body::Custody(CustodyEvent::DepositCredited {
                        rail: USDT_RAIL.to_owned(),
                        block: block(311),
                        identity: identity.clone(),
                        occurrence: 1,
                    }),
                ),
                usdt_balance(A, 51_000_000),
            ]
        } else {
            vec![
                (
                    Some(ledger_id(Ledger::Suspense, Asset::Usdt)),
                    Body::Custody(CustodyEvent::DepositSuspense {
                        rail: USDT_RAIL.to_owned(),
                        asset: Asset::Usdt,
                        block: block(311),
                        identity: identity.clone(),
                        occurrence: 1,
                        reason: SuspenseReason::OverLimit,
                    }),
                ),
                ledger_balance(Ledger::Suspense, Asset::Usdt, 1_000_000),
            ]
        };
        let head = writer.head();
        writer
            .release()
            .await
            .expect("a clean stop gives the lease back");
        w.forge_in(RecordFormat::Two, forged).await;
        let refused = w
            .start_format_2_with("b", signed_custody(deposit_rails()))
            .await
            .expect_err(name);
        let at = Position::new(head.generation(), head.seq() + 1);
        assert!(
            refused.is_replay() && refused.to_string().starts_with(&format!("replay at {at}:")),
            "{name}: {refused}"
        );
    }
}

#[tokio::test]
async fn a_recovery_after_credits_keeps_the_net_deposits() {
    let w = world().await;
    let mut writer = pilot_writer(&w).await;
    change(&mut writer, &usdt_net(Some(50_000_000)), 1)
        .await
        .expect("the pilot's net");
    assert_eq!(
        arrived(&mut writer, usdt(50_000_000, 1)).await,
        "deposit_credited"
    );
    let parent = Checkpoint::new(
        writer.head(),
        writer
            .records()
            .await
            .expect("records")
            .last()
            .expect("a record")
            .hash()
            .expect("a hash"),
    );
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut db = JournalDb::connect(&w.writer_url, "recovery", LEASE)
        .await
        .expect("the lease is free");
    let (_, record) = Chain::recover(
        Generation::new(0x4d5e_6f7a_8b9c_0d1e_2f3a_4b5c_6d7e_8f90),
        parent,
        RecordFormat::Two,
        Vec::new(),
        UtcMicros::new(T0 + 90_000_000),
        None,
    )
    .expect("a recovery record");
    db.append(&[record]).await.expect("append");
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    let mut writer = w
        .start_format_2_with("c", signed_custody(deposit_rails()))
        .await
        .expect("the recovered journal replays");
    assert_eq!(
        arrived(&mut writer, usdt(1_000_000, 2)).await,
        "deposit_suspense over_limit",
        "the recovery's generation keeps N"
    );
}

#[tokio::test]
async fn removing_a_credited_out_entry_into_debt_takes_its_full_amount_out_of_n_once() {
    let w = world().await;
    let mut writer = pilot_writer(&w).await;
    change(&mut writer, &usdt_net(Some(3_000_000)), 1)
        .await
        .expect("a net");
    let entry = usdt(999_999, 20);
    assert_eq!(
        arrived(&mut writer, entry.clone()).await,
        "deposit_suspense below_minimum"
    );
    assert_eq!(
        arrived(&mut writer, usdt(2_000_000, 21)).await,
        "deposit_credited"
    );
    credit_out(&mut writer, &entry, 1, A)
        .await
        .expect("N is 2,999,999");
    writer
        .request_withdrawal(
            A,
            USDT_RAIL,
            USDT_TO.to_owned(),
            2_999_999,
            1,
            UtcMicros::new(T0 + 3_000),
        )
        .await
        .expect("everything held");
    remove(&mut writer, &entry, 1)
        .await
        .expect("the credited-out entry is removed, all of it into debt");
    assert_eq!(
        arrived(&mut writer, usdt(1_000_000, 22)).await,
        "deposit_credited",
        "N is 2,000,000: the removal took its amount out"
    );
    change(&mut writer, &usdt_net(Some(3_999_999)), 2)
        .await
        .expect("a raise");
    assert_eq!(
        arrived(&mut writer, usdt(1_000_000, 23)).await,
        "deposit_suspense over_limit",
        "N is 3,000,000: the removal took its amount out once"
    );
    restarted(&w, writer).await;
}

fn attempt(id: u64, attempt: u64, kind: AttemptKind, byte: u8) -> CustodyEvent {
    CustodyEvent::WithdrawalPrepared {
        id,
        attempt,
        kind,
        change: Some(1),
        expiry: None,
        network_fee: 1_410,
        tx: vec![byte; 40],
        txid: [byte; 32],
    }
}

async fn prepare(w: &mut Writer, event: CustodyEvent) -> Result<Position, WriterError> {
    w.prepared(event, UtcMicros::new(T0 + 4_000)).await
}

async fn broadcast(
    w: &mut Writer,
    id: u64,
    attempt: u64,
    result: BroadcastResult,
) -> Result<Position, WriterError> {
    let reason = (result == BroadcastResult::Refused).then(|| "fee too low".to_owned());
    w.broadcast(id, attempt, result, reason, UtcMicros::new(T0 + 4_000))
        .await
}

async fn send(w: &mut Writer, id: u64, attempt: u64, byte: u8) -> Result<Position, WriterError> {
    w.sent(id, attempt, [byte; 32], UtcMicros::new(T0 + 4_000))
        .await
}

fn refused<T: std::fmt::Debug>(name: &str, result: Result<T, WriterError>) {
    let e = result.expect_err(name);
    assert!(e.is_refused(), "{name}: {e:?}");
}

/// Every step section 4 refuses before a requested withdrawal's first attempt.
async fn refuse_steps_before_an_attempt(writer: &mut Writer, id: u64) {
    for (name, event) in [
        (
            "a bump from requested",
            attempt(id, 1, AttemptKind::Bump, 1),
        ),
        (
            "a cancel from requested",
            attempt(id, 1, AttemptKind::Cancel, 1),
        ),
        (
            "attempt 2 before attempt 1",
            attempt(id, 2, AttemptKind::Send, 1),
        ),
        (
            "no such withdrawal",
            attempt(id + 99, 1, AttemptKind::Send, 1),
        ),
    ] {
        refused(name, prepare(writer, event).await);
    }
    refused(
        "a broadcast before its attempt is prepared",
        broadcast(writer, id, 1, BroadcastResult::Broadcast).await,
    );
    refused(
        "a sent naming an unprepared attempt",
        send(writer, id, 1, 1).await,
    );
}

#[tokio::test]
async fn an_attempt_is_prepared_broadcast_and_sent_and_a_restart_shows_it_in_watch() {
    let w = world().await;
    let mut writer = funded_writer(&w, 50_000).await;
    let id = withdraw(&mut writer, A, 30_000, 1, T0 + 3_000)
        .await
        .expect("a request")
        .seq();
    let listed = writer.withdrawals(BTC_RAIL);
    assert_eq!(listed.len(), 1);
    assert_eq!(
        (listed[0].id, listed[0].state, listed[0].may_prepare),
        (id, WithdrawalState::Requested, true)
    );
    assert_eq!(
        (
            listed[0].account,
            listed[0].to.as_str(),
            listed[0].amount,
            listed[0].fee
        ),
        (A, TO, 30_000, 0),
        "the request's fields, for a first attempt"
    );
    assert!(listed[0].attempts.is_empty());
    refuse_steps_before_an_attempt(&mut writer, id).await;
    let count = writer.records().await.expect("records").len();
    let first = prepare(&mut writer, attempt(id, 1, AttemptKind::Send, 1))
        .await
        .expect("the first attempt");
    let records = writer.records().await.expect("records");
    assert_eq!(
        new_records(&records, count),
        vec![(Some(A), Body::Custody(attempt(id, 1, AttemptKind::Send, 1)))],
        "the attempt alone, under the withdrawal's account, moving no money"
    );
    assert_eq!(
        prepare(&mut writer, attempt(id, 1, AttemptKind::Send, 1))
            .await
            .expect("a repeat"),
        first,
        "a repeat answers the first record"
    );
    refused(
        "a cancel of a withdrawal no longer requested",
        cancel(&mut writer, A, id).await,
    );
    for _ in 0..3 {
        broadcast(&mut writer, id, 1, BroadcastResult::Broadcast)
            .await
            .expect("every broadcast is journaled");
    }
    let sent = send(&mut writer, id, 1, 1).await.expect("in flight");
    let count = writer.records().await.expect("records").len();
    assert_eq!(
        send(&mut writer, id, 1, 1).await.expect("a repeat"),
        sent,
        "a repeated sent answers the first record"
    );
    assert_eq!(writer.records().await.expect("records").len(), count);
    let writer = restarted(&w, writer).await;
    let watched = writer.watch(BTC_RAIL).withdrawals;
    assert_eq!(watched.len(), 1);
    assert_eq!(
        (watched[0].id, watched[0].state),
        (id, WithdrawalState::InFlight)
    );
    assert_eq!(
        watched[0].attempts,
        vec![AttemptView {
            attempt: 1,
            kind: AttemptKind::Send,
            tx: vec![1; 40],
            txid: [1; 32],
            network_fee: 1_410,
            change: Some(1),
            expiry: None,
            sent: true,
            broadcasts: vec![(BroadcastResult::Broadcast, None); 3],
        }],
        "the restart rebuilt the attempt from the journal"
    );
    assert!(writer.withdrawals(BTC_RAIL)[0].may_prepare, "in flight");
}

#[tokio::test]
async fn sending_takes_a_new_attempt_only_after_a_refused_broadcast() {
    let w = world().await;
    let mut writer = funded_writer(&w, 100_000).await;
    let mut ids = Vec::new();
    for client_id in 1..=4 {
        let id = withdraw(&mut writer, A, 20_000, client_id, T0 + 3_000)
            .await
            .expect("a request")
            .seq();
        prepare(&mut writer, attempt(id, 1, AttemptKind::Send, 1))
            .await
            .expect("attempt 1");
        ids.push(id);
    }
    broadcast(&mut writer, ids[0], 1, BroadcastResult::Refused)
        .await
        .expect("refused");
    broadcast(&mut writer, ids[1], 1, BroadcastResult::Broadcast)
        .await
        .expect("broadcast");
    broadcast(&mut writer, ids[2], 1, BroadcastResult::Unknown)
        .await
        .expect("unknown");
    broadcast(&mut writer, ids[3], 1, BroadcastResult::Refused)
        .await
        .expect("refused");
    broadcast(&mut writer, ids[3], 1, BroadcastResult::Unknown)
        .await
        .expect("then unknown");
    let listed = writer.withdrawals(BTC_RAIL);
    let may: Vec<bool> = ids
        .iter()
        .map(|id| {
            listed
                .iter()
                .find(|v| v.id == *id)
                .expect("listed")
                .may_prepare
        })
        .collect();
    assert_eq!(may, vec![true, false, false, false]);
    prepare(&mut writer, attempt(ids[0], 2, AttemptKind::Send, 2))
        .await
        .expect("sending is no trap after a refused broadcast");
    for (name, id) in [
        ("after a broadcast", ids[1]),
        ("after an unknown", ids[2]),
        ("after refused then unknown", ids[3]),
    ] {
        refused(
            name,
            prepare(&mut writer, attempt(id, 2, AttemptKind::Bump, 2)).await,
        );
    }
    refused(
        "a sent for attempt 1 while 2 is the newest unsent",
        send(&mut writer, ids[0], 1, 1).await,
    );
    refused(
        "a sent whose txid is not its attempt's",
        send(&mut writer, ids[0], 2, 9).await,
    );
    send(&mut writer, ids[0], 2, 2)
        .await
        .expect("the newest prepared attempt");
    prepare(&mut writer, attempt(ids[0], 3, AttemptKind::Bump, 3))
        .await
        .expect("in flight takes any kind");
    restarted(&w, writer).await;
}

#[tokio::test]
async fn a_forged_attempt_record_is_refused_on_replay_at_its_own_record() {
    for name in [
        "a bump prepared from requested",
        "a broadcast of an unprepared attempt",
        "a second withdrawal_sent of one attempt",
    ] {
        let w = world().await;
        let mut writer = funded_writer(&w, 50_000).await;
        let id = withdraw(&mut writer, A, 30_000, 1, T0 + 3_000)
            .await
            .expect("a request")
            .seq();
        let forged = match name {
            "a bump prepared from requested" => attempt(id, 1, AttemptKind::Bump, 1),
            "a broadcast of an unprepared attempt" => CustodyEvent::WithdrawalBroadcast {
                id,
                attempt: 1,
                result: BroadcastResult::Broadcast,
                reason: None,
            },
            _ => {
                prepare(&mut writer, attempt(id, 1, AttemptKind::Send, 1))
                    .await
                    .expect("attempt 1");
                send(&mut writer, id, 1, 1).await.expect("sent");
                CustodyEvent::WithdrawalSent {
                    id,
                    attempt: 1,
                    txid: [1; 32],
                }
            }
        };
        let head = writer.head();
        writer
            .release()
            .await
            .expect("a clean stop gives the lease back");
        w.forge_in(RecordFormat::Two, vec![(Some(A), Body::Custody(forged))])
            .await;
        let refused = w
            .start_format_2_with("b", signed_custody(deposit_rails()))
            .await
            .expect_err(name);
        let at = Position::new(head.generation(), head.seq() + 1);
        assert!(
            refused.is_replay() && refused.to_string().starts_with(&format!("replay at {at}:")),
            "{name}: {refused}"
        );
    }
}

#[tokio::test]
async fn withdrawals_lists_a_rails_open_withdrawals_by_id_and_no_others() {
    let w = world().await;
    let mut writer = funded_writer(&w, 100_000).await;
    let now = UtcMicros::new(T0 + 3_000);
    writer.request_address(A, USDT_RAIL).expect("asked");
    writer
        .address(A, USDT_RAIL, USDT_ADDRESS_A.to_owned(), now)
        .await
        .expect("bound");
    credit(&mut writer, USDT_RAIL, usdt(5_000_000, 7), block(301))
        .await
        .expect("USDT");
    let mut ids = Vec::new();
    for client_id in 1..=3 {
        ids.push(
            withdraw(&mut writer, A, 20_000, client_id, T0 + 3_000)
                .await
                .expect("a request")
                .seq(),
        );
    }
    let other_rail = writer
        .request_withdrawal(A, USDT_RAIL, USDT_TO.to_owned(), 1_000_000, 4, now)
        .await
        .expect("a USDT request")
        .seq();
    cancel(&mut writer, A, ids[0]).await.expect("cancelled");
    prepare(&mut writer, attempt(ids[2], 1, AttemptKind::Send, 1))
        .await
        .expect("an attempt with no broadcast yet");
    let listed: Vec<(u64, WithdrawalState, bool)> = writer
        .withdrawals(BTC_RAIL)
        .iter()
        .map(|v| (v.id, v.state, v.may_prepare))
        .collect();
    assert_eq!(
        listed,
        vec![
            (ids[1], WithdrawalState::Requested, true),
            (ids[2], WithdrawalState::Sending, false),
        ],
        "by id, no cancelled one and none of another rail; no new attempt before a broadcast"
    );
    assert_eq!(
        writer
            .withdrawals(USDT_RAIL)
            .iter()
            .map(|v| v.id)
            .collect::<Vec<_>>(),
        vec![other_rail]
    );
    assert_eq!(
        writer
            .watch(BTC_RAIL)
            .withdrawals
            .iter()
            .map(|v| v.id)
            .collect::<Vec<_>>(),
        ids,
        "watch holds every withdrawal of the rail, the cancelled one too"
    );
}

fn landing(attempt: u64, byte: u8, height: u64) -> Landing {
    Landing {
        attempt,
        txid: [byte; 32],
        block: block(height),
        network_fee: 1_410,
    }
}

async fn complete(
    w: &mut Writer,
    id: u64,
    attempt: u64,
    byte: u8,
    height: u64,
) -> Result<Position, WriterError> {
    w.completed(
        id,
        landing(attempt, byte, height),
        UtcMicros::new(T0 + 5_000),
    )
    .await
}

async fn pay_twice(
    w: &mut Writer,
    id: u64,
    attempt: u64,
    byte: u8,
    height: u64,
) -> Result<Position, WriterError> {
    w.paid_twice(
        id,
        landing(attempt, byte, height),
        30_000,
        UtcMicros::new(T0 + 5_000),
    )
    .await
}

async fn reopen(
    w: &mut Writer,
    id: u64,
    attempt: u64,
    occurrence: u64,
) -> Result<Position, WriterError> {
    w.reopened(id, attempt, occurrence, UtcMicros::new(T0 + 6_000))
        .await
}

async fn unpay(
    w: &mut Writer,
    id: u64,
    attempt: u64,
    occurrence: u64,
) -> Result<Position, WriterError> {
    w.paid_twice_reversed(id, attempt, occurrence, UtcMicros::new(T0 + 6_000))
        .await
}

/// A BTC withdrawal of 30,000 satoshis by A, which holds 50,000, with two sent attempts: a send
/// (txid 1) and a bump (txid 2).
async fn two_attempts(w: &World) -> (Writer, u64) {
    let mut writer = funded_writer(w, 50_000).await;
    let id = withdraw(&mut writer, A, 30_000, 1, T0 + 3_000)
        .await
        .expect("a request")
        .seq();
    prepare(&mut writer, attempt(id, 1, AttemptKind::Send, 1))
        .await
        .expect("attempt 1");
    send(&mut writer, id, 1, 1).await.expect("sent");
    prepare(&mut writer, attempt(id, 2, AttemptKind::Bump, 2))
        .await
        .expect("a bump");
    send(&mut writer, id, 2, 2).await.expect("sent");
    (writer, id)
}

fn completed_body(id: u64, attempt: u64, occurrence: u64, height: u64) -> Body {
    Body::Custody(CustodyEvent::WithdrawalCompleted {
        id,
        attempt,
        occurrence,
        block: block(height),
        network_fee: 1_410,
        txid: [u8::try_from(attempt).expect("a byte"); 32],
    })
}

#[tokio::test]
async fn a_completion_takes_the_hold_books_the_fee_and_pays_the_network_fee_from_the_fee_coins_house()
 {
    let w = world().await;
    let (mut writer, id) = Box::pin(two_attempts(&w)).await;
    for (name, result) in [
        (
            "a network_fee other than the attempt's",
            writer
                .completed(
                    id,
                    Landing {
                        network_fee: 1_411,
                        ..landing(1, 1, 210)
                    },
                    UtcMicros::new(T0 + 5_000),
                )
                .await,
        ),
        (
            "a txid other than the attempt's",
            complete(&mut writer, id, 1, 9, 210).await,
        ),
        (
            "an attempt never prepared",
            complete(&mut writer, id, 3, 3, 210).await,
        ),
    ] {
        refused(name, result);
    }
    let count = writer.records().await.expect("records").len();
    let first = complete(&mut writer, id, 1, 1, 210)
        .await
        .expect("attempt 1 is final");
    let records = writer.records().await.expect("records");
    assert_eq!(
        new_records(&records, count),
        vec![
            (Some(A), completed_body(id, 1, 1, 210)),
            btc_balance(20_000, 0),
            ledger_balance(Ledger::House, Asset::Btc, -1_410),
        ],
        "the hold leaves, the fee (0) is booked, the BTC house pays the network fee"
    );
    let count = records.len();
    assert_eq!(
        complete(&mut writer, id, 1, 1, 210)
            .await
            .expect("a repeat"),
        first
    );
    refused(
        "attempt 1 in another block while its completion is live",
        complete(&mut writer, id, 1, 1, 211).await,
    );
    refused(
        "attempt 2 while attempt 1 has the live completion",
        complete(&mut writer, id, 2, 2, 210).await,
    );
    assert_eq!(writer.records().await.expect("records").len(), count);
    assert!(
        writer.withdrawals(BTC_RAIL).is_empty(),
        "a completed withdrawal is not open"
    );
    let mut writer = restarted(&w, writer).await;
    assert_eq!(
        complete(&mut writer, id, 1, 1, 210)
            .await
            .expect("a repeat after a restart"),
        first
    );
    restarted(&w, writer).await;
}

#[tokio::test]
async fn a_usdt_completion_pays_its_network_fee_from_the_eth_house() {
    let w = world().await;
    let mut writer = usdt_writer(&w).await;
    credit(&mut writer, USDT_RAIL, usdt(5_000_000, 1), block(301))
        .await
        .expect("USDT");
    let id = writer
        .request_withdrawal(
            A,
            USDT_RAIL,
            USDT_TO.to_owned(),
            1_000_000,
            1,
            UtcMicros::new(T0 + 3_000),
        )
        .await
        .expect("a request")
        .seq();
    prepare(&mut writer, attempt(id, 1, AttemptKind::Send, 1))
        .await
        .expect("attempt 1");
    complete(&mut writer, id, 1, 1, 320)
        .await
        .expect("final, from sending");
    let written = lines(&writer).await;
    assert_eq!(
        last_balance(&written, ledger_id(Ledger::House, Asset::Eth), "ETH").0,
        "-1410",
        "gas on an ethereum rail is ETH"
    );
    assert_eq!(last_balance(&written, A, "USDT").0, "4000000");
    restarted(&w, writer).await;
}

#[tokio::test]
async fn a_paid_twice_takes_the_amount_into_debt_and_a_plain_reopening_reverses_a_completion() {
    let w = world().await;
    let (mut writer, id) = Box::pin(two_attempts(&w)).await;
    complete(&mut writer, id, 1, 1, 210)
        .await
        .expect("attempt 1 final");
    refused(
        "a paid_twice of the completed attempt",
        pay_twice(&mut writer, id, 1, 1, 210).await,
    );
    refused(
        "a paid_twice whose amount is not the withdrawal's",
        writer
            .paid_twice(id, landing(2, 2, 211), 29_999, UtcMicros::new(T0 + 5_000))
            .await,
    );
    let count = writer.records().await.expect("records").len();
    let paid = pay_twice(&mut writer, id, 2, 2, 211)
        .await
        .expect("attempt 2 landed too");
    let records = writer.records().await.expect("records");
    assert_eq!(
        new_records(&records, count)[1..],
        [
            btc_balance(-10_000, 0),
            ledger_balance(Ledger::House, Asset::Btc, -2_820),
        ],
        "the amount again, from 20,000 free into 10,000 of debt, and a second network fee"
    );
    assert_eq!(
        pay_twice(&mut writer, id, 2, 2, 211)
            .await
            .expect("a repeat"),
        paid
    );
    refused(
        "another block while the paid-twice is live",
        pay_twice(&mut writer, id, 2, 2, 212).await,
    );
    let refused_while_frozen = withdraw(&mut writer, A, 10_000, 2, T0 + 3_000)
        .await
        .expect_err("frozen by the debt");
    assert!(refused_while_frozen.is_refused());
    let reversal = unpay(&mut writer, id, 2, 1)
        .await
        .expect("its block left the chain");
    assert_eq!(
        unpay(&mut writer, id, 2, 1).await.expect("a repeat"),
        reversal
    );
    refused(
        "a reversal of a reversed record",
        unpay(&mut writer, id, 2, 2).await,
    );
    assert_eq!(
        last_balance(&lines(&writer).await, A, "BTC").0,
        "20000",
        "the reversal returned the amount and lifted the freeze"
    );
    pay_twice(&mut writer, id, 2, 2, 213)
        .await
        .expect("paid twice again, occurrence 2");
    unpay(&mut writer, id, 2, 2).await.expect("reversed again");
    let reopening = reopen(&mut writer, id, 1, 1)
        .await
        .expect("attempt 1's block left the chain");
    assert_eq!(
        reopen(&mut writer, id, 1, 1).await.expect("a repeat"),
        reopening
    );
    let written = lines(&writer).await;
    assert_eq!(last_balance(&written, A, "BTC").0, "20000");
    assert_eq!(
        last_balance(&written, ledger_id(Ledger::House, Asset::Btc), "BTC").0,
        "0",
        "every network fee returned"
    );
    let count = writer.records().await.expect("records").len();
    complete(&mut writer, id, 1, 1, 210)
        .await
        .expect("final again, in the same block");
    let records = writer.records().await.expect("records");
    assert_eq!(
        records[count].body,
        completed_body(id, 1, 2, 210),
        "a new occurrence after the reopening"
    );
    restarted(&w, writer).await;
}

#[tokio::test]
async fn a_paid_twice_attempt_completes_only_through_a_three_record_reopening() {
    let w = world().await;
    let (mut writer, id) = Box::pin(two_attempts(&w)).await;
    complete(&mut writer, id, 1, 1, 210)
        .await
        .expect("attempt 1 final");
    pay_twice(&mut writer, id, 2, 2, 211)
        .await
        .expect("attempt 2 paid twice");
    refused(
        "a completion of attempt 2 while its paid-twice record is live",
        complete(&mut writer, id, 2, 2, 211).await,
    );
    let count = writer.records().await.expect("records").len();
    let reopening = reopen(&mut writer, id, 1, 1)
        .await
        .expect("attempt 1's block left the chain");
    let records = writer.records().await.expect("records");
    let written: Vec<_> = new_records(&records, count);
    let kinds: Vec<String> = records[count..]
        .iter()
        .map(|r| {
            let v: serde_json::Value =
                serde_json::from_str(&r.to_line().expect("a line")).expect("json");
            v["kind"].as_str().expect("a kind").to_owned()
        })
        .collect();
    assert_eq!(
        kinds,
        vec![
            "withdrawal_reopened",
            "balance",
            "balance",
            "withdrawal_paid_twice_reversed",
            "balance",
            "balance",
            "withdrawal_completed",
            "balance",
            "balance",
        ],
        "three records in one transaction, a block after each"
    );
    assert_eq!(
        written[6].1,
        Body::Custody(CustodyEvent::WithdrawalCompleted {
            id,
            attempt: 2,
            occurrence: 2,
            block: block(211),
            network_fee: 1_410,
            txid: [2; 32],
        }),
        "attempt 2's paid-twice record becomes its completion"
    );
    let after = lines(&writer).await;
    assert_eq!(
        last_balance(&after, A, "BTC").0,
        "20000",
        "the hold taken once, the debt paid, the freeze lifted"
    );
    assert_eq!(
        last_balance(&after, ledger_id(Ledger::House, Asset::Btc), "BTC").0,
        "-1410",
        "attempt 2's network fee alone"
    );
    let count = records.len();
    assert_eq!(
        reopen(&mut writer, id, 1, 1).await.expect("a repeat"),
        reopening
    );
    unpay(&mut writer, id, 2, 1)
        .await
        .expect("the reversal the reopening wrote answers its key");
    refused(
        "the old paid_twice call for attempt 2, now the live completion",
        pay_twice(&mut writer, id, 2, 2, 211).await,
    );
    assert_eq!(writer.records().await.expect("records").len(), count);
    let mut writer = restarted(&w, writer).await;
    assert_eq!(
        reopen(&mut writer, id, 1, 1)
            .await
            .expect("a repeat after a restart"),
        reopening
    );
    restarted(&w, writer).await;
}

#[tokio::test]
async fn completions_and_paid_twice_records_move_net_deposits_and_n_can_go_negative() {
    for (amount, disposition) in [
        (1_000_000, "deposit_credited"),
        (1_000_001, "deposit_suspense over_limit"),
    ] {
        let w = world().await;
        let mut writer = pilot_writer(&w).await;
        for (asset, amount, nonce) in [
            (Asset::Btc, btc_faucet(), 3),
            (Asset::Usdt, usdt_faucet(), 4),
        ] {
            adjust(
                &mut writer,
                adjustment(asset, amount, AdjustReason::Gain, nonce),
            )
            .await
            .expect("the houses can pay the faucet");
        }
        assert_eq!(
            handle(&mut writer, Request::Faucet(A, 0)).await,
            Reply::Done
        );
        let id = writer
            .request_withdrawal(
                A,
                USDT_RAIL,
                USDT_TO.to_owned(),
                1_000_000,
                1,
                UtcMicros::new(T0 + 3_000),
            )
            .await
            .expect("a withdrawal of faucet USDT")
            .seq();
        prepare(&mut writer, attempt(id, 1, AttemptKind::Send, 1))
            .await
            .expect("attempt 1");
        complete(&mut writer, id, 1, 1, 320)
            .await
            .expect("N is -1,000,000");
        change(&mut writer, &usdt_net(Some(0)), 1)
            .await
            .expect("a net of 0");
        assert_eq!(
            arrived(&mut writer, usdt(amount, 30)).await,
            disposition,
            "{amount} against N -1,000,000 and a net of 0"
        );
    }
}

#[tokio::test]
async fn a_reopening_and_a_paid_twice_reversal_move_n_back_and_may_leave_it_above_net() {
    let w = world().await;
    let mut writer = pilot_writer(&w).await;
    change(&mut writer, &usdt_net(Some(3_000_000)), 1)
        .await
        .expect("a net");
    assert_eq!(
        arrived(&mut writer, usdt(3_000_000, 1)).await,
        "deposit_credited"
    );
    let id = writer
        .request_withdrawal(
            A,
            USDT_RAIL,
            USDT_TO.to_owned(),
            1_000_000,
            1,
            UtcMicros::new(T0 + 3_000),
        )
        .await
        .expect("a request")
        .seq();
    prepare(&mut writer, attempt(id, 1, AttemptKind::Send, 1))
        .await
        .expect("attempt 1");
    complete(&mut writer, id, 1, 1, 320)
        .await
        .expect("N is 2,000,000");
    assert_eq!(
        arrived(&mut writer, usdt(1_000_000, 2)).await,
        "deposit_credited",
        "the completion made room"
    );
    reopen(&mut writer, id, 1, 1)
        .await
        .expect("N is back to 4,000,000, above the net, and journaled");
    assert_eq!(
        arrived(&mut writer, usdt(1_000_000, 3)).await,
        "deposit_suspense over_limit"
    );
    restarted(&w, writer).await;
}

#[tokio::test]
async fn a_forged_completion_or_paid_twice_record_is_refused_on_replay_at_its_own_record() {
    for name in [
        "a completion whose network_fee is not its attempt's",
        "a second completion while one is live",
        "a paid-twice whose amount is not its withdrawal's",
        "a second reopening of one completion",
        "a completion of an occurrence the writer would not allocate",
    ] {
        let w = world().await;
        let (mut writer, id) = Box::pin(two_attempts(&w)).await;
        let forged = match name {
            "a completion whose network_fee is not its attempt's" => {
                vec![(
                    Some(A),
                    Body::Custody(CustodyEvent::WithdrawalCompleted {
                        id,
                        attempt: 1,
                        occurrence: 1,
                        block: block(210),
                        network_fee: 1_411,
                        txid: [1; 32],
                    }),
                )]
            }
            "a second completion while one is live" => {
                complete(&mut writer, id, 1, 1, 210).await.expect("final");
                vec![(Some(A), completed_body(id, 1, 2, 211))]
            }
            "a completion of an occurrence the writer would not allocate" => {
                vec![(Some(A), completed_body(id, 1, 2, 210))]
            }
            "a paid-twice whose amount is not its withdrawal's" => {
                complete(&mut writer, id, 1, 1, 210).await.expect("final");
                vec![(
                    Some(A),
                    Body::Custody(CustodyEvent::WithdrawalPaidTwice {
                        id,
                        attempt: 2,
                        occurrence: 1,
                        amount: 29_999,
                        block: block(211),
                        network_fee: 1_410,
                        txid: [2; 32],
                    }),
                )]
            }
            _ => {
                complete(&mut writer, id, 1, 1, 210).await.expect("final");
                reopen(&mut writer, id, 1, 1).await.expect("reopened");
                vec![(
                    Some(A),
                    Body::Custody(CustodyEvent::WithdrawalReopened {
                        id,
                        attempt: 1,
                        occurrence: 1,
                    }),
                )]
            }
        };
        let head = writer.head();
        writer
            .release()
            .await
            .expect("a clean stop gives the lease back");
        w.forge_in(RecordFormat::Two, forged).await;
        let refused = w
            .start_format_2_with("b", signed_custody(deposit_rails()))
            .await
            .expect_err(name);
        let at = Position::new(head.generation(), head.seq() + 1);
        assert!(
            refused.is_replay() && refused.to_string().starts_with(&format!("replay at {at}:")),
            "{name}: {refused}"
        );
    }
}

/// Shows N is exactly `n`: under a net of `n` + 999,999 a credit of 1,000,000 is held, so N is at
/// least `n`; under `n` + 1,000,000 the same credit is taken, so N is at most `n`. N ends at `n` +
/// 1,000,000.
async fn n_is(w: &mut Writer, n: u128, nonce: u128, txid: u8) {
    change(w, &usdt_net(Some(n + 999_999)), nonce)
        .await
        .expect("a net one under");
    assert_eq!(
        arrived(w, usdt(1_000_000, txid)).await,
        "deposit_suspense over_limit",
        "N is at least {n}"
    );
    change(w, &usdt_net(Some(n + 1_000_000)), nonce + 100)
        .await
        .expect("a net at it");
    assert_eq!(
        arrived(w, usdt(1_000_000, txid + 1)).await,
        "deposit_credited",
        "N is at most {n}"
    );
}

#[tokio::test]
async fn paid_twice_records_their_reversals_and_the_three_record_reopening_move_n() {
    let w = world().await;
    let mut writer = pilot_writer(&w).await;
    assert_eq!(
        arrived(&mut writer, usdt(3_000_000, 1)).await,
        "deposit_credited"
    );
    let now = UtcMicros::new(T0 + 5_000);
    let id = writer
        .request_withdrawal(A, USDT_RAIL, USDT_TO.to_owned(), 1_000_000, 1, now)
        .await
        .expect("a request")
        .seq();
    for (n, kind) in [(1, AttemptKind::Send), (2, AttemptKind::Bump)] {
        let byte = u8::try_from(n).expect("a byte");
        prepare(&mut writer, attempt(id, n, kind, byte))
            .await
            .expect("an attempt");
        send(&mut writer, id, n, byte).await.expect("sent");
    }
    let paid = |attempt: u64, height: u64| Landing {
        attempt,
        txid: [u8::try_from(attempt).expect("a byte"); 32],
        block: block(height),
        network_fee: 1_410,
    };
    writer
        .completed(id, paid(1, 320), now)
        .await
        .expect("a completion takes 1,000,000 out");
    n_is(&mut writer, 2_000_000, 1, 10).await;
    writer
        .paid_twice(id, paid(2, 321), 1_000_000, now)
        .await
        .expect("a paid-twice takes 1,000,000 out");
    n_is(&mut writer, 2_000_000, 2, 20).await;
    unpay(&mut writer, id, 2, 1)
        .await
        .expect("its reversal puts 1,000,000 back");
    n_is(&mut writer, 4_000_000, 3, 30).await;
    writer
        .paid_twice(id, paid(2, 322), 1_000_000, now)
        .await
        .expect("paid twice again");
    n_is(&mut writer, 4_000_000, 4, 40).await;
    reopen(&mut writer, id, 1, 1)
        .await
        .expect("three records: +1,000,000, +1,000,000, -1,000,000, each as its own call moves it");
    n_is(&mut writer, 6_000_000, 5, 50).await;
    restarted(&w, writer).await;
}

#[tokio::test]
async fn with_two_live_paid_twice_records_a_reopening_completes_the_lower_attempt() {
    let w = world().await;
    let (mut writer, id) = Box::pin(two_attempts(&w)).await;
    prepare(&mut writer, attempt(id, 3, AttemptKind::Bump, 3))
        .await
        .expect("a second bump");
    send(&mut writer, id, 3, 3).await.expect("sent");
    complete(&mut writer, id, 1, 1, 210)
        .await
        .expect("attempt 1 final");
    pay_twice(&mut writer, id, 3, 3, 212)
        .await
        .expect("attempt 3 landed too");
    pay_twice(&mut writer, id, 2, 2, 211)
        .await
        .expect("and attempt 2");
    let count = writer.records().await.expect("records").len();
    reopen(&mut writer, id, 1, 1)
        .await
        .expect("attempt 1's block left the chain");
    let records = writer.records().await.expect("records");
    let custody: Vec<Body> = records[count..]
        .iter()
        .filter(|r| matches!(r.body, Body::Custody(_)))
        .map(|r| r.body.clone())
        .collect();
    assert_eq!(
        custody,
        vec![
            Body::Custody(CustodyEvent::WithdrawalReopened {
                id,
                attempt: 1,
                occurrence: 1,
            }),
            Body::Custody(CustodyEvent::WithdrawalPaidTwiceReversed {
                id,
                attempt: 2,
                occurrence: 1,
            }),
            completed_body(id, 2, 2, 211),
        ],
        "the lower attempt's paid-twice record becomes the completion; attempt 3's stays live"
    );
    unpay(&mut writer, id, 3, 1)
        .await
        .expect("attempt 3's paid-twice record is still live");
    restarted(&w, writer).await;
}

/// A proof that each listed attempt is dead: spent by the spender with txid `byte` in block
/// `height`.
fn proof(attempts: &[u64], byte: u8, height: u64) -> Vec<ProofAttempt> {
    attempts
        .iter()
        .map(|a| ProofAttempt {
            attempt: *a,
            spenders: vec![Spender {
                block: block(height),
                txid: [byte; 32],
            }],
        })
        .collect()
}

async fn fail(
    w: &mut Writer,
    id: u64,
    proof: Vec<ProofAttempt>,
    network_fee: u128,
) -> Result<Position, WriterError> {
    w.failed(id, proof, network_fee, UtcMicros::new(T0 + 7_000))
        .await
}

async fn unfail(w: &mut Writer, id: u64, occurrence: u64) -> Result<Position, WriterError> {
    w.failure_reversed(id, occurrence, UtcMicros::new(T0 + 7_000))
        .await
}

/// [`two_attempts`] with a third attempt, a cancel (txid 3, network fee 1,410) that spent the
/// coins of both.
async fn cancelled_attempts(w: &World) -> (Writer, u64) {
    let (mut writer, id) = Box::pin(two_attempts(w)).await;
    prepare(&mut writer, attempt(id, 3, AttemptKind::Cancel, 3))
        .await
        .expect("a cancel");
    (writer, id)
}

/// The failures [`a_failure_returns_the_hold_and_the_house_pays_its_network_fee_and_a_reversal_undoes_both`]
/// refuses before its first, each writing nothing.
async fn refuse_bad_failures(writer: &mut Writer, id: u64) {
    let before = writer.records().await.expect("records").len();
    let funds = writer.engine().funds(A);
    for (name, result) in [
        (
            "a proof missing a prepared send or bump",
            fail(writer, id, proof(&[1], 3, 215), 1_410).await,
        ),
        (
            "a network_fee that is not our spenders'",
            fail(writer, id, proof(&[1, 2], 3, 215), 0).await,
        ),
        (
            "a network_fee counting a spender that is not ours",
            fail(writer, id, proof(&[1, 2], 9, 215), 1_410).await,
        ),
    ] {
        refused(name, result);
    }
    assert_eq!(
        writer.records().await.expect("records").len(),
        before,
        "a refused failure writes nothing"
    );
    assert_eq!(writer.engine().funds(A), funds, "and moves no funds");
}

/// After [`a_failure_returns_the_hold_and_the_house_pays_its_network_fee_and_a_reversal_undoes_both`]'s
/// first failure and `reversal`: a second failure is occurrence 2, the first reversal still
/// answers its repeat while the second failure is live, and the second reverses too.
async fn fail_and_reverse_again(writer: &mut Writer, id: u64, reversal: Position) {
    let count = writer.records().await.expect("records").len();
    fail(writer, id, proof(&[1, 2], 3, 217), 1_410)
        .await
        .expect("failed again");
    let records = writer.records().await.expect("records");
    assert_eq!(
        new_records(&records, count)[0],
        (
            Some(A),
            Body::Custody(CustodyEvent::WithdrawalFailed {
                id,
                occurrence: 2,
                network_fee: 1_410,
                proof: proof(&[1, 2], 3, 217),
            })
        ),
        "the second failure is occurrence 2"
    );
    assert_eq!(
        unfail(writer, id, 1)
            .await
            .expect("a repeat of the first reversal while the second failure is live"),
        reversal
    );
    unfail(writer, id, 2)
        .await
        .expect("reversed again, occurrence 2");
}

#[tokio::test]
async fn a_failure_returns_the_hold_and_the_house_pays_its_network_fee_and_a_reversal_undoes_both()
{
    let w = world().await;
    let (mut writer, id) = Box::pin(cancelled_attempts(&w)).await;
    refuse_bad_failures(&mut writer, id).await;
    let count = writer.records().await.expect("records").len();
    let failure = fail(&mut writer, id, proof(&[1, 2], 3, 215), 1_410)
        .await
        .expect("both attempts dead, the cancel ours");
    let records = writer.records().await.expect("records");
    assert_eq!(
        new_records(&records, count),
        vec![
            (
                Some(A),
                Body::Custody(CustodyEvent::WithdrawalFailed {
                    id,
                    occurrence: 1,
                    network_fee: 1_410,
                    proof: proof(&[1, 2], 3, 215),
                })
            ),
            btc_balance(50_000, 0),
            ledger_balance(Ledger::House, Asset::Btc, -1_410),
        ],
        "the hold returns and the BTC house pays the cancel's fee"
    );
    let count = writer.records().await.expect("records").len();
    let state = (
        writer.watch(BTC_RAIL),
        writer.withdrawals(BTC_RAIL),
        writer.engine().funds(A),
    );
    assert_eq!(
        fail(&mut writer, id, proof(&[1, 2], 3, 215), 1_410)
            .await
            .expect("a repeat"),
        failure
    );
    refused(
        "another proof while the failure is live",
        fail(&mut writer, id, proof(&[1, 2], 3, 216), 1_410).await,
    );
    refused(
        "a completion of a failed withdrawal",
        complete(&mut writer, id, 1, 1, 220).await,
    );
    assert_eq!(
        writer.records().await.expect("records").len(),
        count,
        "a repeat and refusals write nothing"
    );
    assert_eq!(
        (
            writer.watch(BTC_RAIL),
            writer.withdrawals(BTC_RAIL),
            writer.engine().funds(A),
        ),
        state,
        "and change nothing"
    );
    let reversal = unfail(&mut writer, id, 1)
        .await
        .expect("the spender's block left the chain");
    let written = lines(&writer).await;
    assert_eq!(
        last_balance(&written, A, "BTC").0,
        "20000",
        "the hold is taken again"
    );
    assert_eq!(
        last_balance(&written, ledger_id(Ledger::House, Asset::Btc), "BTC").0,
        "0",
        "the fee returns"
    );
    let count = writer.records().await.expect("records").len();
    let state = (
        writer.watch(BTC_RAIL),
        writer.withdrawals(BTC_RAIL),
        writer.engine().funds(A),
    );
    assert_eq!(
        unfail(&mut writer, id, 1).await.expect("a repeat"),
        reversal
    );
    refused("a reversal of no failure", unfail(&mut writer, id, 2).await);
    assert_eq!(
        writer.records().await.expect("records").len(),
        count,
        "a repeated reversal and a refused one write nothing"
    );
    assert_eq!(
        (
            writer.watch(BTC_RAIL),
            writer.withdrawals(BTC_RAIL),
            writer.engine().funds(A),
        ),
        state,
        "and change nothing"
    );
    fail_and_reverse_again(&mut writer, id, reversal).await;
    restarted(&w, writer).await;
}

#[tokio::test]
async fn a_failure_pays_the_accounts_debt_first_and_its_reversal_takes_the_hold_into_debt() {
    let w = world().await;
    let (mut writer, id) = Box::pin(cancelled_attempts(&w)).await;
    remove(&mut writer, &btc(ADDRESS_A, 50_000, 1), 1)
        .await
        .expect("the credit is removed, 20,000 free and 30,000 into debt");
    assert_eq!(
        last_balance(&lines(&writer).await, A, "BTC").0,
        "-30000",
        "the debt"
    );
    let count = writer.records().await.expect("records").len();
    fail(&mut writer, id, proof(&[1, 2], 3, 215), 1_410)
        .await
        .expect("both attempts dead");
    let records = writer.records().await.expect("records");
    assert_eq!(
        new_records(&records, count)[1..],
        [
            btc_balance(0, 0),
            ledger_balance(Ledger::House, Asset::Btc, -1_410),
        ],
        "the returned hold pays the debt"
    );
    unfail(&mut writer, id, 1)
        .await
        .expect("the spender's block left the chain");
    assert_eq!(
        last_balance(&lines(&writer).await, A, "BTC").0,
        "-30000",
        "the hold is taken again, into debt"
    );
    let frozen = withdraw(&mut writer, A, 1, 2, T0 + 3_000)
        .await
        .expect_err("frozen by the debt");
    assert!(frozen.is_refused(), "{frozen:?}");
    restarted(&w, writer).await;
}

#[tokio::test]
async fn a_failure_spent_by_two_of_our_cancels_charges_both_their_fees() {
    let w = world().await;
    let (mut writer, id) = Box::pin(cancelled_attempts(&w)).await;
    send(&mut writer, id, 3, 3)
        .await
        .expect("the first cancel sent");
    prepare(&mut writer, attempt(id, 4, AttemptKind::Cancel, 4))
        .await
        .expect("a second cancel");
    let both = |height| {
        vec![
            ProofAttempt {
                attempt: 1,
                spenders: vec![Spender {
                    block: block(height),
                    txid: [3; 32],
                }],
            },
            ProofAttempt {
                attempt: 2,
                spenders: vec![Spender {
                    block: block(height),
                    txid: [4; 32],
                }],
            },
        ]
    };
    refused(
        "one cancel's fee where two of ours spent",
        fail(&mut writer, id, both(215), 1_410).await,
    );
    fail(&mut writer, id, both(215), 2_820)
        .await
        .expect("both cancels' fees");
    assert_eq!(
        last_balance(
            &lines(&writer).await,
            ledger_id(Ledger::House, Asset::Btc),
            "BTC"
        )
        .0,
        "-2820"
    );
    restarted(&w, writer).await;
}

#[tokio::test]
async fn a_usdt_failure_charges_the_eth_house_and_its_reversal_returns_the_fee() {
    let w = world().await;
    let mut writer = usdt_writer(&w).await;
    credit(&mut writer, USDT_RAIL, usdt(5_000_000, 1), block(301))
        .await
        .expect("USDT");
    let id = writer
        .request_withdrawal(
            A,
            USDT_RAIL,
            USDT_TO.to_owned(),
            1_000_000,
            1,
            UtcMicros::new(T0 + 3_000),
        )
        .await
        .expect("a request")
        .seq();
    prepare(&mut writer, attempt(id, 1, AttemptKind::Send, 1))
        .await
        .expect("attempt 1");
    send(&mut writer, id, 1, 1).await.expect("sent");
    prepare(&mut writer, attempt(id, 2, AttemptKind::Cancel, 2))
        .await
        .expect("a cancel");
    fail(&mut writer, id, proof(&[1], 2, 320), 1_410)
        .await
        .expect("the send is dead, spent by our cancel");
    let written = lines(&writer).await;
    assert_eq!(
        last_balance(&written, ledger_id(Ledger::House, Asset::Eth), "ETH").0,
        "-1410",
        "gas on an ethereum rail is ETH"
    );
    assert_eq!(
        last_balance(&written, A, "USDT").0,
        "5000000",
        "the hold returns"
    );
    unfail(&mut writer, id, 1)
        .await
        .expect("the spender's block left the chain");
    let written = lines(&writer).await;
    assert_eq!(
        last_balance(&written, ledger_id(Ledger::House, Asset::Eth), "ETH").0,
        "0",
        "the fee returns to the ETH house"
    );
    assert_eq!(last_balance(&written, A, "USDT").0, "4000000");
    restarted(&w, writer).await;
}

#[tokio::test]
async fn a_failure_whose_spenders_are_none_of_ours_has_no_network_fee() {
    let w = world().await;
    let (mut writer, id) = Box::pin(two_attempts(&w)).await;
    refused(
        "a fee of 1 with no spender ours",
        fail(&mut writer, id, proof(&[1, 2], 9, 215), 1).await,
    );
    fail(&mut writer, id, proof(&[1, 2], 9, 215), 0)
        .await
        .expect("the coins went elsewhere");
    assert_eq!(last_balance(&lines(&writer).await, A, "BTC").0, "50000");
    let requested = withdraw(&mut writer, A, 30_000, 2, T0 + 3_000)
        .await
        .expect("a second request")
        .seq();
    refused(
        "a failure of a withdrawal still requested",
        fail(&mut writer, requested, Vec::new(), 0).await,
    );
    restarted(&w, writer).await;
}

#[tokio::test]
async fn a_forged_failure_record_is_refused_on_replay_at_its_own_record() {
    for name in [
        "a failure whose network_fee is not its spenders'",
        "a failure whose proof misses an attempt",
    ] {
        let w = world().await;
        let (writer, id) = Box::pin(cancelled_attempts(&w)).await;
        let (attempts, network_fee) = if name.contains("misses") {
            (vec![1], 1_410)
        } else {
            (vec![1, 2], 0)
        };
        let forged = vec![(
            Some(A),
            Body::Custody(CustodyEvent::WithdrawalFailed {
                id,
                occurrence: 1,
                network_fee,
                proof: proof(&attempts, 3, 215),
            }),
        )];
        let head = writer.head();
        writer
            .release()
            .await
            .expect("a clean stop gives the lease back");
        w.forge_in(RecordFormat::Two, forged).await;
        let refused = w
            .start_format_2_with("b", signed_custody(deposit_rails()))
            .await
            .expect_err(name);
        let at = Position::new(head.generation(), head.seq() + 1);
        assert!(
            refused.is_replay() && refused.to_string().starts_with(&format!("replay at {at}:")),
            "{name}: {refused}"
        );
    }
}

/// Three BTC withdrawals of 30,000 by A, each with a send (txid 1) and a bump (txid 2) sent.
async fn three_withdrawals(writer: &mut Writer) -> Vec<u64> {
    let mut ids = Vec::new();
    for client_id in 1..=3 {
        let id = withdraw(writer, A, 30_000, client_id, T0 + 3_000)
            .await
            .expect("a request")
            .seq();
        for (n, kind) in [(1, AttemptKind::Send), (2, AttemptKind::Bump)] {
            let byte = u8::try_from(n).expect("a byte");
            prepare(writer, attempt(id, n, kind, byte))
                .await
                .expect("an attempt");
            send(writer, id, n, byte).await.expect("sent");
        }
        ids.push(id);
    }
    ids
}

/// The dispositions, outcomes and failures of [`watch_returns_every_disposition_and_withdrawal_of_the_rail_with_its_liveness`].
async fn watched_journal(writer: &mut Writer) -> Vec<u64> {
    let removed = btc(ADDRESS_A, 10_000, 2);
    credit(writer, BTC_RAIL, removed.clone(), block(201))
        .await
        .expect("a credit");
    remove(writer, &removed, 1).await.expect("removed");
    let twice = btc(ADDRESS_A, 10_000, 4);
    credit(writer, BTC_RAIL, twice.clone(), block(202))
        .await
        .expect("a credit");
    remove(writer, &twice, 1).await.expect("removed");
    credit(writer, BTC_RAIL, twice, block(203))
        .await
        .expect("journaled again");
    credit(writer, BTC_RAIL, btc(ADDRESS_A, 10_000, 3), block(204))
        .await
        .expect("a lower txid journaled later");
    for (identity, name) in [
        (btc(ADDRESS_A, 9_999, 5), "below the minimum"),
        (btc(NOBODY, 70_000, 6), "to no account"),
        (btc(HOUSE_BTC, 2_000_000, 7), "the house's"),
        (btc(ADDRESS_A, 2_100_000_000_000_001, 8), "over the ceiling"),
    ] {
        credit(writer, BTC_RAIL, identity, block(205))
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"));
    }
    writer.request_address(A, USDT_RAIL).expect("asked");
    writer
        .address(
            A,
            USDT_RAIL,
            USDT_ADDRESS_A.to_owned(),
            UtcMicros::new(T0 + 2_000),
        )
        .await
        .expect("bound");
    credit(writer, USDT_RAIL, usdt(5_000_000, 7), block(301))
        .await
        .expect("another rail's credit");
    writer
        .request_withdrawal(
            A,
            USDT_RAIL,
            USDT_TO.to_owned(),
            1_000_000,
            4,
            UtcMicros::new(T0 + 3_000),
        )
        .await
        .expect("another rail's withdrawal");
    let ids = three_withdrawals(writer).await;
    complete(writer, ids[0], 1, 1, 210).await.expect("final");
    pay_twice(writer, ids[0], 2, 2, 211)
        .await
        .expect("paid twice");
    unpay(writer, ids[0], 2, 1).await.expect("reversed");
    reopen(writer, ids[0], 1, 1).await.expect("reopened");
    complete(writer, ids[0], 1, 1, 212)
        .await
        .expect("final again");
    complete(writer, ids[1], 1, 1, 213).await.expect("final");
    pay_twice(writer, ids[1], 2, 2, 214)
        .await
        .expect("paid twice");
    prepare(writer, attempt(ids[2], 3, AttemptKind::Cancel, 3))
        .await
        .expect("a cancel");
    fail(writer, ids[2], proof(&[1, 2], 3, 215), 1_410)
        .await
        .expect("failed");
    unfail(writer, ids[2], 1).await.expect("reversed");
    fail(writer, ids[2], proof(&[1, 2], 3, 216), 1_410)
        .await
        .expect("failed again");
    ids
}

/// The dispositions [`watched_journal`] leaves on the BTC rail, in journal order.
fn watched_dispositions() -> Vec<(Identity, u64, Disposed, Block, bool)> {
    vec![
        (
            btc(ADDRESS_A, 200_000, 1),
            1,
            Disposed::Credited,
            block(201),
            true,
        ),
        (
            btc(ADDRESS_A, 10_000, 2),
            1,
            Disposed::Credited,
            block(201),
            false,
        ),
        (
            btc(ADDRESS_A, 10_000, 4),
            2,
            Disposed::Credited,
            block(203),
            true,
        ),
        (
            btc(ADDRESS_A, 10_000, 3),
            1,
            Disposed::Credited,
            block(204),
            true,
        ),
        (
            btc(ADDRESS_A, 9_999, 5),
            1,
            Disposed::Suspense(SuspenseReason::BelowMinimum),
            block(205),
            true,
        ),
        (
            btc(NOBODY, 70_000, 6),
            1,
            Disposed::Suspense(SuspenseReason::UnassignedAddress),
            block(205),
            true,
        ),
        (
            btc(HOUSE_BTC, 2_000_000, 7),
            1,
            Disposed::House,
            block(205),
            true,
        ),
        (
            btc(ADDRESS_A, 2_100_000_000_000_001, 8),
            1,
            Disposed::Quarantined(QuarantineReason::OverCeiling),
            block(205),
            true,
        ),
    ]
}

/// Each watched disposition as (txid's first byte, occurrence, kind, height, live).
fn disposition_rows(watch: &Watch) -> Vec<(Identity, u64, Disposed, Block, bool)> {
    watch
        .dispositions
        .iter()
        .map(|d| (d.identity.clone(), d.occurrence, d.kind, d.block, d.live))
        .collect()
}

/// Each watched withdrawal's outcomes as [`Outcome`] rows.
fn outcome_rows(watch: &Watch) -> Vec<Vec<Outcome>> {
    watch
        .withdrawals
        .iter()
        .map(|v| {
            v.outcomes
                .iter()
                .map(|o| {
                    (
                        o.paid_twice,
                        o.attempt,
                        o.occurrence,
                        o.txid,
                        o.block,
                        o.network_fee,
                        o.live,
                    )
                })
                .collect()
        })
        .collect()
}

#[tokio::test]
async fn watch_returns_every_disposition_and_withdrawal_of_the_rail_with_its_liveness() {
    let w = world().await;
    let mut writer = funded_writer(&w, 200_000).await;
    let ids = watched_journal(&mut writer).await;
    let watched = writer.watch(BTC_RAIL);
    let dispositions = disposition_rows(&watched);
    assert_eq!(
        dispositions,
        watched_dispositions(),
        "the latest occurrence of each transfer in journal order, removed ones too, and no other rail's"
    );
    let outcomes = outcome_rows(&watched);
    assert_eq!(
        outcomes,
        vec![
            vec![
                (false, 1, 1, [1; 32], block(210), 1_410, false),
                (false, 1, 2, [1; 32], block(212), 1_410, true),
                (true, 2, 1, [2; 32], block(211), 1_410, false),
            ],
            vec![
                (false, 1, 1, [1; 32], block(213), 1_410, true),
                (true, 2, 1, [2; 32], block(214), 1_410, true)
            ],
            vec![],
        ],
        "completions and paid-twice records with their liveness, an older live completion beside a newer paid-twice"
    );
    let failures: Vec<(u64, Vec<ProofAttempt>, bool)> = watched.withdrawals[2]
        .failures
        .iter()
        .map(|f| (f.occurrence, f.proof.clone(), f.live))
        .collect();
    assert_eq!(
        failures,
        vec![
            (1, proof(&[1, 2], 3, 215), false),
            (2, proof(&[1, 2], 3, 216), true)
        ]
    );
    assert_eq!(
        watched.withdrawals.iter().map(|v| v.id).collect::<Vec<_>>(),
        ids,
        "no other rail's withdrawal"
    );
    let writer = restarted(&w, writer).await;
    assert_eq!(writer.watch(BTC_RAIL), watched, "the same after a restart");
}

fn markets(max_lots: u64, max_open: u32, prices: (u64, u64), max_value: u128) -> Limits {
    Limits::certification().with_markets(MarketLimits {
        max_lots,
        max_open,
        max_price: prices.1,
        max_value,
        min_price: prices.0,
    })
}

fn max_lots(lots: u64) -> Limits {
    markets(lots, 200, (1, 10_000_000_000), 1_000_000_000_000)
}

fn sell(client_id: u64, price: u64, lots: u64) -> Request {
    place(A, client_id, Side::Sell, price, lots)
}

async fn market_writer(w: &World) -> Writer {
    let mut writer = bound_writer(w).await;
    handle(&mut writer, Request::OpenAccount(B)).await;
    credit(
        &mut writer,
        BTC_RAIL,
        btc(ADDRESS_A, 300_000_000, 1),
        block(201),
    )
    .await
    .expect("3 BTC for A");
    writer
}

async fn usdt_for_b(writer: &mut Writer) {
    let now = UtcMicros::new(T0 + 2_000);
    writer.request_address(B, USDT_RAIL).expect("asked");
    writer
        .address(B, USDT_RAIL, USDT_ADDRESS_B.to_owned(), now)
        .await
        .expect("bound");
    credit(writer, USDT_RAIL, usdt_to_b(200_000_000_000, 2), block(202))
        .await
        .expect("200,000 USDT for B");
}

async fn next_batch(w: &mut Writer, n: u64) {
    let scheduled = T0 + 120_000_000 + n * 60_000_000;
    w.seal(
        UtcMicros::new(scheduled),
        UtcMicros::new(scheduled + 100),
        REF,
    )
    .await
    .expect("seal");
    w.outcome(UtcMicros::new(scheduled + 200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("outcome");
}

async fn refused_with(w: &mut Writer, request: Request) -> Reject {
    match handle(w, request).await {
        Reply::Rejected(why) => why,
        other => panic!("expected a rejection, got {other:?}"),
    }
}

async fn last_of(w: &Writer, kind: &str) -> serde_json::Value {
    lines(w)
        .await
        .iter()
        .rev()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).expect("json"))
        .find(|v| v["kind"] == kind)
        .unwrap_or_else(|| panic!("no {kind}"))
}

#[tokio::test]
async fn a_format_2_launch_its_listing_and_each_seal_are_rule_version_2_with_certifications_markets()
 {
    let w = world().await;
    let mut writer = market_writer(&w).await;
    let written = lines(&writer).await;
    let launch: serde_json::Value = serde_json::from_str(&written[0]).expect("json");
    assert_eq!(launch["body"]["rule_version"], 2);
    assert_eq!(
        launch["body"]["markets"],
        serde_json::json!({"BTC-USDT": {"max_lots": 10_000, "max_open": 200, "max_price": 10_000_000_000_u64, "max_value": "1000000000000", "min_price": 1}})
    );
    let listing: serde_json::Value = serde_json::from_str(&written[1]).expect("json");
    assert_eq!(listing["body"]["rule_version"], 2);
    assert_eq!(listing["body"]["max_lots"], 10_000_000, "the listing term");
    next_batch(&mut writer, 1).await;
    assert_eq!(last_of(&writer, "seal").await["body"]["rule_version"], 2);
    restarted(&w, writer).await;
}

#[tokio::test]
async fn the_batch_open_at_an_upgrade_stays_version_1_until_its_seal() {
    let w = world().await;
    let mut first = w.start("a").await;
    handle(&mut first, Request::OpenAccount(A)).await;
    handle(&mut first, Request::Faucet(A, 0)).await;
    accepted(&mut first, place(A, 1, Side::Sell, 10_000_000, 1)).await;
    let sealed = first
        .seal(
            UtcMicros::new(T0 + 60_000_000),
            UtcMicros::new(T0 + 60_000_100),
            REF,
        )
        .await
        .expect("a format-1 seal");
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut upgraded = w
        .start_format_2_with("b", signed_custody(regtest()))
        .await
        .expect("the upgrade");
    let outcome = last_of(&upgraded, "outcome").await;
    assert_eq!(
        outcome["body"]["batch_seq"],
        sealed.seq(),
        "the outcome names the format-1 seal"
    );
    let now = UtcMicros::new(T0 + 100_002_000);
    upgraded.request_address(A, BTC_RAIL).expect("asked");
    upgraded
        .address(A, BTC_RAIL, ADDRESS_A.to_owned(), now)
        .await
        .expect("bound");
    credit(
        &mut upgraded,
        BTC_RAIL,
        btc(ADDRESS_A, 300_000_000, 1),
        block(201),
    )
    .await
    .expect("3 BTC for A");
    accepted(&mut upgraded, sell(2, 10_000_000, 10_001)).await;
    next_batch(&mut upgraded, 1).await;
    assert_eq!(
        last_of(&upgraded, "seal").await["body"]["rule_version"],
        1,
        "the batch open at the upgrade is sealed as version 1"
    );
    assert_eq!(
        refused_with(&mut upgraded, sell(3, 10_000_000, 10_001)).await,
        Reject::TooLarge,
        "the next batch is version 2, under certification's markets"
    );
    accepted(&mut upgraded, sell(4, 10_000_000, 10_000)).await;
    next_batch(&mut upgraded, 2).await;
    assert_eq!(last_of(&upgraded, "seal").await["body"]["rule_version"], 2);
    let count = upgraded.records().await.expect("records").len();
    upgraded
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let again = w
        .start_format_2_with("c", signed_custody(regtest()))
        .await
        .expect("the upgraded journal replays");
    assert_eq!(again.records().await.expect("records").len(), count);
}

#[tokio::test]
async fn version_2_checks_size_price_range_and_value_in_order_and_replacements_meet_them() {
    let w = world().await;
    let mut writer = market_writer(&w).await;
    accepted(&mut writer, sell(1, 10_000_000, 10_000)).await;
    assert_eq!(
        refused_with(&mut writer, sell(2, 10_000_000, 10_001)).await,
        Reject::TooLarge
    );
    change(
        &mut writer,
        &markets(10_000, 200, (9_500_000, 10_500_000), 10_000_000_000),
        1,
    )
    .await
    .expect("a narrower range and a value limit");
    next_batch(&mut writer, 1).await;
    for (client, price) in [(3, 9_500_000), (4, 10_500_000)] {
        accepted(&mut writer, sell(client, price, 1)).await;
    }
    for (client, price) in [(5, 9_499_999), (6, 10_500_001)] {
        assert_eq!(
            refused_with(&mut writer, sell(client, price, 1)).await,
            Reject::PriceRange,
            "{price}"
        );
    }
    let thousand = accepted(&mut writer, sell(7, 10_000_000, 1_000)).await;
    assert_eq!(
        refused_with(&mut writer, sell(8, 10_000_000, 1_001)).await,
        Reject::ValueTooLarge
    );
    for (client, price, lots, why) in [
        (9, 20_000_000, 0, Reject::ZeroSize),
        (10, 20_000_000, 10_001, Reject::TooLarge),
        (11, 10_500_001, 1_001, Reject::PriceRange),
    ] {
        assert_eq!(
            refused_with(&mut writer, sell(client, price, lots)).await,
            why
        );
    }
    let no_reference = writer
        .handle(
            sell(12, 10_000_000, 1_001),
            UtcMicros::new(T0 + 1_000),
            None,
        )
        .await
        .expect("handled")
        .answer
        .reply;
    assert_eq!(
        no_reference,
        Reply::Rejected(Reject::ValueTooLarge),
        "the value check comes before the reference"
    );
    assert_eq!(
        handle(&mut writer, sell(7, 20_000_000, 10_001)).await,
        Reply::Accepted { order: thousand },
        "a repeated client order id gets its first answer"
    );
    assert_eq!(
        refused_with(
            &mut writer,
            place(AccountId::new(99), 1, Side::Sell, 20_000_000, 10_001)
        )
        .await,
        Reject::UnknownAccount
    );
    let before = writer.engine().open_orders(A);
    let funds = writer.engine().funds(A);
    for (price, lots, why) in [
        (10_000_000, 10_001, Reject::TooLarge),
        (10_500_001, 1_000, Reject::PriceRange),
        (10_000_001, 1_000, Reject::ValueTooLarge),
    ] {
        let reply = handle(
            &mut writer,
            Request::Modify {
                account: A,
                order: thousand,
                price: Price::new(price),
                lots: Lots::new(lots),
                expected: Lots::new(1_000),
            },
        )
        .await;
        assert_eq!(reply, Reply::Rejected(why), "{price} {lots}");
        assert_eq!(writer.engine().open_orders(A), before, "the original stays");
        assert_eq!(writer.engine().funds(A), funds, "with its reserve");
    }
    assert_eq!(
        last_of(&writer, "request_refused").await["body"]["reason"],
        "value_too_large"
    );
    restarted(&w, writer).await;
}

#[tokio::test]
async fn a_market_limit_change_waits_for_the_next_seal_and_resting_orders_stay_and_fill() {
    let w = world().await;
    let mut writer = market_writer(&w).await;
    usdt_for_b(&mut writer).await;
    change(&mut writer, &max_lots(100), 1)
        .await
        .expect("both operators lower max_lots");
    let early = accepted(&mut writer, sell(1, 10_000_000, 101)).await;
    writer
        .seal_skipped(
            UtcMicros::new(T0 + 150_000_000),
            UtcMicros::new(T0 + 150_000_000),
            SkipReason::Late,
        )
        .await
        .expect("a skipped seal");
    accepted(&mut writer, sell(2, 10_000_000, 101)).await;
    next_batch(&mut writer, 1).await;
    assert_eq!(
        refused_with(&mut writer, sell(3, 10_000_000, 101)).await,
        Reject::TooLarge
    );
    assert!(
        writer
            .engine()
            .open_orders(A)
            .iter()
            .any(|o| o.id == early && o.lots == Lots::new(101)),
        "the order accepted before rests"
    );
    accepted(&mut writer, place(B, 1, Side::Buy, 10_000_000, 100)).await;
    next_batch(&mut writer, 2).await;
    assert!(
        writer
            .engine()
            .open_orders(A)
            .iter()
            .any(|o| o.id == early && o.lots == Lots::new(1)),
        "and fills: {:?}",
        writer.engine().open_orders(A)
    );
    restarted(&w, writer).await;
}

#[tokio::test]
async fn next_is_replaced_kept_or_cancelled_and_a_change_of_nothing_is_refused() {
    let w = world().await;
    let mut writer = market_writer(&w).await;
    change(&mut writer, &max_lots(100), 1).await.expect("next");
    change(&mut writer, &max_lots(50), 2)
        .await
        .expect("a second change replaces next");
    next_batch(&mut writer, 1).await;
    assert_eq!(
        refused_with(&mut writer, sell(1, 10_000_000, 51)).await,
        Reject::TooLarge
    );
    accepted(&mut writer, sell(2, 10_000_000, 50)).await;
    change(&mut writer, &max_lots(10_000), 3)
        .await
        .expect("next");
    change(&mut writer, &max_lots(50), 4)
        .await
        .expect("the markets in force, which clears next");
    next_batch(&mut writer, 2).await;
    assert_eq!(
        refused_with(&mut writer, sell(3, 10_000_000, 51)).await,
        Reject::TooLarge,
        "nothing moved in at the seal"
    );
    let before = lines(&writer).await.len();
    let refused = change(&mut writer, &max_lots(50), 5)
        .await
        .expect_err("equal to the limits in force, with none next");
    assert!(refused.is_refused(), "{refused:?}");
    change(&mut writer, &max_lots(200), 7).await.expect("next");
    let refused = change(&mut writer, &max_lots(200), 8)
        .await
        .expect_err("equal to the effective next");
    assert!(refused.is_refused(), "{refused:?}");
    assert_eq!(
        lines(&writer).await.len(),
        before + 1,
        "only the one change was written"
    );
    let asset_only = max_lots(200).with(
        Asset::Btc,
        AssetLimits {
            ceiling: 2_100_000_000_000_000,
            day: Some(1_000_000),
            exchange_day: None,
            net: None,
        },
    );
    change(&mut writer, &asset_only, 9)
        .await
        .expect("an asset-only change carrying next keeps it");
    next_batch(&mut writer, 3).await;
    accepted(&mut writer, sell(4, 10_000_000, 200)).await;
    assert_eq!(
        refused_with(&mut writer, sell(5, 10_000_000, 201)).await,
        Reject::TooLarge
    );
    change(
        &mut writer,
        &max_lots(10_000).with(Asset::Btc, asset_only.get(Asset::Btc)),
        10,
    )
    .await
    .expect("next");
    change(
        &mut writer,
        &asset_only.with(Asset::Btc, Limits::certification().get(Asset::Btc)),
        11,
    )
    .await
    .expect("an asset-only change carrying the markets in force cancels next");
    next_batch(&mut writer, 4).await;
    assert_eq!(
        refused_with(&mut writer, sell(6, 10_000_000, 201)).await,
        Reject::TooLarge,
        "the cancelled change never moved in"
    );
    restarted(&w, writer).await;
}

#[tokio::test]
async fn a_lowered_max_open_keeps_the_orders_and_refuses_new_ones_until_fewer_are_open() {
    let w = world().await;
    let mut writer = market_writer(&w).await;
    let first = accepted(&mut writer, sell(1, 10_000_000, 1)).await;
    let second = accepted(&mut writer, sell(2, 10_000_000, 1)).await;
    change(
        &mut writer,
        &markets(10_000, 1, (1, 10_000_000_000), 1_000_000_000_000),
        1,
    )
    .await
    .expect("max_open 1");
    next_batch(&mut writer, 1).await;
    assert_eq!(writer.engine().open_orders(A).len(), 2, "both rest");
    let replaced = handle(
        &mut writer,
        Request::Modify {
            account: A,
            order: second,
            price: Price::new(10_100_000),
            lots: Lots::new(1),
            expected: Lots::new(1),
        },
    )
    .await;
    let Reply::Replaced { new: second, .. } = replaced else {
        panic!("a replacement is never too_many_open: {replaced:?}")
    };
    assert_eq!(
        refused_with(&mut writer, sell(3, 10_000_000, 1)).await,
        Reject::TooManyOpen
    );
    handle(
        &mut writer,
        Request::Cancel {
            account: A,
            order: first,
        },
    )
    .await;
    assert_eq!(
        refused_with(&mut writer, sell(4, 10_000_000, 1)).await,
        Reject::TooManyOpen,
        "one open is still max_open"
    );
    handle(
        &mut writer,
        Request::Cancel {
            account: A,
            order: second,
        },
    )
    .await;
    accepted(&mut writer, sell(5, 10_000_000, 1)).await;
    restarted(&w, writer).await;
}

async fn queued_replacement(w: &mut Writer, order: OrderId) {
    let reply = handle(
        w,
        Request::Modify {
            account: A,
            order,
            price: Price::new(10_100_000),
            lots: Lots::new(100),
            expected: Lots::new(100),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Queued { .. }), "{reply:?}");
}

async fn seal_now(w: &mut Writer, n: u64) {
    let scheduled = T0 + 120_000_000 + n * 60_000_000;
    w.seal(
        UtcMicros::new(scheduled),
        UtcMicros::new(scheduled + 100),
        REF,
    )
    .await
    .expect("seal");
}

async fn outcome_now(w: &mut Writer, n: u64) {
    w.outcome(
        UtcMicros::new(T0 + 120_000_200 + n * 60_000_000),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("outcome");
}

#[tokio::test]
async fn a_queued_replacement_meets_the_limits_of_the_batch_it_runs_in() {
    let w = world().await;
    let mut writer = market_writer(&w).await;
    let order = accepted(&mut writer, sell(1, 10_000_000, 100)).await;
    seal_now(&mut writer, 1).await;
    queued_replacement(&mut writer, order).await;
    change(&mut writer, &max_lots(50), 1)
        .await
        .expect("set between the seal and its outcome");
    outcome_now(&mut writer, 1).await;
    assert_eq!(
        last_of(&writer, "order_replaced").await["body"]["order"],
        u64::try_from(order.get()).expect("an order id"),
        "the limits in force at the seal take it"
    );
    let mut writer = restarted(&w, writer).await;
    next_batch(&mut writer, 2).await;
    assert_eq!(
        refused_with(&mut writer, sell(2, 10_000_000, 51)).await,
        Reject::TooLarge,
        "the change moved in at the next seal"
    );

    let w = world().await;
    let mut writer = market_writer(&w).await;
    let order = accepted(&mut writer, sell(1, 10_000_000, 100)).await;
    change(&mut writer, &max_lots(50), 1)
        .await
        .expect("set before the seal");
    seal_now(&mut writer, 1).await;
    queued_replacement(&mut writer, order).await;
    outcome_now(&mut writer, 1).await;
    let refused = last_of(&writer, "request_refused").await;
    assert_eq!(refused["body"]["reason"], "too_large", "{refused}");
    restarted(&w, writer).await;
}

#[tokio::test]
async fn a_recovery_keeps_the_market_limits_in_force_and_next() {
    let w = world().await;
    let mut writer = market_writer(&w).await;
    change(&mut writer, &max_lots(100), 1).await.expect("next");
    let parent = Checkpoint::new(
        writer.head(),
        writer
            .records()
            .await
            .expect("records")
            .last()
            .expect("a record")
            .hash()
            .expect("a hash"),
    );
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut db = JournalDb::connect(&w.writer_url, "recovery", LEASE)
        .await
        .expect("the lease is free");
    let (_, record) = Chain::recover(
        Generation::new(0x4d5e_6f7a_8b9c_0d1e_2f3a_4b5c_6d7e_8f9a),
        parent,
        RecordFormat::Two,
        Vec::new(),
        UtcMicros::new(T0 + 90_000_000),
        None,
    )
    .expect("a recovery record");
    db.append(&[record]).await.expect("append");
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    let mut writer = w
        .start_format_2_with("c", signed_custody(deposit_rails()))
        .await
        .expect("the recovered journal replays");
    accepted(&mut writer, sell(1, 10_000_000, 101)).await;
    next_batch(&mut writer, 1).await;
    assert_eq!(
        refused_with(&mut writer, sell(2, 10_000_000, 101)).await,
        Reject::TooLarge,
        "next survived the recovery and moved in at its generation's first seal"
    );
}

fn forged_order(reason: Option<Reject>, price: u64, lots: u64) -> Body {
    let (client_id, side, tif, reference) = (90, Side::Sell, TimeInForce::GoodTillCancelled, REF);
    let (price, lots) = (Price::new(price), Lots::new(lots));
    match reason {
        None => Body::OrderAccepted {
            client_id,
            side,
            price,
            lots,
            tif,
            reference,
        },
        Some(reason) => Body::OrderRejected {
            client_id,
            side,
            price,
            lots,
            tif,
            reference,
            reason,
        },
    }
}

#[tokio::test]
async fn replay_takes_a_whole_accepted_sell_within_max_lots_and_refuses_one_past_it() {
    let sell_of = |lots: u64| {
        let reserved = u128::from(lots) * 10_000;
        vec![
            (Some(A), forged_order(None, 10_000_000, lots)),
            (
                Some(A),
                Body::CustodyBalance(CustodyBalance {
                    asset: Asset::Btc,
                    available: 300_000_000 - i128::try_from(reserved).expect("small"),
                    held: 0,
                    reserved,
                    book: true,
                }),
            ),
        ]
    };
    for (lots, taken) in [(10_000, true), (10_001, false)] {
        let w = world().await;
        let writer = market_writer(&w).await;
        writer
            .release()
            .await
            .expect("a clean stop gives the lease back");
        w.forge_in(RecordFormat::Two, sell_of(lots)).await;
        let started = w
            .start_format_2_with("b", signed_custody(deposit_rails()))
            .await;
        assert_eq!(
            started.is_ok(),
            taken,
            "a whole accepted sell of {lots} lots, with its balance: {:?}",
            started.err()
        );
    }
}

#[tokio::test]
async fn replay_refuses_order_records_the_market_limits_contradict() {
    let order = forged_order;
    for (name, body) in [
        (
            "a too_large that fits",
            order(Some(Reject::TooLarge), 10_000_000, 10),
        ),
        (
            "a price_range in range",
            order(Some(Reject::PriceRange), 10_000_000, 1),
        ),
        (
            "a value_too_large that fits",
            order(Some(Reject::ValueTooLarge), 10_000_000, 1),
        ),
        (
            "a value_too_large that is too_large first",
            order(Some(Reject::ValueTooLarge), 10_000_000_000, 10_001),
        ),
    ] {
        let w = world().await;
        let writer = market_writer(&w).await;
        let head = writer.head();
        writer
            .release()
            .await
            .expect("a clean stop gives the lease back");
        w.forge_in(RecordFormat::Two, vec![(Some(A), body)]).await;
        let refused = w
            .start_format_2_with("b", signed_custody(deposit_rails()))
            .await
            .expect_err(name);
        let at = Position::new(head.generation(), head.seq() + 1);
        assert!(
            refused.is_replay() && refused.to_string().starts_with(&format!("replay at {at}:")),
            "{name}: {refused}"
        );
    }
    for reason in [Reject::PriceRange, Reject::ValueTooLarge] {
        let w = world().await;
        let mut first = w.start("a").await;
        handle(&mut first, Request::OpenAccount(A)).await;
        first
            .release()
            .await
            .expect("a clean stop gives the lease back");
        let upgraded = w
            .start_format_2_with("b", signed_custody(regtest()))
            .await
            .expect("the upgrade");
        let head = upgraded.head();
        upgraded
            .release()
            .await
            .expect("a clean stop gives the lease back");
        w.forge_in(
            RecordFormat::Two,
            vec![(Some(A), order(Some(reason), 20_000_000_000, 1))],
        )
        .await;
        let refused = w
            .start_format_2_with("c", signed_custody(regtest()))
            .await
            .expect_err("the batch open at the upgrade is version 1");
        let at = Position::new(head.generation(), head.seq() + 1);
        assert!(
            refused.is_replay() && refused.to_string().starts_with(&format!("replay at {at}:")),
            "{reason:?}: {refused}"
        );
    }
}

async fn starts_after_a_forged_seal(
    w: &World,
    format: RecordFormat,
    rule_version: u32,
    holder: &str,
) -> bool {
    w.forge_seal_as("BTC-USDT", format, rule_version, T0 + 3_600_000_000)
        .await;
    match format {
        RecordFormat::One => {
            let db = JournalDb::connect(&w.writer_url, holder, LEASE)
                .await
                .expect("the lease is free");
            Writer::start(
                db,
                w.store.clone(),
                G1,
                UtcMicros::new(T0),
                TEST_CLOCK_ERROR_NS,
            )
            .await
            .is_ok()
        }
        RecordFormat::Two => w
            .start_format_2_with(holder, signed_custody(regtest()))
            .await
            .is_ok(),
        RecordFormat::Three => unreachable!("this fixture tests the two writable formats"),
    }
}

#[tokio::test]
async fn replay_refuses_a_seal_naming_another_version_than_its_batchs() {
    for (version, taken) in [(1, true), (2, false)] {
        let w = world().await;
        w.start("a")
            .await
            .release()
            .await
            .expect("a clean stop gives the lease back");
        assert_eq!(
            starts_after_a_forged_seal(&w, RecordFormat::One, version, "b").await,
            taken,
            "a format-1 seal naming {version}"
        );
    }
    for (version, taken) in [(1, true), (2, false)] {
        let w = world().await;
        w.start("a")
            .await
            .release()
            .await
            .expect("a clean stop gives the lease back");
        w.start_format_2_with("b", signed_custody(regtest()))
            .await
            .expect("the upgrade")
            .release()
            .await
            .expect("a clean stop gives the lease back");
        assert_eq!(
            starts_after_a_forged_seal(&w, RecordFormat::Two, version, "c").await,
            taken,
            "the first seal after an upgrade naming {version}"
        );
    }
    for (version, taken) in [(2, true), (1, false)] {
        let w = world().await;
        w.start("a")
            .await
            .release()
            .await
            .expect("a clean stop gives the lease back");
        let mut upgraded = w
            .start_format_2_with("b", signed_custody(regtest()))
            .await
            .expect("the upgrade");
        next_batch(&mut upgraded, 1).await;
        upgraded
            .release()
            .await
            .expect("a clean stop gives the lease back");
        assert_eq!(
            starts_after_a_forged_seal(&w, RecordFormat::Two, version, "c").await,
            taken,
            "a later seal after an upgrade naming {version}"
        );
    }
    for (version, taken) in [(2, true), (1, false)] {
        let w = world().await;
        w.start_format_2_with("a", signed_custody(regtest()))
            .await
            .expect("a format-2 launch")
            .release()
            .await
            .expect("a clean stop gives the lease back");
        assert_eq!(
            starts_after_a_forged_seal(&w, RecordFormat::Two, version, "b").await,
            taken,
            "a format-2 launch's seal naming {version}"
        );
    }
}

const NOW: u64 = T0 + 5_000;

async fn cursor(w: &mut Writer, rail: &str, at: Block) -> Result<Position, WriterError> {
    w.cursor(rail, Feed::Deposits, at, UtcMicros::new(NOW))
        .await
}

fn btc_heights() -> Vec<RailHeight> {
    vec![RailHeight {
        block: block(210),
        rail: BTC_RAIL.to_owned(),
    }]
}

fn reading(holdings: u128, out: Vec<FinalOut>) -> ChainReading {
    ChainReading {
        heights: btc_heights(),
        holdings,
        final_unjournaled_in: Vec::new(),
        final_unjournaled_out: out,
        foreign: Vec::new(),
    }
}

async fn reconcile(
    w: &mut Writer,
    asset: Asset,
    cut: Position,
    reading: ChainReading,
) -> Result<Position, WriterError> {
    w.reconcile(asset, cut, reading, UtcMicros::new(NOW)).await
}

async fn head(w: &Writer) -> Position {
    w.records()
        .await
        .expect("records")
        .last()
        .expect("a record")
        .position
}

async fn last_body(w: &Writer) -> Body {
    w.records()
        .await
        .expect("records")
        .last()
        .expect("a record")
        .body
        .clone()
}

fn no_cut<T: std::fmt::Debug>(name: &str, result: Result<T, WriterError>) {
    let e = result.expect_err(name);
    assert!(
        e.is_refused() && e.to_string().contains("no_cut"),
        "{name}: {e}"
    );
}

#[tokio::test]
async fn a_custody_cursor_never_goes_back_and_its_repeat_answers_the_first() {
    let w = world().await;
    let mut writer = bound_writer(&w).await;
    let ten = cursor(&mut writer, BTC_RAIL, block(10))
        .await
        .expect("height 10");
    assert_eq!(head(&writer).await, ten);
    assert_eq!(
        last_body(&writer).await,
        Body::Custody(CustodyEvent::CustodyCursor {
            rail: BTC_RAIL.to_owned(),
            feed: Feed::Deposits,
            position: block(10),
        })
    );
    refused("height 9", cursor(&mut writer, BTC_RAIL, block(9)).await);
    refused(
        "height 10 with another hash",
        cursor(
            &mut writer,
            BTC_RAIL,
            Block {
                hash: [0xee; 32],
                height: 10,
            },
        )
        .await,
    );
    refused(
        "a rail the journal does not hold",
        cursor(&mut writer, "BTC/bitcoin-mainnet", block(10)).await,
    );
    assert_eq!(
        cursor(&mut writer, BTC_RAIL, block(10))
            .await
            .expect("a repeat"),
        ten,
        "10 then 10 with the same hash answers the first"
    );
    assert_eq!(head(&writer).await, ten, "a repeat writes nothing");
    let eleven = cursor(&mut writer, BTC_RAIL, block(11))
        .await
        .expect("height 11");
    assert!(eleven.seq() > ten.seq());
    let mut writer = restarted(&w, writer).await;
    refused(
        "height 10 after a restart",
        cursor(&mut writer, BTC_RAIL, block(10)).await,
    );
    assert_eq!(
        cursor(&mut writer, BTC_RAIL, block(11))
            .await
            .expect("a repeat after a restart"),
        eleven
    );
}

#[tokio::test]
async fn replay_refuses_a_custody_cursor_that_goes_back_or_repeats_a_height() {
    let other_hash = Block {
        hash: [0xee; 32],
        height: 10,
    };
    for (forged, taken) in [
        (block(11), true),
        (block(9), false),
        (other_hash, false),
        (block(10), false),
    ] {
        let w = world().await;
        let mut writer = bound_writer(&w).await;
        cursor(&mut writer, BTC_RAIL, block(10))
            .await
            .expect("height 10");
        writer
            .release()
            .await
            .expect("a clean stop gives the lease back");
        w.forge_in(
            RecordFormat::Two,
            vec![(
                None,
                Body::Custody(CustodyEvent::CustodyCursor {
                    rail: BTC_RAIL.to_owned(),
                    feed: Feed::Deposits,
                    position: forged,
                }),
            )],
        )
        .await;
        assert_eq!(
            w.start_format_2_with("b", signed_custody(deposit_rails()))
                .await
                .is_ok(),
            taken,
            "a cursor at {} after 10",
            forged.height
        );
    }
}

#[tokio::test]
async fn a_reconciliation_names_the_outstanding_cut_and_a_used_cut_answers_no_cut() {
    let w = world().await;
    let mut writer = funded_writer(&w, 100_000).await;
    let at = head(&writer).await;
    no_cut(
        "no cut called",
        reconcile(&mut writer, Asset::Btc, at, reading(100_000, vec![])).await,
    );
    let cut = writer.cut(Asset::Btc).expect("a cut");
    assert_eq!(cut.at, head(&writer).await, "W is the head's position");
    assert_eq!(cut.owed, 100_000, "U + S + H + F of BTC at W");
    for heights in [
        Vec::new(),
        vec![
            btc_heights()[0].clone(),
            RailHeight {
                block: block(300),
                rail: USDT_RAIL.to_owned(),
            },
        ],
    ] {
        let mut wrong = reading(100_000, vec![]);
        wrong.heights = heights;
        refused(
            "heights not every rail of the asset once",
            reconcile(&mut writer, Asset::Btc, cut.at, wrong).await,
        );
    }
    let at = reconcile(&mut writer, Asset::Btc, cut.at, reading(100_007, vec![]))
        .await
        .expect("the pair's cut is taken");
    assert_eq!(head(&writer).await, at);
    assert_eq!(
        last_body(&writer).await,
        Body::Custody(CustodyEvent::Reconciliation {
            asset: Asset::Btc,
            cut: cut.at,
            difference: 7,
            holdings: 100_007,
            owed: 100_000,
            heights: btc_heights(),
            final_unjournaled_in: Vec::new(),
            final_unjournaled_out: Vec::new(),
            foreign: Vec::new(),
        }),
        "the writer fills owed from the pair and computes the difference"
    );
    no_cut(
        "the same cut again",
        reconcile(&mut writer, Asset::Btc, cut.at, reading(100_000, vec![])).await,
    );
    let first = writer.cut(Asset::Btc).expect("a cut");
    credit(&mut writer, BTC_RAIL, btc(ADDRESS_A, 5_000, 2), block(202))
        .await
        .expect("a credit");
    let second = writer.cut(Asset::Btc).expect("a second cut");
    assert_eq!(second.owed, 105_000);
    refused(
        "a cut the second call replaced",
        reconcile(&mut writer, Asset::Btc, first.at, reading(100_000, vec![])).await,
    );
    reconcile(&mut writer, Asset::Btc, second.at, reading(105_000, vec![]))
        .await
        .expect("the replacing cut");
    let pending = writer.cut(Asset::Btc).expect("a cut left outstanding");
    let mut writer = restarted(&w, writer).await;
    no_cut(
        "a replay holds no outstanding pair",
        reconcile(
            &mut writer,
            Asset::Btc,
            pending.at,
            reading(105_000, vec![]),
        )
        .await,
    );
    let fresh = writer.cut(Asset::Btc).expect("a fresh cut");
    assert_eq!(fresh.owed, 105_000, "the replayed writer rebuilds the sum");
    reconcile(&mut writer, Asset::Btc, fresh.at, reading(105_000, vec![]))
        .await
        .expect("a fresh cut after the replay");
    restarted(&w, writer).await;
}

#[tokio::test]
async fn a_reconciliations_out_entries_name_prepared_attempts_and_a_cancel_its_fee_in_the_fee_coins_record()
 {
    let w = world().await;
    let mut writer = funded_writer(&w, 100_000).await;
    let id = withdraw(&mut writer, A, 50_000, 1, T0 + 3_000)
        .await
        .expect("a request")
        .seq();
    prepare(&mut writer, attempt(id, 1, AttemptKind::Send, 1))
        .await
        .expect("a send");
    send(&mut writer, id, 1, 1).await.expect("sent");
    prepare(&mut writer, attempt(id, 2, AttemptKind::Cancel, 2))
        .await
        .expect("a cancel");
    let out = |attempt: u64, amount: u128| FinalOut {
        amount,
        attempt,
        id,
    };
    let cut = writer.cut(Asset::Btc).expect("a cut");
    refused(
        "an unprepared attempt",
        reconcile(
            &mut writer,
            Asset::Btc,
            cut.at,
            reading(48_590, vec![out(3, 51_410)]),
        )
        .await,
    );
    refused(
        "a cancel entry that is not its network fee",
        reconcile(
            &mut writer,
            Asset::Btc,
            cut.at,
            reading(98_589, vec![out(2, 1_411)]),
        )
        .await,
    );
    reconcile(
        &mut writer,
        Asset::Btc,
        cut.at,
        reading(48_590, vec![out(1, 51_410)]),
    )
    .await
    .expect("a send's amount and network fee");
    let cut = writer.cut(Asset::Btc).expect("a cut");
    reconcile(
        &mut writer,
        Asset::Btc,
        cut.at,
        reading(98_590, vec![out(2, 1_410)]),
    )
    .await
    .expect("a final cancel with its prepared network fee");
    restarted(&w, writer).await;
}

fn eth_reading(rail: &str, out: Vec<FinalOut>) -> ChainReading {
    ChainReading {
        heights: vec![RailHeight {
            block: block(320),
            rail: rail.to_owned(),
        }],
        holdings: 0,
        final_unjournaled_in: Vec::new(),
        final_unjournaled_out: out,
        foreign: Vec::new(),
    }
}

#[tokio::test]
async fn a_usdt_withdrawals_gas_and_cancel_are_entries_of_eths_reconciliation_not_usdts() {
    let w = world().await;
    let mut writer = usdt_writer(&w).await;
    credit(&mut writer, USDT_RAIL, usdt(5_000_000, 1), block(301))
        .await
        .expect("USDT");
    let id = writer
        .request_withdrawal(
            A,
            USDT_RAIL,
            USDT_TO.to_owned(),
            1_000_000,
            1,
            UtcMicros::new(T0 + 3_000),
        )
        .await
        .expect("a request")
        .seq();
    prepare(&mut writer, attempt(id, 1, AttemptKind::Send, 1))
        .await
        .expect("attempt 1");
    send(&mut writer, id, 1, 1).await.expect("sent");
    prepare(&mut writer, attempt(id, 2, AttemptKind::Cancel, 2))
        .await
        .expect("a cancel");
    let gas = FinalOut {
        amount: 1_410,
        attempt: 1,
        id,
    };
    let cancel = FinalOut {
        amount: 1_410,
        attempt: 2,
        id,
    };
    let btc_cut = writer.cut(Asset::Btc).expect("a BTC cut");
    refused(
        "an entry of a rail neither of the asset nor paying its fees in it",
        reconcile(&mut writer, Asset::Btc, btc_cut.at, reading(0, vec![gas])).await,
    );
    let usdt_cut = writer.cut(Asset::Usdt).expect("a USDT cut");
    refused(
        "a cancel entry in a record whose asset is not the rail's fee coin",
        reconcile(
            &mut writer,
            Asset::Usdt,
            usdt_cut.at,
            eth_reading(USDT_RAIL, vec![cancel]),
        )
        .await,
    );
    reconcile(
        &mut writer,
        Asset::Usdt,
        usdt_cut.at,
        eth_reading(
            USDT_RAIL,
            vec![FinalOut {
                amount: 1_000_000,
                attempt: 1,
                id,
            }],
        ),
    )
    .await
    .expect("the send's USDT in USDT's record");
    let eth_cut = writer.cut(Asset::Eth).expect("an ETH cut");
    reconcile(
        &mut writer,
        Asset::Eth,
        eth_cut.at,
        eth_reading(ETH_RAIL, vec![gas]),
    )
    .await
    .expect("a USDT withdrawal's gas by its (id, attempt) in ETH's record");
    let eth_cut = writer.cut(Asset::Eth).expect("an ETH cut");
    reconcile(
        &mut writer,
        Asset::Eth,
        eth_cut.at,
        eth_reading(ETH_RAIL, vec![cancel]),
    )
    .await
    .expect("the cancel's network fee in ETH's record");
    restarted(&w, writer).await;
}

async fn reconciled(w: &mut Writer, holdings: u128) -> Position {
    let cut = w.cut(Asset::Btc).expect("a cut");
    reconcile(w, Asset::Btc, cut.at, reading(holdings, vec![]))
        .await
        .expect("a reconciliation")
}

#[tokio::test]
async fn a_shortage_pauses_the_assets_credits_and_attempts_until_a_reconciliation_shows_none() {
    let w = world().await;
    let mut writer = funded_writer(&w, 100_000).await;
    let id = withdraw(&mut writer, A, 50_000, 1, T0 + 3_000)
        .await
        .expect("a request")
        .seq();
    reconciled(&mut writer, 100_005).await;
    credit(&mut writer, BTC_RAIL, btc(ADDRESS_A, 20_000, 2), block(202))
        .await
        .expect("a surplus pauses nothing");
    reconciled(&mut writer, 119_999).await;
    let mut writer = restarted(&w, writer).await;
    refused(
        "a credit on a paused asset's rail",
        credit(&mut writer, BTC_RAIL, btc(ADDRESS_A, 20_000, 3), block(203)).await,
    );
    refused(
        "an attempt on a paused asset's rail",
        prepare(&mut writer, attempt(id, 1, AttemptKind::Send, 1)).await,
    );
    assert_eq!(
        withdraw(&mut writer, A, 10_000, 2, T0 + 3_000)
            .await
            .expect_err("a request on a paused asset")
            .reason(),
        Some(Reason::Paused),
        "the request call refuses while the asset is paused"
    );
    adjust(
        &mut writer,
        adjustment(Asset::Btc, 1, AdjustReason::Gain, 1),
    )
    .await
    .expect("an adjustment");
    refused(
        "a house_adjusted alone lifts nothing",
        credit(&mut writer, BTC_RAIL, btc(ADDRESS_A, 20_000, 3), block(203)).await,
    );
    reconciled(&mut writer, 120_001).await;
    let second = withdraw(&mut writer, A, 10_000, 2, T0 + 3_000)
        .await
        .expect("a request only moves the user's own funds into a hold")
        .seq();
    assert_eq!(
        new_records(&writer.records().await.expect("records"), 0)
            .last()
            .cloned(),
        Some(btc_balance(60_000, 60_000)),
        "its hold is booked"
    );
    credit(&mut writer, BTC_RAIL, btc(ADDRESS_A, 20_000, 3), block(203))
        .await
        .expect("a reconciliation of 0 lifts the pause");
    prepare(&mut writer, attempt(id, 1, AttemptKind::Send, 1))
        .await
        .expect("an attempt");
    reconciled(&mut writer, 0).await;
    refused(
        "paused again",
        credit(&mut writer, BTC_RAIL, btc(ADDRESS_A, 20_000, 4), block(204)).await,
    );
    refused(
        "an attempt while paused again",
        prepare(&mut writer, attempt(second, 1, AttemptKind::Send, 5)).await,
    );
    reconciled(&mut writer, 200_000).await;
    credit(&mut writer, BTC_RAIL, btc(ADDRESS_A, 20_000, 4), block(204))
        .await
        .expect("a surplus lifts the pause");
    prepare(&mut writer, attempt(second, 1, AttemptKind::Send, 5))
        .await
        .expect("an attempt after a surplus");
    restarted(&w, writer).await;
}

/// A journal with a valid BTC reconciliation, its cut and the record's position, and the owed at
/// the head after it.
async fn reconciled_journal(w: &World) -> (Position, Position, i128) {
    let mut writer = funded_writer(w, 100_000).await;
    let cut = writer.cut(Asset::Btc).expect("a cut");
    let at = reconcile(&mut writer, Asset::Btc, cut.at, reading(100_000, vec![]))
        .await
        .expect("a reconciliation");
    let owed = cut.owed;
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    (cut.at, at, owed)
}

fn forged_reconciliation(cut: Position, owed: i128, difference: i128, out: Vec<FinalOut>) -> Body {
    let holdings = u128::try_from(
        owed + difference
            - out
                .iter()
                .map(|o| i128::try_from(o.amount).expect("an amount"))
                .sum::<i128>(),
    )
    .expect("holdings");
    Body::Custody(CustodyEvent::Reconciliation {
        asset: Asset::Btc,
        cut,
        difference,
        holdings,
        owed,
        heights: btc_heights(),
        final_unjournaled_in: Vec::new(),
        final_unjournaled_out: out,
        foreign: Vec::new(),
    })
}

type Forge = fn(Position, Position, i128) -> Body;

/// Forged reconciliations after [`reconciled_journal`], each with whether replay takes it.
fn reconciliation_forgeries() -> [(&'static str, Forge, bool); 10] {
    [
        (
            "a valid one at the head",
            |_, at, owed| forged_reconciliation(at, owed, 0, vec![]),
            true,
        ),
        (
            "a shortage at the head",
            |_, at, owed| forged_reconciliation(at, owed, -3, vec![]),
            true,
        ),
        (
            "the equation off by 1",
            |_, at, owed| {
                let mut body = forged_reconciliation(at, owed, 0, vec![]);
                if let Body::Custody(CustodyEvent::Reconciliation { difference, .. }) = &mut body {
                    *difference = 1;
                }
                body
            },
            false,
        ),
        (
            "owed not the sum at the cut",
            |_, at, owed| forged_reconciliation(at, owed + 1, 0, vec![]),
            false,
        ),
        (
            "the same (asset, cut) as the last",
            |cut, _, owed| forged_reconciliation(cut, owed, 0, vec![]),
            false,
        ),
        (
            "a cut at the record itself",
            |_, at, owed| {
                forged_reconciliation(
                    Position::new(at.generation(), at.seq() + 1),
                    owed,
                    0,
                    vec![],
                )
            },
            false,
        ),
        (
            "a cut inside its transaction, at the credit before its balance",
            |_, at, owed| {
                forged_reconciliation(
                    Position::new(at.generation(), at.seq() - 2),
                    owed,
                    0,
                    vec![],
                )
            },
            false,
        ),
        (
            "a cut in another generation",
            |_, at, owed| forged_reconciliation(Position::new(G1, at.seq()), owed, 0, vec![]),
            false,
        ),
        (
            "an entry naming no prepared attempt",
            |_, at, owed| {
                forged_reconciliation(
                    at,
                    owed,
                    0,
                    vec![FinalOut {
                        amount: 1,
                        attempt: 1,
                        id: 1,
                    }],
                )
            },
            false,
        ),
        (
            "heights naming no rail",
            |_, at, owed| {
                let mut body = forged_reconciliation(at, owed, 0, vec![]);
                if let Body::Custody(CustodyEvent::Reconciliation { heights, .. }) = &mut body {
                    heights.clear();
                }
                body
            },
            false,
        ),
    ]
}

#[tokio::test]
async fn replay_refuses_a_reconciliation_whose_equation_owed_cut_or_entries_break_section_4() {
    let cases = reconciliation_forgeries();
    for (name, forge, taken) in cases {
        let w = world().await;
        let (cut, at, owed) = Box::pin(reconciled_journal(&w)).await;
        w.forge_in(RecordFormat::Two, vec![(None, forge(cut, at, owed))])
            .await;
        let started = w
            .start_format_2_with("b", signed_custody(deposit_rails()))
            .await;
        assert_eq!(started.is_ok(), taken, "{name}: {:?}", started.err());
    }
}

#[tokio::test]
async fn a_reconciliation_whose_sum_passes_i128_on_the_way_but_whose_difference_fits_is_taken() {
    let w = world().await;
    let mut writer = funded_writer(&w, 100_000).await;
    let id = withdraw(&mut writer, A, 50_000, 1, T0 + 3_000)
        .await
        .expect("a request")
        .seq();
    prepare(&mut writer, attempt(id, 1, AttemptKind::Send, 1))
        .await
        .expect("a send");
    let top = 1_u128 << 126;
    let cut = writer.cut(Asset::Btc).expect("a cut");
    let mut big = reading(
        top,
        vec![FinalOut {
            amount: top,
            attempt: 1,
            id,
        }],
    );
    let mut past = big.clone();
    past.final_unjournaled_in = vec![btc(ADDRESS_A, top + 1, 9)];
    refused(
        "an in entry past 2^126, which no holdings of at most 2^126 include",
        reconcile(&mut writer, Asset::Btc, cut.at, past).await,
    );
    big.final_unjournaled_in = vec![btc(ADDRESS_A, top, 9)];
    reconcile(&mut writer, Asset::Btc, cut.at, big)
        .await
        .expect("holdings + out passes i128::MAX, the difference does not");
    let Body::Custody(CustodyEvent::Reconciliation { difference, .. }) = last_body(&writer).await
    else {
        panic!("a reconciliation");
    };
    assert_eq!(difference, i128::try_from(top - 100_000).expect("fits"));
    restarted(&w, writer).await;
}

#[tokio::test]
async fn a_cut_at_the_launch_is_reconciled_and_replays() {
    let w = world().await;
    let mut writer = w
        .start_format_2_with("a", signed_custody(deposit_rails()))
        .await
        .expect("a format-2 launch");
    let cut = writer.cut(Asset::Btc).expect("a cut");
    assert_eq!(
        cut,
        Cut {
            at: head(&writer).await,
            owed: 0
        },
        "the launch's listing, owing nothing"
    );
    reconcile(&mut writer, Asset::Btc, cut.at, reading(0, vec![]))
        .await
        .expect("a reconciliation at the launch");
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    w.start_format_2_with("b", signed_custody(deposit_rails()))
        .await
        .expect("replay takes a cut at the launch's last record");
}

#[tokio::test]
async fn an_eth_reconciliation_after_gas_took_the_house_below_zero_carries_a_negative_owed() {
    let w = world().await;
    let mut writer = usdt_writer(&w).await;
    credit(&mut writer, USDT_RAIL, usdt(5_000_000, 1), block(301))
        .await
        .expect("USDT");
    let id = writer
        .request_withdrawal(
            A,
            USDT_RAIL,
            USDT_TO.to_owned(),
            1_000_000,
            1,
            UtcMicros::new(T0 + 3_000),
        )
        .await
        .expect("a request")
        .seq();
    prepare(&mut writer, attempt(id, 1, AttemptKind::Send, 1))
        .await
        .expect("attempt 1");
    send(&mut writer, id, 1, 1).await.expect("sent");
    complete(&mut writer, id, 1, 1, 320)
        .await
        .expect("the gas leaves ETH's house");
    let cut = writer.cut(Asset::Eth).expect("an ETH cut");
    assert_eq!(
        cut.owed, -1_410,
        "ETH's house paid gas it was never funded for"
    );
    reconcile(
        &mut writer,
        Asset::Eth,
        cut.at,
        eth_reading(ETH_RAIL, vec![]),
    )
    .await
    .expect("a reconciliation owing less than nothing");
    let Body::Custody(CustodyEvent::Reconciliation {
        owed, difference, ..
    }) = last_body(&writer).await
    else {
        panic!("a reconciliation");
    };
    assert_eq!((owed, difference), (-1_410, 1_410));
    restarted(&w, writer).await;
}

#[tokio::test]
async fn a_format_2_writer_snapshots_in_encoding_4_and_the_snapshot_ends_an_outstanding_cut() {
    let w = world().await;
    let mut writer = funded_writer(&w, 100_000).await;
    let cut = writer.cut(Asset::Btc).expect("a cut");
    let covers = writer
        .snapshot(UtcMicros::new(NOW))
        .await
        .expect("a format-2 writer writes an encoding-4 snapshot");
    assert_eq!(covers, cut.at, "the snapshot covers the head");
    let Body::Snapshot { format, .. } = last_body(&writer).await else {
        panic!("a snapshot record")
    };
    assert_eq!(format, 4);
    assert_eq!(
        writer.check_snapshots().await.expect("checked"),
        Vec::new(),
        "the object is stored under its digest and decodes"
    );
    no_cut(
        "a snapshot ends the outstanding cut",
        reconcile(&mut writer, Asset::Btc, cut.at, reading(100_000, vec![])).await,
    );
    let mut writer = restarted(&w, writer).await;
    let fresh = writer.cut(Asset::Btc).expect("a cut after the snapshot");
    reconcile(&mut writer, Asset::Btc, fresh.at, reading(100_000, vec![]))
        .await
        .expect("a reconciliation of a cut after the snapshot replays");
    restarted(&w, writer).await;
}

#[tokio::test]
async fn replay_refuses_a_format_2_snapshot_record_of_an_older_encoding_or_other_bytes() {
    for (format, digest) in [(4, [0; 32]), (5, [0; 32]), (2, [0; 32]), (1, [0; 32])] {
        let w = world().await;
        let mut writer = funded_writer(&w, 100_000).await;
        writer
            .snapshot(UtcMicros::new(NOW))
            .await
            .expect("an encoding-4 snapshot");
        let covers = head(&writer).await;
        writer
            .release()
            .await
            .expect("a clean stop gives the lease back");
        let snapshot = |format| Body::Snapshot {
            covers,
            digest,
            format,
        };
        if format < 4 {
            let db = JournalDb::connect(&w.writer_url, "reader", LEASE)
                .await
                .expect("the lease is free");
            let tail = db.tail().await.expect("tail").expect("a journal");
            db.release().await.expect("the reader gives the lease back");
            Chain::resume(tail, RecordFormat::Two, None)
                .append(UtcMicros::new(T0 + 9_000_000), None, snapshot(format))
                .expect_err("a format-2 chain writes no snapshot record of an older encoding");
        }
        w.forge_in(RecordFormat::Two, vec![(None, snapshot(format.max(4)))])
            .await;
        if format < 4 {
            w.rewrite_last_line("\"format\":4", &format!("\"format\":{format}"))
                .await;
        }
        assert!(
            w.start_format_2_with("b", signed_custody(deposit_rails()))
                .await
                .is_err(),
            "a format-2 snapshot record of encoding {format} naming other bytes"
        );
    }
    for format in [1, 2, 3] {
        let w = world().await;
        let writer = funded_writer(&w, 100_000).await;
        let covers = head(&writer).await;
        writer
            .release()
            .await
            .expect("a clean stop gives the lease back");
        let db = JournalDb::connect(&w.writer_url, "forger", LEASE)
            .await
            .expect("the lease is free");
        let mut chain = Chain::resume(
            db.tail().await.expect("tail").expect("a journal"),
            RecordFormat::Two,
            None,
        );
        let refused = chain.append(
            UtcMicros::new(T0 + 9_000_000),
            None,
            Body::Snapshot {
                covers,
                digest: [0; 32],
                format,
            },
        );
        assert!(
            refused.is_err(),
            "a format-2 chain wrote a snapshot record of encoding {format}"
        );
        db.release().await.expect("the forger gives the lease back");
    }
}

const FF: AccountId = AccountId::new(u128::MAX);

/// A format-1 journal whose fills charged fees: [`session`], then its B and F per asset.
async fn fees_charged(w: &World) -> (Writer, Opening) {
    let mut first = w.start("a").await;
    session(&mut first).await;
    let fees = first.engine().fee_account();
    assert!(fees > 0, "the session's fills charged fees");
    let held = |asset: Asset| -> u128 {
        [A, B]
            .into_iter()
            .map(|a| {
                let f = first.engine().funds(a);
                match asset {
                    Asset::Btc => f.btc_available + f.btc_reserved,
                    _ => f.usdt_available + f.usdt_reserved,
                }
            })
            .sum()
    };
    let opening = Opening {
        baseline: PerAsset {
            btc: held(Asset::Btc),
            usdt: held(Asset::Usdt) + fees,
            ..PerAsset::default()
        },
        fees: PerAsset {
            usdt: fees,
            ..PerAsset::default()
        },
    };
    (first, opening)
}

#[tokio::test]
async fn an_upgrade_states_its_parents_baseline_and_fees_and_a_restart_replays_it() {
    let w = world().await;
    let (first, opening) = fees_charged(&w).await;
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let upgraded = w
        .start_format_2_with("b", signed_custody(regtest()))
        .await
        .expect("the upgrade");
    let stated = upgraded
        .records()
        .await
        .expect("records")
        .into_iter()
        .find_map(|r| match r.body {
            Body::FormatUpgrade { opening, .. } => Some(opening),
            _ => None,
        })
        .expect("the upgrade record");
    assert_eq!(stated, opening, "B and F of the parent");
    upgraded
        .release()
        .await
        .expect("a clean stop gives the lease back");
    w.start_format_2_with("c", signed_custody(regtest()))
        .await
        .expect("replay takes the upgrade it would write");
}

#[tokio::test]
async fn replay_refuses_an_upgrade_whose_baseline_or_fees_is_not_its_parents() {
    for (what, change) in [
        ("as written", (0, 0)),
        ("a baseline one higher", (1, 0)),
        ("fees one higher", (0, 1)),
    ] {
        let w = world().await;
        let (first, mut opening) = fees_charged(&w).await;
        first
            .release()
            .await
            .expect("a clean stop gives the lease back");
        opening.baseline.usdt += change.0;
        opening.fees.usdt += change.1;
        let mut db = JournalDb::connect(&w.writer_url, "forger", LEASE)
            .await
            .expect("the lease is free");
        let chain = Chain::resume(
            db.tail().await.expect("tail").expect("a journal"),
            RecordFormat::One,
            None,
        );
        let (_, record) = chain
            .upgrade_with(
                G2,
                UtcMicros::new(T0 + 100_000_000),
                signed_custody(regtest()),
                opening,
            )
            .expect("an upgrade");
        db.append(&[record]).await.expect("appended");
        db.release()
            .await
            .expect("a clean stop gives the lease back");
        let started = w.start_format_2_with("b", signed_custody(regtest())).await;
        assert_eq!(started.is_ok(), change == (0, 0), "an upgrade {what}");
    }
}

/// The balances of the block that follows the record at `at` in `records`.
fn block_after(records: &[Record], at: Position) -> Vec<(Option<AccountId>, Body)> {
    records
        .iter()
        .skip_while(|r| r.position != at)
        .skip(1)
        .take_while(|r| {
            matches!(
                r.body,
                Body::Balance { .. } | Body::CustodyBalance(_) | Body::Fill { .. }
            )
        })
        .filter(|r| !matches!(r.body, Body::Fill { .. }))
        .map(|r| (r.account, r.body.clone()))
        .collect()
}

/// A format-2 writer whose A and FF opened with faucet money under format 1, its houses funded.
async fn fee_writer(w: &World) -> Writer {
    let mut first = w.start("a").await;
    for account in [A, FF] {
        handle(&mut first, Request::OpenAccount(account)).await;
        handle(&mut first, Request::Faucet(account, 0)).await;
    }
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut writer = w
        .start_format_2_with("b", signed_custody(regtest()))
        .await
        .expect("the upgrade");
    let houses = [
        adjustment(Asset::Btc, 1_000_000_000, AdjustReason::Gain, 1),
        adjustment(Asset::Usdt, 1_000_000_000_000, AdjustReason::Gain, 2),
    ];
    for gain in houses {
        adjust(&mut writer, gain).await.expect("a gain");
    }
    writer
}

/// A buys two lots from FF in the batch sealed for `scheduled`; returns A's order.
async fn crossing(writer: &mut Writer, client: u64, scheduled: u64) -> OrderId {
    let buy = accepted(writer, place(A, client, Side::Buy, 10_000_000, 2)).await;
    accepted(writer, place(FF, client, Side::Sell, 10_000_000, 2)).await;
    writer
        .seal(
            UtcMicros::new(scheduled),
            UtcMicros::new(scheduled + 100),
            REF,
        )
        .await
        .expect("seal");
    buy
}

/// The fee ledger's balance at the engine's fee account.
fn fee_balance(writer: &Writer) -> (Option<AccountId>, Body) {
    let fees = i128::try_from(writer.engine().fee_account()).expect("fits");
    ledger_balance(Ledger::Fees, Asset::Usdt, fees)
}

#[tokio::test]
async fn an_outcome_charging_fees_writes_the_fee_ledgers_balance_last_in_its_block() {
    let w = world().await;
    let mut writer = fee_writer(&w).await;
    crossing(&mut writer, 11, T0 + 180_000_000).await;
    writer
        .outcome(UtcMicros::new(T0 + 180_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("outcome");
    let records = writer.records().await.expect("records");
    let outcome = records
        .iter()
        .rev()
        .find(|r| matches!(r.body, Body::Outcome { .. }))
        .expect("an outcome")
        .position;
    let block = block_after(&records, outcome);
    let fees = writer.engine().fee_account();
    assert!(fees > 0);
    let last = block.last().cloned().expect("a block");
    assert_eq!(
        last,
        ledger_balance(
            Ledger::Fees,
            Asset::Usdt,
            i128::try_from(fees).expect("fits")
        ),
        "the fee ledger's balance, last"
    );
    let accounts: Vec<Option<AccountId>> = block.iter().map(|(a, _)| *a).collect();
    let ff = accounts
        .iter()
        .position(|a| *a == Some(FF))
        .expect("FF's balance");
    assert!(
        ff < accounts.len() - 1,
        "a user whose id starts with ff comes before the ledger"
    );
    assert_eq!(
        accounts
            .iter()
            .filter(|a| **a == Some(ledger_id(Ledger::Fees, Asset::Usdt)))
            .count(),
        1,
        "once"
    );
    writer
        .seal(
            UtcMicros::new(T0 + 240_000_000),
            UtcMicros::new(T0 + 240_000_100),
            REF,
        )
        .await
        .expect("seal");
    writer
        .outcome(UtcMicros::new(T0 + 240_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("an outcome with no fill");
    let records = writer.records().await.expect("records");
    let quiet = records
        .iter()
        .rev()
        .find(|r| matches!(r.body, Body::Outcome { .. }))
        .expect("an outcome")
        .position;
    assert!(
        block_after(&records, quiet)
            .iter()
            .all(|(a, _)| *a != Some(ledger_id(Ledger::Fees, Asset::Usdt))),
        "an outcome charging no fee writes no fee-ledger balance"
    );
    restarted_2(&w, writer).await;
}

async fn restarted_2(w: &World, writer: Writer) {
    let count = writer.records().await.expect("records").len();
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let again = w
        .start_format_2_with("c", signed_custody(regtest()))
        .await
        .expect("the journal with its fee ledger replays");
    assert_eq!(again.records().await.expect("records").len(), count);
}

#[tokio::test]
async fn opening_an_account_in_the_ledger_range_under_format_2_is_refused_and_the_writer_runs_on() {
    let w = world().await;
    let mut writer = deposit_writer(&w, &[A]).await;
    for id in [
        ledger_id(Ledger::Fees, Asset::Usdt),
        ledger_id(Ledger::House, Asset::Btc),
        FF,
    ] {
        let refused = writer
            .handle(Request::OpenAccount(id), UtcMicros::new(NOW), REF)
            .await
            .expect_err("an id starting with ff");
        assert!(refused.is_refused(), "{refused:?}");
    }
    handle(&mut writer, Request::OpenAccount(B)).await;
    assert!(writer.engine().has_account(B), "the writer runs on");
}

/// The records from the last outcome of `records` to its end.
fn from_last_outcome(records: &[Record]) -> Vec<(Option<AccountId>, Body)> {
    let at = records
        .iter()
        .rposition(|r| matches!(r.body, Body::Outcome { .. }))
        .expect("an outcome");
    records[at..]
        .iter()
        .map(|r| (r.account, r.body.clone()))
        .collect()
}

/// A sealed batch charging fees, with a modify queued that succeeds and one the fill refuses.
async fn sealed_with_queued(w: &World) -> Writer {
    let mut writer = fee_writer(w).await;
    let resting = accepted(&mut writer, place(A, 10, Side::Buy, 9_950_000, 1)).await;
    let buy = crossing(&mut writer, 11, T0 + 180_000_000).await;
    for (order, price, expected) in [(resting, 9_960_000, 1), (buy, 10_000_000, 2)] {
        let queued = writer
            .handle(
                Request::Modify {
                    account: A,
                    order,
                    price: Price::new(price),
                    lots: Lots::new(1),
                    expected: Lots::new(expected),
                },
                UtcMicros::new(T0 + 180_000_150),
                REF,
            )
            .await
            .expect("queued");
        assert_eq!(queued.answer.reply, Reply::Queued { order });
    }
    writer
}

#[tokio::test]
async fn replay_takes_the_fee_ledgers_balance_only_once_at_the_fee_account_before_the_drained_requests()
 {
    let twin = world().await;
    let mut writer = sealed_with_queued(&twin).await;
    let settled = writer
        .outcome(UtcMicros::new(T0 + 180_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("outcome");
    let records = writer.records().await.expect("records");
    let written = from_last_outcome(&records);
    let start = records.len() - written.len();
    let fee = fee_balance(&writer);
    let at = written
        .iter()
        .position(|r| *r == fee)
        .expect("the fee ledger's balance");
    assert_eq!(settled.answers.len(), 2, "both queued requests drained");
    for answer in &settled.answers {
        let drained = records
            .iter()
            .position(|r| r.position == answer.position)
            .expect("the answer's record");
        assert!(
            start + at < drained,
            "the fee ledger's balance before {answer:?}"
        );
    }
    let fees = i128::try_from(writer.engine().fee_account()).expect("fits");
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let first = written
        .iter()
        .position(|(_, b)| matches!(b, Body::Balance { .. } | Body::CustodyBalance(_)))
        .expect("a balance block");
    let without: Vec<_> = written.iter().filter(|r| **r != fee).cloned().collect();
    let with_at = |i: usize, record: (Option<AccountId>, Body)| {
        let mut forged = without.clone();
        forged.insert(i, record);
        forged
    };
    let mut doubled = written.clone();
    doubled.insert(at, fee.clone());
    for (what, forged) in [
        ("as written", written.clone()),
        ("missing", without.clone()),
        ("doubled", doubled),
        (
            "one past the fee account",
            with_at(at, ledger_balance(Ledger::Fees, Asset::Usdt, fees + 1)),
        ),
        ("first in its block", with_at(first, fee.clone())),
        (
            "after the drained requests",
            with_at(without.len(), fee.clone()),
        ),
    ] {
        let w = world().await;
        let writer = sealed_with_queued(&w).await;
        writer
            .release()
            .await
            .expect("a clean stop gives the lease back");
        w.forge_in(RecordFormat::Two, forged).await;
        let started = w.start_format_2_with("c", signed_custody(regtest())).await;
        match started {
            Ok(_) => assert_eq!(what, "as written", "replay took a fee balance {what}"),
            Err(e) => assert!(
                what != "as written" && e.is_replay(),
                "a fee balance {what}: {e}"
            ),
        }
    }
}

#[tokio::test]
async fn a_recovery_before_or_after_the_first_fee_charge_keeps_the_fee_ledger_at_the_fee_account() {
    for charged_before in [false, true] {
        let w = world().await;
        let mut writer = fee_writer(&w).await;
        let mut first_fees = 0;
        if charged_before {
            crossing(&mut writer, 11, T0 + 180_000_000).await;
            writer
                .outcome(UtcMicros::new(T0 + 180_000_200), TEST_CLOCK_ERROR_NS)
                .await
                .expect("outcome");
            first_fees = writer.engine().fee_account();
            assert!(first_fees > 0, "the first outcome charged fees");
        }
        let parent = Checkpoint::new(
            writer.head(),
            writer
                .records()
                .await
                .expect("records")
                .last()
                .expect("a record")
                .hash()
                .expect("a hash"),
        );
        writer
            .release()
            .await
            .expect("a clean stop gives the lease back");
        let mut db = JournalDb::connect(&w.writer_url, "recovery", LEASE)
            .await
            .expect("the lease is free");
        let (_, record) = Chain::recover(
            G3,
            parent,
            RecordFormat::Two,
            Vec::new(),
            UtcMicros::new(T0 + 200_000_000),
            None,
        )
        .expect("a recovery record");
        db.append(&[record]).await.expect("append");
        db.release()
            .await
            .expect("a clean stop gives the lease back");
        let mut writer = w
            .start_format_2_with("c", signed_custody(regtest()))
            .await
            .expect("the recovered journal replays");
        crossing(&mut writer, 13, T0 + 240_000_000).await;
        writer
            .outcome(UtcMicros::new(T0 + 240_000_200), TEST_CLOCK_ERROR_NS)
            .await
            .expect("outcome");
        assert!(
            writer.engine().fee_account() > first_fees,
            "the second outcome charged fees on top"
        );
        let records = writer.records().await.expect("records");
        let outcome = records
            .iter()
            .rev()
            .find(|r| matches!(r.body, Body::Outcome { .. }))
            .expect("an outcome")
            .position;
        assert_eq!(
            block_after(&records, outcome).last(),
            Some(&fee_balance(&writer)),
            "the fee ledger's balance at the whole fee account, charged before: {charged_before}"
        );
        restarted_2(&w, writer).await;
    }
}

#[tokio::test]
async fn an_ff_account_opened_under_format_1_answers_account_exists_after_the_upgrade() {
    let w = world().await;
    let mut first = w.start("a").await;
    handle(&mut first, Request::OpenAccount(FF)).await;
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut writer = w
        .start_format_2_with("b", signed_custody(regtest()))
        .await
        .expect("the upgrade");
    assert_eq!(
        handle(&mut writer, Request::OpenAccount(FF)).await,
        Reply::Rejected(Reject::AccountExists)
    );
    handle(&mut writer, Request::OpenAccount(B)).await;
    assert!(writer.engine().has_account(B), "the writer runs on");
}

/// What a custody history before a snapshot left to repeat.
struct History {
    w1: u64,
    w2: u64,
    w3: u64,
    again: Identity,
    removed: Identity,
    cut: Position,
    covers: Position,
}

/// A BTC history: a completion reopened, a paid-twice record, a failure, holds, a debt, an older
/// occurrence removed and credited again, a shortage pausing BTC, a cursor and an outstanding
/// cut; then an encoding-4 snapshot and a cursor after it.
async fn custody_history(w: &World) -> (Writer, History) {
    Box::pin(history_to(w, true)).await
}

/// [`history_to`]'s BTC records on a writer whose A holds 200,000 satoshis at [`ADDRESS_A`]:
/// withdrawals 1 to 3, a hold, an occurrence removed and credited again, and a removal into
/// debt; returns the three withdrawals' ids and the two identities.
async fn history_steps(writer: &mut Writer) -> (u64, u64, u64, Identity, Identity, Firsts) {
    let mut firsts = Firsts::new();
    let at = T0 + 3_000;
    let w1 = first(
        &mut firsts,
        "request",
        withdraw(writer, A, 30_000, 1, at).await.expect("w1"),
    )
    .seq();
    prepare(writer, attempt(w1, 1, AttemptKind::Send, 1))
        .await
        .expect("w1 send");
    send(writer, w1, 1, 1).await.expect("w1 sent");
    complete(writer, w1, 1, 1, 210).await.expect("w1 completed");
    first(
        &mut firsts,
        "reopened",
        reopen(writer, w1, 1, 1).await.expect("w1 reopened"),
    );
    let w2 = withdraw(writer, A, 30_000, 2, at).await.expect("w2").seq();
    prepare(writer, attempt(w2, 1, AttemptKind::Send, 2))
        .await
        .expect("w2 send");
    send(writer, w2, 1, 2).await.expect("w2 sent");
    first(
        &mut firsts,
        "prepared",
        prepare(writer, attempt(w2, 2, AttemptKind::Bump, 3))
            .await
            .expect("w2 bump"),
    );
    first(
        &mut firsts,
        "sent",
        send(writer, w2, 2, 3).await.expect("w2 bump sent"),
    );
    first(
        &mut firsts,
        "completed",
        complete(writer, w2, 1, 2, 211).await.expect("w2 completed"),
    );
    pay_twice(writer, w2, 2, 3, 212)
        .await
        .expect("w2 paid twice");
    let w3 = withdraw(writer, A, 30_000, 3, at).await.expect("w3").seq();
    prepare(writer, attempt(w3, 1, AttemptKind::Send, 4))
        .await
        .expect("w3 send");
    send(writer, w3, 1, 4).await.expect("w3 sent");
    first(
        &mut firsts,
        "a cancel attempt prepared",
        prepare(writer, attempt(w3, 2, AttemptKind::Cancel, 5))
            .await
            .expect("w3 cancel"),
    );
    fail(writer, w3, proof(&[1], 5, 213), 1_410)
        .await
        .expect("w3 failed");
    withdraw(writer, A, 10_000, 4, at).await.expect("a hold");
    let again = btc(ADDRESS_A, 20_000, 11);
    credit(writer, BTC_RAIL, again.clone(), block(214))
        .await
        .expect("occurrence 1");
    first(
        &mut firsts,
        "removal of an older occurrence",
        remove(writer, &again, 1)
            .await
            .expect("occurrence 1 removed"),
    );
    first(
        &mut firsts,
        "credit, latest occurrence",
        credit(writer, BTC_RAIL, again.clone(), block(215))
            .await
            .expect("occurrence 2"),
    );
    let removed = btc(ADDRESS_A, 50_000, 9);
    credit(writer, BTC_RAIL, removed.clone(), block(216))
        .await
        .expect("a deposit");
    withdraw(writer, A, 150_000, 5, at)
        .await
        .expect("a hold taking it");
    first(
        &mut firsts,
        "removal into debt",
        remove(writer, &removed, 1)
            .await
            .expect("removed into debt"),
    );
    (w1, w2, w3, again, removed, firsts)
}

/// The position each original call of a history wrote, by the name its repeat goes by.
type Firsts = Vec<(&'static str, Position)>;

/// Notes `at` as the record `what`'s repeat must answer, and returns it.
fn first(firsts: &mut Firsts, what: &'static str, at: Position) -> Position {
    firsts.push((what, at));
    at
}

/// [`custody_history`], or with `snapshot` false the same records with no snapshot after them,
/// `covers` the head.
async fn history_to(w: &World, snapshot: bool) -> (Writer, History) {
    let mut writer = funded_writer(w, 200_000).await;
    let (w1, w2, w3, again, removed, _) = history_steps(&mut writer).await;
    keys_of_every_kind(
        &mut writer,
        &mut Firsts::default(),
        UtcMicros::new(T0 + 2_000),
    )
    .await;
    reconciled(&mut writer, 0).await;
    cursor(&mut writer, BTC_RAIL, block(240))
        .await
        .expect("a cursor");
    let cut = writer.cut(Asset::Btc).expect("an outstanding cut").at;
    let covers = if snapshot {
        let covers = writer
            .snapshot(UtcMicros::new(NOW))
            .await
            .expect("an encoding-4 snapshot");
        cursor(&mut writer, BTC_RAIL, block(250))
            .await
            .expect("a cursor after it");
        covers
    } else {
        head(&writer).await
    };
    (
        writer,
        History {
            w1,
            w2,
            w3,
            again,
            removed,
            cut,
            covers,
        },
    )
}

/// What a writer answers about the history: its watch and withdrawals, and every repeat.
async fn answers(writer: &mut Writer, h: &History) -> Vec<String> {
    let now = UtcMicros::new(NOW);
    let mut out = vec![
        format!("{:?}", writer.watch(BTC_RAIL)),
        format!("{:?}", writer.withdrawals(BTC_RAIL)),
    ];
    let mut add = |what: &str, r: Result<Position, WriterError>| {
        out.push(format!("{what}: {r:?}"));
    };
    add(
        "address",
        writer.address(A, BTC_RAIL, ADDRESS_A.to_owned(), now).await,
    );
    add(
        "credit",
        credit(writer, BTC_RAIL, btc(ADDRESS_A, 200_000, 1), block(201)).await,
    );
    add(
        "credit, latest occurrence",
        credit(writer, BTC_RAIL, h.again.clone(), block(215)).await,
    );
    add(
        "removal of an older occurrence",
        remove(writer, &h.again, 1).await,
    );
    add("removal into debt", remove(writer, &h.removed, 1).await);
    add("request", withdraw(writer, A, 30_000, 1, T0 + 3_000).await);
    add(
        "prepared",
        prepare(writer, attempt(h.w2, 2, AttemptKind::Bump, 3)).await,
    );
    add("sent", send(writer, h.w2, 2, 3).await);
    add("reopened", reopen(writer, h.w1, 1, 1).await);
    add("completed", complete(writer, h.w2, 1, 2, 211).await);
    add(
        "a cancel attempt prepared",
        prepare(writer, attempt(h.w3, 2, AttemptKind::Cancel, 5)).await,
    );
    add("paid twice", pay_twice(writer, h.w2, 2, 3, 212).await);
    add(
        "failed",
        fail(writer, h.w3, proof(&[1], 5, 213), 1_410).await,
    );
    add(
        "cursor before the last",
        cursor(writer, BTC_RAIL, block(240)).await,
    );
    add("cursor", cursor(writer, BTC_RAIL, block(250)).await);
    add(
        "the cut before the snapshot",
        reconcile(writer, Asset::Btc, h.cut, reading(0, vec![])).await,
    );
    add(
        "a credit while paused",
        credit(writer, BTC_RAIL, btc(ADDRESS_A, 20_000, 12), block(260)).await,
    );
    out
}

#[tokio::test]
async fn a_writer_restored_from_encoding_4_answers_as_a_writer_replayed_from_the_launch() {
    let w = world().await;
    let (writer, h) = Box::pin(custody_history(&w)).await;
    let count = writer.records().await.expect("records").len();
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut restored = w
        .start_format_2_with("b", signed_custody(deposit_rails()))
        .await
        .expect("a restore from encoding 4");
    assert_eq!(
        restored.restored_from(),
        Some(h.covers),
        "it used the encoding-4 snapshot"
    );
    assert!(
        restored.passed_over().is_empty(),
        "{:?}",
        restored.passed_over()
    );
    let from_snapshot = answers(&mut restored, &h).await;
    assert_eq!(
        restored.records().await.expect("records").len(),
        count,
        "answers write nothing"
    );
    restored
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let db = JournalDb::connect(&w.writer_url, "c", LEASE)
        .await
        .expect("the lease is free");
    let mut replayed = Writer::start_from_launch(
        db,
        w.store.clone(),
        G2,
        UtcMicros::new(T0 + 100_000_000),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a replay from the launch");
    let from_launch = answers(&mut replayed, &h).await;
    for repeat in [
        "address",
        "credit",
        "removal of an older occurrence",
        "removal into debt",
        "credit, latest occurrence",
        "request",
        "prepared",
        "sent",
        "reopened",
        "completed",
        "a cancel attempt prepared",
        "paid twice",
        "failed",
    ] {
        let answer = from_snapshot
            .iter()
            .find(|a| a.starts_with(&format!("{repeat}: ")))
            .unwrap_or_else(|| panic!("{repeat}: answered"));
        assert!(
            answer.starts_with(&format!("{repeat}: Ok(")),
            "a repeat answers its first record: {answer}"
        );
    }
    for (restored, replayed) in from_snapshot.iter().zip(&from_launch) {
        assert_eq!(
            restored, replayed,
            "the restored writer answers as the replayed one"
        );
    }
    assert_eq!(from_snapshot.len(), from_launch.len());
}

/// The mainnet journal's records, as the fixture holds them.
#[tokio::test]
async fn a_windowed_full_replay_gives_the_whole_replay_while_holding_at_most_its_window() {
    let w = world().await;
    let records = mainnet_journal();
    let mut db = JournalDb::connect(&w.writer_url, "fixture", LEASE)
        .await
        .expect("the lease is free");
    db.append(&records).await.expect("the mainnet journal");
    db.release().await.expect("released");
    let mut reader = JournalDb::connect_read_only(&w.writer_url)
        .await
        .expect("a read-only session");
    let whole = fbx_server::replay_from_launch(&mut reader)
        .await
        .expect("the vector replays");
    assert_eq!(
        whole.records,
        u64::try_from(records.len()).expect("a count"),
        "{whole:?}"
    );
    let lookahead = 40;
    assert!(
        lookahead < records.len(),
        "the look-ahead must be shorter than the vector, so the window slides"
    );
    for page in 1..=7 {
        let windowed = fbx_server::replay_from_launch_windowed(&mut reader, page, lookahead)
            .await
            .unwrap_or_else(|e| panic!("pages of {page}: {e}"));
        assert_eq!(
            (windowed.records, windowed.generations),
            (whole.records, whole.generations),
            "pages of {page}"
        );
        assert!(
            windowed.held_max <= lookahead + page,
            "pages of {page} held {} records, more than the look-ahead {lookahead} and one page",
            windowed.held_max
        );
    }
    assert!(
        fbx_server::replay_from_launch_windowed(&mut reader, 1, 0)
            .await
            .is_err(),
        "with no look-ahead a transaction of more than one record cannot be checked, so the replay refuses"
    );
}

fn mainnet_journal() -> Vec<Record> {
    let doc: serde_json::Value = serde_json::from_str(include_str!(
        "../../fbx-journal/tests/record_lines_mainnet.json"
    ))
    .expect("the mainnet fixture");
    doc["journals"][0]["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .map(|line| Record::parse_line(line["line"].as_str().expect("line")).expect("a record"))
        .collect()
}

/// The mainnet journal's public reads: each rail's watch and live withdrawals, and whether each
/// owner wallet the journal names is active at `now`.
fn mainnet_reads(writer: &Writer, records: &[Record], now: u64) -> Vec<String> {
    let mut out = Vec::new();
    let mut wallets = std::collections::BTreeSet::new();
    for record in records {
        if let Body::Custody(CustodyEvent::Pilot(pilot)) = &record.body
            && let fbx_journal::PilotEvent::Kind(
                fbx_journal::PilotKind::OwnerWalletAdded { rail, address, .. }
                | fbx_journal::PilotKind::OwnerWalletRemoved { rail, address, .. }
                | fbx_journal::PilotKind::OwnerWalletConfirmed { rail, address, .. },
            ) = pilot.as_ref()
        {
            wallets.insert((rail.clone(), address.clone()));
        }
    }
    for rail in ["BTC/bitcoin", "ETH/ethereum", "USDT/ethereum"] {
        out.push(format!("{rail} watch: {:?}", writer.watch(rail)));
        out.push(format!(
            "{rail} withdrawals: {:?}",
            writer.withdrawals(rail)
        ));
    }
    for (rail, address) in wallets {
        out.push(format!(
            "{rail} {address} at {now}: {}",
            writer.owner_wallet_active(&rail, &address, UtcMicros::new(now))
        ));
    }
    out
}

#[tokio::test]
async fn a_writer_restored_from_a_mainnet_snapshot_answers_as_one_replayed_from_the_launch() {
    const MAINNET_NOW: u64 = 1_795_300_000_000_000;
    let records = mainnet_journal();
    let launch = &records[0];
    let now = UtcMicros::new(MAINNET_NOW);
    let w = world().await;
    let mut db = JournalDb::connect(&w.writer_url, "fixture", LEASE)
        .await
        .expect("the lease is free");
    db.append(&records).await.expect("the mainnet journal");
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    let db = JournalDb::connect(&w.writer_url, "replay", LEASE)
        .await
        .expect("the lease is free");
    let mut replayed = Writer::start_from_launch(
        db,
        w.store.clone(),
        launch.position.generation(),
        now,
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a replay from the launch");
    let from_launch = mainnet_reads(&replayed, &records, MAINNET_NOW);
    let count = replayed.records().await.expect("records").len();
    let covers = replayed
        .snapshot(now)
        .await
        .expect("a mainnet encoding-4 snapshot");
    replayed
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let restored = w
        .start_format_2_with("b", signed_custody(deposit_rails()))
        .await
        .expect("a restore from the mainnet snapshot");
    assert_eq!(
        restored.restored_from(),
        Some(covers),
        "it used the mainnet encoding-4 snapshot"
    );
    assert!(
        restored.passed_over().is_empty(),
        "{:?}",
        restored.passed_over()
    );
    assert_eq!(
        restored.records().await.expect("records").len(),
        count.checked_add(1).expect("a count"),
        "the snapshot is the only record written"
    );
    let from_snapshot = mainnet_reads(&restored, &records, MAINNET_NOW);
    assert_eq!(
        from_snapshot, from_launch,
        "the restored writer answers as the replayed one"
    );
}

const PILOT_NOW: u64 = 1_795_300_000_000_000;
const PILOT_A001: AccountId = AccountId::new(0xa001);
const UNOPENED: AccountId = AccountId::new(0xa004);
const RAIL_CLOSING_AT: usize = 63;

/// A writer replayed from the launch of the mainnet journal's first `lines` records.
async fn mainnet_writer(w: &World, lines: usize) -> Writer {
    let records = mainnet_journal();
    mainnet_writer_with(w, &records[..lines], &[]).await
}

async fn launched_pilot(w: &World, records: &[Record]) -> Writer {
    let mut db = JournalDb::connect(&w.writer_url, "fixture", LEASE)
        .await
        .expect("the lease is free");
    db.append(&records[..2])
        .await
        .expect("the launch and its listing");
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    let db = JournalDb::connect(&w.writer_url, "pilot", LEASE)
        .await
        .expect("the lease is free");
    Writer::start_from_launch(
        db,
        w.store.clone(),
        records[0].position.generation(),
        records[0].time,
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a replay from the launch")
}

async fn mainnet_writer_with(
    w: &World,
    records: &[Record],
    additional: &[(Option<AccountId>, Body)],
) -> Writer {
    try_mainnet_writer_with(w, records, additional)
        .await
        .expect("a replay from the launch")
}

async fn try_mainnet_writer_with(
    w: &World,
    records: &[Record],
    additional: &[(Option<AccountId>, Body)],
) -> Result<Writer, WriterError> {
    let mut db = JournalDb::connect(&w.writer_url, "fixture", LEASE)
        .await
        .expect("the lease is free");
    db.append(records).await.expect("the mainnet journal");
    let mut chain = Chain::resume(
        db.tail().await.expect("tail").expect("a tail"),
        RecordFormat::Two,
        None,
    );
    for (account, body) in additional {
        let record = chain
            .append(UtcMicros::new(PILOT_NOW), *account, body.clone())
            .expect("an additional mainnet fixture record");
        db.append(&[record]).await.expect("an additional record");
    }
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    let db = JournalDb::connect(&w.writer_url, "mainnet", LEASE)
        .await
        .expect("the lease is free");
    Writer::start_from_launch(
        db,
        w.store.clone(),
        records[0].position.generation(),
        UtcMicros::new(PILOT_NOW),
        TEST_CLOCK_ERROR_NS,
    )
    .await
}

/// The pilot-eth vectors' mainnet journal up to its first record of S4's reversal slice: house
/// operations, and completions booked from their receipts' gas.
fn pilot_eth_forward() -> Vec<Record> {
    let doc: serde_json::Value = serde_json::from_str(include_str!(
        "../../fbx-journal/tests/record_lines_pilot_eth.json"
    ))
    .expect("the pilot-eth fixture");
    doc["journals"][0]["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .map(|line| Record::parse_line(line["line"].as_str().expect("line")).expect("a record"))
        .take_while(|r| {
            !r.to_line()
                .expect("a line")
                .contains("\"kind\":\"withdrawal_reopened\"")
        })
        .collect()
}

/// Plan 1zr S5 (plan 1zs slice 15 part 3, merge B): the writer snapshots a journal holding house
/// operations and receipt gas, a restart restores from that snapshot, and its head and watch are
/// the replayed writer's.
#[tokio::test]
async fn house_operations_survive_restart_and_snapshot() {
    let w = world().await;
    let records = pilot_eth_forward();
    let mut writer = try_mainnet_writer_with(&w, &records, &[])
        .await
        .expect("a start replays a journal holding house operations and receipt gas");
    let head = writer.head();
    let watch = writer.watch("ETH/ethereum");
    let covers = writer
        .snapshot(UtcMicros::new(PILOT_NOW))
        .await
        .expect("the writer snapshots house operations and receipt gas");
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let db = JournalDb::connect(&w.writer_url, "again", LEASE)
        .await
        .expect("the lease is free");
    let restarted = Writer::start(
        db,
        w.store.clone(),
        records[0].position.generation(),
        UtcMicros::new(PILOT_NOW),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a restart restores from the snapshot");
    assert_eq!(
        restarted.restored_from(),
        Some(covers),
        "restored from the snapshot"
    );
    assert_eq!(restarted.watch("ETH/ethereum"), watch);
    assert!(
        restarted.head().seq() > head.seq(),
        "the snapshot record follows the head it covers"
    );
}

/// The bytes of `check/snapshot_encoding_4_mainnet_early_zr.hex`: the mainnet journal's record 29
/// in plan 1zr's form of the `pilot` map, as the oracle encodes it.
fn early_zr_object() -> Vec<u8> {
    let hex = include_str!("../../../check/snapshot_encoding_4_mainnet_early_zr.hex")
        .lines()
        .next()
        .expect("the published bytes");
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex"))
        .collect()
}

/// Plan 1zs slice 15 part 3, merge B (review round 3; the flip of
/// `a_journal_naming_a_new_form_snapshot_cannot_start_before_merge_b`): the journal holds the
/// mainnet journal through record 29 and a snapshot record naming the oracle's record-29 object in
/// plan 1zr's form, which the store holds. The start restores from it, and the tail replay
/// regenerates the record with merge B's encoder, whose bytes are the object's, so the digests
/// match. The head and watch are a replayed writer's.
#[tokio::test]
async fn a_journal_naming_a_new_form_snapshot_restores_from_it() {
    let w = world().await;
    let records = mainnet_journal();
    let records = &records[..29];
    let covers = records.last().expect("record 29").position;
    let object = early_zr_object();
    let mut db = JournalDb::connect(&w.writer_url, "fixture", LEASE)
        .await
        .expect("the lease is free");
    db.append(records)
        .await
        .expect("the mainnet journal to record 29");
    let mut chain = Chain::resume(
        db.tail().await.expect("tail").expect("a tail"),
        RecordFormat::Two,
        None,
    );
    let named = chain
        .append(
            records.last().expect("record 29").time,
            None,
            Body::Snapshot {
                covers,
                digest: digest(&object),
                format: fbx_journal::SNAPSHOT_FORMAT_2,
            },
        )
        .expect("a snapshot record naming the new-form object");
    db.append(std::slice::from_ref(&named))
        .await
        .expect("the snapshot record");
    w.store
        .put_snapshot(covers, &object, UtcMicros::new(T0))
        .await
        .expect("put");
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    let db = JournalDb::connect(&w.writer_url, "start", LEASE)
        .await
        .expect("the lease is free");
    let restored = Writer::start(
        db,
        w.store.clone(),
        records[0].position.generation(),
        UtcMicros::new(PILOT_NOW),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("the writer restores from the record-29 object");
    assert_eq!(
        restored.restored_from(),
        Some(covers),
        "restored from the object"
    );
    assert_eq!(
        restored.head(),
        named.position,
        "the head is the snapshot record"
    );
    let watch = restored.watch("USDT/ethereum");
    restored
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let other = world().await;
    let replayed = mainnet_writer(&other, 29).await;
    assert_eq!(
        replayed.watch("USDT/ethereum"),
        watch,
        "the watch is the replayed writer's"
    );
}

#[tokio::test]
async fn a_snapshot_of_an_unprepared_authorization_after_a_step_back_is_written_and_used() {
    let w = world().await;
    let records = mainnet_journal();
    let authorized = records[28].time;
    let at = |minutes: u64| UtcMicros::new(authorized.get() + minutes * 60 * 1_000_000);
    let mut replayed = mainnet_writer(&w, 29).await;
    replayed
        .clock_sample(at(61), 0, TEST_CLOCK_ERROR_NS)
        .await
        .expect("a record 61 minutes after the authorization");
    replayed
        .clock_sample(at(30), 0, TEST_CLOCK_ERROR_NS)
        .await
        .expect("a record after a clock step back to 30 minutes");
    let covers = replayed
        .snapshot(at(30))
        .await
        .expect("a snapshot of an unprepared authorization is written");
    replayed
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut restarted = w
        .start_format_2_with("b", signed_custody(deposit_rails()))
        .await
        .expect("a restart restores from the snapshot");
    assert_eq!(
        restarted.restored_from(),
        Some(covers),
        "the start used the snapshot"
    );
    let Body::Custody(preparation) = records[29].body.clone() else {
        panic!("the fixture's preparation");
    };
    let refused = restarted
        .prepared(preparation, at(30))
        .await
        .expect_err("the high-water time stays at 61 minutes after the step back and the restart");
    assert!(
        refused.to_string().contains("more than 60 minutes"),
        "{refused}"
    );
}

/// Withdrawal 27's authorizations as the BTC rail's watch answers them: each one's time and
/// high-water time.
fn w27_watched_times(writer: &Writer) -> Vec<(Option<UtcMicros>, Option<UtcMicros>)> {
    writer
        .watch("BTC/bitcoin")
        .withdrawals
        .into_iter()
        .find(|w| w.id == 27)
        .and_then(|w| w.authorizations)
        .expect("withdrawal 27's authorizations")
        .iter()
        .map(|a| (a.time, a.time_high))
        .collect()
}

#[tokio::test]
async fn a_watch_high_water_time_advances_on_later_records_and_stops_once_prepared() {
    let w = world().await;
    let records = mainnet_journal();
    let authorized = records[28].time;
    let at = |minutes: u64| UtcMicros::new(authorized.get() + minutes * 60 * 1_000_000);
    let mut writer = mainnet_writer(&w, 29).await;
    writer
        .clock_sample(at(10), 0, TEST_CLOCK_ERROR_NS)
        .await
        .expect("an unrelated record 10 minutes after the authorization");
    assert_eq!(
        w27_watched_times(&writer),
        vec![(Some(authorized), Some(at(10)))],
        "a later record moves the high-water time and not the time"
    );
    let Body::Custody(preparation) = records[29].body.clone() else {
        panic!("the fixture's preparation");
    };
    writer
        .prepared(preparation, at(15))
        .await
        .expect("the preparation 15 minutes after the authorization");
    assert_eq!(
        w27_watched_times(&writer),
        vec![(Some(authorized), Some(at(15)))],
        "the preparation's own record time is ticked before the attempt counts as prepared"
    );
    writer
        .clock_sample(at(20), 0, TEST_CLOCK_ERROR_NS)
        .await
        .expect("a record after the preparation");
    assert_eq!(
        w27_watched_times(&writer),
        vec![(Some(authorized), Some(at(15)))],
        "a prepared attempt's high-water time stops moving"
    );
}

#[tokio::test]
async fn watch_times_survive_snapshot_restore_and_equal_replay() {
    let w = world().await;
    let records = mainnet_journal();
    let authorized = records[28].time;
    let at = |minutes: u64| UtcMicros::new(authorized.get() + minutes * 60 * 1_000_000);
    let generation = records[0].position.generation();
    let mut writer = mainnet_writer(&w, 29).await;
    writer
        .clock_sample(at(10), 0, TEST_CLOCK_ERROR_NS)
        .await
        .expect("a record 10 minutes after the authorization");
    let covers = writer
        .snapshot(at(10))
        .await
        .expect("a snapshot of an unprepared authorization");
    writer
        .clock_sample(at(12), 0, TEST_CLOCK_ERROR_NS)
        .await
        .expect("a record after the snapshot");
    let written = w27_watched_times(&writer);
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let db = JournalDb::connect(&w.writer_url, "restored", LEASE)
        .await
        .expect("the lease is free");
    let restored = Writer::start(
        db,
        w.store.clone(),
        generation,
        pilot_now(),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a restart restores from the snapshot");
    assert_eq!(
        restored.restored_from(),
        Some(covers),
        "the start used the snapshot"
    );
    let from_snapshot = w27_watched_times(&restored);
    restored
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let db = JournalDb::connect(&w.writer_url, "replay", LEASE)
        .await
        .expect("the lease is free");
    let replayed = Writer::start_from_launch(
        db,
        w.store.clone(),
        generation,
        pilot_now(),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a replay from the launch");
    let expected = vec![(Some(authorized), Some(at(12)))];
    assert_eq!(written, expected, "the writer that wrote the records");
    assert_eq!(
        from_snapshot, expected,
        "the writer restored from the snapshot"
    );
    assert_eq!(
        w27_watched_times(&replayed),
        expected,
        "the writer replayed from the launch"
    );
}

#[tokio::test]
async fn an_idle_paused_journal_advances_the_high_water_on_a_reconciliation() {
    let w = world().await;
    let records = mainnet_journal();
    let authorized = records[28].time;
    let at = |minutes: u64| UtcMicros::new(authorized.get() + minutes * 60 * 1_000_000);
    let mut writer = mainnet_writer(&w, 29).await;
    let launch = writer.launch_hash().await.expect("the launch hash");
    writer
        .pilot_inventory(
            flag_event(
                PilotKind::RailPaused {
                    cause: "node".to_owned(),
                    nonce: "000000000000000000000000000000a1".to_owned(),
                    operators: Vec::new(),
                    rail: "BTC/bitcoin".to_owned(),
                },
                launch,
                records[0].position.generation(),
            ),
            at(1),
        )
        .await
        .expect("the BTC rail paused a minute after the authorization");
    assert_eq!(
        w27_watched_times(&writer),
        vec![(Some(authorized), Some(at(1)))],
        "the pause is the journal's last record"
    );
    let cut = writer.cut(Asset::Btc).expect("a cut");
    let reading = ChainReading {
        heights: vec![RailHeight {
            block: block(870_010),
            rail: "BTC/bitcoin".to_owned(),
        }],
        holdings: u128::try_from(cut.owed).expect("holdings a chain can show"),
        final_unjournaled_in: Vec::new(),
        final_unjournaled_out: Vec::new(),
        foreign: Vec::new(),
    };
    writer
        .reconcile(Asset::Btc, cut.at, reading, at(61))
        .await
        .expect("a reconciliation is admitted on the paused rail");
    assert_eq!(
        w27_watched_times(&writer),
        vec![(Some(authorized), Some(at(61)))],
        "the reconciliation alone moves the high-water time on the idle paused journal"
    );
    let Body::Custody(preparation) = records[29].body.clone() else {
        panic!("the fixture's preparation");
    };
    let head = writer.head();
    let refused = writer
        .prepared(preparation, at(1))
        .await
        .expect_err("the send is 61 minutes old by the reconciliation's record time");
    assert!(
        refused.is_refused()
            && refused
                .to_string()
                .contains("a recovery preparation is taken only with its final completion"),
        "an expired send on a paused rail, not one refused for the pause alone: {refused}"
    );
    assert_eq!(writer.head(), head, "the refusal writes nothing");
    w27_cancel(&mut writer).await;
    assert!(
        writer.head().seq() > head.seq(),
        "the cancel is authorized and prepared on the paused rail"
    );
}

/// The landing a mainnet vector's `withdrawal_completed` line names.
fn landing_of(record: &Record) -> Landing {
    let line: serde_json::Value =
        serde_json::from_str(&record.to_line().expect("a line")).expect("json");
    let bytes = |hex: &serde_json::Value| -> [u8; 32] {
        let hex = hex.as_str().expect("hex");
        let raw: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex"))
            .collect();
        raw.try_into().expect("32 bytes")
    };
    let body = &line["body"];
    Landing {
        attempt: body["attempt"].as_u64().expect("attempt"),
        txid: bytes(&body["txid"]),
        block: Block {
            hash: bytes(&body["block"]["hash"]),
            height: body["block"]["height"].as_u64().expect("height"),
        },
        network_fee: body["network_fee"]
            .as_str()
            .expect("fee")
            .parse()
            .expect("a fee"),
    }
}

/// The money after one payment of the BTC withdrawal `unpaid` held, with `fee`: the hold is
/// gone and the journal owes the held amount and the fee less, once.
fn paid_once(
    writer: &mut Writer,
    unpaid: &(String, u128, i128),
    fee: u128,
) -> (String, u128, i128) {
    let once = btc_money(writer);
    assert_eq!(once.1, 0, "the payment takes the hold");
    assert_eq!(
        unpaid.2.checked_sub(once.2),
        i128::try_from(unpaid.1.checked_add(fee).expect("an amount")).ok(),
        "the journal owes the held amount and the network fee less, once"
    );
    once
}

/// What a BTC withdrawal's payment moves: a001's engine funds and BTC hold, and what the
/// journal owes in BTC.
fn btc_money(writer: &mut Writer) -> (String, u128, i128) {
    let funds = format!(
        "{:?}",
        writer
            .engine()
            .state()
            .accounts
            .get(&PILOT_A001)
            .map(|a| a.funds)
    );
    let held = writer.held(PILOT_A001, Asset::Btc);
    let owed = writer.cut(Asset::Btc).expect("the BTC cut").owed;
    (funds, held, owed)
}

/// `other`'s store holding `w`'s object at `older` as `w` wrote it, and damaged objects under
/// both keys at `newer`.
async fn older_kept_newer_damaged(w: &World, other: &World, older: Position, newer: Position) {
    let stored = if let Some(packed) = w
        .store
        .compressed_snapshot(older)
        .await
        .expect("the store answers")
    {
        other
            .store
            .put_compressed_snapshot(older, &packed, UtcMicros::new(T0))
            .await
    } else {
        let plain = w
            .store
            .snapshot(older)
            .await
            .expect("the store answers")
            .expect("the older object");
        other
            .store
            .put_snapshot(older, &plain, UtcMicros::new(T0))
            .await
    };
    stored.expect("the older object is copied");
    other
        .store
        .put_compressed_snapshot(newer, b"not a zstd frame", UtcMicros::new(T0))
        .await
        .expect("a damaged compressed object");
    other
        .store
        .put_snapshot(newer, b"damaged", UtcMicros::new(T0))
        .await
        .expect("a damaged plain object");
}

#[tokio::test]
async fn a_damaged_newest_snapshot_falls_back_and_pays_once() {
    let w = world().await;
    let other = world().await;
    let records = mainnet_journal();
    let authorized = records[28].time;
    let at = |minutes: u64| UtcMicros::new(authorized.get() + minutes * 60 * 1_000_000);
    let mut writer = mainnet_writer(&w, 29).await;
    writer
        .clock_sample(at(14), 0, TEST_CLOCK_ERROR_NS)
        .await
        .expect("a record 14 minutes after the authorization");
    writer
        .clock_sample(at(4), 0, TEST_CLOCK_ERROR_NS)
        .await
        .expect("a record after a clock step back");
    let older = writer
        .snapshot(at(4))
        .await
        .expect("the older snapshot, of an unprepared authorization after a step back");
    let unpaid = btc_money(&mut writer);
    let Body::Custody(preparation) = records[29].body.clone() else {
        panic!("the fixture's preparation");
    };
    writer
        .prepared(preparation, at(20))
        .await
        .expect("the preparation 20 minutes after the authorization");
    let Body::Custody(CustodyEvent::WithdrawalSent { txid, .. }) = records[31].body.clone() else {
        panic!("the fixture's sent record");
    };
    writer
        .broadcast(27, 1, BroadcastResult::Broadcast, None, at(21))
        .await
        .expect("the broadcast");
    writer.sent(27, 1, txid, at(22)).await.expect("the send");
    let landing = landing_of(&records[32]);
    let paid = writer
        .completed(27, landing, at(24))
        .await
        .expect("the completion pays the withdrawal");
    let newer = writer.snapshot(at(24)).await.expect("the newer snapshot");
    let once = paid_once(&mut writer, &unpaid, landing.network_fee);
    let before = mainnet_reads(&writer, &records, PILOT_NOW);
    let count = writer.records().await.expect("records").len();
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    older_kept_newer_damaged(&w, &other, older, newer).await;
    let db = JournalDb::connect(&w.writer_url, "b", LEASE)
        .await
        .expect("the lease is free");
    let mut restarted = Writer::start(
        db,
        other.store.clone(),
        records[0].position.generation(),
        UtcMicros::new(PILOT_NOW),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a start falls back to the older snapshot");
    assert_eq!(
        restarted.restored_from(),
        Some(older),
        "the start falls back to the older snapshot"
    );
    assert!(
        !restarted.passed_over().is_empty()
            && restarted.passed_over().iter().all(|(p, _)| *p == newer),
        "{:?}",
        restarted.passed_over()
    );
    assert_eq!(
        mainnet_reads(&restarted, &records, PILOT_NOW),
        before,
        "the restarted writer answers as the one that paid"
    );
    assert_eq!(
        btc_money(&mut restarted),
        once,
        "the restore and its tail book the payment once"
    );
    assert_eq!(
        restarted
            .completed(27, landing, at(24))
            .await
            .expect("a repeat of the completion"),
        paid,
        "the repeat answers the first completion"
    );
    assert_eq!(btc_money(&mut restarted), once, "the repeat moves no money");
    assert_eq!(
        restarted.records().await.expect("records").len(),
        count,
        "the repeat writes nothing: the withdrawal is paid once"
    );
}

/// A limit buy by `a001` with a client id it has not used, under its own sell at 10 200 000.
fn pilot_buy() -> Request {
    place(PILOT_A001, 2, Side::Buy, 10_100_000, 1)
}

const PILOT_REF: Option<Price> = Some(Price::new(10_200_000));

/// Asserts `writer` refused `request` with `reason`, kept running and wrote nothing.
async fn refused_and_running(writer: &mut Writer, request: Request, reason: Reason) {
    let head = writer.head();
    let error = writer
        .handle(request, UtcMicros::new(PILOT_NOW), PILOT_REF)
        .await
        .expect_err("a refusal");
    assert!(error.is_refused(), "{error}");
    assert_eq!(error.reason(), Some(reason), "{error}");
    assert!(!writer.is_stopped(), "a refusal leaves the writer running");
    assert_eq!(writer.head(), head, "a refusal writes nothing");
}

/// Asserts the next request, opening an account not yet opened, is journaled.
async fn next_request_journaled(writer: &mut Writer) {
    let head = writer.head();
    let handled = writer
        .handle(
            Request::OpenAccount(UNOPENED),
            UtcMicros::new(PILOT_NOW),
            None,
        )
        .await
        .expect("the next request");
    assert_eq!(handled.answer.reply, Reply::Done);
    assert_ne!(writer.head(), head, "the next request is journaled");
    let records = writer.records().await.expect("records");
    let last = records.last().expect("a record");
    assert_eq!(last.position, handled.position);
    assert_eq!(last.account, Some(UNOPENED));
    assert_eq!(last.body, Body::AccountOpened);
}

fn pilot_cancel() -> Request {
    Request::Cancel {
        account: PILOT_A001,
        order: OrderId::new(56),
    }
}

/// A modify of `a001`'s resting sell, which a mainnet journal refuses (plan 1zn section 5).
fn pilot_modify() -> Request {
    Request::Modify {
        account: PILOT_A001,
        order: OrderId::new(56),
        price: Price::new(10_300_000),
        lots: Lots::new(1),
        expected: Lots::new(1),
    }
}

/// Asserts the next request, a cancel of `a001`'s resting sell, is journaled.
async fn next_cancel_journaled(writer: &mut Writer) {
    let head = writer.head();
    let handled = writer
        .handle(pilot_cancel(), UtcMicros::new(PILOT_NOW), None)
        .await
        .expect("the next request");
    assert_eq!(
        handled.answer.reply,
        Reply::Cancelled {
            order: OrderId::new(56)
        }
    );
    assert_ne!(writer.head(), head, "the cancel is journaled");
}

#[tokio::test]
async fn a_refused_request_on_a_mainnet_journal_leaves_the_writer_running() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, mainnet_journal().len()).await;
    refused_and_running(&mut writer, pilot_modify(), Reason::Mainnet).await;
    next_cancel_journaled(&mut writer).await;
}

#[tokio::test]
async fn an_order_while_a_mainnet_rail_is_closing_is_refused_and_the_writer_runs() {
    let w = world().await;
    let mut before = mainnet_writer(&w, RAIL_CLOSING_AT).await;
    let reply = before
        .handle(pilot_buy(), UtcMicros::new(PILOT_NOW), PILOT_REF)
        .await
        .expect("the control")
        .answer
        .reply;
    assert!(
        matches!(reply, Reply::Accepted { .. }),
        "before the closing the order is accepted: {reply:?}"
    );
    drop(before);
    let w = world().await;
    let mut writer = mainnet_writer(&w, mainnet_journal().len()).await;
    refused_and_running(&mut writer, pilot_buy(), Reason::Closing).await;
    next_request_journaled(&mut writer).await;
}

#[tokio::test]
async fn a_failed_commit_after_a_refused_request_still_stops_the_writer() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, mainnet_journal().len()).await;
    refused_and_running(&mut writer, pilot_modify(), Reason::Mainnet).await;
    connect(&w.admin_url)
        .await
        .batch_execute(
            "CREATE FUNCTION refuse_journal() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN RAISE EXCEPTION 'no journal insert after the refusal'; END $$; \
             CREATE TRIGGER refuse_journal BEFORE INSERT ON public.journal FOR EACH ROW EXECUTE FUNCTION refuse_journal();",
        )
        .await
        .expect("a trigger that refuses any journal insert");
    let error = writer
        .handle(pilot_cancel(), UtcMicros::new(PILOT_NOW), None)
        .await
        .expect_err("the commit fails");
    assert!(
        !error.is_stopped(),
        "the database's error, not stopped: {error}"
    );
    assert!(
        error
            .to_string()
            .contains("no journal insert after the refusal"),
        "{error}"
    );
    assert!(writer.is_stopped(), "a failed commit stops the writer");
}

const PILOT_A002: AccountId = AccountId::new(0xa002);
const PILOT_RESUMED: usize = 63;
const PILOT_OWNER_BTC: &str = "bc1qjs22q3axflnc3p46jayf92vp7ejtr4mr0yyxme";
const PILOT_A002_BTC: &str = "bc1q5qp2qq4qq2sq9gqz5qp2qq4qq2sq9gqz72pvtg";
const PILOT_RAILS: [&str; 3] = ["BTC/bitcoin", "USDT/ethereum", "ETH/ethereum"];
const JOURNEY_SATS: i128 = 30_000;

fn recovery_resume(rail: &str) -> CustodyEvent {
    mainnet_journal()
        .into_iter()
        .skip_while(|record| !matches!(record.body, Body::RegionLossRecovery { .. }))
        .find_map(|record| match record.body {
            Body::Custody(CustodyEvent::Pilot(pilot))
                if matches!(pilot.as_ref(), PilotEvent::Kind(PilotKind::RailResumed { rail: named, .. }) if named == rail) =>
            {
                Some(CustodyEvent::Pilot(pilot))
            }
            _ => None,
        })
        .expect("the recovery fixture has a two-key resume for the rail")
}

async fn recovery_resume_refused(writer: &mut Writer, rail: &str) {
    let before = writer.head();
    let refusal = writer
        .pilot_inventory(recovery_resume(rail), UtcMicros::new(PILOT_NOW))
        .await
        .expect_err("the writer has not finished its startup audit");
    assert!(
        refusal.is_refused() && refusal.reason().is_some(),
        "{refusal}"
    );
    assert_eq!(
        refusal.refusal_detail(),
        Some(
            "the rail stays paused until this exchange finishes checking the archive from the beginning"
        )
    );
    assert_eq!(writer.head(), before, "the refusal writes nothing");
    println!("{rail}: {refusal}; journal head unchanged at {before}");
}

async fn recovery_trade(writer: &mut Writer, client: u64) {
    let mut j = Journey { now: PILOT_NOW };
    let order = journey_accepted(
        writer,
        &mut j,
        place(PILOT_A001, client, Side::Buy, 10_100_000, 1),
    )
    .await;
    assert_eq!(
        journey_reply(
            writer,
            &mut j,
            Request::Cancel {
                account: PILOT_A001,
                order,
            }
        )
        .await,
        Reply::Cancelled { order }
    );
    writer
        .archive()
        .await
        .expect("the trade requests are archived");
}

async fn recovery_genesis_audit(w: &World, writer: &mut Writer) {
    let upto = writer.acknowledged().expect("the archived head");
    let page = Archiver::walk_page(&reader(w).await, &w.store, None, Some(upto), trusted_now())
        .await
        .expect("the genesis audit");
    let segments: i64 = connect(&w.admin_url)
        .await
        .query_one(
            "SELECT count(*) FROM segment WHERE last <= $1",
            &[&i64::try_from(upto.position.seq()).expect("a sequence")],
        )
        .await
        .expect("the archive segment count")
        .get(0);
    assert_eq!(page.through, Some(upto));
    assert!(
        page.done && page.expired == 0 && page.breach.is_none(),
        "{page:?}"
    );
    assert_eq!(
        page.checked,
        u64::try_from(segments).expect("segment count")
    );
    writer.note_walk(&page).await.expect("record the full walk");
    println!(
        "genesis audit checked {} segments through {}",
        page.checked, upto.position
    );
}

#[tokio::test]
async fn recovery_rail_gate_refuses_a_forged_head_checkpoint_until_genesis_is_audited() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, PILOT_RESUMED - PILOT_RAILS.len()).await;
    let prior = writer.archive().await.expect("archive").expect("head");
    let reader = reader(&w).await;
    let prior_key = reader
        .segment_ending_at(prior.position)
        .await
        .expect("segment");
    let prior_time = trusted_now();
    w.store
        .publish_audit_checkpoint(prior, prior_key, prior_time)
        .await
        .expect("older checkpoint");
    recovery_trade(&mut writer, 2).await;
    let head = writer.acknowledged().expect("the newer head");
    let key = reader
        .segment_ending_at(head.position)
        .await
        .expect("segment");
    assert!(head.position.seq() > prior.position.seq());
    let at = UtcMicros::new(prior_time.get() + 1);
    w.store
        .publish_audit_checkpoint(head, key, at)
        .await
        .expect("add a newer, hash-linked checkpoint without auditing the archive");
    writer
        .release()
        .await
        .expect("let the recovery verifier hold the lease");

    let mut db = JournalDb::connect(&w.writer_url, "r2", LEASE)
        .await
        .expect("lease");
    let r2 = fbx_io::restore::verify(&mut db, &reader, &w.store, at, 0)
        .await
        .expect("R2 accepts the forged newest checkpoint");
    assert_eq!(r2.from, Some(head));
    assert_eq!(r2.head, head);
    assert_eq!(r2.segments, 0);
    println!(
        "R2 accepted the forged checkpoint at {} and checked {} segments",
        head.position, r2.segments
    );
    db.release().await.expect("release");
    let db = JournalDb::connect(&w.writer_url, "restored", LEASE)
        .await
        .expect("lease");
    let mut writer = Writer::start_from_launch(
        db,
        w.store.clone(),
        head.position.generation(),
        UtcMicros::new(PILOT_NOW),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("the restored writer starts");
    recovery_resume_refused(&mut writer, "BTC/bitcoin").await;
    recovery_trade(&mut writer, 3).await;
    recovery_genesis_audit(&w, &mut writer).await;
    let at = writer
        .pilot_inventory(
            recovery_resume("BTC/bitcoin"),
            UtcMicros::new(PILOT_NOW + 2_000_000),
        )
        .await
        .expect("the same signed resume is accepted after the clean audit");
    assert_eq!(writer.head(), at);
    println!("signed BTC resume accepted after the audit at {at}");
    writer.archive().await.expect("archive the resume");
    let mut j = Journey {
        now: PILOT_NOW + 2_000_000,
    };
    let mut restarted = journey_restart(&w, writer, "restart", &mut j).await;
    recovery_resume_refused(&mut restarted, "USDT/ethereum").await;
    restarted.release().await.expect("release");
}

#[tokio::test]
async fn recovery_rail_gate_stays_closed_after_a_planted_prefix_breach_and_restart() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, PILOT_RESUMED - PILOT_RAILS.len()).await;
    writer
        .archive()
        .await
        .expect("archive the recovered journal");
    recovery_resume_refused(&mut writer, "BTC/bitcoin").await;
    recovery_trade(&mut writer, 2).await;
    recovery_trade(&mut writer, 3).await;
    let prefix = segment_key(&w, 0).await;
    let s3 = test_s3();
    let marker = s3
        .delete_object()
        .bucket(&w.bucket)
        .key(prefix.to_string())
        .send()
        .await
        .expect("plant a delete marker on the first segment");
    let reader = reader(&w).await;
    let page = Archiver::walk_page(
        &reader,
        &w.store,
        None,
        writer.acknowledged(),
        trusted_now(),
    )
    .await
    .expect("walk the prefix");
    assert_eq!(page.breach.as_ref().map(|breach| breach.key), Some(prefix));
    let error = writer
        .note_walk(&page)
        .await
        .expect_err("the breach stops the writer");
    assert!(error.is_integrity_breach(), "{error}");
    let before = writer.head();
    let refusal = writer
        .pilot_inventory(
            recovery_resume("BTC/bitcoin"),
            UtcMicros::new(PILOT_NOW + 2_000_000),
        )
        .await
        .expect_err("the stopped writer refuses the resume");
    assert!(refusal.is_stopped(), "{refusal}");
    assert_eq!(writer.head(), before);
    let refusal = writer
        .handle(
            pilot_buy(),
            UtcMicros::new(PILOT_NOW + 2_000_000),
            PILOT_REF,
        )
        .await
        .expect_err("the breach stops trading");
    assert!(refusal.is_stopped(), "{refusal}");
    drop(writer);

    s3.delete_object()
        .bucket(&w.bucket)
        .key(prefix.to_string())
        .version_id(marker.version_id().expect("marker version"))
        .send()
        .await
        .expect("remove the marker so only the recorded breach blocks the restart");
    advance_lease_clock(&w.admin_url, PAST_LEASE).await;
    let db = JournalDb::connect(&w.writer_url, "restart", LEASE)
        .await
        .expect("lease");
    let Err(refusal) = Writer::start_from_launch(
        db,
        w.store.clone(),
        before.generation(),
        UtcMicros::new(PILOT_NOW + 3_000_000),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    else {
        panic!("the recorded prefix breach allowed the next writer to start");
    };
    assert!(
        refusal.is_integrity_breach() && refusal.to_string().contains(&prefix.to_string()),
        "{refusal}"
    );
    println!("restart refused: {refusal}");
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "the breach, restart and operator removal share one journal"
)]
async fn recovery_rail_gate_keeps_an_archive_breach_the_database_could_not_record() {
    let w = world().await;
    let data = std::env::temp_dir().join(format!("{}-data", w.bucket));
    std::fs::create_dir(&data).expect("exchange data directory");
    let mut writer = mainnet_writer(&w, PILOT_RESUMED - PILOT_RAILS.len())
        .await
        .with_archive_breach_marker(&data)
        .expect("configure the archive breach marker");
    let head = writer.archive().await.expect("archive").expect("head");
    let key = segment_key(&w, 0).await;
    let s3 = test_s3();
    let missing = s3
        .delete_object()
        .bucket(&w.bucket)
        .key(key.to_string())
        .send()
        .await
        .expect("hide the original archive segment");
    let reader = reader(&w).await;
    let page = Archiver::walk_page(&reader, &w.store, None, Some(head), trusted_now())
        .await
        .expect("walk the archive");
    assert_eq!(page.breach.as_ref().map(|breach| breach.key), Some(key));

    advance_lease_clock(&w.admin_url, PAST_LEASE).await;
    let new_lease = JournalDb::connect(&w.writer_url, "new lease", LEASE)
        .await
        .expect("take the lease before the old writer records the breach");
    let refused = writer
        .note_walk(&page)
        .await
        .expect_err("stop on the breach");
    assert!(refused.is_integrity_breach(), "{refused}");
    assert!(
        refused.to_string().contains("could not be recorded"),
        "{refused}"
    );
    assert!(writer.is_stopped());
    assert!(
        reader
            .walk_mark()
            .await
            .expect("walk mark")
            .breach
            .is_none()
    );
    drop(writer);

    let marker = data.join("archive-breach");
    let evidence = std::fs::read_to_string(&marker).expect("durable breach evidence");
    assert!(evidence.contains(&format!(
        "generation={:032x}",
        head.position.generation().get()
    )));
    assert!(evidence.contains(&format!("segment={key}")));
    assert!(evidence.lines().any(|line| {
        line.strip_prefix("time_unix_micros=")
            .is_some_and(|time| time.parse::<u64>().is_ok_and(|time| time != 0))
    }));
    s3.delete_object()
        .bucket(&w.bucket)
        .key(key.to_string())
        .version_id(missing.version_id().expect("delete marker version"))
        .send()
        .await
        .expect("restore visibility of the original segment");

    let now = UtcMicros::new(PILOT_NOW + 2_000_000);
    let mut restarted = Writer::start_from_launch(
        new_lease,
        w.store.clone(),
        head.position.generation(),
        now,
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("restart with the same exchange data")
    .with_archive_breach_marker(&data)
    .expect("read the marker");
    recovery_genesis_audit(&w, &mut restarted).await;
    let before = restarted.head();
    let refused = restarted
        .pilot_inventory(recovery_resume("BTC/bitcoin"), now)
        .await
        .expect_err("a clean startup audit leaves the marker latched");
    assert!(
        refused.is_refused() && refused.to_string().contains("archive breach marker"),
        "{refused}"
    );
    assert_eq!(restarted.head(), before);
    restarted
        .release()
        .await
        .expect("stop the exchange for the operator step");

    let mut db = JournalDb::connect(&w.writer_url, "independent audit", LEASE)
        .await
        .expect("independent audit lease");
    let audit = fbx_io::restore::audit(&mut db, &reader, &w.store, trusted_now())
        .await
        .expect("the independent full walk passes before removing the marker");
    assert_eq!(audit.head, head);
    db.release().await.expect("release the audit lease");
    std::fs::remove_file(&marker).expect("operator removes the marker");
    std::fs::File::open(&data)
        .expect("data directory")
        .sync_all()
        .expect("persist removal");

    let db = JournalDb::connect(&w.writer_url, "after operator removal", LEASE)
        .await
        .expect("take the lease");
    let mut restarted = Writer::start_from_launch(
        db,
        w.store.clone(),
        head.position.generation(),
        now,
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("restart after the operator step")
    .with_archive_breach_marker(&data)
    .expect("check the marker");
    recovery_genesis_audit(&w, &mut restarted).await;
    let at = restarted
        .pilot_inventory(recovery_resume("BTC/bitcoin"), now)
        .await
        .expect("accept the same signed resume after the operator step");
    assert_eq!(restarted.head(), at);
    restarted.release().await.expect("release");
    std::fs::remove_dir(&data).expect("remove the exchange data fixture");
}

fn signed_journey_address(fixture: &[Record]) -> Body {
    let template = fixture
        .iter()
        .find(|r| {
            r.account == Some(PILOT_A001)
                && matches!(
                    &r.body,
                    Body::Custody(CustodyEvent::Pilot(pilot))
                        if matches!(
                            pilot.as_ref(),
                            PilotEvent::Zr(zr)
                                if zr.kind() == "deposit_address"
                                    && zr.body()["rail"] == "BTC/bitcoin"
                        )
                )
        })
        .expect("the S2 BTC seat address");
    let mut line: serde_json::Value =
        serde_json::from_str(&template.to_line().expect("line")).expect("json");
    line["account"] = format!("{:032x}", PILOT_A002.get()).into();
    line["body"]["address"] = PILOT_A002_BTC.into();
    line["body"]["nonce"] = "0000000000000000000000000000a002".into();
    let parsed = Record::parse_line(&line.to_string()).expect("the changed S2 address");
    let Body::Custody(event) = &parsed.body else {
        panic!("custody")
    };
    let message = event
        .seat_signed_message(
            fixture[0].hash().expect("launch hash"),
            fixture[PILOT_RESUMED - 1].position.generation(),
            PILOT_A002,
        )
        .expect("a signed seat address");
    let mut operators: Vec<serde_json::Value> = operators()
        .iter()
        .map(|key| {
            serde_json::json!({
                "operator": operator_key(key).to_string(),
                "signature": signature_hex(key.sign(&message).to_bytes()),
            })
        })
        .collect();
    operators.sort_by_key(|o| o["operator"].as_str().expect("key").to_owned());
    line["body"]["operators"] = serde_json::Value::Array(operators);
    Record::parse_line(&line.to_string())
        .expect("the signed S2 address")
        .body
}

/// Each seat's funds, open orders and withdrawal holds, as the writer holds them.
fn seats(
    writer: &Writer,
) -> Vec<(
    AccountId,
    Funds,
    Vec<fbx_core::engine::OpenOrder>,
    u128,
    u128,
)> {
    [PILOT_A001, PILOT_A002]
        .into_iter()
        .map(|account| {
            (
                account,
                writer.engine().funds(account),
                writer.engine().open_orders(account),
                writer.held(account, Asset::Btc),
                writer.held(account, Asset::Usdt),
            )
        })
        .collect()
}

/// Per asset, the sum over every account of the last `balance` record's available, held and
/// reserved, read from the records alone.
fn journal_holdings(records: &[Record]) -> std::collections::BTreeMap<Asset, i128> {
    let mut last = std::collections::BTreeMap::new();
    for record in records {
        if let (Some(account), Body::CustodyBalance(b)) = (record.account, &record.body) {
            let total = b
                .available
                .checked_add(i128::try_from(b.held).expect("held"))
                .and_then(|v| v.checked_add(i128::try_from(b.reserved).expect("reserved")))
                .expect("a holding");
            last.insert((account, b.asset), total);
        }
    }
    let mut sums = std::collections::BTreeMap::new();
    for ((_, asset), total) in last {
        let sum: &mut i128 = sums.entry(asset).or_insert(0);
        *sum = sum.checked_add(total).expect("a sum");
    }
    sums
}

struct Journey {
    now: u64,
}

impl Journey {
    fn next(&mut self) -> UtcMicros {
        self.now = self.now.checked_add(1_000_000).expect("a time");
        UtcMicros::new(self.now)
    }
}

async fn journey_reply(writer: &mut Writer, j: &mut Journey, request: Request) -> Reply {
    writer
        .handle(request, j.next(), PILOT_REF)
        .await
        .expect("handled")
        .answer
        .reply
}

async fn journey_accepted(writer: &mut Writer, j: &mut Journey, request: Request) -> OrderId {
    match journey_reply(writer, j, request).await {
        Reply::Accepted { order } => order,
        other => panic!("not accepted: {other:?}"),
    }
}

async fn journey_restart(w: &World, writer: Writer, name: &str, j: &mut Journey) -> Writer {
    let before = seats(&writer);
    let head = writer.head();
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let db = JournalDb::connect(&w.writer_url, name, LEASE)
        .await
        .expect("the lease is free");
    let restarted = Writer::start_from_launch(
        db,
        w.store.clone(),
        mainnet_journal()[0].position.generation(),
        j.next(),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a restart replays the mainnet journal");
    assert_eq!(restarted.head(), head, "the restart writes nothing");
    assert_eq!(
        seats(&restarted),
        before,
        "open orders, balances, reserves and holds are equal across the restart"
    );
    restarted
}

/// Stops `writer` with a batch sealed and starts it again: the start journals the batch's
/// outcome and the queued requests' final answers (Records 4), which it returns.
async fn journey_restart_sealed(
    w: &World,
    writer: Writer,
    name: &str,
    j: &mut Journey,
) -> (Writer, Vec<fbx_server::Final>) {
    let head = writer.head();
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let db = JournalDb::connect(&w.writer_url, name, LEASE)
        .await
        .expect("the lease is free");
    let restarted = Writer::start_from_launch(
        db,
        w.store.clone(),
        mainnet_journal()[0].position.generation(),
        j.next(),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a restart replays the mainnet journal and journals the sealed batch's outcome");
    let finals = restarted
        .records()
        .await
        .expect("records")
        .iter()
        .filter(|r| r.position.seq() > head.seq())
        .filter_map(fbx_server::Final::from_record)
        .collect();
    (restarted, finals)
}

fn closing(
    rail: &str,
    nonce: &str,
    launch: fbx_journal::RecordHash,
    at: Generation,
) -> CustodyEvent {
    flag_event(
        PilotKind::RailClosing {
            nonce: nonce.to_owned(),
            operators: Vec::new(),
            rail: rail.to_owned(),
        },
        launch,
        at,
    )
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one journey from funding to closeout, read in order"
)]
async fn a_funded_mainnet_seat_trades_cancels_restarts_and_closes_out_with_nothing_stranded() {
    let w = world().await;
    let fixture = mainnet_journal();
    let mut j = Journey { now: PILOT_NOW };
    let address = signed_journey_address(&fixture);
    let mut writer = mainnet_writer_with(
        &w,
        &fixture[..PILOT_RESUMED],
        &[(Some(PILOT_A002), address)],
    )
    .await;
    let cut = journal_holdings(&writer.records().await.expect("records"));

    assert_eq!(
        writer
            .request_address(PILOT_A002, "BTC/bitcoin")
            .expect("an address ask"),
        AddressAsk::Bound(PILOT_A002_BTC.to_owned())
    );
    let identity = Identity {
        amount: u128::try_from(JOURNEY_SATS).expect("sats").into(),
        k: 0,
        network: "bitcoin".to_owned(),
        to: PILOT_A002_BTC.to_owned(),
        token: None,
        txid: [0x1a; 32],
    };
    let credit = CustodyEvent::Pilot(Box::new(PilotEvent::Deposit {
        base: Box::new(CustodyEvent::DepositCredited {
            rail: "BTC/bitcoin".to_owned(),
            block: block(870_010),
            identity,
            occurrence: 1,
        }),
        origin: vec![Some(PILOT_OWNER_BTC.to_owned())],
    }));
    writer
        .pilot_inventory(credit, j.next())
        .await
        .expect("a002 is credited from an owner wallet");
    assert_eq!(
        writer.engine().funds(PILOT_A002).btc_available,
        30_000,
        "a002 is funded"
    );

    let filled = journey_accepted(
        &mut writer,
        &mut j,
        place(PILOT_A001, 2, Side::Buy, 10_100_000, 1),
    )
    .await;
    let resting = journey_accepted(
        &mut writer,
        &mut j,
        place(PILOT_A001, 3, Side::Buy, 10_000_000, 1),
    )
    .await;
    journey_accepted(
        &mut writer,
        &mut j,
        place(PILOT_A002, 1, Side::Sell, 10_100_000, 1),
    )
    .await;
    let scheduled = j.next();
    writer
        .seal(scheduled, j.next(), PILOT_REF)
        .await
        .expect("a seal");
    writer
        .outcome(j.next(), TEST_CLOCK_ERROR_NS)
        .await
        .expect("an outcome");
    let fills: Vec<u64> = writer
        .records()
        .await
        .expect("records")
        .iter()
        .filter_map(|r| match r.body {
            Body::Fill { order, .. } => Some(order),
            _ => None,
        })
        .collect();
    assert!(
        fills.contains(&u64::try_from(filled.get()).expect("an id")),
        "a001's buy fills against a002's sell: {fills:?}"
    );
    assert_eq!(writer.engine().funds(PILOT_A002).btc_available, 20_000);

    let before = writer.engine().funds(PILOT_A001);
    assert_eq!(
        journey_reply(
            &mut writer,
            &mut j,
            Request::Cancel {
                account: PILOT_A001,
                order: resting,
            }
        )
        .await,
        Reply::Cancelled { order: resting }
    );
    let after = writer.engine().funds(PILOT_A001);
    assert_eq!(after.usdt_reserved, 0, "{before:?} {after:?}");
    assert_eq!(
        after.usdt_available,
        before
            .usdt_available
            .checked_add(before.usdt_reserved)
            .expect("a sum"),
        "the whole reserve comes back"
    );

    let unfunded = writer.engine().funds(PILOT_A001);
    let fee_held = journey_accepted(
        &mut writer,
        &mut j,
        place(PILOT_A001, 4, Side::Buy, 10_000_000, 1),
    )
    .await;
    assert_eq!(
        journey_reply(
            &mut writer,
            &mut j,
            Request::Cancel {
                account: PILOT_A001,
                order: fee_held,
            }
        )
        .await,
        Reply::Cancelled { order: fee_held }
    );
    assert_eq!(
        writer.engine().funds(PILOT_A001),
        unfunded,
        "a buy's USDT and fee reserves come back exactly"
    );

    refused_and_running(&mut writer, pilot_modify(), Reason::Mainnet).await;
    refused_and_running(&mut writer, Request::Faucet(PILOT_A001, 1), Reason::Mainnet).await;

    let behind_seal = journey_accepted(
        &mut writer,
        &mut j,
        place(PILOT_A001, 5, Side::Buy, 9_900_000, 1),
    )
    .await;
    let fills_first = journey_accepted(
        &mut writer,
        &mut j,
        place(PILOT_A001, 6, Side::Buy, 10_000_000, 1),
    )
    .await;
    journey_accepted(
        &mut writer,
        &mut j,
        place(PILOT_A002, 2, Side::Sell, 9_950_000, 1),
    )
    .await;
    let scheduled = j.next();
    writer
        .seal(scheduled, j.next(), PILOT_REF)
        .await
        .expect("a seal");
    for order in [behind_seal, fills_first] {
        assert_eq!(
            journey_reply(
                &mut writer,
                &mut j,
                Request::Cancel {
                    account: PILOT_A001,
                    order,
                }
            )
            .await,
            Reply::Queued { order },
            "a cancel of a sealed order waits for the outcome"
        );
    }

    let (mut writer, finals) = journey_restart_sealed(&w, writer, "restart-1", &mut j).await;
    let answer = |order: OrderId| {
        finals
            .iter()
            .find(|a| a.order == order)
            .map(|a| a.reply.clone())
    };
    assert_eq!(
        answer(behind_seal),
        Some(Reply::Cancelled { order: behind_seal }),
        "the queued cancel applies at the outcome the restart journals: {finals:?}"
    );
    assert!(
        matches!(answer(fills_first), Some(Reply::Rejected(_))),
        "a queued cancel of an order that filled is refused: {finals:?}"
    );
    assert_eq!(
        writer
            .engine()
            .open_orders(PILOT_A001)
            .iter()
            .map(|o| o.id)
            .collect::<Vec<_>>(),
        vec![OrderId::new(56)],
        "only the fixture's sell rests"
    );
    assert_eq!(writer.engine().funds(PILOT_A001).usdt_reserved, 0);
    assert_eq!(writer.engine().funds(PILOT_A002).btc_available, 10_000);
    assert!(
        matches!(
            journey_reply(
                &mut writer,
                &mut j,
                Request::Cancel {
                    account: PILOT_A001,
                    order: resting,
                }
            )
            .await,
            Reply::Rejected(_)
        ),
        "a cancel of a cancelled order is refused"
    );
    let mut writer = journey_restart(&w, writer, "restart-2", &mut j).await;

    let sealed_buy = journey_accepted(
        &mut writer,
        &mut j,
        place(PILOT_A001, 7, Side::Buy, 9_900_000, 1),
    )
    .await;
    let scheduled = j.next();
    writer
        .seal(scheduled, j.next(), PILOT_REF)
        .await
        .expect("a seal");
    let open_buy = journey_accepted(
        &mut writer,
        &mut j,
        place(PILOT_A001, 8, Side::Buy, 9_800_000, 1),
    )
    .await;
    let launch = fixture[0].hash().expect("the launch hash");
    let generation = writer.head().generation();
    for (rail, nonce) in PILOT_RAILS.into_iter().zip([
        "000000000000000000000000001a0001",
        "000000000000000000000000001a0002",
        "000000000000000000000000001a0003",
    ]) {
        writer
            .pilot_inventory(closing(rail, nonce, launch, generation), j.next())
            .await
            .unwrap_or_else(|e| panic!("{rail} closes: {e}"));
    }
    refused_and_running(
        &mut writer,
        place(PILOT_A002, 3, Side::Sell, 10_300_000, 1),
        Reason::Closing,
    )
    .await;
    let mut queued = vec![OrderId::new(56), sealed_buy];
    queued.sort();
    assert_eq!(
        journey_reply(&mut writer, &mut j, Request::CancelAll(PILOT_A001)).await,
        Reply::CancelAll {
            cancelled: vec![open_buy],
            queued,
        },
        "cancel-all cancels the open batch's order and queues every sealed one"
    );
    assert_eq!(
        journey_reply(&mut writer, &mut j, Request::CancelAll(PILOT_A002)).await,
        Reply::CancelAll {
            cancelled: Vec::new(),
            queued: Vec::new(),
        }
    );
    let (mut writer, finals) = journey_restart_sealed(&w, writer, "restart-3", &mut j).await;
    let mut applied: Vec<OrderId> = finals
        .iter()
        .filter(|a| a.reply == Reply::Cancelled { order: a.order })
        .map(|a| a.order)
        .collect();
    applied.sort();
    let mut sealed = vec![OrderId::new(56), sealed_buy];
    sealed.sort();
    assert_eq!(
        applied, sealed,
        "the sealed batch ends at its outcome and the queued cancels apply: {finals:?}"
    );

    for (account, funds, open, _, _) in seats(&writer) {
        assert!(open.is_empty(), "{account:?} has no open order: {open:?}");
        assert_eq!(
            (funds.btc_reserved, funds.usdt_reserved),
            (0, 0),
            "{account:?} has no reserve"
        );
    }
    writer
        .request_withdrawal(
            PILOT_A002,
            "BTC/bitcoin",
            PILOT_OWNER_BTC.to_owned(),
            10_000,
            1,
            j.next(),
        )
        .await
        .expect("a002's balance is withdrawable to the inventory while closing");
    assert_eq!(writer.held(PILOT_A002, Asset::Btc), 10_000);
    assert_eq!(writer.engine().funds(PILOT_A002).btc_available, 0);

    let writer = journey_restart(&w, writer, "restart-4", &mut j).await;
    let end = journal_holdings(&writer.records().await.expect("records"));
    for asset in [Asset::Btc, Asset::Usdt, Asset::Eth] {
        let credited = if asset == Asset::Btc { JOURNEY_SATS } else { 0 };
        let was = cut.get(&asset).copied().unwrap_or(0);
        let is = end.get(&asset).copied().unwrap_or(0);
        assert_eq!(
            is.checked_sub(was),
            Some(credited),
            "{asset:?}: every holding in the journal moved by the journey's credits only"
        );
    }
}

fn unhex(text: &str) -> Vec<u8> {
    text.trim()
        .as_bytes()
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).expect("hex"), 16).expect("hex"))
        .collect()
}

fn other_launch_hash(v: &mut ciborium::Value) {
    let hash = field(field(v, "pilot"), "launch_hash");
    let ciborium::Value::Bytes(bytes) = hash else {
        panic!("launch hash")
    };
    bytes[0] ^= 1;
}

#[tokio::test]
async fn a_restore_refuses_a_mainnet_object_the_journal_does_not_give() {
    let records = mainnet_journal();
    let bytes = unhex(
        include_str!("../../../check/snapshot_encoding_4_mainnet.hex")
            .lines()
            .next()
            .expect("the mainnet snapshot line"),
    );

    let w = world().await;
    let mut db = JournalDb::connect(&w.writer_url, "fixture", LEASE)
        .await
        .expect("the lease is free");
    db.append(&records[..48])
        .await
        .expect("the mainnet journal to the cut");
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    let covers = w.forge_snapshot_4(&bytes).await;
    let restored = w
        .start_format_2_with("b", signed_custody(deposit_rails()))
        .await
        .expect("the published object is the journal's");
    assert_eq!(
        restored.restored_from(),
        Some(covers),
        "the published object is taken"
    );
    assert!(
        restored.passed_over().is_empty(),
        "{:?}",
        restored.passed_over()
    );
    restored
        .release()
        .await
        .expect("a clean stop gives the lease back");

    let w = world().await;
    let mut db = JournalDb::connect(&w.writer_url, "fixture", LEASE)
        .await
        .expect("the lease is free");
    db.append(&records[..48])
        .await
        .expect("the mainnet journal to the cut");
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    let mut object = cbor(&bytes);
    other_launch_hash(&mut object);
    w.forge_snapshot_4(&cbor_bytes(&object)).await;
    let Err(e) = w
        .start_format_2_with("b", signed_custody(deposit_rails()))
        .await
    else {
        panic!("a journal naming a mainnet object with another launch hash starts")
    };
    assert!(e.is_replay(), "{e}");
    assert!(e.to_string().contains("launch hash"), "{e}");
}

const LACKING_RAIL: &str = "BTC/bitcoin-testnet4";

fn lacking_rail_flags() -> Vec<(&'static str, PilotKind)> {
    vec![
        (
            "rail_paused",
            PilotKind::RailPaused {
                cause: "node".to_owned(),
                nonce: "00000000000000000000000000000001".to_owned(),
                operators: Vec::new(),
                rail: LACKING_RAIL.to_owned(),
            },
        ),
        (
            "rail_resumed",
            PilotKind::RailResumed {
                nonce: "00000000000000000000000000000002".to_owned(),
                operators: Vec::new(),
                rail: LACKING_RAIL.to_owned(),
            },
        ),
        (
            "rail_closing",
            PilotKind::RailClosing {
                nonce: "00000000000000000000000000000003".to_owned(),
                operators: Vec::new(),
                rail: LACKING_RAIL.to_owned(),
            },
        ),
        (
            "funding_stop",
            PilotKind::FundingStop {
                on: true,
                rail: LACKING_RAIL.to_owned(),
            },
        ),
    ]
}

#[tokio::test]
async fn a_pilot_flag_on_a_rail_the_journal_lacks_is_refused() {
    let records = mainnet_journal();
    let generation = records[0].position.generation();
    let w = world().await;
    let mut writer = launched_pilot(&w, &records).await;
    let launch = writer.records().await.expect("records")[0]
        .hash()
        .expect("hash");
    let now = UtcMicros::new(records[0].time.get().checked_add(1_000_000).expect("now"));
    for (label, kind) in lacking_rail_flags() {
        let before = writer.head();
        let error = writer
            .pilot_inventory(flag_event(kind, launch, generation), now)
            .await
            .expect_err(label);
        assert!(
            error.is_refused()
                && error
                    .to_string()
                    .contains("BTC/bitcoin-testnet4 is not one of the journal's rails"),
            "{label}: {error}"
        );
        assert_eq!(writer.head(), before, "{label}: the head does not move");
    }
}

#[tokio::test]
async fn replay_refuses_a_pilot_flag_on_a_rail_the_journal_lacks() {
    let records = mainnet_journal();
    let generation = records[0].position.generation();
    let launch = records[0].hash().expect("hash");
    for (label, kind) in lacking_rail_flags() {
        let w = world().await;
        let mut db = JournalDb::connect(&w.writer_url, "fixture", LEASE)
            .await
            .expect("the lease is free");
        db.append(&records[..2])
            .await
            .expect("the launch and its listing");
        let tail = db.tail().await.expect("tail").expect("a tail");
        let mut chain = Chain::resume(tail, RecordFormat::Two, None);
        let forged = chain
            .append(
                UtcMicros::new(records[0].time.get().checked_add(1_000_000).expect("now")),
                None,
                Body::Custody(flag_event(kind, launch, generation)),
            )
            .expect("a forged flag record");
        db.append(&[forged]).await.expect("the forged record");
        db.release()
            .await
            .expect("a clean stop gives the lease back");
        let db = JournalDb::connect(&w.writer_url, "replay", LEASE)
            .await
            .expect("the lease is free");
        let refused = Writer::start_from_launch(
            db,
            w.store.clone(),
            generation,
            UtcMicros::new(records[0].time.get().checked_add(2_000_000).expect("now")),
            TEST_CLOCK_ERROR_NS,
        )
        .await
        .expect_err(label);
        assert!(
            refused.is_replay()
                && refused
                    .to_string()
                    .contains("BTC/bitcoin-testnet4 is not one of the journal's rails"),
            "{label}: {refused}"
        );
    }
}

fn assert_plain_quarantine(record: &Record) {
    let value: serde_json::Value =
        serde_json::from_str(&record.to_line().expect("line")).expect("json");
    assert_eq!(value["kind"], "deposit_quarantined");
    assert_eq!(value["body"]["reason"], "over_ceiling");
    assert_eq!(value["body"]["asset"], "BTC");
    assert!(
        value["body"].get("origin").is_none(),
        "a quarantine carries no origin: {value}"
    );
    assert_eq!(value["account"], serde_json::Value::Null);
}

#[tokio::test]
async fn an_over_ceiling_arrival_after_a_lowered_ceiling_is_a_plain_quarantine() {
    let records = mainnet_journal();
    let Body::Launch {
        custody: Some(terms),
        ..
    } = &records[0].body
    else {
        panic!("launch")
    };
    let generation = records[0].position.generation();
    let w = world().await;
    let mut writer = launched_pilot(&w, &records).await;
    let launch = writer.records().await.expect("records")[0]
        .hash()
        .expect("hash");
    let now = UtcMicros::new(records[0].time.get().checked_add(1_000_000).expect("now"));
    let fixture = *terms.limits();
    let days = fixture
        .deposit_days()
        .expect("a mainnet journal's limits carry deposit_day");
    let lowered = fixture
        .with(
            Asset::Btc,
            AssetLimits {
                ceiling: 20_000,
                day: Some(20_000),
                ..fixture.get(Asset::Btc)
            },
        )
        .with_deposit_day([Some(20_000), days[1], days[2], days[3]]);
    writer
        .change_limits(
            mainnet_limits_signed_by(&operators(), &lowered, 4, launch, generation),
            now,
        )
        .await
        .expect("a lowered BTC ceiling");
    let identity = transfer(
        "bc1qgrpwwpudufy6ed46ysxcgcy6njtc4jukq3s3ca",
        25_000,
        1,
        None,
        "bitcoin",
    );
    let event = CustodyEvent::Pilot(Box::new(PilotEvent::Deposit {
        base: Box::new(CustodyEvent::DepositCredited {
            rail: "BTC/bitcoin".to_owned(),
            block: block(210),
            identity,
            occurrence: 1,
        }),
        origin: vec![Some("bc1qjs22qaxflnc3p46jayf92vp7ejtr4mr0yyxme".to_owned())],
    }));
    let before = writer.records().await.expect("records").len();
    let at = writer
        .pilot_inventory(event, now)
        .await
        .expect("an over-ceiling arrival is quarantined, not refused");
    let written = writer.records().await.expect("records");
    assert_eq!(
        written.len(),
        before.checked_add(1).expect("a count"),
        "the quarantine and no balance"
    );
    let last = written.last().expect("a record");
    assert_eq!(at, last.position);
    assert_plain_quarantine(last);
    let count = written.len();
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let db = JournalDb::connect(&w.writer_url, "replay", LEASE)
        .await
        .expect("the lease is free");
    let replayed = Writer::start_from_launch(
        db,
        w.store.clone(),
        generation,
        UtcMicros::new(now.get().checked_add(1_000_000).expect("now")),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("the mainnet journal replays");
    let again = replayed.records().await.expect("records");
    assert_eq!(
        again.len(),
        count,
        "replay writes nothing and loses nothing"
    );
    assert_eq!(again.last().expect("a record"), last);
}

impl World {
    /// Puts `bytes` as a snapshot object at the head of a format-2 journal and appends a
    /// `snapshot` record naming them in encoding 4.
    async fn forge_snapshot_4(&self, bytes: &[u8]) -> Position {
        let mut db = JournalDb::connect(&self.writer_url, "forger", LEASE)
            .await
            .expect("the lease is free");
        let mut chain = Chain::resume(
            db.tail().await.expect("tail").expect("a journal"),
            RecordFormat::Two,
            None,
        );
        let head = chain.head().position;
        self.store
            .put_snapshot(head, bytes, UtcMicros::new(T0))
            .await
            .expect("put");
        let record = chain
            .append(
                UtcMicros::new(NOW),
                None,
                Body::Snapshot {
                    covers: head,
                    digest: digest(bytes),
                    format: 4,
                },
            )
            .expect("a chained record");
        db.append(&[record])
            .await
            .expect("the database takes any chained record");
        db.release().await.expect("the forger gives the lease back");
        head
    }
}

fn signed_entry(negative: bool, magnitude: u64) -> ciborium::Value {
    ciborium::Value::Array(vec![ciborium::Value::Bool(negative), int(magnitude)])
}

fn magnitude(v: &ciborium::Value) -> u64 {
    let ciborium::Value::Array(pair) = v else {
        panic!("a signed amount")
    };
    u64::try_from(pair[1].as_integer().expect("an integer")).expect("a u64")
}

type Plant = fn(&mut ciborium::Value);

/// Changes to an encoding-4 object of [`custody_history`], each with the reason a restore
/// passes it over for; the first changes nothing and is taken. A journal naming a changed object
/// cannot start: the replay that follows refuses the snapshot record, and the error names the
/// object passed over and why.
/// A debt for account 3, which the engine does not hold, with B's BTC raised by the same amount,
/// so the equation still holds.
fn debt_for_an_absent_account(v: &mut ciborium::Value) {
    let ciborium::Value::Array(debts) = field(field(v, "custody"), "debt") else {
        panic!("debt")
    };
    let mut absent = vec![0_u8; 16];
    absent[15] = 3;
    debts.push(ciborium::Value::Array(vec![
        ciborium::Value::Bytes(absent),
        ciborium::Value::Text("BTC".to_owned()),
        int(1_000),
    ]));
    let b = item(
        item(field(field(field(v, "book"), "engine"), "accounts"), 1),
        1,
    );
    let available = field(field(b, "funds"), "btc_available");
    let now = u64::try_from(available.as_integer().expect("an integer")).expect("a u64");
    *available = int(now + 1_000);
}

fn paused_toggled(v: &mut ciborium::Value) {
    let ciborium::Value::Array(paused) = field(field(v, "custody"), "paused") else {
        panic!("paused")
    };
    let btc = ciborium::Value::Text("BTC".to_owned());
    if paused.first() == Some(&btc) {
        paused.remove(0);
    } else {
        paused.insert(0, btc);
    }
}

fn a_live_entry_ended(v: &mut ciborium::Value, list: &str) {
    let ciborium::Value::Array(withdrawals) = field(field(v, "custody"), "withdrawals") else {
        panic!("withdrawals")
    };
    for pair in withdrawals.iter_mut() {
        let ciborium::Value::Array(entries) = field(item(pair, 1), list) else {
            panic!("{list}")
        };
        if let Some(live) = entries
            .iter_mut()
            .map(|e| field(e, "live"))
            .find(|l| **l == ciborium::Value::Bool(true))
        {
            *live = ciborium::Value::Bool(false);
            return;
        }
    }
    panic!("no live {list} entry")
}

fn a_hold_one_lower_another_accounts_available_one_higher(v: &mut ciborium::Value) {
    let (holder, asset) = {
        let hold = item(field(field(v, "custody"), "held"), 0);
        let holder = item(hold, 0).clone();
        let asset = item(hold, 1).as_text().expect("an asset").to_lowercase();
        let amount = item(hold, 2);
        let now = u64::try_from(amount.as_integer().expect("an integer")).expect("a u64");
        *amount = int(now - 1);
        (holder, asset)
    };
    let ciborium::Value::Array(accounts) = field(field(field(v, "book"), "engine"), "accounts")
    else {
        panic!("accounts")
    };
    let other = accounts
        .iter_mut()
        .rfind(|a| matches!(a, ciborium::Value::Array(pair) if pair.first() != Some(&holder)))
        .expect("another engine account");
    let available = field(
        field(item(other, 1), "funds"),
        &format!("{asset}_available"),
    );
    let now = u64::try_from(available.as_integer().expect("an integer")).expect("a u64");
    *available = int(now + 1);
}

fn encoding_4_plants() -> Vec<(&'static str, Plant, &'static str)> {
    let mut plants: Vec<(&'static str, Plant, &'static str)> = vec![
        ("nothing", |_| {}, ""),
        (
            "a cursor at another height",
            |v| {
                let cursor = item(item(field(field(v, "custody"), "cursors"), 0), 2);
                *field(cursor, "height") = int(241);
            },
            "cursors differ",
        ),
        (
            "an extra nonce",
            |v| {
                let ciborium::Value::Array(nonces) = field(field(v, "custody"), "nonces") else {
                    panic!("nonces")
                };
                nonces.push(ciborium::Value::Bytes(vec![9; 16]));
            },
            "nonces differ",
        ),
        (
            "BTC's house one higher, with the baseline one higher",
            |v| {
                let custody = field(v, "custody");
                let house = item(item(field(custody, "ledgers"), 0), 1);
                let fees = magnitude(house);
                *house = signed_entry(true, fees - 1);
                let ciborium::Value::Array(baseline) = field(custody, "baseline") else {
                    panic!("baseline")
                };
                baseline.insert(
                    0,
                    ciborium::Value::Array(vec![ciborium::Value::Text("BTC".to_owned()), int(1)]),
                );
                let flow = item(item(field(custody, "flow"), 0), 1);
                let total = u64::try_from(flow.as_integer().expect("an integer")).expect("a u64");
                *flow = int(total + 1);
            },
            "House of Btc is not the journal's last balance",
        ),
        (
            "market limits waiting that no limits_changed set",
            |v| {
                let mut next = field(v, "markets").clone();
                *item(item(&mut next, 0), 2) = int(100);
                *field(v, "markets_next") = next;
            },
            "markets or markets_next",
        ),
        (
            "an outcome named unconfirmed that is not one",
            |v| {
                let at = field(v, "position").clone();
                *field(field(v, "confirmed"), "unconfirmed") = at;
            },
            "confirmed is not",
        ),
        (
            "other operators",
            |v| {
                *field(v, "operators") = ciborium::Value::Array(vec![
                    ciborium::Value::Bytes(vec![1; 32]),
                    ciborium::Value::Bytes(vec![3; 32]),
                ]);
            },
            "operators are not",
        ),
        (
            "BTC's day lowered",
            |v| *item(item(field(v, "limits"), 0), 2) = int(4_000_000),
            "limits of Btc",
        ),
        (
            "a withdrawal to another address",
            |v| {
                let w = item(item(field(field(v, "custody"), "withdrawals"), 0), 1);
                *field(w, "to") =
                    ciborium::Value::Text("bcrt1qanotherwithdrawaladdressxxxxxxxxx".to_owned());
            },
            "withdrawals differ",
        ),
        (
            "a debt for an account the engine does not hold, another's BTC raised to match",
            debt_for_an_absent_account,
            "hold or debt of account 00000000000000000000000000000003",
        ),
        (
            "a listing of rule version 1 after a format-2 launch",
            |v| *field(field(v, "terms"), "rule_version") = int(1),
            "its listing's rule version",
        ),
    ];
    plants.extend(restore_rule_plants());
    plants
}

/// [`encoding_4_plants`] for the rules of section 6 no other plant breaks: the pause, the
/// liveness of completions and paid-twice entries, the holds and the dispositions.
fn restore_rule_plants() -> Vec<(&'static str, Plant, &'static str)> {
    vec![
        (
            "key permissions changed",
            |v| {
                *field(
                    item(item(field(field(v, "keys"), "entries"), 0), 1),
                    "permissions",
                ) = ciborium::Value::Array(vec![ciborium::Value::Text("read".into())]);
            },
            "keys",
        ),
        (
            "key marked revoked",
            |v| {
                *field(
                    item(item(field(field(v, "keys"), "entries"), 0), 1),
                    "state",
                ) = ciborium::Value::Text("revoked".into());
            },
            "keys",
        ),
        (
            "creation operation removed",
            |v| {
                let ciborium::Value::Array(ops) = field(field(v, "keys"), "creation_operations")
                else {
                    panic!("operations")
                };
                ops.remove(0);
            },
            "keys",
        ),
        (
            "extra creation operation",
            |v| {
                let ciborium::Value::Array(ops) = field(field(v, "keys"), "creation_operations")
                else {
                    panic!("operations")
                };
                let mut extra = ops.last().expect("operation").clone();
                *item(&mut extra, 1) = ciborium::Value::Bytes(vec![255; 16]);
                ops.push(extra);
            },
            "keys",
        ),
        (
            "BTC named paused or not against its reconciliations",
            paused_toggled,
            "is not the assets with a negative difference",
        ),
        (
            "a live completion marked ended",
            |v| a_live_entry_ended(v, "completions"),
            "live completions in completed",
        ),
        (
            "a live paid-twice entry marked ended",
            |v| a_live_entry_ended(v, "paid_twice"),
            "is not B + I - O + J",
        ),
        (
            "a hold one lower, another account's available one higher",
            a_hold_one_lower_another_accounts_available_one_higher,
            "held is not the open withdrawals' amount plus fee",
        ),
        (
            "a disposition's block one higher",
            |v| {
                let d = item(item(field(field(v, "custody"), "dispositions"), 0), 1);
                let height = field(field(d, "block"), "height");
                let now = u64::try_from(height.as_integer().expect("an integer")).expect("a u64");
                *height = int(now + 1);
            },
            "dispositions differ",
        ),
        (
            "an in-flight withdrawal named sending",
            |v| {
                let ciborium::Value::Array(withdrawals) = field(field(v, "custody"), "withdrawals")
                else {
                    panic!("withdrawals")
                };
                let state = withdrawals
                    .iter_mut()
                    .map(|w| field(item(w, 1), "state"))
                    .find(|s| s.as_text() == Some("in_flight"))
                    .expect("an in-flight withdrawal");
                *state = ciborium::Value::Text("sending".to_owned());
            },
            "sending, but its newest attempt is sent",
        ),
    ]
}

#[tokio::test]
async fn a_restore_passes_over_an_encoding_4_object_the_journal_does_not_give_and_says_why() {
    for (name, plant, reason) in encoding_4_plants() {
        let w = world().await;
        let twin = world().await;
        let (writer, h) = Box::pin(history_to(&w, false)).await;
        let (same, h_twin) = Box::pin(history_to(&twin, true)).await;
        assert_eq!(
            h_twin.covers, h.covers,
            "{name}: the twin covers the same head"
        );
        same.release()
            .await
            .expect("a clean stop gives the lease back");
        let real = twin
            .store
            .snapshot(h.covers)
            .await
            .expect("get")
            .expect("the twin's object");
        let mut object = cbor(&real);
        plant(&mut object);
        writer
            .release()
            .await
            .expect("a clean stop gives the lease back");
        let covers = w.forge_snapshot_4(&cbor_bytes(&object)).await;
        let started = w
            .start_format_2_with("b", signed_custody(deposit_rails()))
            .await;
        if reason.is_empty() {
            let restored = started.unwrap_or_else(|e| panic!("{name}: taken: {e}"));
            assert_eq!(restored.restored_from(), Some(covers), "{name}: taken");
            assert!(
                restored.passed_over().is_empty(),
                "{name}: {:?}",
                restored.passed_over()
            );
        } else {
            let Err(e) = started else {
                panic!("{name}: a journal naming a wrong object starts")
            };
            assert!(e.is_replay(), "{name}: {e}");
            assert!(
                e.to_string().contains(reason),
                "{name}: the start names the object passed over and why: {e}"
            );
        }
    }
}

fn entries<'a>(v: &'a mut ciborium::Value, map: &str) -> &'a mut Vec<ciborium::Value> {
    let ciborium::Value::Array(entries) = field(field(v, "custody"), map) else {
        panic!("{map}")
    };
    assert!(!entries.is_empty(), "{map}: the history leaves an entry");
    entries
}

fn bumped(v: &mut ciborium::Value) {
    let now = u64::try_from(v.as_integer().expect("an integer")).expect("a u64");
    *v = int(now + 1);
}

fn by_asset_added(entries: &mut Vec<ciborium::Value>, value: ciborium::Value) {
    let held: Vec<String> = entries
        .iter()
        .map(|e| {
            let ciborium::Value::Array(pair) = e else {
                panic!("a pair")
            };
            pair[0].as_text().expect("an asset").to_owned()
        })
        .collect();
    let absent = ["BTC", "ETH", "TRX", "USDT"]
        .into_iter()
        .find(|a| !held.iter().any(|h| h == a))
        .expect("an asset with no entry");
    let at = held.iter().filter(|h| h.as_str() < absent).count();
    entries.insert(
        at,
        ciborium::Value::Array(vec![ciborium::Value::Text(absent.to_owned()), value]),
    );
}

/// Changes to the `flow`, `net`, `daily` and `exchange_daily` maps of an encoding-4 object of
/// [`custody_history`]: a value one higher, an entry missing and an entry extra for each; the
/// first changes nothing.
fn flow_net_and_daily_plants() -> Vec<(&'static str, Plant)> {
    vec![
        ("nothing", |_| {}),
        ("a flow one higher", |v| {
            bumped(item(&mut entries(v, "flow")[0], 1));
        }),
        ("a flow missing", |v| {
            entries(v, "flow").remove(0);
        }),
        ("a flow extra", |v| {
            by_asset_added(entries(v, "flow"), int(1));
        }),
        ("a net one higher", |v| {
            bumped(item(item(&mut entries(v, "net")[0], 1), 1));
        }),
        ("a net missing", |v| {
            entries(v, "net").remove(0);
        }),
        ("a net extra", |v| {
            by_asset_added(entries(v, "net"), signed_entry(false, 1));
        }),
        ("a daily one higher", |v| {
            bumped(field(item(&mut entries(v, "daily")[0], 2), "amount"));
        }),
        ("a daily missing", |v| {
            entries(v, "daily").remove(0);
        }),
        ("a daily extra", |v| {
            let daily = entries(v, "daily");
            let mut extra = daily[daily.len() - 1].clone();
            *item(&mut extra, 0) = ciborium::Value::Bytes(vec![0xff; 16]);
            *field(item(&mut extra, 2), "amount") = int(1);
            daily.push(extra);
        }),
        ("an exchange_daily one higher", |v| {
            bumped(field(
                item(&mut entries(v, "exchange_daily")[0], 1),
                "amount",
            ));
        }),
        ("an exchange_daily missing", |v| {
            entries(v, "exchange_daily").remove(0);
        }),
        ("an exchange_daily extra", |v| {
            let daily = entries(v, "exchange_daily");
            let mut day = item(&mut daily[0], 1).clone();
            *field(&mut day, "amount") = int(1);
            by_asset_added(daily, day);
        }),
    ]
}

#[tokio::test]
async fn a_replay_from_the_launch_refuses_a_named_encoding_4_object_whose_flow_net_or_daily_differ()
{
    for (name, plant) in flow_net_and_daily_plants() {
        let w = world().await;
        let twin = world().await;
        let (writer, h) = Box::pin(history_to(&w, false)).await;
        let (same, h_twin) = Box::pin(history_to(&twin, true)).await;
        assert_eq!(
            h_twin.covers, h.covers,
            "{name}: the twin covers the same head"
        );
        same.release()
            .await
            .expect("a clean stop gives the lease back");
        let real = twin
            .store
            .snapshot(h.covers)
            .await
            .expect("get")
            .expect("the twin's object");
        let mut object = cbor(&real);
        plant(&mut object);
        let planted = cbor_bytes(&object);
        assert_eq!(planted == real, name == "nothing", "{name}: planted");
        writer
            .release()
            .await
            .expect("a clean stop gives the lease back");
        assert_eq!(w.forge_snapshot_4(&planted).await, h.covers, "{name}");
        let db = JournalDb::connect(&w.writer_url, "auditor", LEASE)
            .await
            .expect("the lease is free");
        let replayed = Writer::start_from_launch(
            db,
            w.store.clone(),
            G2,
            UtcMicros::new(T0 + 100_000_000),
            TEST_CLOCK_ERROR_NS,
        )
        .await;
        if name == "nothing" {
            replayed
                .unwrap_or_else(|e| panic!("{name}: the real object is the replayed state: {e}"));
        } else {
            let Err(e) = replayed else {
                panic!("{name}: a replay from the launch takes an object that is not its state")
            };
            assert!(e.is_replay(), "{name}: {e}");
            assert!(
                e.to_string().contains("but the writer writes Snapshot {"),
                "{name}: the replayed state's snapshot is not the one named: {e}"
            );
        }
    }
}

/// Takes an encoding-4 snapshot, restarts, and checks the restart used it.
async fn snapshot_and_restore(w: &World, mut writer: Writer, holder: &str) -> Writer {
    let covers = writer
        .snapshot(UtcMicros::new(NOW))
        .await
        .expect("an encoding-4 snapshot");
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let restored = w
        .start_format_2_with(holder, signed_custody(deposit_rails()))
        .await
        .expect("a restore");
    assert_eq!(
        restored.restored_from(),
        Some(covers),
        "{holder}: restored from the snapshot"
    );
    restored
}

fn rules(m: &Markets) -> (u32, Option<MarketLimits>, Option<MarketLimits>) {
    (m.rule_version, m.in_force, m.next)
}

#[tokio::test]
async fn limits_market_limits_and_nonces_survive_encoding_4_restores_either_side_of_a_change() {
    let w = world().await;
    let writer = deposit_writer(&w, &[A]).await;
    let launched = rules(&writer.markets());
    let mut writer = Box::pin(snapshot_and_restore(&w, writer, "b")).await;
    assert_eq!(rules(&writer.markets()), launched, "before any change");
    change(&mut writer, &max_lots(100), 7)
        .await
        .expect("a change");
    let pending = rules(&writer.markets());
    assert!(pending.2.is_some(), "the change waits for the next batch");
    let mut writer = Box::pin(snapshot_and_restore(&w, writer, "c")).await;
    assert_eq!(
        rules(&writer.markets()),
        pending,
        "the change still waiting"
    );
    refused(
        "a reused nonce",
        change(&mut writer, &max_lots(50), 7).await,
    );
    next_batch(&mut writer, 1).await;
    let in_force = rules(&writer.markets());
    assert_eq!(in_force.1, pending.2, "the seal put the change in force");
    let mut writer = Box::pin(snapshot_and_restore(&w, writer, "d")).await;
    assert_eq!(rules(&writer.markets()), in_force, "the change in force");
    refused(
        "a reused nonce after the change",
        change(&mut writer, &max_lots(50), 7).await,
    );
    change(&mut writer, &max_lots(50), 8)
        .await
        .expect("a fresh nonce");
}

/// Where F comes from at a snapshot (section 6): 0 after a format-2 launch, the upgrade's
/// `fees` before any fee-ledger balance, the newest fee-ledger balance, or one from before a
/// recovery.
#[derive(Clone, Copy, Debug)]
enum FeeSource {
    Launch,
    Upgrade,
    FeeLedger,
    Recovery,
}

/// A format-2 history whose F has `source`, and the custody terms to start it again with.
async fn fee_source_history(w: &World, source: FeeSource) -> (Writer, Custody) {
    match source {
        FeeSource::Launch => {
            let mut writer = usdt_writer(w).await;
            credit(&mut writer, USDT_RAIL, usdt(10_000_000, 1), block(201))
                .await
                .expect("a credit");
            (writer, signed_custody(deposit_rails()))
        }
        FeeSource::Upgrade => {
            let (first, _) = fees_charged(w).await;
            first
                .release()
                .await
                .expect("a clean stop gives the lease back");
            let writer = w
                .start_format_2_with("b", signed_custody(regtest()))
                .await
                .expect("the upgrade");
            (writer, signed_custody(regtest()))
        }
        FeeSource::FeeLedger | FeeSource::Recovery => {
            let mut writer = fee_writer(w).await;
            crossing(&mut writer, 11, T0 + 180_000_000).await;
            writer
                .outcome(UtcMicros::new(T0 + 180_000_200), TEST_CLOCK_ERROR_NS)
                .await
                .expect("outcome");
            if matches!(source, FeeSource::FeeLedger) {
                return (writer, signed_custody(regtest()));
            }
            let parent = Checkpoint::new(
                writer.head(),
                writer
                    .records()
                    .await
                    .expect("records")
                    .last()
                    .expect("a record")
                    .hash()
                    .expect("a hash"),
            );
            writer
                .release()
                .await
                .expect("a clean stop gives the lease back");
            let mut db = JournalDb::connect(&w.writer_url, "recovery", LEASE)
                .await
                .expect("the lease is free");
            let (_, record) = Chain::recover(
                G3,
                parent,
                RecordFormat::Two,
                Vec::new(),
                UtcMicros::new(T0 + 200_000_000),
                None,
            )
            .expect("a recovery record");
            db.append(&[record]).await.expect("append");
            db.release()
                .await
                .expect("a clean stop gives the lease back");
            let writer = w
                .start_format_2_with("c", signed_custody(regtest()))
                .await
                .expect("the recovered journal replays");
            (writer, signed_custody(regtest()))
        }
    }
}

/// Moves the first engine account's available USDT by `by` micro-USDT.
fn first_account_usdt(v: &mut ciborium::Value, by: i128) {
    let account = item(
        item(field(field(field(v, "book"), "engine"), "accounts"), 0),
        1,
    );
    let available = field(field(account, "funds"), "usdt_available");
    let now = i128::from(available.as_integer().expect("an integer"));
    *available = ciborium::Value::Integer((now + by).try_into().expect("fits"));
}

/// Raises the `asset` entry of a pairs list by `by`, adding the entry when it is absent.
fn raise_pair(list: &mut ciborium::Value, asset: &str, by: u64) {
    let ciborium::Value::Array(pairs) = list else {
        panic!("pairs")
    };
    for p in pairs.iter_mut() {
        if let ciborium::Value::Array(entry) = p
            && entry[0].as_text() == Some(asset)
        {
            let now = u64::try_from(entry[1].as_integer().expect("an integer")).expect("a u64");
            entry[1] = int(now + by);
            return;
        }
    }
    pairs.push(ciborium::Value::Array(vec![
        ciborium::Value::Text(asset.to_owned()),
        int(by),
    ]));
}

#[tokio::test]
async fn a_restore_checks_baseline_and_fees_on_their_own_even_when_the_equation_balances() {
    type Plant = fn(&mut ciborium::Value);
    let plants: [(&str, Plant, &str); 3] = [
        ("as written", |_| {}, ""),
        (
            "a baseline one higher, an account's USDT one higher",
            |v| {
                let custody = field(v, "custody");
                raise_pair(field(custody, "baseline"), "USDT", 1);
                raise_pair(field(custody, "flow"), "USDT", 1);
                first_account_usdt(v, 1);
            },
            "baseline of Usdt",
        ),
        (
            "a fee account one higher, an account's USDT one lower",
            |v| {
                let fees = field(field(field(v, "book"), "engine"), "fee_account");
                let now = u64::try_from(fees.as_integer().expect("an integer")).expect("a u64");
                *fees = int(now + 1);
                first_account_usdt(v, -1);
            },
            "fee account of Usdt",
        ),
    ];
    for source in [
        FeeSource::Launch,
        FeeSource::Upgrade,
        FeeSource::FeeLedger,
        FeeSource::Recovery,
    ] {
        for (name, plant, reason) in plants {
            let w = world().await;
            let twin = world().await;
            let (writer, custody) = Box::pin(fee_source_history(&w, source)).await;
            let (mut same, _) = Box::pin(fee_source_history(&twin, source)).await;
            let head = writer.head();
            let covers = same
                .snapshot(UtcMicros::new(NOW))
                .await
                .expect("the twin's snapshot");
            assert_eq!(covers, head, "{source:?}: the twin covers the same head");
            same.release()
                .await
                .expect("a clean stop gives the lease back");
            let real = twin
                .store
                .snapshot(covers)
                .await
                .expect("get")
                .expect("the twin's object");
            let mut object = cbor(&real);
            plant(&mut object);
            writer
                .release()
                .await
                .expect("a clean stop gives the lease back");
            let forged = w.forge_snapshot_4(&cbor_bytes(&object)).await;
            let started = w.start_format_2_with("d", custody).await;
            if reason.is_empty() {
                let restored = started.unwrap_or_else(|e| panic!("{source:?} {name}: taken: {e}"));
                assert_eq!(restored.restored_from(), Some(forged), "{source:?} {name}");
            } else {
                let Err(e) = started else {
                    panic!("{source:?} {name}: a journal naming a wrong object starts")
                };
                assert!(e.is_replay(), "{source:?} {name}: {e}");
                assert!(
                    e.to_string().contains(reason),
                    "{source:?} {name}: the start names why: {e}"
                );
            }
        }
    }
}

#[tokio::test]
async fn a_writer_restored_from_encoding_4_holds_no_cut_and_reconciles_a_fresh_one() {
    let w = world().await;
    let mut writer = funded_writer(&w, 100_000).await;
    let old = writer.cut(Asset::Btc).expect("a cut left outstanding");
    let covers = writer
        .snapshot(UtcMicros::new(NOW))
        .await
        .expect("an encoding-4 snapshot");
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut writer = w
        .start_format_2_with("b", signed_custody(deposit_rails()))
        .await
        .expect("a restore");
    assert_eq!(
        writer.restored_from(),
        Some(covers),
        "restored from encoding 4"
    );
    no_cut(
        "the cut from before the snapshot",
        reconcile(&mut writer, Asset::Btc, old.at, reading(100_000, vec![])).await,
    );
    let fresh = writer.cut(Asset::Btc).expect("a fresh cut");
    assert!(
        fresh.at.seq() >= covers.seq(),
        "the fresh cut is at or after the snapshot"
    );
    reconcile(&mut writer, Asset::Btc, fresh.at, reading(100_000, vec![]))
        .await
        .expect("a reconciliation of the fresh cut");
    restarted(&w, writer).await;
}

#[tokio::test]
async fn a_restore_books_a_limits_change_so_a_credit_out_under_a_raised_cap_is_taken() {
    let w = world().await;
    let custody = || {
        signed_custody(deposit_rails())
            .with_limits(usdt_net(Some(0)))
            .expect("limits")
    };
    let mut writer = w
        .start_format_2_with("a", custody())
        .await
        .expect("a launch with a net of 0");
    handle(&mut writer, Request::OpenAccount(A)).await;
    writer.request_address(A, USDT_RAIL).expect("asked");
    writer
        .address(
            A,
            USDT_RAIL,
            USDT_ADDRESS_A.to_owned(),
            UtcMicros::new(T0 + 2_000),
        )
        .await
        .expect("bound");
    let held = usdt(1_000_000, 1);
    assert_eq!(
        arrived(&mut writer, held.clone()).await,
        "deposit_suspense over_limit"
    );
    change(&mut writer, &usdt_net(Some(50_000_000)), 1)
        .await
        .expect("the cap raised");
    credit_out(&mut writer, &held, 1, A)
        .await
        .expect("room under the raised cap");
    let covers = writer
        .snapshot(UtcMicros::new(NOW))
        .await
        .expect("an encoding-4 snapshot");
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let restored = w
        .start_format_2_with("b", custody())
        .await
        .expect("a start");
    assert_eq!(
        restored.restored_from(),
        Some(covers),
        "taken: {:?}",
        restored.passed_over()
    );
    assert_eq!(restored.engine().funds(A).usdt_available, 1_000_000);
}

/// A format-2 writer that has settled one fee-charging outcome, stamping each confirmation with
/// a trusted reading whose error is `error_ns`.
async fn settled_writer(w: &World, error_ns: u64) -> Writer {
    let mut writer = fee_writer(w).await;
    writer.set_stamp(move || Some((UtcMicros::new(T0 + 200_000_000), error_ns)));
    crossing(&mut writer, 11, T0 + 180_000_000).await;
    writer
        .outcome(UtcMicros::new(T0 + 180_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("outcome");
    writer
}

/// Every `segment_confirmed` in `records`: its key, `last`, error and own position.
fn confirmations(records: &[Record]) -> Vec<(SegmentKey, Position, u64, Position)> {
    records
        .iter()
        .filter_map(|r| match r.body {
            Body::SegmentConfirmed {
                segment,
                last,
                clock_error_ns,
            } => Some((segment, last, clock_error_ns, r.position)),
            _ => None,
        })
        .collect()
}

/// The newest outcome's position in `records`.
fn newest_outcome(records: &[Record]) -> Position {
    records
        .iter()
        .rev()
        .find(|r| matches!(r.body, Body::Outcome { .. }))
        .expect("an outcome")
        .position
}

async fn segment_rows(w: &World) -> i64 {
    let (client, connection) = tokio_postgres::connect(&w.writer_url, NoTls)
        .await
        .expect("a connection");
    tokio::spawn(connection);
    client
        .query_one("SELECT count(*) FROM segment", &[])
        .await
        .expect("a count")
        .get(0)
}

#[tokio::test]
async fn an_outcome_segment_is_confirmed_once_right_after_its_put_and_an_idle_writer_writes_no_more()
 {
    let w = world().await;
    let mut writer = settled_writer(&w, 2_000_000).await;
    let outcome = newest_outcome(&writer.records().await.expect("records"));
    for _ in 0..4 {
        writer.archive().await.expect("archive");
    }
    let found = confirmations(&writer.records().await.expect("records"));
    assert_eq!(
        found.len(),
        1,
        "one confirmation, none for later segments: {found:?}"
    );
    let (key, last, error_ns, at) = found[0];
    assert_eq!(
        key.generation(),
        outcome.generation(),
        "the outcome's generation"
    );
    assert!(
        key.first() <= outcome.seq() && outcome.seq() <= last.seq(),
        "it names the segment holding the outcome"
    );
    assert_eq!(
        at.seq(),
        last.seq() + 1,
        "it is the next record, in its own transaction"
    );
    assert_eq!(error_ns, 2_000_000, "it carries its reading's error");
}

#[tokio::test]
async fn while_the_clock_is_untrusted_no_segment_is_defined_after_an_outcome_until_it_is_confirmed()
{
    let w = world().await;
    let mut writer = settled_writer(&w, 300_000).await;
    writer.set_stamp(|| None);
    assert!(
        writer.archive().await.is_err(),
        "the put happens, the confirmation waits for a trusted reading"
    );
    let rows = segment_rows(&w).await;
    handle(&mut writer, Request::OpenAccount(B)).await;
    assert!(writer.archive().await.is_err(), "still untrusted");
    assert_eq!(
        segment_rows(&w).await,
        rows,
        "no segment defined while one is pending"
    );
    assert!(
        confirmations(&writer.records().await.expect("records")).is_empty(),
        "nothing confirmed yet"
    );
    writer.set_stamp(|| Some((UtcMicros::new(T0 + 300_000_000), 300_000)));
    writer.archive().await.expect("confirmed, then archived on");
    let records = writer.records().await.expect("records");
    let found = confirmations(&records);
    assert_eq!(found.len(), 1, "{found:?}");
    let outcome = newest_outcome(&records);
    assert!(found[0].0.first() <= outcome.seq() && outcome.seq() <= found[0].1.seq());
    assert!(
        segment_rows(&w).await > rows,
        "archiving went on once confirmed"
    );
}

/// [`settled_writer`] with O1's segment archived and confirmed, then a second outcome O2 settled
/// and its segment put, the clock untrusted, so it waits unconfirmed.
async fn confirmed_then_settled(w: &World) -> Writer {
    let mut writer = settled_writer(w, 300_000).await;
    writer.archive().await.expect("O1 archived and confirmed");
    crossing(&mut writer, 12, T0 + 240_000_000).await;
    writer
        .outcome(UtcMicros::new(T0 + 240_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("O2");
    writer.set_stamp(|| None);
    assert!(
        writer.archive().await.is_err(),
        "O2's segment put, unconfirmed"
    );
    writer
}

#[tokio::test]
async fn a_journal_with_confirmations_restarts_and_the_next_segment_is_confirmed_after_it() {
    let w = world().await;
    let writer = Box::pin(confirmed_then_settled(&w)).await;
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut again = w
        .start_format_2_with("c", signed_custody(regtest()))
        .await
        .expect("a journal holding a confirmation replays");
    again.set_stamp(|| Some((UtcMicros::new(T0 + 300_000_000), 300_000)));
    again.archive().await.expect("O2 archived and confirmed");
    let records = again.records().await.expect("records");
    let found = confirmations(&records);
    assert_eq!(found.len(), 2, "{found:?}");
    let o2 = newest_outcome(&records);
    assert!(found[1].0.first() <= o2.seq() && o2.seq() <= found[1].1.seq());
    assert!(
        found[1].0.first() > found[0].1.seq(),
        "after the first confirmed segment"
    );
    again
        .release()
        .await
        .expect("a clean stop gives the lease back");
    w.start_format_2_with("d", signed_custody(regtest()))
        .await
        .expect("two confirmations replay");
}

/// The journal a forged `segment_confirmed` is appended to.
#[derive(Clone, Copy, Debug)]
enum Before {
    /// O1 confirmed, O2 settled and unconfirmed.
    Confirmed,
    /// O1 settled and unconfirmed, no confirmation yet.
    Unconfirmed,
    /// O1 confirmed, an order in its generation, a recovery, then O2 in the new generation.
    AcrossRecovery,
}

async fn journal_before(w: &World, before: Before) -> Writer {
    match before {
        Before::Confirmed => Box::pin(confirmed_then_settled(w)).await,
        Before::Unconfirmed => settled_writer(w, 300_000).await,
        Before::AcrossRecovery => {
            let mut writer = settled_writer(w, 300_000).await;
            writer.archive().await.expect("O1 archived and confirmed");
            accepted(&mut writer, place(A, 20, Side::Buy, 9_950_000, 1)).await;
            let parent = Checkpoint::new(
                writer.head(),
                writer
                    .records()
                    .await
                    .expect("records")
                    .last()
                    .expect("a record")
                    .hash()
                    .expect("a hash"),
            );
            writer
                .release()
                .await
                .expect("a clean stop gives the lease back");
            let mut db = JournalDb::connect(&w.writer_url, "recovery", LEASE)
                .await
                .expect("the lease is free");
            let (_, record) = Chain::recover(
                G3,
                parent,
                RecordFormat::Two,
                Vec::new(),
                UtcMicros::new(T0 + 200_000_000),
                None,
            )
            .expect("a recovery record");
            db.append(&[record]).await.expect("append");
            db.release()
                .await
                .expect("a clean stop gives the lease back");
            let mut writer = w
                .start_format_2_with("b2", signed_custody(regtest()))
                .await
                .expect("the recovered journal replays");
            crossing(&mut writer, 13, T0 + 240_000_000).await;
            writer
                .outcome(UtcMicros::new(T0 + 240_000_200), TEST_CLOCK_ERROR_NS)
                .await
                .expect("O2 in the new generation");
            writer
        }
    }
}

/// A forged `segment_confirmed`: the position and segment it names, from the journal.
type ForgeConfirmation = fn(&[Record]) -> (SegmentKey, Position);

/// Each forged confirmation of [`replay_refuses_a_segment_confirmed_that_breaks_section_4`], with
/// the journal before it and the reason replay gives, empty for the one taken.
fn segment_confirmed_breaks() -> Vec<(&'static str, Before, ForgeConfirmation, &'static str)> {
    vec![
        (
            "the next segment, as written",
            Before::Confirmed,
            |r| {
                let at = r.last().expect("a record").position;
                (
                    SegmentKey::new(at.generation(), confirmations(r)[0].3.seq() + 1),
                    at,
                )
            },
            "",
        ),
        (
            "last in another generation",
            Before::Confirmed,
            |r| {
                let at = r.last().expect("a record").position;
                (
                    SegmentKey::new(at.generation(), confirmations(r)[0].3.seq() + 1),
                    Position::new(G3, at.seq()),
                )
            },
            "another generation than its segment's key",
        ),
        (
            "last before the key's first",
            Before::Confirmed,
            |r| {
                let at = r.last().expect("a record").position;
                (
                    SegmentKey::new(at.generation(), at.seq()),
                    Position::new(at.generation(), confirmations(r)[0].3.seq() + 1),
                )
            },
            "before its segment's first record",
        ),
        (
            "a range reaching the confirmation itself",
            Before::Confirmed,
            |r| {
                let at = r.last().expect("a record").position;
                (
                    SegmentKey::new(at.generation(), confirmations(r)[0].3.seq() + 1),
                    Position::new(at.generation(), at.seq() + 1),
                )
            },
            "reaches the confirmation itself",
        ),
        (
            "a range holding no outcome",
            Before::Confirmed,
            |r| {
                let at = r.last().expect("a record").position;
                (
                    SegmentKey::new(at.generation(), newest_outcome(r).seq() + 1),
                    at,
                )
            },
            "does not hold the oldest unconfirmed outcome",
        ),
        (
            "a range overlapping the previous confirmed segment",
            Before::Confirmed,
            |r| {
                let at = r.last().expect("a record").position;
                (
                    SegmentKey::new(at.generation(), confirmations(r)[0].0.first()),
                    at,
                )
            },
            "at or before the previous confirmation's last record",
        ),
        (
            "a second confirmation of the confirmed key",
            Before::Confirmed,
            |r| {
                let (key, last, _, _) = confirmations(r)[0];
                (key, last)
            },
            "at or before the previous confirmation's last record",
        ),
    ]
}

/// The forged confirmations of [`segment_confirmed_breaks`] on the other journals.
fn segment_confirmed_breaks_elsewhere()
-> Vec<(&'static str, Before, ForgeConfirmation, &'static str)> {
    vec![
        (
            "a range starting in the format-1 generation",
            Before::Unconfirmed,
            |r| {
                let at = r.last().expect("a record").position;
                let first = r.first().expect("a record").position;
                (SegmentKey::new(at.generation(), first.seq()), at)
            },
            "not of a record format 2 generation",
        ),
        (
            "a range claiming one generation while holding the next",
            Before::AcrossRecovery,
            |r| {
                let (_, _, _, confirmed) = confirmations(r)[0];
                let at = r.last().expect("a record").position;
                (
                    SegmentKey::new(confirmed.generation(), confirmed.seq() + 1),
                    Position::new(confirmed.generation(), at.seq()),
                )
            },
            "records of another generation",
        ),
        (
            "a confirmation where none is due",
            Before::Unconfirmed,
            |r| {
                let at = r.last().expect("a record").position;
                (SegmentKey::new(at.generation(), at.seq()), at)
            },
            "does not hold the oldest unconfirmed outcome",
        ),
    ]
}

#[tokio::test]
async fn replay_refuses_a_segment_confirmed_that_breaks_section_4() {
    let cases = segment_confirmed_breaks()
        .into_iter()
        .chain(segment_confirmed_breaks_elsewhere());
    for (name, before, forge, reason) in cases {
        let w = world().await;
        let writer = Box::pin(journal_before(&w, before)).await;
        let records = writer.records().await.expect("records");
        let (segment, last) = forge(&records);
        writer
            .release()
            .await
            .expect("a clean stop gives the lease back");
        w.forge_in(
            RecordFormat::Two,
            vec![(
                None,
                Body::SegmentConfirmed {
                    segment,
                    last,
                    clock_error_ns: 300_000,
                },
            )],
        )
        .await;
        let started = w.start_format_2_with("c", signed_custody(regtest())).await;
        if reason.is_empty() {
            started.unwrap_or_else(|e| panic!("{name}: taken: {e}"));
        } else {
            let Err(e) = started else {
                panic!("{name}: replay takes it")
            };
            assert!(
                e.is_replay() && e.to_string().contains(reason),
                "{name}: refused for its own reason: {e}"
            );
        }
    }
}

/// The newest segment row: its key and last sequence number.
async fn newest_segment_row(w: &World) -> (SegmentKey, u64) {
    let (client, connection) = tokio_postgres::connect(&w.writer_url, NoTls)
        .await
        .expect("a connection");
    tokio::spawn(connection);
    let row = client
        .query_one(
            "SELECT generation, first, last FROM segment ORDER BY first DESC LIMIT 1",
            &[],
        )
        .await
        .expect("a segment");
    let generation: Vec<u8> = row.get(0);
    let generation = u128::from_be_bytes(generation.try_into().expect("16 bytes"));
    let first: i64 = row.get(1);
    let last: i64 = row.get(2);
    (
        SegmentKey::new(
            Generation::new(generation),
            u64::try_from(first).expect("a seq"),
        ),
        u64::try_from(last).expect("a seq"),
    )
}

#[tokio::test]
async fn an_archived_outcome_segment_left_unconfirmed_is_confirmed_at_start_before_anything_else() {
    let w = world().await;
    let mut writer = settled_writer(&w, 300_000).await;
    writer.set_stamp(|| None);
    assert!(writer.archive().await.is_err(), "put, unconfirmed");
    let (key, last) = newest_segment_row(&w).await;
    assert!(confirmations(&writer.records().await.expect("records")).is_empty());
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let started = w
        .start_format_2_with("c", signed_custody(regtest()))
        .await
        .expect("a start that confirms it");
    let records = started.records().await.expect("records");
    let found = confirmations(&records);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(
        (found[0].0, found[0].1.seq()),
        (key, last),
        "it names the put segment"
    );
    assert_eq!(
        found[0].3,
        records.last().expect("a record").position,
        "the start's own last record: nothing came before it"
    );
}

#[tokio::test]
async fn a_start_confirms_a_waiting_segment_before_it_commits_a_restored_batchs_outcome() {
    let w = world().await;
    let mut writer = settled_writer(&w, 300_000).await;
    writer.set_stamp(|| None);
    assert!(writer.archive().await.is_err(), "put, unconfirmed");
    writer
        .seal(
            UtcMicros::new(T0 + 240_000_000),
            UtcMicros::new(T0 + 240_000_100),
            REF,
        )
        .await
        .expect("a seal left without its outcome");
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let started = w
        .start_format_2_with("c", signed_custody(regtest()))
        .await
        .expect("a start");
    let records = started.records().await.expect("records");
    let confirmation = confirmations(&records)[0].3;
    let restored = newest_outcome(&records);
    assert!(
        confirmation.seq() < restored.seq(),
        "the confirmation before the restored batch's outcome"
    );
}

#[tokio::test]
async fn a_start_refuses_a_confirmation_whose_last_is_not_its_segments_row() {
    let w = world().await;
    let mut writer = settled_writer(&w, 300_000).await;
    writer.set_stamp(|| None);
    assert!(writer.archive().await.is_err(), "put, unconfirmed");
    let (key, last) = newest_segment_row(&w).await;
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    w.forge_in(
        RecordFormat::Two,
        vec![(
            None,
            Body::SegmentConfirmed {
                segment: key,
                last: Position::new(key.generation(), last - 1),
                clock_error_ns: 300_000,
            },
        )],
    )
    .await;
    let refused = w
        .start_format_2_with("c", signed_custody(regtest()))
        .await
        .expect_err("a confirmation that is not its row's");
    assert!(
        refused.to_string().contains(&key.to_string()),
        "the start names the segment: {refused}"
    );
}

#[tokio::test]
async fn an_outcome_is_published_only_once_its_confirmation_commits() {
    let w = world().await;
    let mut writer = settled_writer(&w, 300_000).await;
    writer.set_stamp(|| None);
    assert!(writer.archive().await.is_err(), "put, unconfirmed");
    assert!(
        writer.published((0, 0)).await.expect("read").is_empty(),
        "nothing of the outcome before its confirmation"
    );
    writer.set_stamp(|| Some((UtcMicros::new(T0 + 300_000_000), 300_000)));
    writer.archive().await.expect("confirmed");
    let records = writer.records().await.expect("records");
    let outcome = newest_outcome(&records);
    let (_, _, _, confirmation) = confirmations(&records)[0];
    let published = writer.published((0, 0)).await.expect("read");
    assert_eq!(published.len(), 1, "{published:?}");
    let p = &published[0];
    assert_eq!(p.outcome, outcome);
    assert_eq!(p.watermark, confirmation, "the confirmation's position");
    assert_eq!(
        p.time,
        UtcMicros::new(T0 + 300_000_000),
        "the confirmation's time"
    );
    assert!(!p.uncertain && !p.earlier);
}

#[tokio::test]
async fn the_published_read_pages_one_confirmations_outcomes_and_skips_none_pending() {
    let w = world().await;
    let mut writer = settled_writer(&w, 300_000).await;
    writer.set_stamp(|| None);
    assert!(writer.archive().await.is_err(), "O1 put, unconfirmed");
    for (client, at) in [(12, T0 + 240_000_000), (13, T0 + 300_000_000)] {
        crossing(&mut writer, client, at).await;
        writer
            .outcome(UtcMicros::new(at + 200), TEST_CLOCK_ERROR_NS)
            .await
            .expect("an outcome while O1 waits");
    }
    writer.set_stamp(|| Some((UtcMicros::new(T0 + 400_000_000), 300_000)));
    writer.archive().await.expect("both segments confirmed");
    let records = writer.records().await.expect("records");
    let outcomes: Vec<Position> = records
        .iter()
        .filter(|r| matches!(r.body, Body::Outcome { .. }) && r.format == RecordFormat::Two)
        .map(|r| r.position)
        .collect();
    assert_eq!(outcomes.len(), 3);
    let mut seen = Vec::new();
    let mut after = (0, 0);
    loop {
        let page = writer.published_page(after, 1).await.expect("a page");
        let Some(p) = page.first() else { break };
        seen.push(p.outcome);
        after = (p.watermark.seq(), p.outcome.seq());
    }
    assert_eq!(seen, outcomes, "every outcome once, in order, across pages");
}

#[tokio::test]
async fn a_confirmation_written_after_a_recovery_for_an_earlier_segment_is_marked_earlier() {
    let w = world().await;
    let mut writer = settled_writer(&w, 2_000_000).await;
    writer.set_stamp(|| None);
    assert!(
        writer.archive().await.is_err(),
        "O1 put, its confirmation lost"
    );
    let parent = Checkpoint::new(
        writer.head(),
        writer
            .records()
            .await
            .expect("records")
            .last()
            .expect("a record")
            .hash()
            .expect("a hash"),
    );
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut db = JournalDb::connect(&w.writer_url, "recovery", LEASE)
        .await
        .expect("the lease is free");
    let (_, record) = Chain::recover(
        G3,
        parent,
        RecordFormat::Two,
        Vec::new(),
        UtcMicros::new(T0 + 200_000_000),
        None,
    )
    .expect("a recovery record");
    db.append(&[record]).await.expect("append");
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    let mut writer = w
        .start_format_2_with("c", signed_custody(regtest()))
        .await
        .expect("the new writer confirms the parent's segment");
    crossing(&mut writer, 14, T0 + 240_000_000).await;
    writer
        .outcome(UtcMicros::new(T0 + 240_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("O2 in the new generation");
    writer.archive().await.expect("O2 confirmed");
    let published = writer.published((0, 0)).await.expect("read");
    assert_eq!(published.len(), 2, "{published:?}");
    assert!(
        published[0].earlier,
        "the parent's outcome, confirmed after the recovery"
    );
    assert!(!published[1].earlier, "the new generation's own");
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let again = w
        .start_format_2_with("d", signed_custody(regtest()))
        .await
        .expect("a restart");
    let read = again.published((0, 0)).await.expect("read");
    assert_eq!(
        read.iter().map(|p| p.earlier).collect::<Vec<_>>(),
        vec![true, false],
        "the same marks after a restart"
    );
}

#[tokio::test]
async fn a_confirmation_stamped_with_an_error_above_a_millisecond_is_published_as_uncertain() {
    let w = world().await;
    let mut writer = settled_writer(&w, 2_000_000).await;
    writer.archive().await.expect("confirmed");
    let published = writer.published((0, 0)).await.expect("read");
    assert_eq!(published[0].clock_error_ns, 2_000_000);
    assert!(published[0].uncertain, "2 ms is above 1 ms");
}

/// O1 confirmed, O2 settled with its segment not yet archived, then an encoding-4 snapshot.
async fn confirmed_unconfirmed_snapshot(w: &World) -> (Writer, Position) {
    let mut writer = settled_writer(w, 300_000).await;
    writer.archive().await.expect("O1 confirmed");
    crossing(&mut writer, 12, T0 + 240_000_000).await;
    writer
        .outcome(UtcMicros::new(T0 + 240_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("O2, unconfirmed");
    let covers = writer
        .snapshot(UtcMicros::new(NOW))
        .await
        .expect("an encoding-4 snapshot");
    (writer, covers)
}

#[tokio::test]
async fn a_snapshot_between_a_confirmed_and_an_unconfirmed_outcome_restores_as_replay_does() {
    let w = world().await;
    let twin = world().await;
    let (writer, covers) = Box::pin(confirmed_unconfirmed_snapshot(&w)).await;
    let records = writer.records().await.expect("records");
    let (_, c1_last, _, _) = confirmations(&records)[0];
    let o2 = newest_outcome(&records);
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let (same, _) = Box::pin(confirmed_unconfirmed_snapshot(&twin)).await;
    let head = same.head();
    same.release()
        .await
        .expect("a clean stop gives the lease back");
    let mut restored = w
        .start_format_2_with("c", signed_custody(regtest()))
        .await
        .expect("a restore");
    assert_eq!(restored.restored_from(), Some(covers), "from the snapshot");
    let db = JournalDb::connect(&twin.writer_url, "c", LEASE)
        .await
        .expect("the lease is free");
    let replayed = Writer::start_from_launch(
        db,
        twin.store.clone(),
        G2,
        UtcMicros::new(T0 + 100_000_000),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a replay from the launch");
    assert_eq!(
        restored.confirmed(),
        (Some(c1_last), Some(o2)),
        "O1's segment confirmed, O2 not"
    );
    assert_eq!(
        restored.confirmed(),
        replayed.confirmed(),
        "restore and replay agree"
    );
    restored
        .archive()
        .await
        .expect("O2's segment put and confirmed");
    let found = confirmations(&restored.records().await.expect("records"));
    assert_eq!(
        found.len(),
        2,
        "the confirmation naming O2's segment is taken"
    );
    assert!(found[1].0.first() <= o2.seq() && o2.seq() <= found[1].1.seq());
    restored
        .release()
        .await
        .expect("a clean stop gives the lease back");
    replayed
        .release()
        .await
        .expect("a clean stop gives the lease back");
    twin.forge_in(
        RecordFormat::Two,
        vec![(
            None,
            Body::SegmentConfirmed {
                segment: SegmentKey::new(head.generation(), o2.seq() + 1),
                last: head,
                clock_error_ns: 300_000,
            },
        )],
    )
    .await;
    let refused = twin
        .start_format_2_with("d", signed_custody(regtest()))
        .await
        .expect_err("a confirmation skipping O2's segment");
    assert!(refused.is_replay(), "{refused}");
}

#[tokio::test]
async fn a_clock_read_slower_than_its_bound_leaves_the_confirmation_waiting() {
    let w = world().await;
    let mut writer = settled_writer(&w, 300_000).await;
    writer.set_stamp(|| {
        #[expect(
            clippy::disallowed_methods,
            reason = "a stamp read that takes 600 ms, past `CHRONY_READ_BOUND`"
        )]
        std::thread::sleep(Duration::from_millis(600));
        Some((UtcMicros::new(T0 + 300_000_000), 300_000))
    });
    let refused = writer.archive().await.expect_err("a stale stamp");
    assert!(refused.is_refused(), "{refused}");
    assert!(
        confirmations(&writer.records().await.expect("records")).is_empty(),
        "nothing committed on a stale stamp"
    );
    writer.set_stamp(|| Some((UtcMicros::new(T0 + 300_000_000), 300_000)));
    writer.archive().await.expect("a fresh stamp confirms it");
    assert_eq!(
        confirmations(&writer.records().await.expect("records")).len(),
        1
    );
}

#[tokio::test]
async fn a_published_page_outside_one_to_the_page_size_is_refused() {
    let w = world().await;
    let writer = settled_writer(&w, 300_000).await;
    for limit in [0, -1, fbx_server::PUBLISHED_PAGE + 1] {
        assert!(
            writer.published_page((0, 0), limit).await.is_err(),
            "a page of {limit}"
        );
    }
    writer
        .published_page((0, 0), 1)
        .await
        .expect("a page of one");
}

#[tokio::test]
async fn a_cursor_saved_while_an_outcome_waits_sees_it_once_it_is_confirmed() {
    let w = world().await;
    let mut writer = settled_writer(&w, 300_000).await;
    writer.archive().await.expect("O1 confirmed");
    let first = writer.published((0, 0)).await.expect("a page");
    assert_eq!(first.len(), 1);
    let cursor = (first[0].watermark.seq(), first[0].outcome.seq());
    crossing(&mut writer, 12, T0 + 240_000_000).await;
    writer
        .outcome(UtcMicros::new(T0 + 240_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("O2");
    writer.set_stamp(|| None);
    assert!(writer.archive().await.is_err(), "O2 put, unconfirmed");
    assert!(
        writer.published(cursor).await.expect("a page").is_empty(),
        "O2 not yet public"
    );
    writer.set_stamp(|| Some((UtcMicros::new(T0 + 300_000_000), 300_000)));
    writer.archive().await.expect("O2 confirmed");
    let next = writer.published(cursor).await.expect("a page");
    assert_eq!(
        next.iter().map(|p| p.outcome).collect::<Vec<_>>(),
        vec![newest_outcome(&writer.records().await.expect("records"))],
        "the saved cursor reaches O2 once it is confirmed"
    );
}

#[tokio::test]
async fn a_confirmation_that_fails_after_its_put_stops_the_writer_and_the_next_start_confirms_once()
{
    let w = world().await;
    let mut writer = settled_writer(&w, 300_000).await;
    writer.set_stamp(|| None);
    assert!(writer.archive().await.is_err(), "put, unconfirmed");
    advance_lease_clock(&w.admin_url, LEASE).await;
    let taker = JournalDb::connect(&w.writer_url, "taker", LEASE)
        .await
        .expect("the lease ran out, so another writer takes it");
    drop(taker);
    writer.set_stamp(|| Some((UtcMicros::new(T0 + 300_000_000), 300_000)));
    assert!(
        writer.archive().await.is_err(),
        "the confirmation cannot commit without the lease"
    );
    assert!(
        writer.is_stopped(),
        "a failed confirmation stops the writer"
    );
    drop(writer);
    advance_lease_clock(&w.admin_url, LEASE).await;
    let mut started = w
        .start_format_2_with("c", signed_custody(regtest()))
        .await
        .expect("a start");
    started.archive().await.expect("archived on");
    let found = confirmations(&started.records().await.expect("records"));
    assert_eq!(
        found.len(),
        1,
        "one confirmation, none lost or doubled: {found:?}"
    );
}

#[tokio::test]
async fn a_confirmation_committed_by_a_writer_that_lost_the_answer_is_not_written_again() {
    let w = world().await;
    let mut writer = settled_writer(&w, 300_000).await;
    writer.set_stamp(|| None);
    assert!(writer.archive().await.is_err(), "put, unconfirmed");
    let (key, last) = newest_segment_row(&w).await;
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    w.forge_in(
        RecordFormat::Two,
        vec![(
            None,
            Body::SegmentConfirmed {
                segment: key,
                last: Position::new(key.generation(), last),
                clock_error_ns: 300_000,
            },
        )],
    )
    .await;
    let mut started = w
        .start_format_2_with("c", signed_custody(regtest()))
        .await
        .expect("a start over the committed confirmation");
    started.archive().await.expect("archived on");
    let found = confirmations(&started.records().await.expect("records"));
    assert_eq!(found.len(), 1, "the committed one only: {found:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_confirmation_that_cannot_commit_within_two_seconds_of_its_stamp_gives_up_by_then() {
    let w = world().await;
    let mut writer = settled_writer(&w, 300_000).await;
    writer.set_stamp(|| None);
    assert!(writer.archive().await.is_err(), "put, unconfirmed");
    let mut admin = connect(&w.admin_url).await;
    let held = admin.transaction().await.expect("begin");
    held.batch_execute("LOCK TABLE public.journal IN EXCLUSIVE MODE")
        .await
        .expect("journal inserts wait, reads and the lease renewal do not");
    let stamped = std::sync::Arc::new(std::sync::Mutex::new(None::<std::time::Instant>));
    let stamped_in = std::sync::Arc::clone(&stamped);
    writer.set_stamp(move || {
        *stamped_in.lock().expect("stamp") = Some(std::time::Instant::now());
        #[expect(clippy::disallowed_methods, reason = "a stamp read that takes 300 ms, inside `CHRONY_READ_BOUND`; a deadline seam removes it (#163)")]
        std::thread::sleep(Duration::from_millis(300));
        Some((UtcMicros::new(T0 + 300_000_000), 300_000))
    });
    let failed = writer.archive().await;
    let since = stamped
        .lock()
        .expect("stamp")
        .expect("a reading was taken")
        .elapsed();
    held.rollback().await.expect("the journal lock released");
    assert!(
        failed.is_err(),
        "the append could not insert into the journal in time"
    );
    assert!(
        since < Duration::from_millis(2_100),
        "it gave up within 2 s of its stamp, not 2 s after its start: {since:?}"
    );
    let earliest = CONFIRMED_WITHIN
        .checked_sub(COMMIT_MARGIN)
        .and_then(|left| {
            COMMIT_MARGIN
                .checked_div(2)
                .and_then(|half| left.checked_sub(half))
        })
        .expect("a lower limit");
    assert!(since >= earliest, "it did not give up early: {since:?}");
    assert!(
        writer.is_stopped(),
        "an unknown result stops the writer: {failed:?}"
    );
    drop(writer);
    advance_lease_clock(&w.admin_url, LEASE).await;
    let mut started = w
        .start_format_2_with("c", signed_custody(regtest()))
        .await
        .expect("a start");
    started.archive().await.expect("archived on");
    assert_eq!(
        confirmations(&started.records().await.expect("records")).len(),
        1,
        "confirmed once"
    );
}

#[tokio::test]
async fn the_restore_drill_with_a_clock_confirms_a_waiting_segment() {
    let w = world().await;
    let mut writer = settled_writer(&w, 300_000).await;
    writer.set_stamp(|| None);
    assert!(writer.archive().await.is_err(), "put, unconfirmed");
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let db = JournalDb::connect(&w.writer_url, "drill", LEASE)
        .await
        .expect("the lease is free");
    let drilled = Writer::start_from_launch_stamped(
        db,
        w.store.clone(),
        G2,
        UtcMicros::new(T0 + 100_000_000),
        TEST_CLOCK_ERROR_NS,
        || Some((UtcMicros::new(T0 + 100_000_000), TEST_CLOCK_ERROR_NS)),
    )
    .await
    .expect("the drill replays from the launch and confirms");
    assert_eq!(
        confirmations(&drilled.records().await.expect("records")).len(),
        1
    );
}

#[tokio::test]
async fn a_plain_start_with_a_clock_confirms_a_waiting_segment() {
    let w = world().await;
    let mut writer = settled_writer(&w, 300_000).await;
    writer.set_stamp(|| None);
    assert!(writer.archive().await.is_err(), "put, unconfirmed");
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let db = JournalDb::connect(&w.writer_url, "server", LEASE)
        .await
        .expect("the lease is free");
    let started = Writer::start_stamped(
        db,
        w.store.clone(),
        G2,
        UtcMicros::new(T0 + 100_000_000),
        TEST_CLOCK_ERROR_NS,
        || Some((UtcMicros::new(T0 + 100_000_000), TEST_CLOCK_ERROR_NS)),
    )
    .await
    .expect("the server's start confirms it");
    assert_eq!(
        confirmations(&started.records().await.expect("records")).len(),
        1
    );
}

const C: AccountId = AccountId::new(7);
const D: AccountId = AccountId::new(8);
const T_S3: u64 = T0 + 90_000_000;
const T_S4: u64 = T0 + 400_000_000;
const T_END: u64 = T0 + 900_000_000;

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

/// How [`every_kind_history`] names its encoding-4 snapshot S4.
enum S4 {
    /// The writer writes it: object and record.
    Kept,
    /// The record a writer would write for these bytes, with no object in the bucket.
    NamedOnly(Vec<u8>),
}

/// What [`every_kind_before_s4`] wrote that the repeats name.
struct BeforeS4 {
    w1: u64,
    w2: u64,
    w3: u64,
    again: Identity,
    removed: Identity,
    cut: Position,
    suspense: Identity,
    b1: u64,
    firsts: Firsts,
}

/// What [`every_kind_history`] wrote that its repeats name.
struct Every {
    h: History,
    s3: Position,
    s4: Position,
    suspense: Identity,
    b1: u64,
    b2: u64,
    b_deposit: Identity,
    firsts: Firsts,
}

impl World {
    /// Appends, alone, the encoding-4 `snapshot` record a writer at the head would write at
    /// `at` for `bytes`, without putting the object.
    async fn name_snapshot_4(&self, bytes: &[u8], at: u64) -> Position {
        let mut db = JournalDb::connect(&self.writer_url, "namer", LEASE)
            .await
            .expect("the lease is free");
        let mut chain = Chain::resume(
            db.tail().await.expect("tail").expect("a journal"),
            RecordFormat::Two,
            None,
        );
        let head = chain.head().position;
        let record = chain
            .append(
                UtcMicros::new(at),
                None,
                Body::Snapshot {
                    covers: head,
                    digest: digest(bytes),
                    format: 4,
                },
            )
            .expect("a chained record");
        db.append(&[record]).await.expect("append");
        db.release().await.expect("the forger gives the lease back");
        head
    }
}

fn usdt_to(to: &str, amount: u128, txid: u8) -> Identity {
    transfer(to, amount, txid, Some(USDT_TOKEN), "ethereum-anvil")
}

/// C and D trade in a format-1 journal, an encoding-3 snapshot S3 follows, and a format-2
/// start upgrades it; returns the upgraded writer and S3's position.
async fn upgraded_after_s3(w: &World) -> (Writer, Position) {
    let mut first = w.start("a").await;
    for account in [C, D] {
        handle(&mut first, Request::OpenAccount(account)).await;
        handle(&mut first, Request::Faucet(account, 0)).await;
    }
    accepted(&mut first, place(C, 1, Side::Buy, 10_000_000, 2)).await;
    accepted(&mut first, place(D, 1, Side::Sell, 10_000_000, 2)).await;
    first
        .seal(
            UtcMicros::new(T0 + 60_000_000),
            UtcMicros::new(T0 + 60_000_100),
            REF,
        )
        .await
        .expect("seal");
    first
        .outcome(UtcMicros::new(T0 + 60_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("outcome");
    let s3 = first
        .snapshot(UtcMicros::new(T_S3))
        .await
        .expect("an encoding-3 snapshot");
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let writer = w
        .start_format_2_with("b", signed_custody(deposit_rails()))
        .await
        .expect("the upgrade");
    (writer, s3)
}

/// Bindings for A and B, A's 200,000 satoshis, house gains and funding, a format-2 faucet
/// claim, a foreign transfer, a quarantine, a suspense entry credited out to B, and a USDT
/// withdrawal by B cancelled; returns the suspense entry and the withdrawal's id.
async fn keys_of_every_kind(writer: &mut Writer, firsts: &mut Firsts, now: UtcMicros) {
    first(
        firsts,
        "key creation",
        writer
            .create_key(A, [71; 16], [72; 16], vec!["read".into()], vec![], now)
            .await
            .expect("key"),
    );
    first(
        firsts,
        "key scopes",
        writer
            .change_key_scopes(
                A,
                [71; 16],
                vec!["read".into(), "trade".into()],
                vec![],
                now,
            )
            .await
            .expect("scopes"),
    );
    first(
        firsts,
        "second key creation",
        writer
            .create_key(A, [73; 16], [74; 16], vec!["read".into()], vec![], now)
            .await
            .expect("second key"),
    );
    writer.revoke_key(A, [73; 16], now).await.expect("revoked");
}

async fn deposits_of_every_kind(writer: &mut Writer, firsts: &mut Firsts) -> (Identity, u64) {
    let now = UtcMicros::new(T0 + 2_000);
    for account in [A, B] {
        handle(writer, Request::OpenAccount(account)).await;
    }
    keys_of_every_kind(writer, firsts, now).await;
    for (account, rail, address) in [
        (A, BTC_RAIL, ADDRESS_A),
        (A, USDT_RAIL, USDT_ADDRESS_A),
        (B, USDT_RAIL, USDT_ADDRESS_B),
    ] {
        writer.request_address(account, rail).expect("asked");
        let bound = writer
            .address(account, rail, address.to_owned(), now)
            .await
            .expect("bound");
        if rail == BTC_RAIL {
            first(firsts, "address", bound);
        }
    }
    first(
        firsts,
        "house address",
        writer
            .house_address(BTC_RAIL, HOUSE_BTC.to_owned(), now)
            .await
            .expect("a house address"),
    );
    first(
        firsts,
        "credit",
        credit(writer, BTC_RAIL, btc(ADDRESS_A, 200_000, 1), block(201))
            .await
            .expect("A's funds"),
    );
    for gain in [
        adjustment(Asset::Btc, 1_000_000_000, AdjustReason::Gain, 1),
        adjustment(Asset::Usdt, 1_000_000_000_000, AdjustReason::Gain, 2),
    ] {
        adjust(writer, gain).await.expect("a gain");
    }
    credit(writer, BTC_RAIL, btc(HOUSE_BTC, 2_000_000, 40), block(202))
        .await
        .expect("house funding");
    assert_eq!(handle(writer, Request::Faucet(B, 0)).await, Reply::Done);
    credit(
        writer,
        USDT_RAIL,
        transfer(
            USDT_ADDRESS_A,
            5_000_000,
            41,
            Some(FOREIGN_TOKEN),
            "ethereum-anvil",
        ),
        block(203),
    )
    .await
    .expect("a foreign transfer");
    credit(
        writer,
        BTC_RAIL,
        btc(ADDRESS_A, BTC_CEILING + 1, 42),
        block(203),
    )
    .await
    .expect("a quarantine");
    let suspense = btc(NOBODY, 70_000, 43);
    credit(writer, BTC_RAIL, suspense.clone(), block(204))
        .await
        .expect("suspense");
    first(
        firsts,
        "suspense credited",
        credit_out(writer, &suspense, 1, B)
            .await
            .expect("credited out of suspense"),
    );
    credit(
        writer,
        USDT_RAIL,
        usdt_to(USDT_ADDRESS_B, 50_000_000, 44),
        block(205),
    )
    .await
    .expect("B's USDT");
    let b1 = writer
        .request_withdrawal(B, USDT_RAIL, USDT_TO.to_owned(), 10_000_000, 1, now)
        .await
        .expect("B's request")
        .seq();
    first(
        firsts,
        "cancel",
        cancel(writer, B, b1).await.expect("cancelled"),
    );
    (suspense, b1)
}

/// Every kind of [`SECTION_4_KINDS`] and every changed format-1 kind, BTC left paused by a
/// shortage with an outstanding cut; returns what the repeats name.
async fn every_kind_before_s4(writer: &mut Writer) -> BeforeS4 {
    let mut firsts = Firsts::new();
    let (suspense, b1) = Box::pin(deposits_of_every_kind(writer, &mut firsts)).await;
    let (w1, w2, w3, again, removed, steps) = history_steps(writer).await;
    firsts.extend(steps);
    broadcast(writer, w2, 2, BroadcastResult::Broadcast)
        .await
        .expect("a broadcast");
    first(
        &mut firsts,
        "paid twice reversed",
        unpay(writer, w2, 2, 1)
            .await
            .expect("the paid-twice reversed"),
    );
    first(
        &mut firsts,
        "failure reversed",
        unfail(writer, w3, 1).await.expect("the failure reversed"),
    );
    assert_eq!(
        handle(writer, place(A, 9, Side::Sell, 10_000_000, 1)).await,
        Reply::Rejected(Reject::Frozen)
    );
    change(
        writer,
        &markets(10_000, 200, (9_500_000, 10_500_000), 1_000_000_000_000),
        3,
    )
    .await
    .expect("a limits change setting market limits");
    accepted(writer, place(C, 2, Side::Buy, 10_000_000, 2)).await;
    accepted(writer, place(D, 2, Side::Sell, 10_000_000, 2)).await;
    writer
        .seal(
            UtcMicros::new(T0 + 180_000_000),
            UtcMicros::new(T0 + 180_000_100),
            REF,
        )
        .await
        .expect("a format-2 seal");
    writer
        .outcome(UtcMicros::new(T0 + 180_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("a format-2 outcome");
    writer.archive().await.expect("archived and confirmed");
    assert_eq!(
        handle(writer, place(C, 4, Side::Buy, 9_000_000, 1)).await,
        Reply::Rejected(Reject::PriceRange)
    );
    reconciled(writer, 0).await;
    first(
        &mut firsts,
        "cursor",
        cursor(writer, BTC_RAIL, block(240))
            .await
            .expect("a cursor"),
    );
    let cut = writer.cut(Asset::Btc).expect("an outstanding cut").at;
    BeforeS4 {
        w1,
        w2,
        w3,
        again,
        removed,
        cut,
        suspense,
        b1,
        firsts,
    }
}

/// USDT records after S4, BTC being paused: a credit, a withdrawal that fails and whose
/// failure is reversed, a limits change, and a confirmed outcome; returns the withdrawal's id and
/// the credit.
async fn usdt_after_s4(writer: &mut Writer, firsts: &mut Firsts) -> (u64, Identity) {
    let now = UtcMicros::new(T0 + 2_000);
    let b_deposit = usdt_to(USDT_ADDRESS_B, 30_000_000, 45);
    first(
        firsts,
        "credit after S4",
        credit(writer, USDT_RAIL, b_deposit.clone(), block(241))
            .await
            .expect("a credit after S4"),
    );
    let b2 = first(
        firsts,
        "request after S4",
        writer
            .request_withdrawal(B, USDT_RAIL, USDT_TO.to_owned(), 20_000_000, 2, now)
            .await
            .expect("a request after S4"),
    )
    .seq();
    prepare(writer, attempt(b2, 1, AttemptKind::Send, 46))
        .await
        .expect("a send");
    send(writer, b2, 1, 46).await.expect("sent");
    prepare(writer, attempt(b2, 2, AttemptKind::Cancel, 47))
        .await
        .expect("a cancel attempt");
    fail(writer, b2, proof(&[1], 47, 242), 1_410)
        .await
        .expect("failed after S4");
    first(
        firsts,
        "failure reversed after S4",
        unfail(writer, b2, 1)
            .await
            .expect("its failure reversed after S4"),
    );
    change(writer, &usdt_limits(MILLION_USDT, MILLION_USDT / 2), 4)
        .await
        .expect("a limits change after S4");
    accepted(writer, place(C, 3, Side::Buy, 10_000_000, 1)).await;
    accepted(writer, place(D, 3, Side::Sell, 10_000_000, 1)).await;
    writer
        .seal(
            UtcMicros::new(T0 + 240_000_000),
            UtcMicros::new(T0 + 240_000_100),
            REF,
        )
        .await
        .expect("a seal after S4");
    writer
        .outcome(UtcMicros::new(T0 + 240_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("an outcome after S4");
    writer.archive().await.expect("archived and confirmed");
    (b2, b_deposit)
}

/// A format-1 journal (C and D trade, then an encoding-3 snapshot S3), upgraded to format 2,
/// then a record of every kind of [`SECTION_4_KINDS`] and every changed format-1 kind, BTC left
/// paused by a shortage, S4, and USDT records after S4. The same in every world.
async fn every_kind_history(w: &World, s4: S4) -> (Writer, Every) {
    let (mut writer, s3) = Box::pin(upgraded_after_s3(w)).await;
    let mut before = Box::pin(every_kind_before_s4(&mut writer)).await;
    let s4 = match s4 {
        S4::Kept => writer
            .snapshot(UtcMicros::new(T_S4))
            .await
            .expect("an encoding-4 snapshot"),
        S4::NamedOnly(bytes) => {
            writer
                .release()
                .await
                .expect("a clean stop gives the lease back");
            let s4 = w.name_snapshot_4(&bytes, T_S4).await;
            writer = w
                .start_format_2_with("n", signed_custody(deposit_rails()))
                .await
                .expect("a start passing over S4");
            s4
        }
    };
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut writer = w
        .start_format_2_with("c", signed_custody(deposit_rails()))
        .await
        .expect("a restart after S4");
    let (b2, b_deposit) = Box::pin(usdt_after_s4(&mut writer, &mut before.firsts)).await;
    (
        writer,
        Every {
            h: History {
                w1: before.w1,
                w2: before.w2,
                w3: before.w3,
                again: before.again,
                removed: before.removed,
                cut: before.cut,
                covers: s4,
            },
            s3,
            s4,
            suspense: before.suspense,
            b1: before.b1,
            b2,
            b_deposit,
            firsts: before.firsts,
        },
    )
}

/// Asserts the journal holds every kind of [`SECTION_4_KINDS`] in format 2 and the changed
/// format-1 kinds in their format-2 forms.
fn holds_every_kind(lines: &[String]) {
    let records: Vec<serde_json::Value> = lines
        .iter()
        .map(|l| serde_json::from_str(l).expect("JSON"))
        .collect();
    let format_2: Vec<&serde_json::Value> = records.iter().filter(|r| r["fmt"] == 2).collect();
    for kind in SECTION_4_KINDS {
        let n = format_2.iter().filter(|r| r["kind"] == kind).count();
        if kind == "format_upgrade" {
            assert_eq!(n, 1, "{kind}: once");
        } else {
            assert!(n > 0, "{kind}: a format-2 record");
        }
    }
    let house = format!("{:032x}", house(Asset::Btc).get());
    let fees = format!("{:032x}", ledger_id(Ledger::Fees, Asset::Usdt).get());
    for (what, found) in [
        (
            "a user balance with held",
            format_2
                .iter()
                .any(|r| r["kind"] == "balance" && r["body"].get("held").is_some()),
        ),
        (
            "a house balance",
            format_2
                .iter()
                .any(|r| r["kind"] == "balance" && r["account"] == house.as_str()),
        ),
        (
            "a fee-ledger balance",
            format_2
                .iter()
                .any(|r| r["kind"] == "balance" && r["account"] == fees.as_str()),
        ),
        (
            "a faucet credit",
            format_2.iter().any(|r| r["kind"] == "faucet_credit"),
        ),
        (
            "no admission refusal journaled",
            !format_2.iter().any(|r| r["kind"] == "order_rejected"),
        ),
        (
            "a seal of rule version 2",
            format_2
                .iter()
                .any(|r| r["kind"] == "seal" && r["body"]["rule_version"] == 2),
        ),
        (
            "an outcome",
            format_2.iter().any(|r| r["kind"] == "outcome"),
        ),
    ] {
        assert!(found, "{what}: in format 2");
    }
}

/// Records a repeat's answer after checking it wrote nothing and answers the position of the
/// record its original call wrote, or, for a call `firsts` does not name, is refused.
fn kept(
    out: &mut Vec<String>,
    firsts: &Firsts,
    what: &str,
    answer: &Result<Position, WriterError>,
    before: Position,
    after: Position,
) {
    assert_eq!(before, after, "{what}: a repeat writes nothing");
    match firsts.iter().find(|(name, _)| *name == what) {
        Some((_, at)) => assert_eq!(
            answer.as_ref().ok(),
            Some(at),
            "{what}: answers its first record"
        ),
        None => assert!(answer.is_err(), "{what}: refused: {answer:?}"),
    }
    out.push(format!("{what}: {answer:?}"));
}

/// What a writer answers about [`every_kind_history`]: its views and every repeatable call,
/// each asserted to write nothing.
async fn every_answers(writer: &mut Writer, e: &Every) -> Vec<String> {
    let now = UtcMicros::new(NOW);
    let mut out = vec![
        format!("{:?}", writer.watch(BTC_RAIL)),
        format!("{:?}", writer.watch(USDT_RAIL)),
        format!("{:?}", writer.withdrawals(BTC_RAIL)),
        format!("{:?}", writer.withdrawals(USDT_RAIL)),
        format!("{:?}", {
            let m = writer.markets();
            (m.rule_version, m.in_force, m.next)
        }),
        format!("{:?}", writer.address_requests(BTC_RAIL)),
        format!("{:?}", writer.address_requests(USDT_RAIL)),
        format!("{:?}", writer.confirmed()),
        format!("{:?}", writer.published_page((0, 0), 100).await),
    ];
    let b = head(writer).await;
    let r = writer.address(A, BTC_RAIL, ADDRESS_A.to_owned(), now).await;
    kept(&mut out, &e.firsts, "address", &r, b, head(writer).await);
    let r = writer
        .house_address(BTC_RAIL, HOUSE_BTC.to_owned(), now)
        .await;
    kept(
        &mut out,
        &e.firsts,
        "house address",
        &r,
        b,
        head(writer).await,
    );
    let r = credit(writer, BTC_RAIL, btc(ADDRESS_A, 200_000, 1), block(201)).await;
    kept(&mut out, &e.firsts, "credit", &r, b, head(writer).await);
    repeats_of_the_history(writer, e, b, &mut out).await;
    repeats_after_s4(writer, e, b, &mut out).await;
    out
}

/// The repeats of [`every_kind_before_s4`]'s withdrawals and deposits.
async fn repeats_of_the_history(
    writer: &mut Writer,
    e: &Every,
    b: Position,
    out: &mut Vec<String>,
) {
    let now = UtcMicros::new(T0 + 2_000);
    let r = writer
        .create_key(A, [71; 16], [72; 16], vec!["read".into()], vec![], now)
        .await;
    kept(out, &e.firsts, "key creation", &r, b, head(writer).await);
    let r = writer
        .create_key(A, [73; 16], [74; 16], vec!["read".into()], vec![], now)
        .await;
    kept(
        out,
        &e.firsts,
        "second key creation",
        &r,
        b,
        head(writer).await,
    );
    let h = &e.h;
    let r = credit(writer, BTC_RAIL, h.again.clone(), block(215)).await;
    kept(
        out,
        &e.firsts,
        "credit, latest occurrence",
        &r,
        b,
        head(writer).await,
    );
    let r = remove(writer, &h.again, 1).await;
    kept(
        out,
        &e.firsts,
        "removal of an older occurrence",
        &r,
        b,
        head(writer).await,
    );
    let r = remove(writer, &h.removed, 1).await;
    kept(
        out,
        &e.firsts,
        "removal into debt",
        &r,
        b,
        head(writer).await,
    );
    let r = credit_out(writer, &e.suspense, 1, B).await;
    kept(
        out,
        &e.firsts,
        "suspense credited",
        &r,
        b,
        head(writer).await,
    );
    repeats_of_the_withdrawals(writer, e, b, out).await;
}

/// The repeats of [`every_kind_before_s4`]'s withdrawals.
async fn repeats_of_the_withdrawals(
    writer: &mut Writer,
    e: &Every,
    b: Position,
    out: &mut Vec<String>,
) {
    let h = &e.h;
    let r = withdraw(writer, A, 30_000, 1, T0 + 3_000).await;
    kept(out, &e.firsts, "request", &r, b, head(writer).await);
    let r = cancel(writer, B, e.b1).await;
    kept(out, &e.firsts, "cancel", &r, b, head(writer).await);
    let r = prepare(writer, attempt(h.w2, 2, AttemptKind::Bump, 3)).await;
    kept(out, &e.firsts, "prepared", &r, b, head(writer).await);
    let r = send(writer, h.w2, 2, 3).await;
    kept(out, &e.firsts, "sent", &r, b, head(writer).await);
    let r = reopen(writer, h.w1, 1, 1).await;
    kept(out, &e.firsts, "reopened", &r, b, head(writer).await);
    repeats_of_the_settlements(writer, e, b, out).await;
}

/// The repeats of the completions, paid-twice reversal, failure reversal and cursor.
async fn repeats_of_the_settlements(
    writer: &mut Writer,
    e: &Every,
    b: Position,
    out: &mut Vec<String>,
) {
    let h = &e.h;
    let r = complete(writer, h.w2, 1, 2, 211).await;
    kept(out, &e.firsts, "completed", &r, b, head(writer).await);
    let r = prepare(writer, attempt(h.w3, 2, AttemptKind::Cancel, 5)).await;
    kept(
        out,
        &e.firsts,
        "a cancel attempt prepared",
        &r,
        b,
        head(writer).await,
    );
    let r = unpay(writer, h.w2, 2, 1).await;
    kept(
        out,
        &e.firsts,
        "paid twice reversed",
        &r,
        b,
        head(writer).await,
    );
    let r = unfail(writer, h.w3, 1).await;
    kept(
        out,
        &e.firsts,
        "failure reversed",
        &r,
        b,
        head(writer).await,
    );
    let r = cursor(writer, BTC_RAIL, block(240)).await;
    kept(out, &e.firsts, "cursor", &r, b, head(writer).await);
}

/// The repeats of the records after S4, of the used nonces, of the old cut and of a credit
/// while paused.
async fn repeats_after_s4(writer: &mut Writer, e: &Every, b: Position, out: &mut Vec<String>) {
    let now = UtcMicros::new(NOW);
    let h = &e.h;
    let r = credit(writer, USDT_RAIL, e.b_deposit.clone(), block(241)).await;
    kept(out, &e.firsts, "credit after S4", &r, b, head(writer).await);
    let r = writer
        .request_withdrawal(B, USDT_RAIL, USDT_TO.to_owned(), 20_000_000, 2, now)
        .await;
    kept(
        out,
        &e.firsts,
        "request after S4",
        &r,
        b,
        head(writer).await,
    );
    let r = unfail(writer, e.b2, 1).await;
    kept(
        out,
        &e.firsts,
        "failure reversed after S4",
        &r,
        b,
        head(writer).await,
    );
    let r = adjust(
        writer,
        adjustment(Asset::Btc, 1_000_000_000, AdjustReason::Gain, 1),
    )
    .await;
    kept(
        out,
        &e.firsts,
        "a used house nonce",
        &r,
        b,
        head(writer).await,
    );
    let r = change(
        writer,
        &markets(10_000, 200, (9_500_000, 10_500_000), 1_000_000_000_000),
        3,
    )
    .await;
    kept(
        out,
        &e.firsts,
        "a used limits nonce",
        &r,
        b,
        head(writer).await,
    );
    let r = reconcile(writer, Asset::Btc, h.cut, reading(0, vec![])).await;
    kept(
        out,
        &e.firsts,
        "the cut before S4",
        &r,
        b,
        head(writer).await,
    );
    let r = credit(writer, BTC_RAIL, btc(ADDRESS_A, 20_000, 12), block(260)).await;
    kept(
        out,
        &e.firsts,
        "a credit while paused",
        &r,
        b,
        head(writer).await,
    );
}

/// Builds [`every_kind_history`] in three worlds, the second without S4's object, checks they
/// hold one journal of every kind with BTC paused at S4, and starts each: from the launch, from
/// S3 passing over S4, and from S4.
async fn started_three_ways(w1: &World, w2: &World, w3: &World) -> (Vec<Writer>, Every) {
    let (first, e) = Box::pin(every_kind_history(w1, S4::Kept)).await;
    let s4_bytes = w1
        .store
        .snapshot(e.s4)
        .await
        .expect("get")
        .expect("S4's object");
    let (second, e2) = Box::pin(every_kind_history(w2, S4::NamedOnly(s4_bytes.clone()))).await;
    let (third, e3) = Box::pin(every_kind_history(w3, S4::Kept)).await;
    let journal = lines(&first).await;
    holds_every_kind(&journal);
    assert_eq!(lines(&second).await, journal, "the worlds hold one journal");
    assert_eq!(lines(&third).await, journal, "the worlds hold one journal");
    assert_eq!((e2.s3, e2.s4, e3.s3, e3.s4), (e.s3, e.s4, e.s3, e.s4));
    let mut s4 = cbor(&s4_bytes);
    assert_eq!(
        field(field(&mut s4, "custody"), "paused"),
        &ciborium::Value::Array(vec![ciborium::Value::Text("BTC".to_owned())]),
        "S4 holds BTC paused"
    );
    assert_eq!(
        w2.store.snapshot(e.s4).await.expect("get"),
        None,
        "the second world has no S4 object"
    );
    drop((first, second, third));
    for world in [w1, w2, w3] {
        advance_lease_clock(&world.admin_url, LEASE).await;
    }
    let db = JournalDb::connect(&w1.writer_url, "launch", MAX_LEASE)
        .await
        .expect("the lease is free");
    let writers = vec![
        Writer::start_from_launch_stamped(
            db,
            w1.store.clone(),
            G2,
            UtcMicros::new(T0 + 100_000_000),
            TEST_CLOCK_ERROR_NS,
            || Some((UtcMicros::new(T0 + 100_000_000), TEST_CLOCK_ERROR_NS)),
        )
        .await
        .expect("a replay from the launch, checking S3 and S4"),
        w2.start_format_2_leased("d", signed_custody(deposit_rails()), MAX_LEASE)
            .await
            .expect("a restore from S3"),
        w3.start_format_2_leased("d", signed_custody(deposit_rails()), MAX_LEASE)
            .await
            .expect("a restore from S4"),
    ];
    assert_eq!(writers[0].restored_from(), None, "from the launch");
    assert_eq!(
        writers[1].restored_from(),
        Some(e.s3),
        "from the upgrade's snapshot"
    );
    assert_eq!(
        writers[1]
            .passed_over()
            .iter()
            .map(|p| p.0)
            .collect::<Vec<_>>(),
        vec![e.s4],
        "S4's object is missing"
    );
    assert_eq!(
        writers[2].restored_from(),
        Some(e.s4),
        "from the newest snapshot: {:?}",
        writers[2].passed_over()
    );
    assert!(writers[2].passed_over().is_empty());
    (writers, e)
}

#[tokio::test]
async fn a_format_2_journal_of_every_kind_replays_to_one_state_from_the_launch_the_upgrades_snapshot_and_the_newest()
 {
    let w1 = world().await;
    let w2 = world().await;
    let w3 = world().await;
    let (mut writers, e) = Box::pin(started_three_ways(&w1, &w2, &w3)).await;
    let mut answers = Vec::new();
    for writer in &mut writers {
        answers.push(every_answers(writer, &e).await);
    }
    assert_eq!(
        answers[1], answers[0],
        "from the upgrade's snapshot as from the launch"
    );
    assert_eq!(
        answers[2], answers[0],
        "from the newest snapshot as from the launch"
    );
    assert_eq!(writers[1].engine(), writers[0].engine());
    assert_eq!(writers[2].engine(), writers[0].engine());
    let mut objects = Vec::new();
    for (writer, world) in writers.iter_mut().zip([&w1, &w2, &w3]) {
        let at = writer
            .snapshot(UtcMicros::new(T_END))
            .await
            .expect("a snapshot at the end");
        objects.push(
            world
                .store
                .snapshot(at)
                .await
                .expect("get")
                .expect("the object"),
        );
    }
    assert_eq!(objects[1], objects[0], "the same encoding-4 state");
    assert_eq!(objects[2], objects[0], "the same encoding-4 state");
    let mut fresh = Vec::new();
    for writer in &mut writers {
        let cut = writer.cut(Asset::Btc).expect("a fresh cut");
        let taken = reconcile(writer, Asset::Btc, cut.at, reading(0, vec![]))
            .await
            .expect("a reconciliation naming the fresh cut");
        fresh.push((cut.at, cut.owed, taken));
    }
    assert_eq!(fresh[1], fresh[0]);
    assert_eq!(fresh[2], fresh[0]);
}

#[tokio::test]
async fn an_encoding_4_snapshot_after_frozen_price_range_and_value_rejections_is_written_and_restored()
 {
    let w = world().await;
    let mut writer = market_writer(&w).await;
    usdt_for_b(&mut writer).await;
    change(
        &mut writer,
        &markets(10_000, 200, (9_500_000, 10_500_000), 10_000_000_000),
        1,
    )
    .await
    .expect("market limits");
    next_batch(&mut writer, 1).await;
    assert_eq!(
        handle(&mut writer, place(B, 1, Side::Buy, 9_000_000, 1)).await,
        Reply::Rejected(Reject::PriceRange)
    );
    assert_eq!(
        handle(&mut writer, place(B, 2, Side::Buy, 10_000_000, 1_001)).await,
        Reply::Rejected(Reject::ValueTooLarge)
    );
    accepted(&mut writer, place(A, 3, Side::Sell, 10_000_000, 100)).await;
    remove(&mut writer, &btc(ADDRESS_A, 300_000_000, 1), 1)
        .await
        .expect("removed into debt");
    assert_eq!(
        handle(&mut writer, place(A, 4, Side::Sell, 10_000_000, 1)).await,
        Reply::Rejected(Reject::Frozen)
    );
    let covers = writer
        .snapshot(UtcMicros::new(NOW))
        .await
        .expect("an encoding-4 snapshot of answers holding the three rejections");
    let before = writer.engine().clone();
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut restored = w
        .start_format_2_with("b", signed_custody(deposit_rails()))
        .await
        .expect("a restart");
    assert_eq!(
        restored.restored_from(),
        Some(covers),
        "restored from it: {:?}",
        restored.passed_over()
    );
    assert_eq!(restored.engine(), &before);
    assert_eq!(
        handle(&mut restored, place(A, 5, Side::Sell, 10_000_000, 1)).await,
        Reply::Rejected(Reject::Frozen),
        "the restored writer keeps A frozen"
    );
}

/// The paths at which two encoding-4 states of one writer state differ, `"a.b.3.c"`-style.
fn differing(a: &ciborium::Value, b: &ciborium::Value, at: &str, out: &mut Vec<String>) {
    match (a, b) {
        (ciborium::Value::Map(x), ciborium::Value::Map(y)) if x.len() == y.len() => {
            for ((kx, vx), (ky, vy)) in x.iter().zip(y) {
                if kx == ky {
                    let key = kx
                        .as_text()
                        .map_or_else(|| format!("{kx:?}"), str::to_owned);
                    differing(vx, vy, &format!("{at}.{key}"), out);
                } else {
                    out.push(at.to_owned());
                    return;
                }
            }
        }
        (ciborium::Value::Array(x), ciborium::Value::Array(y)) if x.len() == y.len() => {
            for (i, (vx, vy)) in x.iter().zip(y).enumerate() {
                differing(vx, vy, &format!("{at}.{i}"), out);
            }
        }
        _ if a == b => {}
        _ => out.push(at.to_owned()),
    }
}

#[tokio::test]
async fn a_recovery_after_the_upgrade_keeps_format_2_and_the_whole_custody_state() {
    let w = world().await;
    let (mut writer, e) = Box::pin(every_kind_history(&w, S4::Kept)).await;
    let before = every_answers(&mut writer, &e).await;
    let engine = writer.engine().clone();
    let changed = writer.markets().at.expect("market limits changed").seq();
    let sa = writer
        .snapshot(UtcMicros::new(T_END))
        .await
        .expect("SA, the state before the recovery");
    let parent = Checkpoint::new(
        writer.head(),
        writer
            .records()
            .await
            .expect("records")
            .last()
            .expect("a record")
            .hash()
            .expect("a hash"),
    );
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let recovered_at = UtcMicros::new(T_END + 60_000_000);
    let (_, recovery) = Chain::recover(G3, parent, RecordFormat::Two, vec![], recovered_at, None)
        .expect("a format-2 recovery record");
    assert!(
        recovery.to_line().expect("a line").contains("\"fmt\":2"),
        "the recovery is format 2"
    );
    let mut db = JournalDb::connect(&w.writer_url, "recovery", LEASE)
        .await
        .expect("the lease is free");
    db.append(&[recovery]).await.expect("the recovery");
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    let mut recovered = w
        .start_format_2_with("r", signed_custody(deposit_rails()))
        .await
        .expect("a start after the recovery");
    assert_eq!(recovered.resume(), Resume::Recovered(recovered_at));
    assert_eq!(recovered.restored_from(), Some(sa));
    let after = every_answers(&mut recovered, &e).await;
    assert_eq!(after.len(), before.len());
    for (now, then) in after.iter().zip(&before) {
        assert_eq!(now, then, "the recovered writer answers as before");
    }
    assert_eq!(recovered.engine(), &engine);
    assert!(
        recovered.markets().at.is_some_and(|at| at.seq() >= changed),
        "the markets' position is at or after the record that changed them"
    );
    let sb = recovered
        .snapshot(UtcMicros::new(T_END + 120_000_000))
        .await
        .expect("SB, the state after the recovery");
    let mut a = cbor(&w.store.snapshot(sa).await.expect("get").expect("SA"));
    let mut b = cbor(&w.store.snapshot(sb).await.expect("get").expect("SB"));
    for state in [&mut a, &mut b] {
        for key in ["position", "hash"] {
            *field(state, key) = ciborium::Value::Null;
        }
        *field(field(state, "book"), "recovered_at") = ciborium::Value::Null;
    }
    let mut paths = Vec::new();
    differing(&a, &b, "", &mut paths);
    assert!(
        paths.is_empty(),
        "every field but the head and the recovery time is kept: {paths:?}"
    );
    let cut = recovered.cut(Asset::Btc).expect("a fresh cut");
    reconcile(&mut recovered, Asset::Btc, cut.at, reading(0, vec![]))
        .await
        .expect("a reconciliation after the recovery");
    credit(
        &mut recovered,
        USDT_RAIL,
        usdt_to(USDT_ADDRESS_B, 4_000_000, 48),
        block(243),
    )
    .await
    .expect("a credit after the recovery");
    recovered
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let db = JournalDb::connect(&w.writer_url, "drill", LEASE)
        .await
        .expect("the lease is free");
    Writer::start_from_launch(
        db,
        w.store.clone(),
        G2,
        UtcMicros::new(T0 + 100_000_000),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a replay from the launch through the recovery checks SA and SB");
}

#[tokio::test]
async fn key_creation_retries_survive_replay_and_conflicts_are_refused() {
    let w = world().await;
    let mut writer = w
        .start_format_2_with("a", signed_custody(deposit_rails()))
        .await
        .expect("started");
    let now = UtcMicros::new(T0 + 2_000);
    let first = writer
        .create_key(A, [1; 16], [2; 16], vec!["read".into()], vec![], now)
        .await
        .expect("created");
    let before = writer.head();
    for (permissions, ranges) in [
        (vec!["read".into(), "withdraw".into()], vec![]),
        (vec!["unknown".into()], vec![]),
        (vec!["read".into()], vec!["not a network".into()]),
    ] {
        assert!(
            writer
                .create_key(A, [8; 16], [9; 16], permissions, ranges, now)
                .await
                .expect_err("invalid scopes")
                .is_refused()
        );
        assert_eq!(writer.head(), before);
    }
    assert_creation_binding(&mut writer, first, now).await;
    assert!(
        writer
            .create_key(
                A,
                [3; 16],
                [2; 16],
                vec!["read".into(), "trade".into()],
                vec![],
                now
            )
            .await
            .expect_err("conflict")
            .is_refused()
    );
    writer
        .change_key_scopes(A, [1; 16], vec!["read".into(), "trade".into()], vec![], now)
        .await
        .expect("changed");
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut writer = w
        .start_format_2_with("b", signed_custody(deposit_rails()))
        .await
        .expect("replayed");
    assert_creation_binding(&mut writer, first, now).await;
    writer.revoke_key(A, [1; 16], now).await.expect("revoked");
    assert!(
        writer
            .revoke_key(A, [1; 16], now)
            .await
            .expect_err("second revoke")
            .is_refused()
    );
}

async fn assert_creation_binding(writer: &mut Writer, first: Position, now: UtcMicros) {
    let before = writer.head();
    assert_eq!(
        writer
            .create_key(A, [1; 16], [2; 16], vec!["read".into()], vec![], now)
            .await
            .expect("retry"),
        first
    );
    assert_eq!(writer.head(), before);
    assert!(
        writer
            .create_key(A, [3; 16], [2; 16], vec!["read".into()], vec![], now)
            .await
            .expect_err("another key id")
            .is_refused()
    );
    assert_eq!(writer.head(), before);
}

#[tokio::test]
async fn a_used_creation_operation_with_another_key_id_is_refused_and_writes_nothing() {
    let w = world().await;
    let mut writer = w
        .start_format_2_with("a", signed_custody(deposit_rails()))
        .await
        .expect("started");
    let now = UtcMicros::new(T0 + 2_000);
    let first = writer
        .create_key(A, [1; 16], [2; 16], vec!["read".into()], vec![], now)
        .await
        .expect("created");
    assert_creation_binding(&mut writer, first, now).await;
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut writer = w
        .start_format_2_with("b", signed_custody(deposit_rails()))
        .await
        .expect("replayed");
    assert_creation_binding(&mut writer, first, now).await;
}

#[tokio::test]
async fn a_used_creation_operation_with_another_key_id_is_refused_and_writes_nothing_after_an_encoding_4_restore()
 {
    let w = world().await;
    let mut writer = funded_writer(&w, 200_000).await;
    let now = UtcMicros::new(T0 + 2_000);
    let first = writer
        .create_key(A, [1; 16], [2; 16], vec!["read".into()], vec![], now)
        .await
        .expect("created");
    let mut writer = Box::pin(snapshot_and_restore(&w, writer, "b")).await;
    assert_creation_binding(&mut writer, first, now).await;
}

#[tokio::test]
async fn the_writer_lists_each_key_as_the_journal_holds_it() {
    let w = world().await;
    let mut writer = w
        .start_format_2_with("a", signed_custody(deposit_rails()))
        .await
        .expect("started");
    let now = UtcMicros::new(T0 + 2_000);
    writer
        .create_key(A, [3; 16], [4; 16], vec!["read".into()], vec![], now)
        .await
        .expect("created");
    writer
        .create_key(B, [1; 16], [2; 16], vec!["read".into()], vec![], now)
        .await
        .expect("created");
    writer
        .change_key_scopes(
            A,
            [3; 16],
            vec!["read".into(), "trade".into()],
            vec!["192.0.2.0/24".into()],
            now,
        )
        .await
        .expect("changed");
    writer.revoke_key(B, [1; 16], now).await.expect("revoked");
    let expected = vec![
        KeyView {
            id: [1; 16],
            account: B,
            permissions: vec!["read".into()],
            ip_ranges: vec![],
            revoked: true,
        },
        KeyView {
            id: [3; 16],
            account: A,
            permissions: vec!["read".into(), "trade".into()],
            ip_ranges: vec!["192.0.2.0/24".into()],
            revoked: false,
        },
    ];
    assert_eq!(writer.keys(), expected);
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let writer = w
        .start_format_2_with("b", signed_custody(deposit_rails()))
        .await
        .expect("replayed");
    assert_eq!(writer.keys(), expected);
}

#[tokio::test]
async fn format_one_refuses_production_key_calls() {
    let w = world().await;
    let mut writer = w.start("a").await;
    let now = UtcMicros::new(T0 + 2_000);
    let before = writer.head();
    assert!(
        writer
            .create_key(A, [1; 16], [2; 16], vec!["read".into()], vec![], now)
            .await
            .expect_err("format one")
            .is_refused()
    );
    assert!(
        writer
            .change_key_scopes(A, [1; 16], vec!["read".into()], vec![], now)
            .await
            .expect_err("format one")
            .is_refused()
    );
    assert!(
        writer
            .revoke_key(A, [1; 16], now)
            .await
            .expect_err("format one")
            .is_refused()
    );
    assert_eq!(writer.head(), before);
}

#[tokio::test]
async fn illegal_key_records_are_refused_on_replay() {
    let create = |key_id, operation_id| CustodyEvent::KeyCreated {
        key_id,
        operation_id,
        permissions: vec!["read".into()],
        ip_ranges: vec![],
    };
    let scopes = |key_id| CustodyEvent::KeyScopesChanged {
        key_id,
        permissions: vec!["read".into()],
        ip_ranges: vec![],
    };
    for (name, account, event, revoke) in [
        ("duplicate key", A, create([1; 16], [3; 16]), false),
        ("reused operation", A, create([3; 16], [2; 16]), false),
        ("unknown key", A, scopes([3; 16]), false),
        ("another account", B, scopes([1; 16]), false),
        ("scope after revocation", A, scopes([1; 16]), true),
        (
            "second revocation",
            A,
            CustodyEvent::KeyRevoked { key_id: [1; 16] },
            true,
        ),
    ] {
        let w = world().await;
        let mut writer = w
            .start_format_2_with("a", signed_custody(deposit_rails()))
            .await
            .expect("started");
        let now = UtcMicros::new(T0 + 2_000);
        writer
            .create_key(A, [1; 16], [2; 16], vec!["read".into()], vec![], now)
            .await
            .expect("created");
        if revoke {
            writer.revoke_key(A, [1; 16], now).await.expect("revoked");
        }
        writer
            .release()
            .await
            .expect("a clean stop gives the lease back");
        w.forge_in(
            RecordFormat::Two,
            vec![(Some(account), Body::Custody(event))],
        )
        .await;
        let error = w
            .start_format_2_with("b", signed_custody(deposit_rails()))
            .await
            .expect_err(name);
        assert!(error.is_replay(), "{name}: {error}");
    }
}

#[tokio::test]
async fn keys_survive_an_encoding_4_restore() {
    let w = world().await;
    let mut writer = funded_writer(&w, 200_000).await;
    let now = UtcMicros::new(T0 + 2_000);
    let first = writer
        .create_key(A, [71; 16], [72; 16], vec!["read".into()], vec![], now)
        .await
        .expect("created");
    writer.revoke_key(A, [71; 16], now).await.expect("revoked");
    let mut writer = Box::pin(snapshot_and_restore(&w, writer, "b")).await;
    assert_eq!(
        writer
            .create_key(A, [71; 16], [72; 16], vec!["read".into()], vec![], now)
            .await
            .expect("retry"),
        first
    );
    assert!(
        writer
            .change_key_scopes(A, [71; 16], vec!["read".into()], vec![], now)
            .await
            .expect_err("revoked")
            .is_refused()
    );
}

/// The typed reason of a refused withdrawal request or cancel.
fn reason_of(name: &str, result: Result<Position, WriterError>) -> Option<Reason> {
    let e = result.expect_err(name);
    assert!(e.is_refused(), "{name}: {e:?}");
    e.reason()
}

/// Reconciles BTC at a fresh cut with the chain holding `over` more than the journal owes there:
/// below zero is a shortage, which pauses BTC.
async fn reconciled_over(w: &mut Writer, over: i128) -> Position {
    let cut = w.cut(Asset::Btc).expect("a cut");
    let holdings = u128::try_from(cut.owed + over).expect("holdings a chain can show");
    reconcile(w, Asset::Btc, cut.at, reading(holdings, vec![]))
        .await
        .expect("a reconciliation")
}

#[tokio::test]
async fn a_client_id_reused_with_the_same_terms_answers_the_first_withdrawal_and_other_terms_are_refused()
 {
    let w = world().await;
    let mut writer = funded_writer(&w, 50_000).await;
    let now = UtcMicros::new(T0 + 3_000);
    let first = withdraw(&mut writer, A, 30_000, 1, T0 + 3_000)
        .await
        .expect("a request");
    let at = head(&writer).await;
    let funds = writer.engine().funds(A);
    assert_eq!(
        withdraw(&mut writer, A, 30_000, 1, T0 + 3_000)
            .await
            .expect("the same rail, to and amount"),
        first,
        "a repeat answers the first record"
    );
    for (name, rail, to, amount) in [
        ("another to", BTC_RAIL, ADDRESS_B, 30_000),
        ("another amount", BTC_RAIL, TO, 20_000),
        ("another rail", USDT_RAIL, TO, 30_000),
    ] {
        let refused = writer
            .request_withdrawal(A, rail, to.to_owned(), amount, 1, now)
            .await;
        assert_eq!(reason_of(name, refused), Some(Reason::ClientId), "{name}");
    }
    assert_eq!(
        reason_of(
            "another account's use of the client_id",
            withdraw(&mut writer, B, 20_000, 1, T0 + 3_000).await
        ),
        Some(Reason::Insufficient),
        "a client_id is the account's own: B's is a new request, of funds it does not have"
    );
    assert_eq!(
        head(&writer).await,
        at,
        "a repeat and a conflict write nothing"
    );
    assert_eq!(writer.engine().funds(A), funds, "and move nothing");
    let mut writer = restarted(&w, writer).await;
    assert_eq!(
        withdraw(&mut writer, A, 30_000, 1, T0 + 3_000)
            .await
            .expect("the same terms after a restart"),
        first
    );
    assert_eq!(
        reason_of(
            "another amount after a restart",
            withdraw(&mut writer, A, 20_000, 1, T0 + 3_000).await
        ),
        Some(Reason::ClientId)
    );
    assert_eq!(
        head(&writer).await,
        at,
        "nothing is written after a restart"
    );
}

/// In the state `name`: A's `client_id` 1 with its first terms answers `first`, with another
/// amount is refused as a conflict, and a new `client_id` is refused for `reason`; nothing is
/// written.
async fn repeat_conflict_and_new(writer: &mut Writer, first: Position, name: &str, reason: Reason) {
    let at = head(writer).await;
    assert_eq!(
        withdraw(writer, A, 5_000_000, 1, T0 + 3_000)
            .await
            .unwrap_or_else(|e| panic!("a repeat while {name}: {e:?}")),
        first,
        "a repeat while {name} answers the first record"
    );
    assert_eq!(
        reason_of(name, withdraw(writer, A, 10_000, 1, T0 + 3_000).await),
        Some(Reason::ClientId),
        "a conflict while {name}"
    );
    assert_eq!(
        reason_of(name, withdraw(writer, A, 10_000, 2, T0 + 3_000).await),
        Some(reason),
        "a new request while {name}"
    );
    assert_eq!(head(writer).await, at, "nothing is written while {name}");
}

#[tokio::test]
async fn a_repeat_is_answered_while_paused_frozen_or_past_the_days_limit_and_a_conflict_is_refused_there()
 {
    let w = world().await;
    let mut writer = funded_writer(&w, 7_000_000).await;
    credit(&mut writer, BTC_RAIL, btc(ADDRESS_A, 50_000, 2), block(202))
        .await
        .expect("a second credit");
    let first = withdraw(&mut writer, A, 5_000_000, 1, T0 + 3_000)
        .await
        .expect("a request of the whole certification day");
    repeat_conflict_and_new(
        &mut writer,
        first,
        "the day's limit is spent",
        Reason::Limit,
    )
    .await;
    remove(&mut writer, &btc(ADDRESS_A, 7_000_000, 1), 1)
        .await
        .expect("the first credit is removed, into debt");
    repeat_conflict_and_new(&mut writer, first, "the account is frozen", Reason::Frozen).await;
    reconciled_over(&mut writer, -1).await;
    repeat_conflict_and_new(&mut writer, first, "the asset is paused", Reason::Paused).await;
    let mut writer = restarted(&w, writer).await;
    repeat_conflict_and_new(
        &mut writer,
        first,
        "all three hold after a restart",
        Reason::Paused,
    )
    .await;
}

#[tokio::test]
async fn a_request_on_a_paused_asset_is_refused_by_the_call_and_taken_once_the_shortage_clears() {
    let w = world().await;
    let mut writer = funded_writer(&w, 100_000).await;
    withdraw(&mut writer, A, 20_000, 1, T0 + 3_000)
        .await
        .expect("a request before the pause");
    reconciled_over(&mut writer, -1).await;
    let at = head(&writer).await;
    assert_eq!(
        reason_of(
            "a request while BTC is paused",
            withdraw(&mut writer, A, 10_000, 2, T0 + 3_000).await
        ),
        Some(Reason::Paused)
    );
    assert_eq!(head(&writer).await, at, "the refusal writes nothing");
    assert_eq!(writer.held(A, Asset::Btc), 20_000, "and holds nothing");
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    w.forge_in(
        RecordFormat::Two,
        vec![requested(10_000, 2), btc_balance(70_000, 30_000)],
    )
    .await;
    let mut writer = w
        .start_format_2_with("b", signed_custody(deposit_rails()))
        .await
        .expect("replay takes a withdrawal_requested journaled on a paused asset");
    assert!(writer.paused(Asset::Btc), "the pause survives the replay");
    assert_eq!(writer.held(A, Asset::Btc), 30_000, "both holds are booked");
    assert_eq!(
        reason_of(
            "a request while BTC is still paused",
            withdraw(&mut writer, A, 10_000, 3, T0 + 3_000).await
        ),
        Some(Reason::Paused)
    );
    reconciled_over(&mut writer, 0).await;
    withdraw(&mut writer, A, 10_000, 3, T0 + 3_000)
        .await
        .expect("a reconciliation with no shortage lifts the pause");
    assert_eq!(
        new_records(&writer.records().await.expect("records"), 0)
            .last()
            .cloned(),
        Some(btc_balance(60_000, 40_000)),
        "its hold is booked"
    );
    restarted(&w, writer).await;
}

/// One request and the reason it is refused for: `(name, account, rail, amount, client_id,
/// time)`.
type Ask = (&'static str, AccountId, &'static str, u128, u64, u64);

/// Each ask is refused for its reason, and none writes a record.
async fn refused_for(writer: &mut Writer, asks: &[(Ask, Option<Reason>)]) {
    let at = head(writer).await;
    for ((name, account, rail, amount, client_id, time), reason) in asks {
        let to = if *rail == USDT_RAIL { USDT_TO } else { TO };
        let refused = writer
            .request_withdrawal(
                *account,
                rail,
                to.to_owned(),
                *amount,
                *client_id,
                UtcMicros::new(*time),
            )
            .await;
        assert_eq!(reason_of(name, refused), *reason, "{name}");
        assert_eq!(head(writer).await, at, "{name}: a refusal writes nothing");
    }
}

/// A with 7,050,000 sats in two credits and 5 USDT, B open with nothing, C not open.
async fn order_writer(w: &World) -> Writer {
    let mut writer = funded_writer(w, 7_000_000).await;
    credit(&mut writer, BTC_RAIL, btc(ADDRESS_A, 50_000, 2), block(202))
        .await
        .expect("a second credit");
    writer.request_address(A, USDT_RAIL).expect("asked");
    writer
        .address(
            A,
            USDT_RAIL,
            USDT_ADDRESS_A.to_owned(),
            UtcMicros::new(T0 + 2_000),
        )
        .await
        .expect("bound");
    credit(&mut writer, USDT_RAIL, usdt(5_000_000, 7), block(301))
        .await
        .expect("USDT the account may withdraw");
    writer
}

/// The refusals a request meets on its own before anything is withdrawn, at time `t`.
fn refusals_alone(t: u64) -> Vec<(Ask, Option<Reason>)> {
    let insufficient = Some(Reason::Insufficient);
    vec![
        (("below the minimum", A, BTC_RAIL, 9_999, 1, t), None),
        (("a gas asset's rail", A, ETH_RAIL, 50_000, 1, t), None),
        (("no rail", A, "BTC/bitcoin-mainnet", 50_000, 1, t), None),
        (
            ("a client_id of 2^53", A, BTC_RAIL, 50_000, 1 << 53, t),
            None,
        ),
        (
            ("an account with nothing", B, BTC_RAIL, 10_000, 1, t),
            insufficient,
        ),
        (
            ("an account not opened", C, BTC_RAIL, 10_000, 1, t),
            insufficient,
        ),
        (
            ("above available", A, BTC_RAIL, 7_050_001, 1, t),
            insufficient,
        ),
        (
            ("past the account's day", A, BTC_RAIL, 5_000_001, 1, t),
            Some(Reason::Limit),
        ),
    ]
}

/// Puts A into debt, then pauses BTC: frozen answers before insufficient, and paused before
/// frozen, on the paused asset only.
async fn refused_frozen_then_paused(writer: &mut Writer, at: u64) {
    let frozen = Some(Reason::Frozen);
    withdraw(writer, A, 4_990_000, 2, at)
        .await
        .expect("a hold the removal turns into a debt");
    remove(writer, &btc(ADDRESS_A, 7_000_000, 1), 1)
        .await
        .expect("the first credit is removed, into debt");
    refused_for(
        writer,
        &[
            (
                ("frozen, its USDT free", A, USDT_RAIL, 1_000_000, 3, at),
                frozen,
            ),
            (
                ("frozen and above available", A, BTC_RAIL, 10_000, 3, at),
                frozen,
            ),
        ],
    )
    .await;
    reconciled_over(writer, -1).await;
    refused_for(
        writer,
        &[
            (
                ("paused and frozen", A, BTC_RAIL, 10_000, 3, at),
                Some(Reason::Paused),
            ),
            (
                ("frozen, USDT not paused", A, USDT_RAIL, 1_000_000, 3, at),
                frozen,
            ),
        ],
    )
    .await;
}

#[tokio::test]
async fn each_refusal_of_a_request_has_its_reason_and_of_two_the_one_decided_first_answers() {
    let w = world().await;
    let mut writer = Box::pin(order_writer(&w)).await;
    let (t, next) = (T0 + 3_000, T0 + DAY);
    refused_for(&mut writer, &refusals_alone(t)).await;
    change(&mut writer, &btc_exchange_day(Some(20_000)), 1)
        .await
        .expect("an exchange day below the account's");
    refused_for(
        &mut writer,
        &[(
            ("past the exchange's day", A, BTC_RAIL, 20_001, 1, t),
            Some(Reason::Limit),
        )],
    )
    .await;
    change(&mut writer, &btc_exchange_day(None), 2)
        .await
        .expect("no exchange day");
    withdraw(&mut writer, A, 10_000, 1, next)
        .await
        .expect("a request on the next UTC day");
    let clock = Some(Reason::Clock);
    refused_for(
        &mut writer,
        &[
            (("an earlier UTC day", A, BTC_RAIL, 10_000, 2, t), clock),
            (
                (
                    "an earlier day and past its limit",
                    A,
                    BTC_RAIL,
                    5_000_001,
                    2,
                    t,
                ),
                clock,
            ),
        ],
    )
    .await;
    refused_frozen_then_paused(&mut writer, next).await;
    restarted(&w, writer).await;
}

#[tokio::test]
async fn only_the_owner_cancels_and_only_while_requested() {
    let w = world().await;
    let mut writer = funded_writer(&w, 50_000).await;
    let id = withdraw(&mut writer, A, 30_000, 1, T0 + 3_000)
        .await
        .expect("a request")
        .seq();
    let sending = withdraw(&mut writer, A, 10_000, 2, T0 + 3_000)
        .await
        .expect("a second request")
        .seq();
    prepare(&mut writer, attempt(sending, 1, AttemptKind::Send, 1))
        .await
        .expect("an attempt");
    let at = head(&writer).await;
    for (name, account, of, reason) in [
        ("another account's id", B, id, Reason::NoWithdrawal),
        ("an id of no withdrawal", A, 1, Reason::NoWithdrawal),
        (
            "a withdrawal that is sending",
            A,
            sending,
            Reason::NotRequested,
        ),
        (
            "another account's sending withdrawal",
            B,
            sending,
            Reason::NoWithdrawal,
        ),
    ] {
        let refused = cancel(&mut writer, account, of).await;
        assert_eq!(reason_of(name, refused), Some(reason), "{name}");
    }
    assert_eq!(head(&writer).await, at, "a refused cancel writes nothing");
    let states: Vec<(u64, WithdrawalState)> = writer
        .account_withdrawals(A)
        .iter()
        .map(|v| (v.id, v.state))
        .collect();
    assert_eq!(
        states,
        vec![
            (sending, WithdrawalState::Sending),
            (id, WithdrawalState::Requested)
        ],
        "both are as they were"
    );
    assert_eq!(writer.held(A, Asset::Btc), 40_000);
    let cancelled = cancel(&mut writer, A, id)
        .await
        .expect("the owner's cancel");
    assert_eq!(writer.held(A, Asset::Btc), 10_000, "the hold is returned");
    assert_eq!(writer.engine().funds(A).btc_available, 40_000);
    let at = head(&writer).await;
    assert_eq!(
        cancel(&mut writer, A, id).await.expect("a repeat"),
        cancelled,
        "a repeat answers the first cancel"
    );
    assert_eq!(
        reason_of(
            "another account's id, once cancelled",
            cancel(&mut writer, B, id).await
        ),
        Some(Reason::NoWithdrawal)
    );
    assert_eq!(head(&writer).await, at, "neither writes anything");
    restarted(&w, writer).await;
}

/// The identity's canonical JSON, written out by hand.
fn identity_json(i: &Identity) -> String {
    let token = i
        .token
        .as_ref()
        .map_or_else(|| "null".to_owned(), |t| format!("\"{t}\""));
    let txid: String = i
        .txid
        .iter()
        .flat_map(|b| [b >> 4, b & 15])
        .map(|n| char::from_digit(u32::from(n), 16).expect("a hex digit"))
        .collect();
    format!(
        "{{\"amount\":\"{}\",\"k\":{},\"network\":\"{}\",\"to\":\"{}\",\"token\":{token},\"txid\":\"{txid}\"}}",
        i.amount, i.k, i.network, i.to
    )
}

/// The deposit list's entry for the transfer.
fn deposit(
    rail: &str,
    asset: Asset,
    identity: &Identity,
    occurrence: u64,
    state: DepositState,
    height: u64,
) -> DepositView {
    DepositView {
        rail: rail.to_owned(),
        asset,
        identity: identity.clone(),
        key: identity_json(identity),
        occurrence,
        amount: u128::try_from(identity.amount.clone()).expect("an amount"),
        state,
        block: block(height),
    }
}

/// A and B bound on the BTC rail, A on the USDT rail too, and a BTC house address.
async fn deposit_list_writer(w: &World) -> Writer {
    let mut writer = deposit_writer(w, &[A, B]).await;
    let now = UtcMicros::new(T0 + 2_000);
    for (account, rail, address) in [
        (A, BTC_RAIL, ADDRESS_A),
        (A, USDT_RAIL, USDT_ADDRESS_A),
        (B, BTC_RAIL, ADDRESS_B),
    ] {
        writer.request_address(account, rail).expect("asked");
        writer
            .address(account, rail, address.to_owned(), now)
            .await
            .expect("bound");
    }
    writer
        .house_address(BTC_RAIL, HOUSE_BTC.to_owned(), now)
        .await
        .expect("a house address");
    writer
}

/// Journals A's credits, removals and suspense entries and returns A's expected list.
async fn deposits_of_a(writer: &mut Writer) -> Vec<DepositView> {
    let credited = btc(ADDRESS_A, 50_000, 1);
    let removed = btc(ADDRESS_A, 60_000, 2);
    let again = btc(ADDRESS_A, 70_000, 3);
    let small = btc(ADDRESS_A, 9_999, 4);
    let gone = btc(ADDRESS_A, 9_997, 5);
    let wrong = transfer(USDT_ADDRESS_A, 5_000, 9, None, "ethereum-anvil");
    let first_of_two = btc(ADDRESS_A, 30_000, 10);
    let second_of_two = Identity {
        k: 1,
        ..btc(ADDRESS_A, 20_000, 10)
    };
    for (rail, identity, height) in [
        (BTC_RAIL, &credited, 201),
        (BTC_RAIL, &removed, 202),
        (BTC_RAIL, &again, 203),
        (BTC_RAIL, &small, 205),
        (BTC_RAIL, &gone, 205),
        (USDT_RAIL, &wrong, 301),
        (BTC_RAIL, &first_of_two, 206),
        (BTC_RAIL, &second_of_two, 206),
    ] {
        credit(writer, rail, identity.clone(), block(height))
            .await
            .unwrap_or_else(|e| panic!("a disposition at {height}: {e:?}"));
    }
    for identity in [&removed, &again, &gone] {
        remove(writer, identity, 1).await.expect("removed");
    }
    credit(writer, BTC_RAIL, again.clone(), block(204))
        .await
        .expect("included again");
    let (btc_asset, credit, below) = (
        Asset::Btc,
        DepositState::Credited,
        DepositState::Suspense(SuspenseReason::BelowMinimum),
    );
    vec![
        deposit(
            USDT_RAIL,
            Asset::Eth,
            &wrong,
            1,
            DepositState::Suspense(SuspenseReason::WrongAsset),
            301,
        ),
        deposit(BTC_RAIL, btc_asset, &second_of_two, 1, credit, 206),
        deposit(BTC_RAIL, btc_asset, &first_of_two, 1, credit, 206),
        deposit(BTC_RAIL, btc_asset, &gone, 1, DepositState::Removed, 205),
        deposit(BTC_RAIL, btc_asset, &small, 1, below, 205),
        deposit(BTC_RAIL, btc_asset, &again, 2, credit, 204),
        deposit(BTC_RAIL, btc_asset, &removed, 1, DepositState::Removed, 202),
        deposit(BTC_RAIL, btc_asset, &credited, 1, credit, 201),
    ]
}

/// Journals suspense entries credited out to B, one of them at A's address and one removed
/// after, and the transfers that are nobody's; returns B's expected list.
async fn deposits_of_b(writer: &mut Writer) -> Vec<DepositView> {
    let given = btc(ADDRESS_A, 9_998, 6);
    let taken = btc(ADDRESS_A, 9_996, 7);
    let stray = btc(NOBODY, 70_000, 8);
    let nobodys = [
        (BTC_RAIL, btc(HOUSE_BTC, 2_000_000, 11)),
        (
            USDT_RAIL,
            transfer(
                USDT_ADDRESS_A,
                5_000_000,
                12,
                Some(FOREIGN_TOKEN),
                "ethereum-anvil",
            ),
        ),
        (BTC_RAIL, btc(ADDRESS_A, 2_100_000_000_000_001, 13)),
        (BTC_RAIL, btc(NOBODY, 80_000, 14)),
    ];
    for (identity, height) in [(&given, 205), (&taken, 205), (&stray, 207)] {
        credit(writer, BTC_RAIL, identity.clone(), block(height))
            .await
            .expect("a suspense entry");
    }
    for (rail, identity) in nobodys {
        credit(writer, rail, identity, block(208))
            .await
            .expect("a transfer that is nobody's");
    }
    assert_eq!(
        writer
            .deposits(A)
            .iter()
            .filter(|d| d.identity == given)
            .count(),
        1,
        "a suspense entry at A's address is A's until it is credited out"
    );
    for identity in [&given, &taken, &stray] {
        credit_out(writer, identity, 1, B)
            .await
            .expect("credited out to B");
    }
    remove(writer, &taken, 1).await.expect("removed");
    let credit = DepositState::Credited;
    vec![
        deposit(BTC_RAIL, Asset::Btc, &stray, 1, credit, 207),
        deposit(BTC_RAIL, Asset::Btc, &taken, 1, DepositState::Removed, 205),
        deposit(BTC_RAIL, Asset::Btc, &given, 1, credit, 205),
    ]
}

#[tokio::test]
async fn the_deposit_list_shows_each_transfer_once_to_the_account_it_belongs_to() {
    let w = world().await;
    let mut writer = deposit_list_writer(&w).await;
    let of_a = deposits_of_a(&mut writer).await;
    let of_b = deposits_of_b(&mut writer).await;
    assert_eq!(
        writer.deposits(A),
        of_a,
        "A's credits, removals and suspense entries, each once at its latest occurrence, by height falling then canonical JSON; none credited out to B; no house, foreign or quarantined transfer"
    );
    assert_eq!(
        writer.deposits(B),
        of_b,
        "the entries credited out to B, as credited or removed"
    );
    assert_eq!(writer.deposits(C), vec![], "an account with none");
    let key = &of_a[7].key;
    assert!(
        lines(&writer)
            .await
            .iter()
            .any(|l| l.contains(&format!("\"identity\":{key}"))),
        "the key is the text the journal writes for the identity: {key}"
    );
    let credited_to = |watch: &Watch, txid: u8| {
        watch
            .dispositions
            .iter()
            .find(|d| d.identity.txid == [txid; 32])
            .map(|d| d.credited_to)
    };
    let watched = writer.watch(BTC_RAIL);
    assert_eq!(credited_to(&watched, 6), Some(Some(B)));
    assert_eq!(credited_to(&watched, 4), Some(None));
    let writer = Box::pin(snapshot_and_restore(&w, writer, "b")).await;
    assert_eq!(
        writer.deposits(A),
        of_a,
        "A's list after a restore, each suspense entry's reason and the wrong_asset entry's rail included"
    );
    assert_eq!(writer.deposits(B), of_b, "B's list after a restore");
    assert_eq!(writer.watch(BTC_RAIL), watched, "and what is watched");
}

#[tokio::test]
async fn the_withdrawal_list_shows_every_state_with_its_rail_and_client_id() {
    let w = world().await;
    let mut writer = funded_writer(&w, 200_000).await;
    let ids = watched_journal(&mut writer).await;
    let mut more = Vec::new();
    for client_id in 5..=7 {
        let id = withdraw(&mut writer, A, 10_000, client_id, T0 + 3_000)
            .await
            .expect("a request")
            .seq();
        more.push(id);
    }
    cancel(&mut writer, A, more[0]).await.expect("cancelled");
    for id in &more[1..] {
        prepare(&mut writer, attempt(*id, 1, AttemptKind::Send, 9))
            .await
            .expect("an attempt");
    }
    send(&mut writer, more[2], 1, 9).await.expect("sent");
    let listed = writer.account_withdrawals(A);
    let rows: Vec<(u64, u64, &str, WithdrawalState)> = listed
        .iter()
        .map(|v| (v.id, v.client_id, v.rail.as_str(), v.state))
        .collect();
    let usdt_id = writer.watch(USDT_RAIL).withdrawals[0].id;
    assert_eq!(
        rows,
        vec![
            (more[2], 7, BTC_RAIL, WithdrawalState::InFlight),
            (more[1], 6, BTC_RAIL, WithdrawalState::Sending),
            (more[0], 5, BTC_RAIL, WithdrawalState::Cancelled),
            (ids[2], 3, BTC_RAIL, WithdrawalState::Failed),
            (ids[1], 2, BTC_RAIL, WithdrawalState::Completed),
            (ids[0], 1, BTC_RAIL, WithdrawalState::Completed),
            (usdt_id, 4, USDT_RAIL, WithdrawalState::Requested),
        ],
        "every withdrawal of the account on every rail, highest id first"
    );
    assert_eq!(writer.account_withdrawals(B), vec![], "none of another's");
    let open: Vec<(u64, u64, &str)> = writer
        .withdrawals(BTC_RAIL)
        .iter()
        .map(|v| (v.id, v.client_id, BTC_RAIL))
        .collect();
    assert_eq!(
        open,
        vec![(more[1], 6, BTC_RAIL), (more[2], 7, BTC_RAIL)],
        "the custody service's list carries the client_id too"
    );
    let writer = Box::pin(snapshot_and_restore(&w, writer, "b")).await;
    assert_eq!(
        writer.account_withdrawals(A),
        listed,
        "the same list after a restore"
    );
}

/// Appends a region-loss recovery after the writer's head and starts a writer on it.
async fn recovered_writer(w: &World, writer: Writer) -> Writer {
    let records = writer.records().await.expect("records");
    let last = records.last().expect("a record").hash().expect("a hash");
    let parent = Checkpoint::new(writer.head(), last);
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let recovered_at = UtcMicros::new(NOW + 60_000_000);
    let (_, recovery) = Chain::recover(G3, parent, RecordFormat::Two, vec![], recovered_at, None)
        .expect("a format-2 recovery record");
    let mut db = JournalDb::connect(&w.writer_url, "recovery", LEASE)
        .await
        .expect("the lease is free");
    db.append(&[recovery]).await.expect("the recovery");
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    let recovered = w
        .start_format_2_with("r", signed_custody(deposit_rails()))
        .await
        .expect("a start after the recovery");
    assert_eq!(recovered.resume(), Resume::Recovered(recovered_at));
    recovered
}

#[tokio::test]
async fn a_bound_address_comes_with_its_records_position_after_a_restore_and_a_recovery() {
    let w = world().await;
    let mut writer = deposit_writer(&w, &[A, B]).await;
    assert_eq!(writer.deposit_address(A, BTC_RAIL), None, "none bound yet");
    writer.request_address(A, BTC_RAIL).expect("asked");
    let bound = writer
        .address(
            A,
            BTC_RAIL,
            ADDRESS_A.to_owned(),
            UtcMicros::new(T0 + 2_000),
        )
        .await
        .expect("bound");
    let record = writer
        .records()
        .await
        .expect("records")
        .into_iter()
        .find(|r| r.position == bound)
        .expect("the record at the position");
    assert!(
        record
            .to_line()
            .expect("a line")
            .contains("deposit_address"),
        "the position is the deposit_address record's"
    );
    let answer = Some((ADDRESS_A.to_owned(), bound));
    assert_eq!(writer.deposit_address(A, BTC_RAIL), answer);
    assert_eq!(writer.deposit_address(A, USDT_RAIL), None, "another rail");
    assert_eq!(writer.deposit_address(B, BTC_RAIL), None, "another account");
    let writer = restarted(&w, writer).await;
    assert_eq!(
        writer.deposit_address(A, BTC_RAIL),
        answer,
        "after a replay"
    );
    let writer = Box::pin(snapshot_and_restore(&w, writer, "c")).await;
    assert_eq!(
        writer.deposit_address(A, BTC_RAIL),
        answer,
        "after a restore, which reads the position back from the journal"
    );
    let mut writer = Box::pin(recovered_writer(&w, writer)).await;
    assert_eq!(
        writer.deposit_address(A, BTC_RAIL),
        answer,
        "after a recovery the position is still the record's on the active chain"
    );
    writer.request_address(A, USDT_RAIL).expect("asked");
    let later = writer
        .address(
            A,
            USDT_RAIL,
            USDT_ADDRESS_A.to_owned(),
            UtcMicros::new(NOW + 120_000_000),
        )
        .await
        .expect("bound after the recovery");
    assert_eq!(
        later.generation(),
        G3,
        "a record of the recovery's generation"
    );
    assert_eq!(
        writer.deposit_address(A, USDT_RAIL),
        Some((USDT_ADDRESS_A.to_owned(), later))
    );
}

#[tokio::test]
async fn the_hold_and_the_pause_can_be_read() {
    let w = world().await;
    let mut writer = funded_writer(&w, 100_000).await;
    assert_eq!(writer.held(A, Asset::Btc), 0, "nothing held yet");
    assert!(!writer.paused(Asset::Btc), "nothing reconciled yet");
    let id = withdraw(&mut writer, A, 30_000, 1, T0 + 3_000)
        .await
        .expect("a request")
        .seq();
    reconciled_over(&mut writer, -1).await;
    let mut writer = restarted(&w, writer).await;
    assert_eq!(writer.held(A, Asset::Btc), 30_000, "the request's hold");
    assert_eq!(writer.held(A, Asset::Usdt), 0, "another asset");
    assert_eq!(writer.held(B, Asset::Btc), 0, "another account");
    assert!(writer.paused(Asset::Btc), "a shortage pauses the asset");
    assert!(!writer.paused(Asset::Usdt), "and no other");
    cancel(&mut writer, A, id).await.expect("a cancel");
    assert_eq!(writer.held(A, Asset::Btc), 0, "the cancel returns the hold");
    reconciled_over(&mut writer, 0).await;
    assert!(!writer.paused(Asset::Btc), "no shortage lifts the pause");
}

#[tokio::test]
async fn a_removed_unassigned_transfer_stays_out_of_the_later_owners_list() {
    let w = world().await;
    let mut writer = deposit_writer(&w, &[A]).await;
    let identity = btc(ADDRESS_A, 50_000, 19);
    credit(&mut writer, BTC_RAIL, identity.clone(), block(201))
        .await
        .expect("suspense");
    remove(&mut writer, &identity, 1).await.expect("removed");
    writer.request_address(A, BTC_RAIL).expect("asked");
    writer
        .address(A, BTC_RAIL, ADDRESS_A.to_owned(), UtcMicros::new(NOW))
        .await
        .expect("bound");
    assert!(writer.deposits(A).is_empty());
    let writer = Box::pin(snapshot_and_restore(&w, writer, "b")).await;
    assert!(writer.deposits(A).is_empty());
    let writer = Box::pin(recovered_writer(&w, writer)).await;
    assert!(writer.deposits(A).is_empty());
}

#[tokio::test]
async fn a_usdt_shortage_refuses_withdrawals_on_both_rails() {
    let w = world().await;
    let second = "USDT/tron-nile";
    let mut rails = deposit_rails();
    rails.push(Rail {
        id: second.to_owned(),
        minimum: 1_000_000,
        token: Some(USDT_TOKEN.to_owned()),
    });
    let mut writer = w
        .start_format_2_with("a", signed_custody(rails))
        .await
        .expect("started");
    handle(&mut writer, Request::OpenAccount(A)).await;
    writer.request_address(A, USDT_RAIL).expect("asked");
    writer
        .address(A, USDT_RAIL, USDT_ADDRESS_A.to_owned(), UtcMicros::new(NOW))
        .await
        .expect("bound");
    credit(&mut writer, USDT_RAIL, usdt(5_000_000, 1), block(301))
        .await
        .expect("credited");
    let cut = writer.cut(Asset::Usdt).expect("cut");
    let mut chain = eth_reading(USDT_RAIL, vec![]);
    chain.heights.push(RailHeight {
        block: block(320),
        rail: second.to_owned(),
    });
    reconcile(&mut writer, Asset::Usdt, cut.at, chain)
        .await
        .expect("shortage");
    let at = head(&writer).await;
    for rail in [USDT_RAIL, second] {
        let result = writer
            .request_withdrawal(
                A,
                rail,
                USDT_TO.to_owned(),
                1_000_000,
                1,
                UtcMicros::new(NOW),
            )
            .await;
        assert_eq!(reason_of(rail, result), Some(Reason::Paused), "{rail}");
    }
    assert_eq!(head(&writer).await, at);
}

#[tokio::test]
async fn repeated_terms_keep_the_first_position_after_restore_and_recovery() {
    let w = world().await;
    let mut writer = funded_writer(&w, 50_000).await;
    let first = withdraw(&mut writer, A, 30_000, 1, NOW)
        .await
        .expect("requested");
    let mut writer = Box::pin(snapshot_and_restore(&w, writer, "b")).await;
    for recovery in [false, true] {
        if recovery {
            writer = Box::pin(recovered_writer(&w, writer)).await;
        }
        let at = head(&writer).await;
        assert_eq!(
            withdraw(&mut writer, A, 30_000, 1, NOW)
                .await
                .expect("repeat"),
            first
        );
        assert_eq!(
            reason_of(
                "changed terms",
                withdraw(&mut writer, A, 20_000, 1, NOW).await
            ),
            Some(Reason::ClientId)
        );
        assert_eq!(head(&writer).await, at);
    }
}

#[tokio::test]
async fn pilot_inventory_writes_and_survives_restart_by_replay() {
    let doc: serde_json::Value = serde_json::from_str(include_str!(
        "../../fbx-journal/tests/record_lines_mainnet.json"
    ))
    .expect("fixture");
    let records: Vec<Record> = doc["journals"][0]["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .take(14)
        .map(|line| Record::parse_line(line["line"].as_str().expect("line")).expect("record"))
        .collect();
    let launch = &records[0];
    let w = world().await;
    let mut writer = launched_pilot(&w, &records).await;
    for record in records.iter().skip(2) {
        match &record.body {
            Body::AccountOpened => {
                writer
                    .handle(
                        Request::OpenAccount(record.account.expect("account")),
                        record.time,
                        None,
                    )
                    .await
                    .expect("open");
            }
            Body::Custody(event @ CustodyEvent::Pilot(_)) => {
                writer
                    .pilot_inventory(event.clone(), record.time)
                    .await
                    .expect("inventory");
            }
            Body::Custody(event @ CustodyEvent::LimitsChanged { .. }) => {
                writer
                    .change_limits(event.clone(), record.time)
                    .await
                    .expect("limits");
            }
            _ => panic!("unexpected fixture record"),
        }
    }
    assert_eq!(writer.head().seq(), 14);
    let Body::Custody(CustodyEvent::Pilot(pilot)) = &records[10].body else {
        panic!("wallet")
    };
    let fbx_journal::PilotEvent::Kind(fbx_journal::PilotKind::OwnerWalletAdded {
        rail,
        address,
        active_at,
        ..
    }) = pilot.as_ref()
    else {
        panic!("wallet")
    };
    let deadline = UtcMicros::parse(active_at).expect("deadline");
    let before = UtcMicros::new(deadline.get().checked_sub(1).expect("before"));
    assert!(!writer.owner_wallet_active(rail, address, before));
    assert!(writer.owner_wallet_active(rail, address, deadline));
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let db = JournalDb::connect(&w.writer_url, "replay", LEASE)
        .await
        .expect("lease");
    let writer = Writer::start_from_launch(
        db,
        w.store.clone(),
        launch.position.generation(),
        deadline,
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("replay");
    assert!(!writer.owner_wallet_active(rail, address, before));
    assert!(writer.owner_wallet_active(rail, address, deadline));
}

#[tokio::test]
async fn a_writer_whose_transaction_bound_fires_stops() {
    let w = world().await;
    let bounds = JournalBounds {
        transaction: JournalBounds::PRODUCTION.transaction * 2,
        ..JournalBounds::patient()
    };
    let db = JournalDb::connect_with(&w.writer_url, "a", LEASE, bounds)
        .await
        .expect("the lease is free");
    assert_eq!(
        db.timeout_ms_for_test("transaction_timeout").await,
        i64::try_from(bounds.transaction.as_millis()).expect("milliseconds fit i64")
    );
    let mut writer = Writer::start(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start");
    let mut admin = connect(&w.admin_url).await;
    let txn = admin.transaction().await.expect("begin");
    txn.execute("SELECT epoch FROM lease WHERE id = 1 FOR UPDATE", &[])
        .await
        .expect("the admin session holds the lease row");
    let e = writer
        .renew()
        .await
        .expect_err("the server ends the session at its transaction bound");
    assert!(
        e.to_string()
            .contains("the writer's transaction outlasted its transaction_timeout"),
        "{e}"
    );
    assert!(!e.is_fenced(), "{e}");
    assert!(!e.is_refused(), "{e}");
    assert!(!e.to_string().contains("gave no answer"), "{e}");
    assert!(writer.is_stopped());
    txn.rollback()
        .await
        .expect("the admin session lets the row go");
}

#[tokio::test]
async fn a_writer_whose_outcome_times_out_stops_and_says_timeout() {
    let w = world().await;
    let db = JournalDb::connect(&w.writer_url, "a", LEASE)
        .await
        .expect("the lease is free");
    let mut writer = Writer::start(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start");
    let now = UtcMicros::new(T0 + 60_000_000);
    writer.seal(now, now, REF).await.expect("seal");
    let mut admin = connect(&w.admin_url).await;
    let txn = admin.transaction().await.expect("begin");
    txn.execute("SELECT epoch FROM lease WHERE id = 1 FOR UPDATE", &[])
        .await
        .expect("the admin session holds the lease row");
    let err = writer
        .outcome(now, TEST_CLOCK_ERROR_NS)
        .await
        .expect_err("the outcome times out");
    assert!(
        err.to_string()
            .contains("the writer's transaction outlasted its transaction_timeout"),
        "{err}"
    );
    assert!(!err.is_fenced() && !err.is_refused(), "{err}");
    assert!(writer.is_stopped());
    assert!(
        writer
            .outcome(now, TEST_CLOCK_ERROR_NS)
            .await
            .expect_err("the writer has stopped")
            .is_stopped()
    );
    txn.rollback()
        .await
        .expect("the admin session lets the row go");
    assert!(
        admin
            .query("SELECT seq FROM journal WHERE kind = 'outcome'", &[])
            .await
            .expect("journal")
            .is_empty()
    );
}

#[tokio::test]
async fn a_writer_whose_transaction_bound_fires_in_archive_work_stops() {
    for defining_segment in [true, false] {
        let w = world().await;
        let mut writer = w.start("a").await;
        handle(&mut writer, Request::OpenAccount(A)).await;
        let mut admin = connect(&w.admin_url).await;
        let txn = admin.transaction().await.expect("begin");
        txn.query_one("SELECT epoch FROM lease WHERE id = 1 FOR UPDATE", &[])
            .await
            .expect("the admin session holds the lease row");
        let err = if defining_segment {
            writer
                .archive()
                .await
                .expect_err("the segment definition times out")
        } else {
            let page = Archiver::walk_page(&reader(&w).await, &w.store, None, None, trusted_now())
                .await
                .expect("an empty walk page");
            writer
                .note_walk(&page)
                .await
                .expect_err("the walk mark times out")
        };
        assert_eq!(
            err.to_string(),
            "the writer's transaction outlasted its transaction_timeout"
        );
        assert!(!err.is_fenced(), "{err}");
        assert!(writer.is_stopped(), "defining segment: {defining_segment}");
        txn.rollback()
            .await
            .expect("the admin session lets the row go");
    }
}

fn test_s3() -> S3 {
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

async fn archived_segments(w: &World, segments: u32) -> Writer {
    let db = JournalDb::connect(&w.writer_url, "walk", Duration::from_secs(1))
        .await
        .expect("the lease is free");
    let mut writer = Writer::start(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start");
    handle(&mut writer, Request::OpenAccount(A)).await;
    writer.archive().await.expect("the first segment");
    for day in 1..segments {
        handle(&mut writer, Request::Faucet(A, day)).await;
        writer.archive().await.expect("a segment each time");
    }
    writer
}

async fn segment_key(w: &World, nth: i64) -> SegmentKey {
    let row = connect(&w.admin_url)
        .await
        .query_one(
            "SELECT generation, first FROM segment ORDER BY first OFFSET $1 LIMIT 1",
            &[&nth],
        )
        .await
        .expect("a defined segment");
    let generation: &[u8] = row.get(0);
    let first: i64 = row.get(1);
    SegmentKey::new(
        Generation::new(u128::from_be_bytes(
            generation.try_into().expect("16 bytes"),
        )),
        u64::try_from(first).expect("a sequence"),
    )
}

async fn reader(w: &World) -> ArchiveReader {
    ArchiveReader::connect(&w.writer_url)
        .await
        .expect("a read-only journal connection")
}

#[tokio::test]
async fn the_writer_records_a_clean_walk_page_and_keeps_trading() {
    let w = world().await;
    let mut writer = archived_segments(&w, 5).await;
    let reader = reader(&w).await;
    let page = Archiver::walk_page(
        &reader,
        &w.store,
        None,
        writer.acknowledged(),
        trusted_now(),
    )
    .await
    .expect("a page");
    assert_eq!(page.checked, 5);
    assert!(page.breach.is_none());
    writer
        .note_walk(&page)
        .await
        .expect("a clean page is noted");
    let mark = reader.walk_mark().await.expect("the mark");
    assert_eq!(mark.through, writer.acknowledged());
    assert!(mark.breach.is_none());
    assert!(!writer.is_stopped());
    assert_eq!(
        handle(&mut writer, Request::Faucet(A, 99)).await,
        Reply::Done
    );
}

#[tokio::test]
async fn a_walk_breach_is_recorded_stops_the_writer_and_refuses_the_next_start() {
    let w = world().await;
    let mut writer = archived_segments(&w, 5).await;
    let key = segment_key(&w, 1).await;
    test_s3()
        .delete_object()
        .bucket(&w.bucket)
        .key(key.to_string())
        .send()
        .await
        .expect("a lock allows a delete marker");
    let reader = reader(&w).await;
    let page = Archiver::walk_page(
        &reader,
        &w.store,
        None,
        writer.acknowledged(),
        trusted_now(),
    )
    .await
    .expect("a page");
    assert_eq!(page.breach.as_ref().map(|b| b.key), Some(key));
    let e = writer
        .note_walk(&page)
        .await
        .expect_err("a breach stops the writer");
    assert!(e.is_integrity_breach(), "an integrity breach, not {e}");
    assert!(
        e.to_string().contains(&key.to_string()),
        "the stop names the key: {e}"
    );
    assert!(writer.is_stopped());
    let refused = writer
        .handle(Request::Faucet(A, 99), UtcMicros::new(T0 + 1_000), REF)
        .await
        .expect_err("a stopped writer trades no more");
    assert!(refused.is_stopped(), "{refused}");
    let mark = reader.walk_mark().await.expect("the mark");
    assert_eq!(mark.breach.map(|b| b.key), Some(key));
    drop(writer);
    advance_lease_clock(&w.admin_url, PAST_LEASE).await;
    let db = JournalDb::connect(&w.writer_url, "next", Duration::from_secs(1))
        .await
        .expect("the lease has run out");
    let e = Writer::start(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect_err("a recorded breach refuses every later start");
    assert!(e.is_integrity_breach(), "an integrity breach, not {e}");
    assert!(e.to_string().contains(&key.to_string()), "{e}");
}

#[tokio::test]
async fn a_breach_found_while_archiving_is_recorded_for_every_later_start() {
    let w = world().await;
    let mut writer = archived_segments(&w, 3).await;
    handle(&mut writer, Request::Faucet(A, 50)).await;
    let next = writer
        .acknowledged()
        .expect("archived")
        .position
        .seq()
        .checked_add(1)
        .expect("a next record");
    let key = SegmentKey::new(writer.head().generation(), next);
    test_s3()
        .put_object()
        .bucket(&w.bucket)
        .key(key.to_string())
        .body(aws_sdk_s3::primitives::ByteStream::from_static(
            b"not the segment\n",
        ))
        .send()
        .await
        .expect("other bytes under the next key");
    let e = writer
        .archive()
        .await
        .expect_err("other bytes under the key it puts");
    assert!(e.is_integrity_breach(), "an integrity breach, not {e}");
    assert!(writer.is_stopped());
    let mark = reader(&w).await.walk_mark().await.expect("the mark");
    assert_eq!(mark.breach.map(|b| b.key), Some(key));
}

async fn note_walk_allowed(w: &World, allowed: bool) {
    let role = w
        .writer_url
        .split_once("://")
        .and_then(|(_, rest)| rest.split_once(':'))
        .map(|(role, _)| role.to_owned())
        .expect("a role in the writer's URL");
    let change = if allowed {
        format!(
            "GRANT EXECUTE ON FUNCTION public.fbx_note_walk(bigint, bigint, bytea, bigint, bytea, text) TO \"{role}\""
        )
    } else {
        format!(
            "REVOKE EXECUTE ON FUNCTION public.fbx_note_walk(bigint, bigint, bytea, bigint, bytea, text) FROM \"{role}\""
        )
    };
    connect(&w.admin_url)
        .await
        .batch_execute(&change)
        .await
        .expect("the grant changes");
}

#[tokio::test]
async fn a_database_error_recording_a_clean_walk_page_keeps_trading_and_the_walk_retries() {
    let w = world().await;
    let mut writer = archived_segments(&w, 5).await;
    let reader = reader(&w).await;
    let page = Archiver::walk_page(
        &reader,
        &w.store,
        None,
        writer.acknowledged(),
        trusted_now(),
    )
    .await
    .expect("a page");
    assert!(page.breach.is_none(), "{page:?}");
    note_walk_allowed(&w, false).await;
    let e = writer
        .note_walk(&page)
        .await
        .expect_err("the row cannot be written");
    assert!(!e.is_integrity_breach() && !e.is_fenced(), "{e}");
    assert!(
        !writer.is_stopped(),
        "a failure to record a clean page does not stop trading: {e}"
    );
    assert_eq!(
        handle(&mut writer, Request::Faucet(A, 99)).await,
        Reply::Done
    );
    assert_eq!(
        reader.walk_mark().await.expect("the mark").through,
        None,
        "the mark did not move"
    );
    note_walk_allowed(&w, true).await;
    writer
        .note_walk(&page)
        .await
        .expect("the walk's retry records the page");
    assert_eq!(
        reader.walk_mark().await.expect("the mark").through,
        page.through
    );
}

#[tokio::test]
async fn a_breach_the_writer_cannot_record_stops_it_saying_so() {
    let w = world().await;
    let mut writer = archived_segments(&w, 5).await;
    let key = segment_key(&w, 1).await;
    test_s3()
        .delete_object()
        .bucket(&w.bucket)
        .key(key.to_string())
        .send()
        .await
        .expect("a lock allows a delete marker");
    let reader = reader(&w).await;
    let page = Archiver::walk_page(
        &reader,
        &w.store,
        None,
        writer.acknowledged(),
        trusted_now(),
    )
    .await
    .expect("a page");
    assert_eq!(page.breach.as_ref().map(|b| b.key), Some(key));
    note_walk_allowed(&w, false).await;
    let e = writer
        .note_walk(&page)
        .await
        .expect_err("a breach stops the writer");
    assert!(e.is_integrity_breach(), "an integrity breach, not {e}");
    let said = e.to_string();
    assert!(
        said.contains(&key.to_string()) && said.contains("could not be recorded"),
        "the stop names the key and says the breach is not recorded: {said}"
    );
    assert!(
        said.contains("(42501)"),
        "the breach is not recorded for the revoked grant, not a lost lease: {said}"
    );
    assert!(writer.is_stopped());
    assert_eq!(reader.walk_mark().await.expect("the mark").breach, None);
}

#[tokio::test]
async fn a_breach_found_while_archiving_that_cannot_be_recorded_says_so() {
    let w = world().await;
    let mut writer = archived_segments(&w, 3).await;
    handle(&mut writer, Request::Faucet(A, 50)).await;
    let next = writer
        .acknowledged()
        .expect("archived")
        .position
        .seq()
        .checked_add(1)
        .expect("a next record");
    let key = SegmentKey::new(writer.head().generation(), next);
    test_s3()
        .put_object()
        .bucket(&w.bucket)
        .key(key.to_string())
        .body(aws_sdk_s3::primitives::ByteStream::from_static(
            b"not the segment\n",
        ))
        .send()
        .await
        .expect("other bytes under the next key");
    note_walk_allowed(&w, false).await;
    let e = writer
        .archive()
        .await
        .expect_err("other bytes under the key it puts");
    assert!(e.is_integrity_breach(), "an integrity breach, not {e}");
    assert!(
        e.to_string().contains("could not be recorded"),
        "the stop says the breach is not recorded, and why: {e}"
    );
    assert!(writer.is_stopped());
    assert_eq!(
        reader(&w).await.walk_mark().await.expect("the mark").breach,
        None
    );
}

const W27: u64 = 27;
const W27_SEND_TXID: &str = "3b3b16a5a1b969cd0b3735af1beb9817eb70da874ec726d8bdf33f1c04258d8f";
const W27_COIN: &str = "276af67889ad6bca21a584cf9795bff67f58e383ab06bc2c06b1f58f6f068ad3";
const BTC_HOUSE_MAINNET: &str = "bc1q7qjvwcn0ae943qldvawkmhaatfvtgxes7mym2g";
const W27_CANCEL_TX: &str = "02000000000101d38a066f8ff5b1062cbc06ab83e3587ff6bf9597cf84a521ca6bad8978f66a270000000000fdffffff01606d000000000000160014f024c7626fee4b5883ed675d6ddfbd5a58b41b30024730440220333a7ab6cfffd4271ec066fabdd8a7c84845db37cc165f6d9e6ceb51bfb3706c02203a97cc10983de926b7630c21b84faf76ffa011ad9317c3ef197762dfc0e69dd601210295736ee7021548ebf327f90115500e4b7c58919daf4de779213ee60bf3bdaebd00000000";
const W27_CANCEL_TXID: &str = "d6c0254988b9868a66516e9ed77b189d7dc7e3c39036b0c6c5e82d3d3bcd7770";
const W27_SENT_AT: usize = 32;
const W27_COMPLETED_AT: usize = 35;
const STRANGER_SPEND: [u8; 32] = [0x99; 32];

fn txid32(text: &str) -> [u8; 32] {
    unhex(text).try_into().expect("32 bytes")
}

fn pilot_now() -> UtcMicros {
    UtcMicros::new(PILOT_NOW)
}

/// A proof that attempt 1 of withdrawal 27, the journal's only live send, is dead: spent by
/// `spender`.
fn w27_proof(spender: [u8; 32]) -> Vec<ProofAttempt> {
    vec![ProofAttempt {
        attempt: 1,
        spenders: vec![Spender {
            block: block(870_008),
            txid: spender,
        }],
    }]
}

/// Withdrawal 27's state, `a001`'s funds and BTC hold, and what the journal owes in BTC: the
/// books each case compares before and after a report, so a report that credits a claim or
/// books a fee the rule does not allow shows here.
fn w27_books(writer: &mut Writer) -> (WithdrawalState, Funds, u128, i128) {
    let state = writer
        .account_withdrawals(PILOT_A001)
        .into_iter()
        .find(|v| v.id == W27)
        .expect("withdrawal 27")
        .state;
    let funds = writer.engine().funds(PILOT_A001);
    let held = writer.held(PILOT_A001, Asset::Btc);
    let owed = writer.cut(Asset::Btc).expect("a cut").owed;
    (state, funds, held, owed)
}

/// What a restart must reproduce: the BTC rail's watch, `a001`'s withdrawals, funds and hold.
fn w27_reads(writer: &Writer) -> String {
    format!(
        "{:?}\n{:?}\n{:?}\n{}",
        writer.watch("BTC/bitcoin"),
        writer.account_withdrawals(PILOT_A001),
        writer.engine().funds(PILOT_A001),
        writer.held(PILOT_A001, Asset::Btc)
    )
}

/// Asserts a writer replayed from the launch of the same journal reads as `writer` did.
async fn replays_alike(w: &World, writer: Writer) {
    let reads = w27_reads(&writer);
    writer.release().await.expect("a clean stop");
    let db = JournalDb::connect(&w.writer_url, "replay", LEASE)
        .await
        .expect("the lease is free");
    let replayed = Writer::start_from_launch(
        db,
        w.store.clone(),
        mainnet_journal()[0].position.generation(),
        pilot_now(),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a replay from the launch");
    assert_eq!(
        w27_reads(&replayed),
        reads,
        "a replay reaches the same state"
    );
}

/// Writes the cancel of withdrawal 27's coin to the BTC house, authorized and prepared.
async fn w27_cancel(writer: &mut Writer) {
    w27_cancel_authorized(writer).await;
    writer
        .prepared(
            w27_cancel_prepared(unhex(W27_CANCEL_TX), txid32(W27_CANCEL_TXID)),
            pilot_now(),
        )
        .await
        .expect("the cancel's signed bytes");
}

/// Writes the authorization of the cancel of withdrawal 27's coin to the BTC house.
async fn w27_cancel_authorized(writer: &mut Writer) {
    writer
        .authorize(
            PilotKind::AttemptAuthorized {
                amount: "0".to_owned(),
                attempt: 2,
                destination: BTC_HOUSE_MAINNET.to_owned(),
                fence: 2,
                id: W27,
                inputs_or_nonce: fbx_journal::InputsOrNonce::Outpoints(vec![
                    fbx_journal::Outpoint {
                        txid: W27_COIN.to_owned(),
                        vout: 0,
                    },
                ]),
                kind: "cancel".to_owned(),
            },
            pilot_now(),
        )
        .await
        .expect("a cancel of the send's coin");
}

/// The preparation of withdrawal 27's cancel carrying `tx` with `txid`.
fn w27_cancel_prepared(tx: Vec<u8>, txid: [u8; 32]) -> CustodyEvent {
    CustodyEvent::Pilot(Box::new(PilotEvent::Prepared {
        base: Box::new(CustodyEvent::WithdrawalPrepared {
            id: W27,
            attempt: 2,
            kind: AttemptKind::Cancel,
            change: None,
            expiry: None,
            network_fee: 2_000,
            tx,
            txid,
        }),
        fence: 2,
    }))
}

/// Writes an `attempt_resolved` of withdrawal 27's attempt 1 signed by `keys`.
async fn w27_resolved(
    writer: &mut Writer,
    outcome: &str,
    occurrence: u64,
    keys: &[SigningKey],
    nonce: &str,
) -> Result<Position, WriterError> {
    let launch = writer.launch_hash().await.expect("the launch hash");
    writer
        .pilot_inventory(
            w27_resolution(launch, outcome, occurrence, keys, nonce),
            pilot_now(),
        )
        .await
}

/// An `attempt_resolved` of withdrawal 27's attempt 1 in the journal launched as `launch`,
/// signed by `keys`.
fn w27_resolution(
    launch: fbx_journal::RecordHash,
    outcome: &str,
    occurrence: u64,
    keys: &[SigningKey],
    nonce: &str,
) -> CustodyEvent {
    let kind = |operators| PilotKind::AttemptResolved {
        attempt: 1,
        block: fbx_journal::PilotBlock {
            hash: "ab".repeat(32),
            height: 870_009,
        },
        evidence: "both operators read the chain".to_owned(),
        id: W27,
        nonce: nonce.to_owned(),
        occurrence,
        operators,
        outcome: outcome.to_owned(),
    };
    let message = CustodyEvent::Pilot(Box::new(PilotEvent::Kind(kind(Vec::new()))))
        .mainnet_signed_message(launch, mainnet_journal()[0].position.generation())
        .expect("a signed mainnet kind");
    let mut signatures: Vec<PilotSignature> = keys
        .iter()
        .map(|key| PilotSignature {
            operator: operator_key(key).to_string(),
            signature: signature_hex(key.sign(&message).to_bytes()),
        })
        .collect();
    signatures.sort_by(|a, b| a.operator.cmp(&b.operator));
    CustodyEvent::Pilot(Box::new(PilotEvent::Kind(kind(signatures))))
}

/// Writes withdrawal 27's failure with `proof` and `network_fee`, and asserts it is journaled
/// alone, moves nothing, and leaves the withdrawal ambiguous with its hold.
async fn w27_ambiguous(
    writer: &mut Writer,
    proof: Vec<ProofAttempt>,
    network_fee: u128,
) -> Position {
    let (_, funds, held, owed) = w27_books(writer);
    let count = writer.records().await.expect("records").len();
    let position = writer
        .failed(W27, proof, network_fee, pilot_now())
        .await
        .expect("the report is journaled");
    let records = writer.records().await.expect("records");
    assert_eq!(
        new_records(&records, count).len(),
        1,
        "the report alone: no balance block"
    );
    assert_eq!(
        w27_books(writer),
        (WithdrawalState::Ambiguous, funds, held, owed),
        "nothing credited back, no fee booked, the hold kept"
    );
    assert_eq!(held, 20_000);
    position
}

#[tokio::test]
async fn a_failure_naming_the_paid_send_after_its_completion_leaves_the_hold_ambiguous() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, W27_COMPLETED_AT).await;
    writer
        .reopened(W27, 1, 1, pilot_now())
        .await
        .expect("the completion's block left the chain");
    w27_ambiguous(&mut writer, w27_proof(txid32(W27_SEND_TXID)), 1_410).await;
    replays_alike(&w, writer).await;
}

#[tokio::test]
async fn a_failure_naming_a_strangers_spender_leaves_the_hold_ambiguous() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, W27_SENT_AT).await;
    let first = w27_ambiguous(&mut writer, w27_proof(STRANGER_SPEND), 0).await;
    assert_eq!(
        writer
            .failed(W27, w27_proof(STRANGER_SPEND), 0, pilot_now())
            .await
            .expect("a repeat"),
        first
    );
    refused(
        "another report the writer cannot relate",
        writer
            .failed(W27, w27_proof([0x98; 32]), 0, pilot_now())
            .await,
    );
    refused(
        "a reversal of an ambiguous failure",
        writer.failure_reversed(W27, 1, pilot_now()).await,
    );
    assert_eq!(w27_books(&mut writer).0, WithdrawalState::Ambiguous);
    replays_alike(&w, writer).await;
}

#[tokio::test]
async fn a_failure_spent_by_our_own_cancel_releases_the_hold_once() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, W27_SENT_AT).await;
    w27_cancel(&mut writer).await;
    let (_, funds, _, owed) = w27_books(&mut writer);
    let failure = writer
        .failed(W27, w27_proof(txid32(W27_CANCEL_TXID)), 2_000, pilot_now())
        .await
        .expect("dead by our own cancel");
    let released = Funds {
        btc_available: funds.btc_available + 20_000,
        ..funds
    };
    assert_eq!(
        w27_books(&mut writer),
        (WithdrawalState::Failed, released, 0, owed - 2_000),
        "the hold returns once and the house pays the cancel's fee"
    );
    assert_eq!(
        writer
            .failed(W27, w27_proof(txid32(W27_CANCEL_TXID)), 2_000, pilot_now())
            .await
            .expect("a repeat"),
        failure
    );
    assert_eq!(
        w27_books(&mut writer),
        (WithdrawalState::Failed, released, 0, owed - 2_000),
        "a repeat returns nothing more"
    );
    replays_alike(&w, writer).await;
}

#[tokio::test]
async fn an_ambiguous_withdrawal_fails_on_a_later_proof_that_relates() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, W27_SENT_AT).await;
    w27_cancel(&mut writer).await;
    w27_ambiguous(&mut writer, w27_proof(STRANGER_SPEND), 0).await;
    let (_, funds, _, owed) = w27_books(&mut writer);
    writer
        .failed(W27, w27_proof(txid32(W27_CANCEL_TXID)), 2_000, pilot_now())
        .await
        .expect("a proof that relates");
    let released = Funds {
        btc_available: funds.btc_available + 20_000,
        ..funds
    };
    assert_eq!(
        w27_books(&mut writer),
        (WithdrawalState::Failed, released, 0, owed - 2_000),
        "the hold returns once"
    );
    assert_eq!(writer.failure_occurrence(W27).expect("withdrawal"), Some(2));
    replays_alike(&w, writer).await;
}

#[tokio::test]
async fn an_ambiguous_withdrawal_needs_both_operators_to_resolve() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, W27_SENT_AT).await;
    w27_ambiguous(&mut writer, w27_proof(STRANGER_SPEND), 0).await;
    let keys = operators();
    for (name, signers) in [
        ("one operator", &keys[..1]),
        ("the other operator", &keys[1..]),
    ] {
        refused(
            name,
            w27_resolved(&mut writer, "not_paid", 1, signers, &"1".repeat(32)).await,
        );
    }
    assert_eq!(w27_books(&mut writer).0, WithdrawalState::Ambiguous);
    let books = w27_books(&mut writer);
    refused_not_paid(
        "both operators' not_paid",
        w27_resolved(&mut writer, "not_paid", 1, &keys, &"2".repeat(32)).await,
    );
    assert_eq!(
        w27_books(&mut writer),
        books,
        "the hold stays, no fee is booked and the withdrawal stays ambiguous"
    );
    refused(
        "one custody report reversing the ambiguous failure",
        writer.failure_reversed(W27, 1, pilot_now()).await,
    );
    refused(
        "a reopening of a resolution that was never journaled",
        writer.reopened(W27, 1, 1, pilot_now()).await,
    );
    let cancel = w27_cancel_from_ambiguous(&mut writer, 2, 0).await;
    let (_, funds, held, owed) = books;
    writer
        .failed(
            W27,
            w27_proof_of(&[1], cancel.txid),
            cancel.fee,
            pilot_now(),
        )
        .await
        .expect("the hold returns by our own final cancel instead");
    assert_eq!(
        w27_books(&mut writer),
        (
            WithdrawalState::Failed,
            Funds {
                btc_available: funds.btc_available + held,
                ..funds
            },
            0,
            owed - 2_000
        ),
        "the hold returns once and the house pays the cancel's fee"
    );
    writer.failure_reversed(W27, 2, pilot_now()).await.expect(
        "unlike a not_paid, the failure that relates is reversed if its cancel leaves the chain",
    );
    assert_eq!(
        w27_books(&mut writer),
        (WithdrawalState::InFlight, funds, held, owed),
        "the hold is held again"
    );
    replays_alike(&w, writer).await;
}

/// Plan 1zzc section 6: why the writer refuses a `not_paid` of an ambiguous withdrawal.
const NOT_PAID_AMBIGUOUS: &str =
    "an ambiguous withdrawal is refunded only by a failure that relates: cancel its live attempts";

/// Asserts `result` is the writer's refusal of a `not_paid` of an ambiguous withdrawal.
fn refused_not_paid<T: std::fmt::Debug>(name: &str, result: Result<T, WriterError>) {
    let e = result.expect_err(name);
    assert!(
        e.is_refused() && e.to_string().contains(NOT_PAID_AMBIGUOUS),
        "{name}: {e:?}"
    );
}

/// Plan 1zzc T1, the Bitcoin half: both operators' `not_paid` of an ambiguous withdrawal, by the
/// writer's call and by the operator tool's record, is refused and changes nothing. No record is
/// written, the funds, hold, debt and state stay, and the refused record's nonce stays unused, so
/// a later `paid` signed with that nonce is taken.
#[tokio::test]
async fn a_not_paid_of_an_ambiguous_bitcoin_withdrawal_is_refused_and_changes_nothing() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, W27_SENT_AT).await;
    w27_ambiguous(&mut writer, w27_proof(STRANGER_SPEND), 0).await;
    let books = w27_books(&mut writer);
    let count = writer.records().await.expect("records").len();
    let nonce = "5".repeat(32);
    refused_not_paid(
        "both operators' not_paid",
        w27_resolved(&mut writer, "not_paid", 1, &operators(), &nonce).await,
    );
    let pin = tool_pin(&mut writer).await;
    let tool = tool_event(
        &pin,
        "attempt_resolved",
        &[
            ("id", "27"),
            ("attempt", "1"),
            ("occurrence", "1"),
            ("outcome", "not_paid"),
            ("block.hash", &"ab".repeat(32)),
            ("block.height", "870009"),
            ("evidence", "both operators read the chain"),
        ],
        0x5101,
        &[0, 1],
    )
    .expect("an event");
    refused_not_paid(
        "the operator tool's not_paid",
        writer.pilot_inventory(tool, pilot_now()).await,
    );
    assert_eq!(
        writer.records().await.expect("records").len(),
        count,
        "a refused not_paid writes nothing"
    );
    assert_eq!(
        w27_books(&mut writer),
        books,
        "the hold stays, no fee is booked and the withdrawal stays ambiguous"
    );
    let (_, funds, _, owed) = books;
    w27_resolved(&mut writer, "paid", 1, &operators(), &nonce)
        .await
        .expect("the refused not_paid left its nonce unused");
    assert_eq!(
        w27_books(&mut writer),
        (WithdrawalState::Completed, funds, 0, owed - 21_410),
        "a later paid is booked once"
    );
    replays_alike(&w, writer).await;
}

/// Plan 1zzc T2: a journal holding both operators' `not_paid` of an ambiguous withdrawal, with the
/// balance block an older writer wrote for it, is refused on replay.
#[tokio::test]
async fn a_journal_holding_an_ambiguous_not_paid_is_refused_on_replay() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, W27_SENT_AT).await;
    w27_ambiguous(&mut writer, w27_proof(STRANGER_SPEND), 0).await;
    let launch = writer.launch_hash().await.expect("the launch hash");
    let records = writer.records().await.expect("records");
    writer.release().await.expect("a clean stop");
    let fixture = mainnet_journal();
    let mut released: serde_json::Value =
        serde_json::from_str(&fixture[W27_COMPLETED_AT - 2].to_line().expect("a line"))
            .expect("json");
    assert_eq!(
        (
            &released["account"],
            &released["kind"],
            &released["body"]["asset"]
        ),
        (
            &serde_json::json!(format!("{:032x}", PILOT_A001.get())),
            &serde_json::json!("balance"),
            &serde_json::json!("BTC")
        ),
        "the vector's BTC balance of a001 after withdrawal 27"
    );
    released["body"]["available"] = serde_json::json!("30000");
    released["body"]["held"] = serde_json::json!("0");
    let released = Record::parse_line(&released.to_string())
        .expect("the released balance")
        .body;
    let resolution = w27_resolution(launch, "not_paid", 1, &operators(), &"6".repeat(32));
    let other = world().await;
    let Err(refused) = try_mainnet_writer_with(
        &other,
        &records,
        &[
            (Some(PILOT_A001), Body::Custody(resolution)),
            (Some(PILOT_A001), released),
        ],
    )
    .await
    else {
        panic!("a journal holding an ambiguous not_paid replayed");
    };
    assert!(
        refused.to_string().contains(NOT_PAID_AMBIGUOUS),
        "{refused:?}"
    );
}

/// A coin of the house beside withdrawal 27's, which only its bump spends.
const W27_OTHER_COIN: &str = "5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a";

/// The house wallet's witness shape (plan 1zs section 2.5), consensus-encoded: a strict-DER
/// low-S `SIGHASH_ALL` signature and a 33-byte compressed key, the line checker's generator's for
/// withdrawal 27's coin. It does not verify; the exchange checks only the shape.
const HOUSE_WITNESS: &str = "024730440220333a7ab6cfffd4271ec066fabdd8a7c84845db37cc165f6d9e6ceb51bfb3706c02203a97cc10983de926b7630c21b84faf76ffa011ad9317c3ef197762dfc0e69dd601210295736ee7021548ebf327f90115500e4b7c58919daf4de779213ee60bf3bdaebd";

/// A Bitcoin transaction spending `inputs` and paying `outputs`, as custody signs one: its bytes
/// and its txid.
fn btc_tx(inputs: &[(&str, u32)], outputs: &[(&str, u64)]) -> (Vec<u8>, [u8; 32]) {
    let witness = bitcoin::consensus::encode::deserialize_hex::<bitcoin::Witness>(HOUSE_WITNESS)
        .expect("a witness");
    let tx = bitcoin::Transaction {
        version: bitcoin::transaction::Version::TWO,
        lock_time: bitcoin::absolute::LockTime::ZERO,
        input: inputs
            .iter()
            .map(|(txid, vout)| bitcoin::TxIn {
                previous_output: bitcoin::OutPoint {
                    txid: txid.parse().expect("a txid"),
                    vout: *vout,
                },
                script_sig: bitcoin::ScriptBuf::new(),
                sequence: bitcoin::Sequence(0xFFFF_FFFD),
                witness: witness.clone(),
            })
            .collect(),
        output: outputs
            .iter()
            .map(|(address, value)| bitcoin::TxOut {
                value: bitcoin::Amount::from_sat(*value),
                script_pubkey: address
                    .parse::<bitcoin::Address<bitcoin::address::NetworkUnchecked>>()
                    .expect("an address")
                    .assume_checked()
                    .script_pubkey(),
            })
            .collect(),
    };
    (
        bitcoin::consensus::encode::serialize(&tx),
        txid32(&tx.compute_txid().to_string()),
    )
}

/// A DER signature of the integers `r` and `s`, written as given, then `sighash`.
fn der_signature(r: &[u8], s: &[u8], sighash: u8) -> Vec<u8> {
    let mut body = vec![0x02, u8::try_from(r.len()).expect("short")];
    body.extend_from_slice(r);
    body.extend([0x02, u8::try_from(s.len()).expect("short")]);
    body.extend_from_slice(s);
    let mut signature = vec![0x30, u8::try_from(body.len()).expect("short")];
    signature.extend(body);
    signature.push(sighash);
    signature
}

/// `control` with `change` made to it.
fn changed(
    control: &bitcoin::Transaction,
    change: impl FnOnce(&mut bitcoin::Transaction),
) -> bitcoin::Transaction {
    let mut tx = control.clone();
    change(&mut tx);
    tx
}

/// `control` with input 0's witness `items`.
fn witnessed(control: &bitcoin::Transaction, items: &[Vec<u8>]) -> bitcoin::Transaction {
    changed(control, |tx| {
        tx.input[0].witness = bitcoin::Witness::from_slice(items);
    })
}

/// Withdrawal 27's planned cancel with its signed bytes changed so that one rule of the house
/// wallet's shape breaks (plan 1zs section 2.5): what each is, its transaction, and the rule its
/// refusal names. Only that rule's field changes, so each would pass every other check.
fn w27_cancel_plants() -> Vec<(&'static str, bitcoin::Transaction, &'static str)> {
    let control = bitcoin::consensus::deserialize::<bitcoin::Transaction>(&unhex(W27_CANCEL_TX))
        .expect("the cancel decodes");
    let mut plants = w27_cancel_field_plants(&control);
    plants.extend(w27_cancel_witness_plants(&control));
    plants
}

/// The plants of [`w27_cancel_plants`] that change the serialization, a `scriptSig`, the version, a
/// sequence or the lock time.
fn w27_cancel_field_plants(
    control: &bitcoin::Transaction,
) -> Vec<(&'static str, bitcoin::Transaction, &'static str)> {
    let mut nested = vec![0x16, 0x00, 0x14];
    nested.extend([0x5a; 20]);
    vec![
        (
            "legacy serialization",
            witnessed(control, &[]),
            "a Bitcoin preparation is in segwit serialization",
        ),
        (
            "a nested-segwit scriptSig",
            changed(control, |tx| {
                tx.input[0].script_sig = bitcoin::ScriptBuf::from_bytes(nested);
            }),
            "every input of a Bitcoin preparation has an empty scriptSig",
        ),
        (
            "version 1",
            changed(control, |tx| {
                tx.version = bitcoin::transaction::Version::ONE;
            }),
            "a Bitcoin preparation is version 2",
        ),
        (
            "sequence 0xffffffff",
            changed(control, |tx| tx.input[0].sequence = bitcoin::Sequence::MAX),
            "every input of a Bitcoin preparation has sequence 0xfffffffd",
        ),
        (
            "lock time 500,000,000",
            changed(control, |tx| {
                tx.lock_time = bitcoin::absolute::LockTime::from_consensus(500_000_000);
            }),
            "a Bitcoin preparation's lock time is below 500,000,000",
        ),
    ]
}

/// The plants of [`w27_cancel_plants`] that change input 0's witness: its items, its signature's
/// encoding, `r`, `s` or hash type byte, or its key.
fn w27_cancel_witness_plants(
    control: &bitcoin::Transaction,
) -> Vec<(&'static str, bitcoin::Transaction, &'static str)> {
    let signature = control.input[0]
        .witness
        .nth(0)
        .expect("a signature")
        .to_vec();
    let key = control.input[0].witness.nth(1).expect("a key").to_vec();
    let r_len = usize::from(signature[3]);
    let s_len = usize::from(signature[5 + r_len]);
    let r = signature[4..4 + r_len].to_vec();
    let s = signature[6 + r_len..6 + r_len + s_len].to_vec();
    let order = num_bigint::BigUint::parse_bytes(
        b"FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFEBAAEDCE6AF48A03BBFD25E8CD0364141",
        16,
    )
    .expect("the order");
    let mut high_s = vec![0x00];
    high_s.extend((order - num_bigint::BigUint::from_bytes_be(&s)).to_bytes_be());
    let mut padded_r = vec![0x00];
    padded_r.extend(&r);
    let uncompressed = bitcoin::secp256k1::PublicKey::from_slice(&key)
        .expect("the cancel's key is a point")
        .serialize_uncompressed()
        .to_vec();
    let off_curve = std::iter::once(0x02)
        .chain([0; 31])
        .chain([5])
        .collect::<Vec<u8>>();
    let items = "every input's witness is exactly a signature and a public key";
    let range = "every input's signature has r below the curve order and a low s, neither zero";
    let sighash = "every input's signature ends in sighash byte 0x01 (SIGHASH_ALL)";
    let point = "every input's public key is a 33-byte compressed point";
    vec![
        (
            "a witness of one item",
            witnessed(control, std::slice::from_ref(&signature)),
            items,
        ),
        (
            "a witness of three items",
            witnessed(control, &[signature.clone(), key.clone(), key.clone()]),
            items,
        ),
        (
            "an r with excess zero padding",
            witnessed(control, &[der_signature(&padded_r, &s, 0x01), key.clone()]),
            "every input's signature is strict DER (BIP 66)",
        ),
        (
            "a high-S signature",
            witnessed(control, &[der_signature(&r, &high_s, 0x01), key.clone()]),
            range,
        ),
        (
            "a zero r",
            witnessed(control, &[der_signature(&[0x00], &s, 0x01), key.clone()]),
            range,
        ),
        (
            "SIGHASH_NONE",
            witnessed(control, &[der_signature(&r, &s, 0x02), key.clone()]),
            sighash,
        ),
        (
            "SIGHASH_SINGLE",
            witnessed(control, &[der_signature(&r, &s, 0x03), key.clone()]),
            sighash,
        ),
        (
            "SIGHASH_ALL|ANYONECANPAY",
            witnessed(control, &[der_signature(&r, &s, 0x81), key]),
            sighash,
        ),
        (
            "a 65-byte key",
            witnessed(control, &[signature.clone(), uncompressed]),
            point,
        ),
        (
            "a 33-byte key whose x is on no point",
            witnessed(control, &[signature, off_curve]),
            point,
        ),
    ]
}

/// Withdrawal 27's cancel preparation carrying `tx`, with its txid.
fn w27_cancel_of(tx: &bitcoin::Transaction) -> CustodyEvent {
    w27_cancel_prepared(
        bitcoin::consensus::encode::serialize(tx),
        txid32(&tx.compute_txid().to_string()),
    )
}

/// Plan 1zs section 2.5 (issue #503): the live writer refuses withdrawal 27's cancel whenever
/// its signed bytes break a rule of the house wallet's shape, naming the rule and writing
/// nothing, then takes the planned bytes, and a replay from the launch reads alike. A journal
/// holding the cancel signed `SIGHASH_NONE`, appended past the writer, is refused on replay.
#[tokio::test]
async fn a_bitcoin_preparation_off_the_house_wallet_shape_is_refused_live_and_on_replay() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, W27_SENT_AT).await;
    w27_cancel_authorized(&mut writer).await;
    let records = writer.records().await.expect("records");
    for (what, tx, rule) in w27_cancel_plants() {
        let refused = writer
            .prepared(w27_cancel_of(&tx), pilot_now())
            .await
            .expect_err(what);
        assert!(
            refused.to_string().contains(rule),
            "the writer refuses {what} naming {rule}: {refused}"
        );
    }
    assert_eq!(
        writer.records().await.expect("records").len(),
        records.len(),
        "a refused preparation writes nothing"
    );
    writer
        .prepared(
            w27_cancel_prepared(unhex(W27_CANCEL_TX), txid32(W27_CANCEL_TXID)),
            pilot_now(),
        )
        .await
        .expect("the planned bytes");
    replays_alike(&w, writer).await;
    let (_, none, rule) = w27_cancel_plants()
        .into_iter()
        .find(|(what, ..)| *what == "SIGHASH_NONE")
        .expect("the SIGHASH_NONE plant");
    let other = world().await;
    let Err(refused) = try_mainnet_writer_with(
        &other,
        &records,
        &[(Some(PILOT_A001), Body::Custody(w27_cancel_of(&none)))],
    )
    .await
    else {
        panic!("a journal holding a cancel signed SIGHASH_NONE replayed");
    };
    assert!(refused.to_string().contains(rule), "{refused:?}");
}

/// Withdrawal 27's bump, attempt 2, carrying `tx`: change at output 1 and 2,000 sat of fee.
fn w27_bump_of(tx: &bitcoin::Transaction) -> CustodyEvent {
    CustodyEvent::Pilot(Box::new(PilotEvent::Prepared {
        base: Box::new(CustodyEvent::WithdrawalPrepared {
            id: W27,
            attempt: 2,
            kind: AttemptKind::Bump,
            change: Some(1),
            expiry: None,
            network_fee: 2_000,
            tx: bitcoin::consensus::encode::serialize(tx),
            txid: txid32(&tx.compute_txid().to_string()),
        }),
        fence: 2,
    }))
}

/// Plan 1zs section 2.5, review round 1: the house wallet's shape holds for every input. On
/// withdrawal 27's bump, which spends both its coins, the live writer refuses the bump when input
/// 1 alone is signed `SIGHASH_NONE` or alone has sequence `0xfffffffe`, naming the rule and
/// writing nothing, then takes the planned bump, and a replay from the launch reads alike.
#[tokio::test]
async fn a_bitcoin_preparation_off_the_house_wallet_shape_on_its_second_input_is_refused() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, W27_SENT_AT).await;
    w27_authorized(&mut writer, 2, "bump", &[W27_COIN, W27_OTHER_COIN])
        .await
        .expect("a bump of the send on both coins");
    let (bytes, _) = btc_tx(
        &[(W27_COIN, 0), (W27_OTHER_COIN, 0)],
        &[(PILOT_OWNER_BTC, 20_000), (BTC_HOUSE_MAINNET, 8_000)],
    );
    let control =
        bitcoin::consensus::deserialize::<bitcoin::Transaction>(&bytes).expect("the bump decodes");
    let signature = control.input[1]
        .witness
        .nth(0)
        .expect("a signature")
        .to_vec();
    let key = control.input[1].witness.nth(1).expect("a key").to_vec();
    let r_len = usize::from(signature[3]);
    let r = signature[4..4 + r_len].to_vec();
    let s = signature[6 + r_len..signature.len() - 1].to_vec();
    let records = writer.records().await.expect("records").len();
    for (what, tx, rule) in [
        (
            "input 1 alone signed SIGHASH_NONE",
            changed(&control, |tx| {
                tx.input[1].witness =
                    bitcoin::Witness::from_slice(&[der_signature(&r, &s, 0x02), key]);
            }),
            "every input's signature ends in sighash byte 0x01 (SIGHASH_ALL)",
        ),
        (
            "input 1 alone with sequence 0xfffffffe",
            changed(&control, |tx| {
                tx.input[1].sequence = bitcoin::Sequence(0xFFFF_FFFE);
            }),
            "every input of a Bitcoin preparation has sequence 0xfffffffd",
        ),
    ] {
        let refused = writer
            .prepared(w27_bump_of(&tx), pilot_now())
            .await
            .expect_err(what);
        assert!(
            refused.to_string().contains(rule),
            "the writer refuses {what} naming {rule}: {refused}"
        );
    }
    assert_eq!(
        writer.records().await.expect("records").len(),
        records,
        "a refused preparation writes nothing"
    );
    writer
        .prepared(w27_bump_of(&control), pilot_now())
        .await
        .expect("the planned bump");
    replays_alike(&w, writer).await;
}

/// The outpoints `coins` spend, each at output 0.
fn w27_outpoints(coins: &[&str]) -> fbx_journal::InputsOrNonce {
    fbx_journal::InputsOrNonce::Outpoints(
        coins
            .iter()
            .map(|coin| fbx_journal::Outpoint {
                txid: (*coin).to_owned(),
                vout: 0,
            })
            .collect(),
    )
}

/// Writes an `attempt_authorized` of withdrawal 27: a `send` or `bump` pays the owner wallet its
/// 20,000 sat, a `cancel` pays the BTC house nothing.
async fn w27_authorized(
    writer: &mut Writer,
    attempt: u64,
    kind: &str,
    coins: &[&str],
) -> Result<(Position, u64), WriterError> {
    let (amount, destination) = if kind == "cancel" {
        ("0", BTC_HOUSE_MAINNET)
    } else {
        ("20000", PILOT_OWNER_BTC)
    };
    writer
        .authorize(
            PilotKind::AttemptAuthorized {
                amount: amount.to_owned(),
                attempt,
                destination: destination.to_owned(),
                fence: 2,
                id: W27,
                inputs_or_nonce: w27_outpoints(coins),
                kind: kind.to_owned(),
            },
            pilot_now(),
        )
        .await
}

/// A prepared attempt of withdrawal 27: its event and its txid.
struct W27Prepared {
    event: CustodyEvent,
    txid: [u8; 32],
    fee: u128,
}

/// The `withdrawal_prepared` of withdrawal 27's `attempt`: a `bump` spends both coins and pays
/// the owner wallet 20,000 sat with 8,000 sat of change to the house, a `cancel` spends the
/// send's coin and pays the house `cancel_value`.
fn w27_preparation(attempt: u64, kind: AttemptKind, cancel_value: u64) -> W27Prepared {
    let (tx, txid, change, fee) = match kind {
        AttemptKind::Cancel if cancel_value == 0 => {
            (unhex(W27_CANCEL_TX), txid32(W27_CANCEL_TXID), None, 2_000)
        }
        AttemptKind::Cancel => {
            let (tx, txid) = btc_tx(&[(W27_COIN, 0)], &[(BTC_HOUSE_MAINNET, cancel_value)]);
            (tx, txid, None, u128::from(30_000 - cancel_value))
        }
        AttemptKind::Send | AttemptKind::Bump => {
            let (tx, txid) = btc_tx(
                &[(W27_COIN, 0), (W27_OTHER_COIN, 0)],
                &[(PILOT_OWNER_BTC, 20_000), (BTC_HOUSE_MAINNET, 8_000)],
            );
            (tx, txid, Some(1), 2_000)
        }
    };
    W27Prepared {
        event: CustodyEvent::Pilot(Box::new(PilotEvent::Prepared {
            base: Box::new(CustodyEvent::WithdrawalPrepared {
                id: W27,
                attempt,
                kind,
                change,
                expiry: None,
                network_fee: fee,
                tx,
                txid,
            }),
            fence: 2,
        })),
        txid,
        fee,
    }
}

/// Withdrawal 27 with its send in flight and a bump of it on a wider outpoint set, authorized
/// and, with `prepared`, prepared; then a failure naming both, spent by a stranger, makes it
/// ambiguous. Returns the bump's preparation.
async fn w27_ambiguous_with_bump(writer: &mut Writer, prepared: bool) -> W27Prepared {
    w27_authorized(writer, 2, "bump", &[W27_COIN, W27_OTHER_COIN])
        .await
        .expect("a bump of the send on a wider outpoint set");
    let bump = w27_preparation(2, AttemptKind::Bump, 0);
    if prepared {
        writer
            .prepared(bump.event.clone(), pilot_now())
            .await
            .expect("the bump's signed bytes");
    }
    let stranger = |attempt| ProofAttempt {
        attempt,
        spenders: vec![Spender {
            block: block(870_008),
            txid: STRANGER_SPEND,
        }],
    };
    w27_ambiguous(writer, vec![stranger(1), stranger(2)], 0).await;
    bump
}

/// Writes withdrawal 27's cancel as `attempt`, authorized and prepared, and asserts the
/// withdrawal stays ambiguous after each.
async fn w27_cancel_from_ambiguous(
    writer: &mut Writer,
    attempt: u64,
    cancel_value: u64,
) -> W27Prepared {
    w27_authorized(writer, attempt, "cancel", &[W27_COIN])
        .await
        .expect("a cancel of an ambiguous withdrawal");
    assert_eq!(
        w27_books(writer).0,
        WithdrawalState::Ambiguous,
        "the cancel's authorization moves nothing"
    );
    let cancel = w27_preparation(attempt, AttemptKind::Cancel, cancel_value);
    writer
        .prepared(cancel.event.clone(), pilot_now())
        .await
        .expect("the cancel's signed bytes");
    assert_eq!(
        w27_books(writer).0,
        WithdrawalState::Ambiguous,
        "the cancel's preparation leaves it ambiguous, not sending"
    );
    cancel
}

/// A proof that every attempt in `attempts` is dead, spent by `spender`.
fn w27_proof_of(attempts: &[u64], spender: [u8; 32]) -> Vec<ProofAttempt> {
    attempts
        .iter()
        .map(|attempt| ProofAttempt {
            attempt: *attempt,
            spenders: vec![Spender {
                block: block(870_011),
                txid: spender,
            }],
        })
        .collect()
}

/// Plan 1zzc T3: an ambiguous Bitcoin withdrawal whose send and bump spend different outpoint
/// sets ends by its own cancel, which shares an outpoint with each. The cancel is authorized and
/// prepared from `ambiguous`, which stays; a bump or send is not authorized; the failure naming
/// the cancel under both entries returns the hold once and books the cancel's fee once, and a
/// repeat writes nothing.
#[tokio::test]
async fn an_ambiguous_bitcoin_withdrawal_ends_by_its_own_final_cancel_once() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, W27_SENT_AT).await;
    w27_ambiguous_with_bump(&mut writer, true).await;
    let cancel = w27_cancel_from_ambiguous(&mut writer, 3, 0).await;
    for kind in ["bump", "send"] {
        refused(
            &format!("a {kind} authorized from ambiguous"),
            w27_authorized(&mut writer, 4, kind, &[W27_COIN]).await,
        );
    }
    let (_, funds, _, owed) = w27_books(&mut writer);
    let proof = w27_proof_of(&[1, 2], cancel.txid);
    let failure = writer
        .failed(W27, proof.clone(), cancel.fee, pilot_now())
        .await
        .expect("the failure naming our own final cancel relates");
    let released = Funds {
        btc_available: funds.btc_available + 20_000,
        ..funds
    };
    let ended = (WithdrawalState::Failed, released, 0, owed - 2_000);
    assert_eq!(
        w27_books(&mut writer),
        ended,
        "the hold returns once and the house pays the cancel's fee once"
    );
    let count = writer.records().await.expect("records").len();
    assert_eq!(
        writer
            .failed(W27, proof, cancel.fee, pilot_now())
            .await
            .expect("a repeat"),
        failure
    );
    assert_eq!(writer.records().await.expect("records").len(), count);
    assert_eq!(w27_books(&mut writer), ended, "a repeat moves nothing");
    replays_alike(&w, writer).await;
}

/// Plan 1zzc T4: a second cancel replaces the first at the same outpoint; the failure names the
/// second, so only its fee is booked.
#[tokio::test]
async fn a_replaced_cancel_still_ends_it_once() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, W27_SENT_AT).await;
    w27_ambiguous(&mut writer, w27_proof(STRANGER_SPEND), 0).await;
    w27_cancel_from_ambiguous(&mut writer, 2, 0).await;
    let second = w27_cancel_from_ambiguous(&mut writer, 3, 27_000).await;
    assert_eq!(second.fee, 3_000);
    let (_, funds, _, owed) = w27_books(&mut writer);
    writer
        .failed(W27, w27_proof_of(&[1], second.txid), 3_000, pilot_now())
        .await
        .expect("the failure naming the replacing cancel");
    assert_eq!(
        w27_books(&mut writer),
        (
            WithdrawalState::Failed,
            Funds {
                btc_available: funds.btc_available + 20_000,
                ..funds
            },
            0,
            owed - 3_000
        ),
        "the hold returns once and only the replacing cancel's fee is booked"
    );
    replays_alike(&w, writer).await;
}

/// Plan 1zzc T5: a late send that beats the cancel is broadcast and completes, so the payment is
/// booked once, and a failure naming the cancel is then refused.
#[tokio::test]
async fn a_late_send_that_beats_the_cancel_pays_once_and_never_refunds() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, W27_SENT_AT).await;
    w27_ambiguous(&mut writer, w27_proof(STRANGER_SPEND), 0).await;
    let cancel = w27_cancel_from_ambiguous(&mut writer, 2, 0).await;
    writer
        .broadcast(W27, 1, BroadcastResult::Broadcast, None, pilot_now())
        .await
        .expect("the late send's broadcast");
    let (_, funds, _, owed) = w27_books(&mut writer);
    writer
        .completed(
            W27,
            Landing {
                attempt: 1,
                txid: txid32(W27_SEND_TXID),
                block: block(870_012),
                network_fee: 1_410,
            },
            pilot_now(),
        )
        .await
        .expect("the send won the race and is final");
    let paid = (WithdrawalState::Completed, funds, 0, owed - 21_410);
    assert_eq!(w27_books(&mut writer), paid, "the payment is booked once");
    refused(
        "a failure naming the cancel after the send completed",
        writer
            .failed(
                W27,
                w27_proof_of(&[1], cancel.txid),
                cancel.fee,
                pilot_now(),
            )
            .await,
    );
    assert_eq!(w27_books(&mut writer), paid, "nothing is refunded");
    replays_alike(&w, writer).await;
}

/// Plan 1zzc T6: on a paused rail the cancel of an ambiguous withdrawal is authorized, prepared
/// and broadcast, but a first broadcast of its never-broadcast bump is refused.
#[tokio::test]
async fn a_paused_rail_takes_the_cancel_but_not_a_first_send_broadcast() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, W27_SENT_AT).await;
    w27_ambiguous_with_bump(&mut writer, true).await;
    writer
        .rail_pause("BTC/bitcoin", "uncertain_send", 0x5402, pilot_now())
        .await
        .expect("the custody service pauses the rail");
    w27_cancel_from_ambiguous(&mut writer, 3, 0).await;
    writer
        .broadcast(W27, 3, BroadcastResult::Broadcast, None, pilot_now())
        .await
        .expect("the cancel's broadcast on a paused rail");
    refused(
        "a first broadcast of the bump on a paused rail",
        writer
            .broadcast(W27, 2, BroadcastResult::Broadcast, None, pilot_now())
            .await,
    );
    assert_eq!(w27_books(&mut writer).0, WithdrawalState::Ambiguous);
    replays_alike(&w, writer).await;
}

/// Plan 1zzc T9: the signature of an authorized but never prepared bump was mined; its recovery
/// preparation is taken from `ambiguous` with its final completion, on an open rail and well
/// inside the bump's age, and books the payment once. Alone, the preparation is refused.
#[tokio::test]
async fn a_mined_unprepared_send_completes_from_ambiguous_by_its_recovery_preparation() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, W27_SENT_AT).await;
    let bump = w27_ambiguous_with_bump(&mut writer, false).await;
    let count = writer.records().await.expect("records").len();
    let alone = writer.prepared(bump.event.clone(), pilot_now()).await;
    let e = alone.expect_err("a recovery preparation alone");
    assert!(
        e.is_refused() && e.to_string().contains("only with its final completion"),
        "{e:?}"
    );
    assert_eq!(writer.records().await.expect("records").len(), count);
    let (_, funds, _, owed) = w27_books(&mut writer);
    writer
        .recovery_prepared(
            bump.event,
            Landing {
                attempt: 2,
                txid: bump.txid,
                block: block(870_013),
                network_fee: bump.fee,
            },
            pilot_now(),
        )
        .await
        .expect("the mined bump's preparation and its final completion");
    assert_eq!(
        w27_books(&mut writer),
        (WithdrawalState::Completed, funds, 0, owed - 22_000),
        "the payment is booked once and the house pays the bump's fee"
    );
    replays_alike(&w, writer).await;
}

/// Plan 1zr S6, "Custody outcomes on uncertain attempts": custody may report that a prepared
/// transaction confirmed, so an ambiguous withdrawal completes on its own prepared txid on a
/// paused rail, and the pause stays; another txid and a reopening are refused.
#[tokio::test]
async fn an_ambiguous_bitcoin_withdrawal_completes_on_its_prepared_txid_while_paused() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, W27_SENT_AT).await;
    w27_ambiguous(&mut writer, w27_proof(STRANGER_SPEND), 0).await;
    writer
        .rail_pause("BTC/bitcoin", "uncertain_send", 0x5401, pilot_now())
        .await
        .expect("the custody service pauses the rail");
    let (_, funds, _, owed) = w27_books(&mut writer);
    let landing = |txid: [u8; 32]| Landing {
        attempt: 1,
        txid,
        block: Block {
            hash: [0x33; 32],
            height: 870_010,
        },
        network_fee: 1_410,
    };
    let refused = writer
        .completed(W27, landing(STRANGER_SPEND), pilot_now())
        .await;
    assert!(
        refused.as_ref().is_err_and(WriterError::is_refused),
        "a completion names its attempt's own txid: {refused:?}"
    );
    let reopened = writer.reopened(W27, 1, 1, pilot_now()).await;
    assert!(
        reopened.as_ref().is_err_and(WriterError::is_refused),
        "no reopening from ambiguous: {reopened:?}"
    );
    writer
        .completed(W27, landing(txid32(W27_SEND_TXID)), pilot_now())
        .await
        .expect("the prepared send's confirmation completes it");
    assert_eq!(
        w27_books(&mut writer),
        (WithdrawalState::Completed, funds, 0, owed - 21_410),
        "the hold leaves as paid and the house pays the send's fee"
    );
    assert_eq!(
        writer
            .rail_state("BTC/bitcoin")
            .paused
            .iter()
            .map(|(cause, _)| cause.as_str())
            .collect::<Vec<_>>(),
        ["uncertain_send"],
        "a completion lifts no pause"
    );
    replays_alike(&w, writer).await;
}

#[tokio::test]
async fn an_ambiguous_withdrawal_resolved_paid_by_both_operators_completes() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, W27_SENT_AT).await;
    w27_ambiguous(&mut writer, w27_proof(STRANGER_SPEND), 0).await;
    let (_, funds, _, owed) = w27_books(&mut writer);
    w27_resolved(&mut writer, "paid", 1, &operators(), &"3".repeat(32))
        .await
        .expect("both operators found the send final");
    assert_eq!(
        w27_books(&mut writer),
        (WithdrawalState::Completed, funds, 0, owed - 21_410),
        "the hold leaves as paid and the house pays the send's fee"
    );
    replays_alike(&w, writer).await;
}

#[tokio::test]
async fn an_ambiguous_report_with_a_fee_resolved_not_paid_is_refused_and_books_no_fee() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, W27_SENT_AT).await;
    w27_ambiguous(&mut writer, w27_proof(txid32(W27_SEND_TXID)), 1_410).await;
    let books = w27_books(&mut writer);
    let count = writer.records().await.expect("records").len();
    refused_not_paid(
        "both operators' not_paid of a report with a fee",
        w27_resolved(&mut writer, "not_paid", 1, &operators(), &"4".repeat(32)).await,
    );
    let records = writer.records().await.expect("records");
    assert_eq!(
        new_records(&records, count).len(),
        0,
        "no resolution, no balance and no house block"
    );
    assert_eq!(
        w27_books(&mut writer),
        books,
        "the hold stays and the report's fee is not booked"
    );
    let cancel = w27_cancel_from_ambiguous(&mut writer, 2, 0).await;
    let (_, funds, held, owed) = books;
    writer
        .failed(
            W27,
            w27_proof_of(&[1], cancel.txid),
            cancel.fee,
            pilot_now(),
        )
        .await
        .expect("the hold returns by our own final cancel instead");
    assert_eq!(
        w27_books(&mut writer),
        (
            WithdrawalState::Failed,
            Funds {
                btc_available: funds.btc_available + held,
                ..funds
            },
            0,
            owed - 2_000
        ),
        "the cancel's fee is booked once, the ambiguous report's never"
    );
    replays_alike(&w, writer).await;
}

/// Ten minutes after [`PILOT_NOW`]: later than every record of the mainnet journal and every
/// record a test writes at [`pilot_now`].
fn pilot_later() -> UtcMicros {
    UtcMicros::new(PILOT_NOW + 10 * 60 * 1_000_000)
}

/// Withdrawal 27's first preparation, as the fixture journals it.
fn w27_first_preparation() -> (CustodyEvent, Position) {
    let records = mainnet_journal();
    let Body::Custody(preparation) = records[29].body.clone() else {
        panic!("the fixture's preparation");
    };
    (preparation, records[29].position)
}

/// Asserts a full replay from the launch of `w`'s journal reaches every snapshot record the
/// writer wrote in it, and reads all `count` records.
async fn replays_every_snapshot_from_the_launch(w: &World, count: usize) {
    let mut reader = JournalDb::connect_read_only(&w.writer_url)
        .await
        .expect("a read-only session");
    let replayed = fbx_server::replay_from_launch(&mut reader)
        .await
        .expect("a full replay from the launch reaches the snapshot the writer wrote");
    assert_eq!(
        replayed.records,
        u64::try_from(count).expect("a count"),
        "{replayed:?}"
    );
}

/// Issue #495: a repeated preparation writes nothing and moves nothing, so a snapshot after it
/// names a state a full replay from the launch reaches.
#[tokio::test]
async fn a_repeated_preparation_then_a_snapshot_replays_from_the_launch() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, W27_SENT_AT).await;
    let (preparation, first) = w27_first_preparation();
    let count = writer.records().await.expect("records").len();
    assert_eq!(
        writer
            .prepared(preparation, pilot_later())
            .await
            .expect("a repeat of the journaled preparation"),
        first,
        "the repeat answers the first record"
    );
    assert_eq!(
        writer.records().await.expect("records").len(),
        count,
        "the repeat writes nothing"
    );
    writer
        .snapshot(pilot_later())
        .await
        .expect("a snapshot after the repeat");
    let count = writer.records().await.expect("records").len();
    writer.release().await.expect("a clean stop");
    replays_every_snapshot_from_the_launch(&w, count).await;
}

/// Issue #495: a preparation refused after the writer read its own clock writes nothing and
/// moves nothing, so a snapshot after it names a state a full replay from the launch reaches.
#[tokio::test]
async fn a_refused_preparation_then_a_snapshot_replays_from_the_launch() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, W27_SENT_AT).await;
    let count = writer.records().await.expect("records").len();
    refused_because(
        "a bump with no authorization",
        writer
            .prepared(
                w27_preparation(2, AttemptKind::Bump, 0).event,
                pilot_later(),
            )
            .await,
        "an attempt that is not one past the withdrawal's last",
    );
    assert_eq!(
        writer.records().await.expect("records").len(),
        count,
        "the refusal writes nothing"
    );
    writer
        .snapshot(pilot_later())
        .await
        .expect("a snapshot after the refusal");
    let count = writer.records().await.expect("records").len();
    writer.release().await.expect("a clean stop");
    replays_every_snapshot_from_the_launch(&w, count).await;
}

/// Asserts `result` is a refusal whose reason names `why`.
fn refused_because<T: std::fmt::Debug>(name: &str, result: Result<T, WriterError>, why: &str) {
    let e = result.expect_err(name);
    assert!(
        e.is_refused() && e.to_string().contains(why),
        "{name}: {e:?}"
    );
}

/// Writes a snapshot right after a refusal, so a state the refusal moved would be in it.
async fn snapshot_after_the_refusal(writer: &mut Writer) {
    writer
        .snapshot(pilot_later())
        .await
        .expect("a snapshot right after the refusal");
}

/// Withdrawal 27's first preparation with a network fee other than the journaled one.
fn w27_first_preparation_with_other_terms() -> CustodyEvent {
    let (preparation, _) = w27_first_preparation();
    let CustodyEvent::Pilot(pilot) = preparation else {
        panic!("a pilot-rules preparation");
    };
    let PilotEvent::Prepared { base, fence } = *pilot else {
        panic!("a pilot-rules preparation");
    };
    let CustodyEvent::WithdrawalPrepared {
        id,
        attempt,
        kind,
        change,
        expiry,
        network_fee,
        tx,
        txid,
    } = *base
    else {
        panic!("a withdrawal_prepared");
    };
    CustodyEvent::Pilot(Box::new(PilotEvent::Prepared {
        base: Box::new(CustodyEvent::WithdrawalPrepared {
            id,
            attempt,
            kind,
            change,
            expiry,
            network_fee: network_fee + 1,
            tx,
            txid,
        }),
        fence,
    }))
}

/// Issue #495 review: a repeat of a journaled preparation with other terms is refused by the
/// repeat's own check, after the writer read its clock, and moves nothing.
#[tokio::test]
async fn a_repeat_with_other_terms_is_refused_and_moves_nothing() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, W27_SENT_AT).await;
    let count = writer.records().await.expect("records").len();
    refused_because(
        "a repeat of attempt 1 with another fee",
        writer
            .prepared(w27_first_preparation_with_other_terms(), pilot_later())
            .await,
        "a repeat preparation with different terms",
    );
    assert_eq!(writer.records().await.expect("records").len(), count);
    snapshot_after_the_refusal(&mut writer).await;
    let count = writer.records().await.expect("records").len();
    writer.release().await.expect("a clean stop");
    replays_every_snapshot_from_the_launch(&w, count).await;
}

/// Issue #495 review: a preparation the state machine takes but whose kind is not its
/// authorization's is refused by the preparation's event check and moves nothing.
#[tokio::test]
async fn a_preparation_of_another_kind_than_its_authorization_is_refused_and_moves_nothing() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, W27_SENT_AT).await;
    w27_authorized(&mut writer, 2, "bump", &[W27_COIN, W27_OTHER_COIN])
        .await
        .expect("a bump of the send, authorized and not prepared");
    let count = writer.records().await.expect("records").len();
    refused_because(
        "a cancel prepared under a bump's authorization",
        writer
            .prepared(
                w27_preparation(2, AttemptKind::Cancel, 0).event,
                pilot_later(),
            )
            .await,
        "authorization kind differs",
    );
    assert_eq!(writer.records().await.expect("records").len(), count);
    snapshot_after_the_refusal(&mut writer).await;
    let count = writer.records().await.expect("records").len();
    writer.release().await.expect("a clean stop");
    replays_every_snapshot_from_the_launch(&w, count).await;
}

/// Issue #495 review: a recovery preparation whose final completion names another txid is
/// refused by the completion's check and moves nothing; the right completion is then taken.
#[tokio::test]
async fn a_recovery_preparation_refused_by_its_completion_check_moves_nothing() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, W27_SENT_AT).await;
    let bump = w27_ambiguous_with_bump(&mut writer, false).await;
    let count = writer.records().await.expect("records").len();
    refused_because(
        "a recovery completion of another txid",
        writer
            .recovery_prepared(
                bump.event.clone(),
                Landing {
                    attempt: 2,
                    txid: [0x11; 32],
                    block: block(870_013),
                    network_fee: bump.fee,
                },
                pilot_later(),
            )
            .await,
        "a txid other than the attempt's",
    );
    assert_eq!(writer.records().await.expect("records").len(), count);
    snapshot_after_the_refusal(&mut writer).await;
    w27_recovered(&mut writer, &bump).await;
    let count = writer.records().await.expect("records").len();
    writer.release().await.expect("a clean stop");
    replays_every_snapshot_from_the_launch(&w, count).await;
}

/// Writes withdrawal 27's recovery preparation of `bump` with its final completion, and a
/// snapshot after it.
async fn w27_recovered(writer: &mut Writer, bump: &W27Prepared) {
    writer
        .recovery_prepared(
            bump.event.clone(),
            Landing {
                attempt: 2,
                txid: bump.txid,
                block: block(870_013),
                network_fee: bump.fee,
            },
            pilot_later(),
        )
        .await
        .expect("the mined bump's preparation and its final completion");
    assert_eq!(w27_books(writer).0, WithdrawalState::Completed);
    writer
        .snapshot(pilot_later())
        .await
        .expect("a snapshot after the recovery");
}

/// Issue #495 review: a recovery preparation whose final completion names a block height no
/// record can carry (above 2^53 - 1) is refused before anything is written or taken, the writer
/// keeps running, and the right completion is then taken; every snapshot is reached by replay.
#[tokio::test]
async fn a_recovery_completion_no_record_can_carry_is_refused_and_moves_nothing() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, W27_SENT_AT).await;
    let bump = w27_ambiguous_with_bump(&mut writer, false).await;
    let count = writer.records().await.expect("records").len();
    let reads = w27_reads(&writer);
    refused_because(
        "a recovery completion at a height past 2^53 - 1",
        writer
            .recovery_prepared(
                bump.event.clone(),
                Landing {
                    attempt: 2,
                    txid: bump.txid,
                    block: block(1 << 53),
                    network_fee: bump.fee,
                },
                pilot_later(),
            )
            .await,
        "a number a JSON reader may not read exactly",
    );
    assert!(
        !writer.is_stopped(),
        "a clean refusal keeps the writer running"
    );
    assert_eq!(writer.records().await.expect("records").len(), count);
    assert_eq!(w27_reads(&writer), reads, "the refusal moves nothing");
    snapshot_after_the_refusal(&mut writer).await;
    w27_recovered(&mut writer, &bump).await;
    let count = writer.records().await.expect("records").len();
    writer.release().await.expect("a clean stop");
    replays_every_snapshot_from_the_launch(&w, count).await;
}

/// Issue #495, sequence A: withdrawal 27's send is in flight and a bump of it is authorized but
/// not prepared; custody repeats the send's preparation later and the same pass completes the
/// withdrawal. The snapshot after it is reached by a full replay from the launch, and by a
/// restore of the older snapshot, written before the repeat, and its tail.
#[tokio::test]
async fn a_repeat_beside_an_unprepared_bump_replays_from_the_launch_and_an_older_snapshot() {
    let w = world().await;
    let other = world().await;
    let records = mainnet_journal();
    let mut writer = mainnet_writer(&w, W27_SENT_AT).await;
    w27_authorized(&mut writer, 2, "bump", &[W27_COIN, W27_OTHER_COIN])
        .await
        .expect("a bump of the send, authorized and not prepared");
    let older = writer
        .snapshot(pilot_now())
        .await
        .expect("the older snapshot, of the unprepared bump");
    let (preparation, first) = w27_first_preparation();
    assert_eq!(
        writer
            .prepared(preparation, pilot_later())
            .await
            .expect("custody repeats the send's preparation"),
        first,
        "the repeat answers the first record"
    );
    writer
        .completed(W27, landing_of(&records[32]), pilot_later())
        .await
        .expect("the same pass completes the send");
    let newer = writer
        .snapshot(pilot_later())
        .await
        .expect("the newer snapshot, after the completion");
    let reads = w27_reads(&writer);
    let count = writer.records().await.expect("records").len();
    writer.release().await.expect("a clean stop");
    replays_every_snapshot_from_the_launch(&w, count).await;
    older_kept_newer_damaged(&w, &other, older, newer).await;
    let db = JournalDb::connect(&w.writer_url, "standby", LEASE)
        .await
        .expect("the lease is free");
    let restarted = Writer::start(
        db,
        other.store.clone(),
        records[0].position.generation(),
        pilot_later(),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("the older snapshot and its tail reach the newer snapshot record");
    assert_eq!(
        restarted.restored_from(),
        Some(older),
        "the start restores the older snapshot"
    );
    assert_eq!(
        w27_reads(&restarted),
        reads,
        "the restored writer reads as the one that wrote the journal"
    );
}

#[tokio::test]
async fn the_writer_launches_no_pilot_rules_journal() {
    let rehearsal: serde_json::Value = serde_json::from_str(include_str!(
        "../../fbx-journal/tests/record_lines_pilot_eth.json"
    ))
    .expect("the pilot-eth vectors");
    let rehearsal_launch = Record::parse_line(
        rehearsal["journals"][1]["lines"][0]["line"]
            .as_str()
            .expect("line"),
    )
    .expect("the rehearsal launch");
    for (what, launch) in [
        ("a mainnet journal", mainnet_journal().remove(0)),
        ("a rehearsal journal", rehearsal_launch),
    ] {
        let Body::Launch {
            custody: Some(terms),
            ..
        } = &launch.body
        else {
            panic!("{what} launches with terms")
        };
        let w = world().await;
        let db = JournalDb::connect(&w.writer_url, "pilot", LEASE)
            .await
            .expect("the lease is free");
        let Err(refused) = Writer::start_format_2(
            db,
            w.store.clone(),
            launch.position.generation(),
            launch.time,
            TEST_CLOCK_ERROR_NS,
            terms.clone(),
        )
        .await
        else {
            panic!("{what} launched")
        };
        assert!(
            refused.is_refused()
                && refused.to_string().contains(
                    "a pilot-rules journal cannot launch until gate G5, the mainnet launch path"
                ),
            "{what}: {refused}"
        );
    }
}

/// Plan 1zs slice 15 part 3, merge A2 (row 44), and plan 1zr S6 row 11: the launch refusal names
/// gate G5 alone, since slice 15 snapshots each authorization's `time` and `time_high` and S6
/// does not lift it.
#[tokio::test]
async fn a_pilot_rules_launch_waits_only_for_gate_g5() {
    let rehearsal: serde_json::Value = serde_json::from_str(include_str!(
        "../../fbx-journal/tests/record_lines_pilot_eth.json"
    ))
    .expect("the pilot-eth vectors");
    let rehearsal_launch = Record::parse_line(
        rehearsal["journals"][1]["lines"][0]["line"]
            .as_str()
            .expect("line"),
    )
    .expect("the rehearsal launch");
    for (what, launch) in [
        ("a mainnet journal", mainnet_journal().remove(0)),
        ("a rehearsal journal", rehearsal_launch),
    ] {
        let Body::Launch {
            custody: Some(terms),
            ..
        } = &launch.body
        else {
            panic!("{what} launches with terms")
        };
        let w = world().await;
        let db = JournalDb::connect(&w.writer_url, "pilot", LEASE)
            .await
            .expect("the lease is free");
        let Err(refused) = Writer::start_format_2(
            db,
            w.store.clone(),
            launch.position.generation(),
            launch.time,
            TEST_CLOCK_ERROR_NS,
            terms.clone(),
        )
        .await
        else {
            panic!("{what} launched")
        };
        assert!(
            refused.is_refused()
                && refused.to_string().contains(
                    "a pilot-rules journal cannot launch until gate G5, the mainnet launch path"
                )
                && !refused.to_string().contains("slice 15"),
            "{what}: {refused}"
        );
    }
}

const MONEY_TETHER: &str = "0xdac17f958d2ee523a2206206994597c13d831ec7";

fn money_launch_file() -> serde_json::Value {
    let keys: Vec<String> = operators()
        .iter()
        .map(|k| operator_key(k).to_string())
        .collect();
    serde_json::json!({
        "limits": {
            "BTC": {"ceiling": "2100000000000000", "day": "50000", "deposit_day": "50000", "exchange_day": "50000", "net": "50000"},
            "ETH": {"ceiling": "1000000000000000000000000000", "day": null, "deposit_day": null, "exchange_day": null, "net": null},
            "TRX": {"ceiling": "1000000000000000000", "day": null, "deposit_day": null, "exchange_day": null, "net": null},
            "USDT": {"ceiling": "1000000000000000000", "day": "20000000", "deposit_day": "20000000", "exchange_day": "20000000", "net": "20000000"},
        },
        "markets": {"BTC-USDT": {"max_lots": 10000, "max_open": 200, "max_price": 10_000_000_000_u64, "max_value": "1000000000000", "min_price": 1}},
        "money_v0": {"accounts": 1, "signer": "manual"},
        "operators": keys,
        "rails": [
            {"minimum": "10000", "rail": "BTC/bitcoin", "token": null},
            {"minimum": "0", "rail": "ETH/ethereum", "token": null},
            {"minimum": "1000000", "rail": "USDT/ethereum", "token": MONEY_TETHER},
        ],
    })
}

fn money_launch_terms() -> Custody {
    Custody::from_launch_terms(money_launch_file().to_string().as_bytes())
        .expect("Money v0 launch terms")
}

#[test]
fn a_mainnet_launch_outside_the_money_profile_is_refused() {
    let money = money_launch_terms();
    fbx_server::pilot_launch_refusal(&money).expect("the Money v0 launch is taken");
    let records = mainnet_journal();
    let Body::Launch {
        custody: Some(terms),
        ..
    } = &records[0].body
    else {
        panic!("launch")
    };
    let refused = fbx_server::pilot_launch_refusal(terms).expect_err("the plan 1zs mainnet launch");
    assert!(
        refused.to_string().contains(fbx_server::PILOT_LAUNCH_LATER),
        "{refused}"
    );
}

#[test]
fn a_mainnet_launch_built_without_the_money_profile_is_refused() {
    let money = money_launch_terms();
    let [a, b] = operators();
    let direct = Custody::new(money.rails().to_vec(), [operator_key(&a), operator_key(&b)])
        .expect("the mainnet rails")
        .with_limits(*money.limits())
        .expect("the Money v0 limits");
    assert_eq!(direct.rails(), money.rails());
    assert_eq!(direct.limits(), money.limits());
    let refused = fbx_server::pilot_launch_refusal(&direct)
        .expect_err("a mainnet launch without the declared Money v0 profile is refused");
    assert!(
        refused.to_string().contains(fbx_server::PILOT_LAUNCH_LATER),
        "{refused}"
    );
}

#[tokio::test]
async fn a_decoded_mainnet_launch_cannot_authorize_a_money_launch() {
    let w = world().await;
    let money = money_launch_terms();
    let [a, b] = operators();
    let direct = Custody::new(money.rails().to_vec(), [operator_key(&a), operator_key(&b)])
        .expect("the mainnet rails")
        .with_limits(*money.limits())
        .expect("the Money v0 limits");
    let (_, launch) = Chain::launch_format_2(Generation::new(1), UtcMicros::new(T0), 2, direct)
        .expect("a mainnet launch record");
    let line = launch.to_line().expect("line");
    let parsed = Record::parse_line(&line).expect("the launch line parses");
    let Body::Launch {
        custody: Some(decoded),
        ..
    } = &parsed.body
    else {
        panic!("a format-2 launch")
    };
    assert!(
        decoded.is_money_v0(),
        "replay infers Money v0 from the launch record"
    );
    let refused = fbx_server::pilot_launch_refusal(decoded)
        .expect_err("a decoded record does not authorize a fresh mainnet launch");
    assert!(
        refused.to_string().contains(fbx_server::PILOT_LAUNCH_LATER),
        "{refused}"
    );
    let err = w
        .start_format_2_with("a", decoded.clone())
        .await
        .expect_err("the writer refuses the undeclared mainnet launch");
    assert!(
        err.is_refused() && err.to_string().contains(fbx_server::PILOT_LAUNCH_LATER),
        "{err}"
    );
}

#[tokio::test]
async fn a_narrowed_money_limit_cannot_be_widened_again() {
    let w = world().await;
    let terms = money_launch_terms();
    let mut writer = w
        .start_format_2_with("a", terms.clone())
        .await
        .expect("a Money v0 launch");
    let records = writer.records().await.expect("records");
    let launch = records[0].hash().expect("hash");
    let generation = records[0].position.generation();
    let limits = *terms.limits();
    let btc = limits.get(Asset::Btc);
    let btc_day = |day: u128| {
        limits.with(
            Asset::Btc,
            AssetLimits {
                day: Some(day),
                ..btc
            },
        )
    };
    writer
        .change_limits(
            mainnet_limits_signed_by(&operators(), &btc_day(20_000), 1, launch, generation),
            UtcMicros::new(T0 + 2_000),
        )
        .await
        .expect("lowering BTC day to 20,000 sat is taken");
    let refused = writer
        .change_limits(
            mainnet_limits_signed_by(&operators(), &limits, 2, launch, generation),
            UtcMicros::new(T0 + 4_000),
        )
        .await
        .expect_err("raising the narrowed BTC day back to 50,000 sat is refused");
    assert!(
        refused.to_string().contains("above the limits in force"),
        "{refused}"
    );
    let before = writer.records().await.expect("records");
    let usdt_day = limits.with(
        Asset::Usdt,
        AssetLimits {
            day: Some(999_999),
            ..limits.get(Asset::Usdt)
        },
    );
    for (what, below) in [
        ("BTC day 9,999 sat", btc_day(9_999)),
        (
            "USDT day 999,999 micro-USDT",
            usdt_day.with(Asset::Btc, btc_day(20_000).get(Asset::Btc)),
        ),
    ] {
        let refused = writer
            .change_limits(
                mainnet_limits_signed_by(&operators(), &below, 3, launch, generation),
                UtcMicros::new(T0 + 5_000),
            )
            .await
            .expect_err("a withdrawal cap below its rail's minimum is refused");
        assert!(
            refused.to_string().contains("below its rail's minimum"),
            "{what}: {refused}"
        );
    }
    assert_eq!(
        writer.records().await.expect("records"),
        before,
        "the refused changes write nothing"
    );
    writer
        .change_limits(
            mainnet_limits_signed_by(&operators(), &btc_day(10_000), 3, launch, generation),
            UtcMicros::new(T0 + 6_000),
        )
        .await
        .expect("a further lowering to the rail's minimum is still taken");
    writer.release().await.expect("a clean stop");
}

#[tokio::test]
async fn a_money_journal_launch_is_accepted_and_replays() {
    let w = world().await;
    let terms = money_launch_terms();
    let mut writer = w
        .start_format_2_with("a", terms.clone())
        .await
        .expect("a Money v0 launch");
    assert!(writer.mainnet());
    handle(&mut writer, Request::OpenAccount(A)).await;
    let refused = writer
        .handle(Request::Faucet(A, 0), UtcMicros::new(T0 + 1_000), REF)
        .await
        .expect_err("the faucet pays nothing on a Money v0 journal");
    assert_eq!(refused.reason(), Some(Reason::Mainnet), "{refused}");
    let records = writer.records().await.expect("records");
    let launch = &records[0];
    assert!(
        !launch.to_line().expect("line").contains("money_v0"),
        "the frozen launch record carries no profile key"
    );
    let Body::Launch {
        custody: Some(launched),
        ..
    } = &launch.body
    else {
        panic!("a format-2 launch")
    };
    assert_eq!(launched, &terms);
    let engine = writer.engine().clone();
    writer.release().await.expect("a clean stop");
    let again = w
        .start_format_2_with("b", terms)
        .await
        .expect("the Money v0 journal replays");
    assert_eq!(again.records().await.expect("records"), records);
    assert_eq!(again.engine(), &engine);
    assert!(again.mainnet());
}

#[tokio::test]
async fn a_money_journal_restart_replays_to_the_same_state() {
    let w = world().await;
    let terms = money_launch_terms();
    let mut writer = w
        .start_format_2_with("a", terms.clone())
        .await
        .expect("a Money v0 launch");
    handle(&mut writer, Request::OpenAccount(A)).await;
    let at = writer.snapshot(SNAP).await.expect("a Money v0 snapshot");
    let records = writer.records().await.expect("records");
    let engine = writer.engine().clone();
    let rails = format!("{:?}", writer.custody_rails());
    writer.release().await.expect("a clean stop");
    let mut restored = w
        .start_format_2_with("b", terms.clone())
        .await
        .expect("the Money v0 snapshot restores");
    assert_eq!(restored.restored_from(), Some(at));
    assert_eq!(restored.records().await.expect("records"), records);
    assert_eq!(restored.engine(), &engine);
    assert!(restored.mainnet());
    assert_eq!(format!("{:?}", restored.custody_rails()), rails);
    let launch = records[0].hash().expect("hash");
    let generation = records[0].position.generation();
    let fixture = *terms.limits();
    let over = fixture.with(
        Asset::Btc,
        AssetLimits {
            day: Some(50_001),
            ..fixture.get(Asset::Btc)
        },
    );
    let refused = restored
        .change_limits(
            mainnet_limits_signed_by(&operators(), &over, 1, launch, generation),
            UtcMicros::new(T0 + 3_000_000),
        )
        .await
        .expect_err("a limits_changed above the Money v0 cap is refused");
    assert!(
        refused.to_string().contains("cap is above its limit"),
        "{refused}"
    );
    restored.release().await.expect("a clean stop");
    let db = JournalDb::connect(&w.writer_url, "c", LEASE)
        .await
        .expect("the lease is free");
    let replayed = Writer::start_from_launch(
        db,
        w.store.clone(),
        G2,
        UtcMicros::new(T0 + 200_000_000),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("the Money v0 journal replays from its launch");
    assert_eq!(replayed.records().await.expect("records"), records);
    assert_eq!(replayed.engine(), &engine);
}

#[tokio::test]
async fn a_narrowed_money_journal_restores_with_its_caps_lowered() {
    let w = world().await;
    let terms = money_launch_terms();
    let mut writer = w
        .start_format_2_with("a", terms.clone())
        .await
        .expect("a Money v0 launch");
    let records = writer.records().await.expect("records");
    let launch = records[0].hash().expect("hash");
    let generation = records[0].position.generation();
    let limits = *terms.limits();
    let narrowed = limits.with(
        Asset::Btc,
        AssetLimits {
            day: Some(20_000),
            ..limits.get(Asset::Btc)
        },
    );
    writer
        .change_limits(
            mainnet_limits_signed_by(&operators(), &narrowed, 1, launch, generation),
            UtcMicros::new(T0 + 2_000),
        )
        .await
        .expect("lowering BTC day to 20,000 sat is taken");
    let at = writer.snapshot(SNAP).await.expect("a Money v0 snapshot");
    writer.release().await.expect("a clean stop");
    let mut restored = w
        .start_format_2_with("b", terms.clone())
        .await
        .expect("the narrowed Money v0 snapshot restores");
    assert_eq!(restored.restored_from(), Some(at));
    let refused = restored
        .change_limits(
            mainnet_limits_signed_by(&operators(), &limits, 2, launch, generation),
            UtcMicros::new(T0 + 3_000_000),
        )
        .await
        .expect_err("a restored Money v0 journal keeps its narrowed cap");
    assert!(
        refused.to_string().contains("above the limits in force"),
        "{refused}"
    );
    restored.release().await.expect("a clean stop");
    let db = JournalDb::connect(&w.writer_url, "c", LEASE)
        .await
        .expect("the lease is free");
    let mut replayed = Writer::start_from_launch(
        db,
        w.store.clone(),
        generation,
        UtcMicros::new(T0 + 200_000_000),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("the Money v0 journal replays from its launch");
    let refused = replayed
        .change_limits(
            mainnet_limits_signed_by(&operators(), &limits, 2, launch, generation),
            UtcMicros::new(T0 + 300_000_000),
        )
        .await
        .expect_err("a replayed Money v0 journal keeps its narrowed cap");
    assert!(
        refused.to_string().contains("above the limits in force"),
        "{refused}"
    );
}

#[tokio::test]
async fn a_narrowed_legacy_mainnet_journal_restores_as_a_pilot_journal() {
    let records = mainnet_journal();
    let Body::Launch {
        custody: Some(terms),
        ..
    } = &records[0].body
    else {
        panic!("launch")
    };
    let launch = records[0].hash().expect("hash");
    let generation = records[0].position.generation();
    let fixture = *terms.limits();
    let days = fixture
        .deposit_days()
        .expect("the mainnet journal's limits carry deposit_day");
    let narrowed = fixture
        .with(
            Asset::Btc,
            AssetLimits {
                day: Some(50_000),
                exchange_day: Some(50_000),
                net: Some(50_000),
                ..fixture.get(Asset::Btc)
            },
        )
        .with(
            Asset::Usdt,
            AssetLimits {
                day: Some(20_000_000),
                exchange_day: Some(20_000_000),
                net: Some(20_000_000),
                ..fixture.get(Asset::Usdt)
            },
        )
        .with_deposit_day([Some(50_000), days[1], days[2], Some(20_000_000)]);
    let w = world().await;
    let mut writer = launched_pilot(&w, &records).await;
    let now = pilot_now();
    writer
        .change_limits(
            mainnet_limits_signed_by(&operators(), &narrowed, 7, launch, generation),
            now,
        )
        .await
        .expect("the legacy pilot journal narrows below the Money v0 caps");
    let at = writer
        .snapshot(UtcMicros::new(now.get() + 1_000_000))
        .await
        .expect("a snapshot");
    writer.release().await.expect("a clean stop");
    let mut restored = w
        .start_format_2_with("b", signed_custody(deposit_rails()))
        .await
        .expect("the narrowed pilot snapshot restores");
    assert_eq!(restored.restored_from(), Some(at));
    let raised = narrowed.with(
        Asset::Btc,
        AssetLimits {
            day: Some(60_000),
            ..narrowed.get(Asset::Btc)
        },
    );
    restored
        .change_limits(
            mainnet_limits_signed_by(&operators(), &raised, 8, launch, generation),
            UtcMicros::new(now.get() + 2_000_000),
        )
        .await
        .expect("a restored pilot journal keeps its pilot cap bounds");
    restored.release().await.expect("a clean stop");
}

/// The pin of the writer's journal: its launch hash, its generation now and its two keys.
async fn tool_pin(writer: &mut Writer) -> fbx_operator::Pin {
    let mut operators = operators().map(|k| OperatorKey::from_bytes(k.verifying_key().to_bytes()));
    operators.sort();
    fbx_operator::Pin {
        launch_hash: writer.launch_hash().await.expect("the launch hash"),
        generation: writer.head().generation(),
        mainnet: true,
        operators,
    }
}

/// A record the operator tool drafts and adds the named operators' signatures to.
fn tool_event(
    pin: &fbx_operator::Pin,
    kind: &str,
    fields: &[(&str, &str)],
    nonce: u128,
    signers: &[usize],
) -> Result<CustodyEvent, fbx_operator::Error> {
    let fields: Vec<(String, String)> = fields
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    let mut request = fbx_operator::draft(kind, &fields, pin, nonce).expect("a draft");
    let message = fbx_operator::message(&request).expect("the message");
    let keys = operators();
    for n in signers {
        fbx_operator::add_signature(
            &mut request,
            operator_key(&keys[*n]),
            keys[*n].sign(&message).to_bytes(),
        )
        .expect("a signature");
    }
    fbx_operator::event(&request)
}

fn operator_reads(writer: &Writer) -> String {
    format!(
        "{:?}\n{:?}\n{:?}\n{}",
        ["BTC/bitcoin", "ETH/ethereum", "USDT/ethereum"].map(|r| writer.rail_state(r)),
        writer.watch("BTC/bitcoin"),
        writer.account_withdrawals(PILOT_A001),
        writer.owner_wallet_active(
            "USDT/ethereum",
            "0x000000000000000000000000000000000000dead",
            UtcMicros::new(PILOT_NOW + 26 * 3_600_000_000)
        )
    )
}

#[tokio::test]
async fn operator_records_the_tool_signs_are_taken_by_the_writer_and_a_replay_reads_the_same() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, mainnet_journal().len()).await;
    let pin = tool_pin(&mut writer).await;
    let now = pilot_now();
    for (nonce, (kind, fields, signers)) in (0x4000_u128..).zip([
        (
            "pilot_account_enrolled",
            vec![
                ("account", "0000000000000000000000000000a003"),
                ("seat", "maker"),
            ],
            vec![0, 1],
        ),
        (
            "owner_wallet_added",
            vec![
                ("rail", "USDT/ethereum"),
                ("address", "0x000000000000000000000000000000000000dead"),
                ("active_at", "2026-11-22T23:26:40.000000Z"),
                ("evidence", "0x84f23c5d9433d65103a59de235b469db2d42e681626e76b5dc3225f355aa32d24cf339eb4197f977642761fe84d961b9f011cc7d66d3d5c48491d5ab8c3f93d91b"),
            ],
            vec![0, 1],
        ),
        ("rail_paused", vec![("rail", "ETH/ethereum")], vec![0]),
    ]) {
        writer
            .pilot_inventory(
                tool_event(&pin, kind, &fields, nonce, &signers).expect("an event"),
                now,
            )
            .await
            .unwrap_or_else(|e| panic!("{kind}: {e}"));
    }
    assert!(
        !writer.rail_state("ETH/ethereum").paused.is_empty(),
        "one key paused it"
    );
    tool_event(
        &pin,
        "rail_resumed",
        &[("rail", "ETH/ethereum")],
        0x4010,
        &[1],
    )
    .expect_err("the journal's grammar takes no resume with one key");
    writer.archive().await.expect("the records are archived");
    recovery_genesis_audit(&w, &mut writer).await;
    writer
        .pilot_inventory(
            tool_event(
                &pin,
                "rail_resumed",
                &[("rail", "ETH/ethereum")],
                0x4011,
                &[0, 1],
            )
            .expect("an event"),
            now,
        )
        .await
        .expect("both keys resume");
    let mut other = pin.clone();
    other.generation = Generation::new(pin.generation.get() ^ 1);
    refused(
        "a record signed for another generation",
        writer
            .pilot_inventory(
                tool_event(
                    &other,
                    "rail_closing",
                    &[("rail", "ETH/ethereum")],
                    0x4012,
                    &[0, 1],
                )
                .expect("an event"),
                now,
            )
            .await,
    );
    let reads = operator_reads(&writer);
    writer.release().await.expect("a clean stop");
    let db = JournalDb::connect(&w.writer_url, "replay", LEASE)
        .await
        .expect("the lease is free");
    let replayed = Writer::start_from_launch(
        db,
        w.store.clone(),
        mainnet_journal()[0].position.generation(),
        pilot_now(),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a replay from the launch");
    assert_eq!(
        operator_reads(&replayed),
        reads,
        "a replay reaches the same state"
    );
}

#[tokio::test]
async fn an_ambiguous_withdrawal_resolved_not_paid_with_the_tool_s_record_is_refused_and_keeps_the_hold()
 {
    let w = world().await;
    let mut writer = mainnet_writer(&w, W27_SENT_AT).await;
    w27_ambiguous(&mut writer, w27_proof(STRANGER_SPEND), 0).await;
    let pin = tool_pin(&mut writer).await;
    let resolution = |signers: &[usize], nonce| {
        tool_event(
            &pin,
            "attempt_resolved",
            &[
                ("id", "27"),
                ("attempt", "1"),
                ("occurrence", "1"),
                ("outcome", "not_paid"),
                ("block.hash", &"ab".repeat(32)),
                ("block.height", "870009"),
                ("evidence", "both operators read the chain"),
            ],
            nonce,
            signers,
        )
    };
    resolution(&[0], 0x5001).expect_err("the journal's grammar takes no resolution with one key");
    let books = w27_books(&mut writer);
    refused_not_paid(
        "both operators' not_paid, as the tool signs it",
        writer
            .pilot_inventory(resolution(&[0, 1], 0x5002).expect("an event"), pilot_now())
            .await,
    );
    assert_eq!(w27_books(&mut writer), books, "the hold stays");
    assert_eq!(books.0, WithdrawalState::Ambiguous);
    replays_alike(&w, writer).await;
}

/// The pin of the fixture's journal at its record `PILOT_RESUMED`: its launch hash, that
/// record's generation and its two keys.
fn fixture_pin(fixture: &[Record]) -> fbx_operator::Pin {
    let mut operators = operators().map(|k| operator_key(&k));
    operators.sort();
    fbx_operator::Pin {
        launch_hash: fixture[0].hash().expect("the launch hash"),
        generation: fixture[PILOT_RESUMED - 1].position.generation(),
        mainnet: true,
        operators,
    }
}

/// A seat's `deposit_address` the operator tool drafts from `fields` and both operators sign.
fn tool_seat_body(pin: &fbx_operator::Pin, fields: &[(&str, &str)], nonce: u128) -> Body {
    let fields: Vec<(String, String)> = fields
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    let mut request =
        fbx_operator::draft("deposit_address", &fields, pin, nonce).expect("a seat address");
    let message = fbx_operator::message(&request).expect("the message");
    let keys = operators();
    for key in &keys {
        fbx_operator::add_signature(
            &mut request,
            operator_key(key),
            key.sign(&message).to_bytes(),
        )
        .expect("a signature");
    }
    Body::Custody(fbx_operator::event(&request).expect("an event"))
}

const A002_ETH: &str = "0x7a1f2b3c4d5e60718293a4b5c6d7e8f901234567";

#[tokio::test]
async fn a_seat_address_the_tool_signs_is_taken_on_replay_and_one_signed_for_another_seat_is_refused()
 {
    let fixture = mainnet_journal();
    let pin = fixture_pin(&fixture);
    let seat = |account: AccountId, rail: &str, address: &str, index: Option<&str>, nonce| {
        let account = format!("{:032x}", account.get());
        let mut fields = vec![
            ("account", account.as_str()),
            ("rail", rail),
            ("address", address),
        ];
        fields.extend(index.map(|i| ("index", i)));
        tool_seat_body(&pin, &fields, nonce)
    };
    let w = world().await;
    let mut writer = try_mainnet_writer_with(
        &w,
        &fixture[..PILOT_RESUMED],
        &[
            (
                Some(PILOT_A002),
                seat(PILOT_A002, "BTC/bitcoin", PILOT_A002_BTC, None, 0x7001),
            ),
            (
                Some(PILOT_A002),
                seat(PILOT_A002, "USDT/ethereum", A002_ETH, Some("2"), 0x7002),
            ),
        ],
    )
    .await
    .expect("the tool-signed seat addresses replay");
    for (rail, address) in [("BTC/bitcoin", PILOT_A002_BTC), ("USDT/ethereum", A002_ETH)] {
        assert_eq!(
            writer.request_address(PILOT_A002, rail).expect("an ask"),
            AddressAsk::Bound(address.to_owned()),
            "{rail}: the writer holds the address the tool signed"
        );
    }
    let other = world().await;
    let refused = try_mainnet_writer_with(
        &other,
        &fixture[..PILOT_RESUMED],
        &[(
            Some(PILOT_A002),
            seat(
                AccountId::new(0xa003),
                "BTC/bitcoin",
                PILOT_A002_BTC,
                None,
                0x7003,
            ),
        )],
    )
    .await;
    let Err(error) = refused else {
        panic!("signatures made for a003 bound an address to a002");
    };
    assert!(
        error
            .to_string()
            .contains("carries both operators' signatures"),
        "{error}"
    );
}

#[tokio::test]
async fn a_signed_record_right_after_a_generation_change_is_taken_alike_by_the_writer_a_replay_and_a_restore()
 {
    let w = world().await;
    let records = mainnet_journal();
    let mut db = JournalDb::connect(&w.writer_url, "fixture", LEASE)
        .await
        .expect("the lease is free");
    db.append(&records).await.expect("the mainnet journal");
    let parent = db.tail().await.expect("tail").expect("a tail");
    let g2 = Generation::new(0x7a2c_4f3b_0c9e_5a8f_1b2c_3d4e_5f60_7182);
    let (_, recovery) =
        Chain::recover(g2, parent, RecordFormat::Two, Vec::new(), pilot_now(), None)
            .expect("a recovery record");
    db.append(&[recovery]).await.expect("the recovery");
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    let db = JournalDb::connect(&w.writer_url, "second", LEASE)
        .await
        .expect("the lease is free");
    let mut writer = Writer::start_from_launch(
        db,
        w.store.clone(),
        records[0].position.generation(),
        pilot_now(),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a replay across the generation change");
    assert_eq!(
        writer.head().generation(),
        g2,
        "the head is in generation 2"
    );
    let covers = writer
        .snapshot(pilot_now())
        .await
        .expect("a snapshot after the recovery");
    let pin = tool_pin(&mut writer).await;
    assert_eq!(pin.generation, g2, "the operators sign for generation 2");
    for (nonce, (kind, fields, signers)) in (0x6000_u128..).zip([
        (
            "pilot_account_enrolled",
            vec![
                ("account", "0000000000000000000000000000a003"),
                ("seat", "maker"),
            ],
            vec![0, 1],
        ),
        (
            "owner_wallet_added",
            vec![
                ("rail", "USDT/ethereum"),
                ("address", "0x000000000000000000000000000000000000dead"),
                ("active_at", "2026-11-22T23:26:40.000000Z"),
                ("evidence", "0x84f23c5d9433d65103a59de235b469db2d42e681626e76b5dc3225f355aa32d24cf339eb4197f977642761fe84d961b9f011cc7d66d3d5c48491d5ab8c3f93d91b"),
            ],
            vec![0, 1],
        ),
        ("rail_paused", vec![("rail", "ETH/ethereum")], vec![0]),
    ]) {
        writer
            .pilot_inventory(
                tool_event(&pin, kind, &fields, nonce, &signers).expect("an event"),
                pilot_now(),
            )
            .await
            .unwrap_or_else(|e| panic!("the writer takes {kind} in generation 2: {e}"));
    }
    let reads = operator_reads(&writer);
    writer.release().await.expect("a clean stop");
    let db = JournalDb::connect(&w.writer_url, "replay", LEASE)
        .await
        .expect("the lease is free");
    let replayed = Writer::start_from_launch(
        db,
        w.store.clone(),
        records[0].position.generation(),
        pilot_now(),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a replay from the launch takes what the writer took");
    assert_eq!(
        operator_reads(&replayed),
        reads,
        "a full replay reads the same"
    );
    replayed.release().await.expect("a clean stop");
    let restored = w
        .start_format_2_with("restore", signed_custody(deposit_rails()))
        .await
        .expect("a restore from the snapshot and its tail takes what the writer took");
    assert_eq!(
        restored.restored_from(),
        Some(covers),
        "it used the snapshot"
    );
    assert_eq!(operator_reads(&restored), reads, "a restore reads the same");
}

async fn funded(writer: &mut Writer, accounts: &[AccountId]) {
    for account in accounts {
        handle(writer, Request::OpenAccount(*account)).await;
        handle(writer, Request::Faucet(*account, 0)).await;
    }
}

async fn try_handle(writer: &mut Writer, request: Request) -> Result<Reply, WriterError> {
    writer
        .handle(request, UtcMicros::new(T0 + 1_000), REF)
        .await
        .map(|handled| handled.answer.reply)
}

#[tokio::test]
async fn an_order_at_the_book_open_limit_is_refused_book_full_and_one_below_it_is_accepted() {
    let w = world().await;
    let mut writer = w.start("a").await;
    funded(&mut writer, &[A, B]).await;
    writer.set_book_open_max(book_max(3));
    let first = accepted(&mut writer, place(A, 1, Side::Buy, 9_900_001, 1)).await;
    accepted(&mut writer, place(A, 2, Side::Buy, 9_900_002, 1)).await;
    let third = try_handle(&mut writer, place(B, 1, Side::Buy, 9_900_003, 1))
        .await
        .expect("one below the limit takes an order");
    assert!(matches!(third, Reply::Accepted { .. }), "{third:?}");
    assert_eq!(writer.engine().open_count(), 3);
    let head = writer.head();
    let refused = try_handle(&mut writer, place(B, 2, Side::Buy, 9_900_004, 1))
        .await
        .expect_err("the book holds the most open orders it takes");
    assert!(refused.is_refused(), "{refused}");
    assert_eq!(refused.reason(), Some(Reason::BookFull), "{refused}");
    assert_eq!(writer.head(), head, "a refusal writes nothing");
    assert_eq!(writer.engine().open_count(), 3);
    assert_eq!(
        try_handle(&mut writer, place(A, 1, Side::Buy, 9_900_001, 1))
            .await
            .expect("a repeated client id answers the first answer at the limit"),
        Reply::Accepted { order: first }
    );
    let replaced = try_handle(
        &mut writer,
        Request::Modify {
            account: A,
            order: first,
            price: Price::new(9_900_010),
            lots: Lots::new(1),
            expected: Lots::new(1),
        },
    )
    .await
    .expect("a replacement swaps one order for one");
    let Reply::Replaced { new, .. } = replaced else {
        panic!("a replacement at the limit: {replaced:?}")
    };
    handle(
        &mut writer,
        Request::Cancel {
            account: A,
            order: new,
        },
    )
    .await;
    assert_eq!(writer.engine().open_count(), 2);
    let retried = try_handle(&mut writer, place(B, 2, Side::Buy, 9_900_004, 1))
        .await
        .expect("a refused order was not remembered, so its client id may be sent again");
    assert!(matches!(retried, Reply::Accepted { .. }), "{retried:?}");
    assert_eq!(writer.engine().open_count(), 3);
}

#[tokio::test]
async fn a_book_filled_to_the_limit_seals_clears_archives_and_restarts() {
    let w = world().await;
    let mut writer = w.start("a").await;
    let accounts = [AccountId::new(11), AccountId::new(12), AccountId::new(13)];
    let fourth = AccountId::new(14);
    funded(
        &mut writer,
        &[accounts[0], accounts[1], accounts[2], fourth],
    )
    .await;
    writer.set_book_open_max(book_max(6));
    for (n, account) in accounts.iter().enumerate() {
        for client_id in 1..=2_u64 {
            let price = 9_000_000 + u64::try_from(n).expect("a count") * 200 + client_id;
            accepted(&mut writer, place(*account, client_id, Side::Buy, price, 1)).await;
        }
    }
    assert_eq!(writer.engine().open_count(), 6);
    let refused = try_handle(&mut writer, place(fourth, 1, Side::Buy, 9_800_000, 1)).await;
    assert_eq!(
        refused
            .expect_err("the seventh open order is refused")
            .reason(),
        Some(Reason::BookFull)
    );
    next_batch(&mut writer, 1).await;
    writer.archive().await.expect("archive").expect("records");
    let count = writer.records().await.expect("records").len();
    writer.release().await.expect("a clean stop");
    let again = w.start("b").await;
    assert_eq!(again.records().await.expect("records").len(), count);
    assert_eq!(again.engine().open_count(), 6);
}

#[tokio::test]
async fn a_place_the_engine_would_refuse_is_refused_at_admission_and_leaves_no_record_and_no_answer()
 {
    let w = world().await;
    let mut writer = w.start("a").await;
    funded(&mut writer, &[A, B]).await;
    accepted(&mut writer, place(A, 100, Side::Sell, 10_000_000, 1)).await;
    let cases = [
        (
            "no reference",
            place(A, 1, Side::Buy, 10_000_000, 1),
            None,
            Reject::NoReference,
        ),
        (
            "collar",
            place(A, 2, Side::Buy, 12_000_000, 1),
            REF,
            Reject::Collar,
        ),
        (
            "too large",
            place(A, 3, Side::Buy, 10_000_000, 10_000_001),
            REF,
            Reject::TooLarge,
        ),
        (
            "zero size",
            place(A, 4, Side::Buy, 10_000_000, 0),
            REF,
            Reject::ZeroSize,
        ),
        (
            "funds",
            place(B, 5, Side::Buy, 10_000_000, 10_000),
            REF,
            Reject::Funds,
        ),
        (
            "self trade",
            place(A, 6, Side::Buy, 10_000_000, 1),
            REF,
            Reject::SelfTrade,
        ),
        (
            "unknown account",
            place(AccountId::new(99), 7, Side::Buy, 10_000_000, 1),
            REF,
            Reject::UnknownAccount,
        ),
    ];
    for (label, request, reference, reason) in cases {
        let Request::Place(p) = request else {
            unreachable!("a place")
        };
        let head = writer.head();
        let answer = writer
            .handle(request, UtcMicros::new(T0 + 1_000), reference)
            .await
            .expect("an admission refusal answers without writing");
        assert_eq!(answer.answer.reply, Reply::Rejected(reason), "{label}");
        assert_eq!(writer.head(), head, "{label}: a refusal writes no record");
        assert_eq!(
            writer.engine().remembered(p.account, p.client_id),
            None,
            "{label}: a refusal is not remembered"
        );
    }
    assert_eq!(
        writer.engine().open_orders(A).len(),
        1,
        "only the resting sell is open"
    );
}

#[tokio::test]
async fn a_resend_of_a_client_id_refused_at_admission_is_judged_again_and_places_once() {
    let w = world().await;
    let mut writer = w.start("a").await;
    funded(&mut writer, &[A]).await;
    let head = writer.head();
    let refused = writer
        .handle(
            place(A, 1, Side::Buy, 10_000_000, 10_000_001),
            UtcMicros::new(T0 + 1_000),
            REF,
        )
        .await
        .expect("the engine would refuse it at admission");
    assert_eq!(refused.answer.reply, Reply::Rejected(Reject::TooLarge));
    assert_eq!(writer.head(), head, "a refusal writes no record");
    assert_eq!(
        writer.engine().remembered(A, 1),
        None,
        "a refusal is not remembered, so its client id is judged again"
    );
    let order = accepted(&mut writer, place(A, 1, Side::Buy, 10_000_000, 1)).await;
    assert_eq!(
        handle(&mut writer, place(A, 1, Side::Buy, 10_000_000, 1)).await,
        Reply::Accepted { order },
        "the second send placed once and the third answers it"
    );
    assert_eq!(writer.engine().open_orders(A).len(), 1);
}

#[tokio::test]
async fn the_qth_place_in_the_window_is_accepted_and_the_next_is_refused_too_many_orders() {
    let w = world().await;
    let mut writer = w.start("a").await;
    funded(&mut writer, &[A]).await;
    writer.set_account_order_max(Some(3));
    writer.set_order_window(fbx_budget::ORDER_WINDOW);
    for client in 1..=3 {
        accepted(
            &mut writer,
            place(A, client, Side::Buy, 9_900_000 + client, 1),
        )
        .await;
    }
    let head = writer.head();
    let refused = try_handle(&mut writer, place(A, 4, Side::Buy, 9_900_004, 1))
        .await
        .expect_err("the fourth place is past the account's budget");
    assert_eq!(refused.reason(), Some(Reason::TooManyOrders), "{refused}");
    assert_eq!(writer.head(), head, "a refusal writes nothing");
    assert_eq!(writer.engine().remembered(A, 4), None);
    let at = writer.snapshot(SNAP).await.expect("snapshot");
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut again = w.start("b").await;
    assert_eq!(again.restored_from(), Some(at));
    again.set_account_order_max(Some(3));
    again.set_order_window(fbx_budget::ORDER_WINDOW);
    let refused = try_handle(&mut again, place(A, 5, Side::Buy, 9_900_005, 1))
        .await
        .expect_err("the restored count is the same");
    assert_eq!(refused.reason(), Some(Reason::TooManyOrders), "{refused}");
    assert_eq!(again.engine().open_orders(A).len(), 3);
}

#[tokio::test]
async fn a_place_past_the_order_window_no_longer_counts_against_the_accounts_budget() {
    let w = world().await;
    let mut writer = w.start("a").await;
    funded(&mut writer, &[A, B]).await;
    writer.set_account_order_max(Some(2));
    let before = writer.head().seq();
    accepted(&mut writer, place(A, 1, Side::Buy, 9_900_001, 1)).await;
    accepted(&mut writer, place(A, 2, Side::Buy, 9_900_002, 1)).await;
    let after = writer.head().seq();
    writer.set_order_window(after - before + 1);
    let head = writer.head();
    let refused = try_handle(&mut writer, place(A, 3, Side::Buy, 9_900_003, 1))
        .await
        .expect_err("the third place inside the window is past the budget");
    assert_eq!(refused.reason(), Some(Reason::TooManyOrders), "{refused}");
    assert_eq!(writer.head(), head, "a refusal writes nothing");
    let mut batch = 1;
    while writer.head().seq() <= after + (after - before + 1) + 2 {
        next_batch(&mut writer, batch).await;
        batch += 1;
    }
    accepted(&mut writer, place(A, 3, Side::Buy, 9_900_003, 1)).await;
    assert_eq!(
        writer.engine().open_orders(A).len(),
        3,
        "the two places outside the window no longer count, so the refused client id places"
    );
}

#[tokio::test]
async fn an_old_journal_with_remembered_refusals_replays_unchanged() {
    let w = world().await;
    let mut writer = w.start("a").await;
    funded(&mut writer, &[A]).await;
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    w.forge(vec![(
        Some(A),
        forged_order(Some(Reject::TooLarge), 10_000_000, 10_000_001),
    )])
    .await;
    let mut again = w.start("b").await;
    assert_eq!(
        again
            .engine()
            .remembered(A, 90)
            .map(|answer| answer.reply.clone()),
        Some(Reply::Rejected(Reject::TooLarge)),
        "the old journal's remembered refusal replays"
    );
    let head = again.head();
    assert_eq!(
        handle(&mut again, place(A, 90, Side::Sell, 10_000_000, 1)).await,
        Reply::Rejected(Reject::TooLarge),
        "a resend answers the remembered refusal"
    );
    assert_eq!(again.head(), head, "and writes nothing");
    let rejected = again
        .records()
        .await
        .expect("records")
        .iter()
        .filter(|record| matches!(&record.body, Body::OrderRejected { .. }))
        .count();
    assert_eq!(rejected, 1, "the old refusal is still its one record");
}

#[tokio::test]
async fn old_remembered_refusals_do_not_consume_the_accounts_order_budget() {
    let w = world().await;
    let mut writer = w.start("a").await;
    funded(&mut writer, &[A]).await;
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let refusals: Vec<(Option<AccountId>, Body)> = (1..=3)
        .map(|client_id| {
            (
                Some(A),
                Body::OrderRejected {
                    client_id,
                    side: Side::Sell,
                    price: Price::new(10_000_000),
                    lots: Lots::new(10_000_001),
                    tif: TimeInForce::GoodTillCancelled,
                    reference: REF,
                    reason: Reject::TooLarge,
                },
            )
        })
        .collect();
    w.forge(refusals).await;
    let mut again = w.start("b").await;
    assert_eq!(
        again.engine().open_orders(A).len(),
        0,
        "the old refusals placed nothing"
    );
    again.set_account_order_max(Some(1));
    again.set_order_window(fbx_budget::ORDER_WINDOW);
    accepted(&mut again, place(A, 10, Side::Buy, 9_900_000, 1)).await;
    assert_eq!(
        again.engine().open_orders(A).len(),
        1,
        "the new place is open"
    );
    let refused = try_handle(&mut again, place(A, 11, Side::Buy, 9_900_001, 1))
        .await
        .expect_err("the one accepted place fills the budget");
    assert_eq!(refused.reason(), Some(Reason::TooManyOrders), "{refused}");
}

fn book_max(n: usize) -> BookOpenMax {
    BookOpenMax::new(n).expect("from 1 to BOOK_OPEN_MAX")
}

#[test]
fn a_book_open_max_is_from_1_to_the_book_limit_and_an_account_open_max_from_1_to_200() {
    assert_eq!(BookOpenMax::new(0), None, "0 would refuse every order");
    assert_eq!(BookOpenMax::new(fbx_budget::BOOK_OPEN_MAX + 1), None);
    assert_eq!(
        BookOpenMax::new(fbx_budget::BOOK_OPEN_MAX).map(BookOpenMax::get),
        Some(fbx_budget::BOOK_OPEN_MAX)
    );
    assert_eq!(AccountOpenMax::new(0), None);
    assert_eq!(AccountOpenMax::new(201), None);
    assert_eq!(AccountOpenMax::new(200).map(AccountOpenMax::get), Some(200));
}

fn queued_max(n: usize) -> QueuedMax {
    QueuedMax::new(n).expect("from 1 to QUEUED_MAX")
}

async fn seal_the_batch(w: &mut Writer) {
    w.seal(
        UtcMicros::new(T0 + 60_000_000),
        UtcMicros::new(T0 + 60_000_100),
        REF,
    )
    .await
    .expect("seal");
}

async fn at_most_three_records_each(writer: &Writer, answers: &[Final]) {
    let records = writer.records().await.expect("records");
    let end = records.last().expect("a record").position.seq() + 1;
    let starts: Vec<u64> = answers.iter().map(|f| f.position.seq()).collect();
    for (i, start) in starts.iter().enumerate() {
        let next = starts.get(i + 1).copied().unwrap_or(end);
        assert!(
            next - start <= 3,
            "a drained request writes its final answer and at most two balances; {} wrote {}",
            start,
            next - start
        );
    }
}

#[tokio::test]
async fn a_request_that_would_queue_past_the_queued_max_is_refused_queue_full_writing_nothing() {
    let w = world().await;
    let mut writer = w.start("a").await;
    funded(&mut writer, &[A, B]).await;
    writer.set_queued_max(queued_max(3));
    let first = accepted(&mut writer, place(A, 1, Side::Buy, 9_900_001, 1)).await;
    let second = accepted(&mut writer, place(A, 2, Side::Buy, 9_900_002, 2)).await;
    let other = accepted(&mut writer, place(B, 1, Side::Buy, 9_900_003, 1)).await;
    seal_the_batch(&mut writer).await;
    let cancel_first = Request::Cancel {
        account: A,
        order: first,
    };
    let cancel_other = Request::Cancel {
        account: B,
        order: other,
    };
    assert_eq!(
        handle(&mut writer, cancel_first).await,
        Reply::Queued { order: first },
        "a first cancel of a sealed order queues"
    );
    assert_eq!(
        handle(
            &mut writer,
            Request::Modify {
                account: A,
                order: second,
                price: Price::new(9_900_002),
                lots: Lots::new(1),
                expected: Lots::new(2),
            },
        )
        .await,
        Reply::Queued { order: second }
    );
    let head = writer.head();
    assert_eq!(
        refusal(try_handle(&mut writer, Request::CancelAll(A)).await),
        Some(Reason::QueueFull),
        "a cancel-all of two sealed orders would make 4 of 3"
    );
    assert_eq!(writer.head(), head, "a refusal writes nothing");
    assert_eq!(writer.engine().queued_len(), 2);
    assert_eq!(
        handle(&mut writer, cancel_first).await,
        Reply::Queued { order: first },
        "a repeat queues up to the bound"
    );
    assert_eq!(writer.engine().queued_len(), 3);
    let head = writer.head();
    let funds = [writer.engine().funds(A), writer.engine().funds(B)];
    assert_eq!(
        refusal(try_handle(&mut writer, cancel_first).await),
        Some(Reason::QueueFull)
    );
    assert_eq!(
        refusal(try_handle(&mut writer, cancel_other).await),
        Some(Reason::QueueFull),
        "another account's first cancel meets the full queue"
    );
    assert_eq!(
        refusal(try_handle(&mut writer, Request::CancelAll(B)).await),
        Some(Reason::QueueFull)
    );
    assert_eq!(writer.head(), head, "a refusal writes nothing");
    assert_eq!(writer.engine().queued_len(), 3);
    assert_eq!([writer.engine().funds(A), writer.engine().funds(B)], funds);
    assert_eq!(writer.engine().open_count(), 3);
    let unsealed = accepted(&mut writer, place(B, 2, Side::Buy, 9_900_004, 1)).await;
    assert!(
        matches!(
            handle(
                &mut writer,
                Request::Cancel {
                    account: B,
                    order: unsealed,
                },
            )
            .await,
            Reply::Cancelled { .. }
        ),
        "a new order and a cancel in the open batch do not queue"
    );
    let settled = writer
        .outcome(UtcMicros::new(T0 + 60_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("outcome");
    assert_eq!(settled.answers.len(), 3);
    at_most_three_records_each(&writer, &settled.answers).await;
    assert_eq!(writer.engine().queued_len(), 0);
    assert!(
        matches!(
            handle(&mut writer, cancel_other).await,
            Reply::Cancelled { .. }
        ),
        "after the outcome the refused cancel is taken"
    );
}

async fn queued_requests(w: &World) -> i64 {
    let sql = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../deploy/aws/queued-requests.sql"
    ))
    .expect("the operator's queue check, deploy/aws/queued-requests.sql");
    connect(&w.admin_url)
        .await
        .query_one(sql.as_str(), &[])
        .await
        .expect("the queue check runs on the journal")
        .get(0)
}

#[tokio::test]
async fn a_journal_with_a_longer_queue_than_the_queued_max_drains_it_at_start() {
    let w = world().await;
    let mut writer = w.start("a").await;
    funded(&mut writer, &[A]).await;
    let order = accepted(&mut writer, place(A, 1, Side::Buy, 9_900_001, 1)).await;
    accepted(&mut writer, place(A, 2, Side::Buy, 9_900_002, 1)).await;
    assert_eq!(queued_requests(&w).await, 0, "nothing is sealed yet");
    seal_the_batch(&mut writer).await;
    let cancel = Request::Cancel { account: A, order };
    for _ in 0..4 {
        assert_eq!(handle(&mut writer, cancel).await, Reply::Queued { order });
    }
    handle(&mut writer, Request::CancelAll(A)).await;
    writer.set_queued_max(queued_max(1));
    assert_eq!(
        writer.engine().queued_len(),
        6,
        "a lower bound drops nothing queued"
    );
    assert_eq!(
        queued_requests(&w).await,
        6,
        "the operator's check counts four cancels and the cancel-all's two"
    );
    writer.archive().await.expect("archive").expect("records");
    writer.release().await.expect("a clean stop");
    let again = w.start("b").await;
    assert!(
        !again.engine().is_sealed(),
        "the start journals the outcome"
    );
    assert_eq!(again.engine().queued_len(), 0);
    assert_eq!(
        queued_requests(&w).await,
        0,
        "the outcome drained the queue"
    );
    assert_eq!(again.engine().open_count(), 0);
    let records = again.records().await.expect("records");
    let finals: Vec<&Body> = records
        .iter()
        .map(|r| &r.body)
        .filter(|b| {
            matches!(
                b,
                Body::OrderCancelled {
                    queued_at: Some(_),
                    ..
                } | Body::RequestRefused {
                    queued_at: Some(_),
                    ..
                }
            )
        })
        .collect();
    assert_eq!(
        finals.len(),
        6,
        "every queued request is drained: {finals:?}"
    );
}

#[test]
fn a_queued_max_is_from_1_to_the_queue_limit_one_accounts_most_open_orders() {
    assert_eq!(
        QueuedMax::new(0),
        None,
        "0 would refuse every request that queues"
    );
    assert_eq!(QueuedMax::new(fbx_budget::QUEUED_MAX + 1), None);
    assert_eq!(
        QueuedMax::new(fbx_budget::QUEUED_MAX).map(QueuedMax::get),
        Some(fbx_budget::QUEUED_MAX)
    );
    assert_eq!(
        fbx_budget::QUEUED_MAX,
        AccountOpenMax::MOST,
        "one account's cancel-all of all its sealed orders fits an empty queue"
    );
}

fn open_max(n: usize) -> AccountOpenMax {
    AccountOpenMax::new(n).expect("from 1 to 200")
}

fn refusal(result: Result<Reply, WriterError>) -> Option<Reason> {
    let refused = result.expect_err("refused");
    assert!(refused.is_refused(), "{refused}");
    refused.reason()
}

#[tokio::test]
async fn a_frozen_account_at_a_full_book_or_its_own_cap_is_answered_frozen() {
    let w = world().await;
    let mut writer = bound_writer(&w).await;
    let deposit = btc(ADDRESS_A, 50_000, 1);
    credit(&mut writer, BTC_RAIL, deposit.clone(), block(210))
        .await
        .expect("a credit");
    accepted(&mut writer, place(A, 1, Side::Sell, 10_000_000, 1)).await;
    remove(&mut writer, &deposit, 1)
        .await
        .expect("the credit's block left the chain");
    handle(&mut writer, Request::OpenAccount(B)).await;
    writer.set_book_open_max(book_max(writer.engine().open_count()));
    let frozen_head = writer.head();
    assert_eq!(
        handle(&mut writer, place(A, 2, Side::Sell, 10_000_000, 1)).await,
        Reply::Rejected(Reject::Frozen),
        "a full book does not hide the freeze"
    );
    assert_eq!(
        writer.head(),
        frozen_head,
        "a frozen refusal writes nothing"
    );
    assert_eq!(
        writer.engine().remembered(A, 2),
        None,
        "a frozen refusal leaves no answer"
    );
    let head = writer.head();
    assert_eq!(
        refusal(try_handle(&mut writer, place(B, 1, Side::Buy, 9_900_000, 1)).await),
        Some(Reason::BookFull),
        "an account that is not frozen meets the full book"
    );
    assert_eq!(writer.head(), head);
    writer.set_book_open_max(book_max(fbx_budget::BOOK_OPEN_MAX));
    writer.set_account_open_max(Some(open_max(1)));
    assert_eq!(
        handle(&mut writer, place(A, 3, Side::Sell, 10_000_000, 1)).await,
        Reply::Rejected(Reject::Frozen),
        "the account's own cap does not hide the freeze"
    );
}

#[tokio::test]
async fn an_account_at_its_open_max_is_refused_too_many_open_writing_nothing() {
    let w = world().await;
    let mut writer = w.start("a").await;
    funded(&mut writer, &[A, B]).await;
    writer.set_account_open_max(Some(open_max(2)));
    let first = accepted(&mut writer, place(A, 1, Side::Buy, 9_900_001, 1)).await;
    accepted(&mut writer, place(A, 2, Side::Buy, 9_900_002, 1)).await;
    let head = writer.head();
    assert_eq!(
        refusal(try_handle(&mut writer, place(A, 3, Side::Buy, 9_900_003, 1)).await),
        Some(Reason::TooManyOpen)
    );
    assert_eq!(writer.head(), head, "a refusal writes nothing");
    assert_eq!(writer.engine().open_orders(A).len(), 2);
    assert_eq!(
        writer.engine().remembered(A, 3),
        None,
        "a refused client id is not remembered"
    );
    accepted(&mut writer, place(B, 1, Side::Buy, 9_900_004, 1)).await;
    assert_eq!(
        try_handle(&mut writer, place(A, 1, Side::Buy, 9_900_001, 1))
            .await
            .expect("a repeat answers its first answer at the cap"),
        Reply::Accepted { order: first }
    );
    let replaced = handle(
        &mut writer,
        Request::Modify {
            account: A,
            order: first,
            price: Price::new(9_900_010),
            lots: Lots::new(1),
            expected: Lots::new(1),
        },
    )
    .await;
    assert!(
        matches!(replaced, Reply::Replaced { .. }),
        "a replacement at the cap: {replaced:?}"
    );
    let Reply::CancelAll { cancelled, .. } = handle(&mut writer, Request::CancelAll(A)).await
    else {
        panic!("a cancel-all at the cap")
    };
    assert_eq!(cancelled.len(), 2);
    let retried = try_handle(&mut writer, place(A, 3, Side::Buy, 9_900_003, 1))
        .await
        .expect("the refused client id places once there is room");
    assert!(matches!(retried, Reply::Accepted { .. }), "{retried:?}");
}

#[tokio::test]
async fn a_journal_past_the_account_open_max_replays_unchanged_and_the_account_places_again_below_it()
 {
    let w = world().await;
    let mut writer = w.start("a").await;
    funded(&mut writer, &[A]).await;
    let mut orders = Vec::new();
    for client_id in 1..=3_u64 {
        orders.push(
            accepted(
                &mut writer,
                place(A, client_id, Side::Buy, 9_900_000 + client_id, 1),
            )
            .await,
        );
    }
    writer.release().await.expect("a clean stop");
    let mut capped = w.start("b").await;
    capped.set_account_open_max(Some(open_max(2)));
    assert_eq!(
        capped
            .engine()
            .open_orders(A)
            .iter()
            .map(|o| o.id)
            .collect::<Vec<_>>(),
        orders,
        "a journal past the cap replays unchanged"
    );
    let head = capped.head();
    assert_eq!(
        refusal(try_handle(&mut capped, place(A, 4, Side::Buy, 9_900_004, 1)).await),
        Some(Reason::TooManyOpen)
    );
    assert_eq!(capped.head(), head);
    let replaced = handle(
        &mut capped,
        Request::Modify {
            account: A,
            order: orders[0],
            price: Price::new(9_900_010),
            lots: Lots::new(1),
            expected: Lots::new(1),
        },
    )
    .await;
    assert!(matches!(replaced, Reply::Replaced { .. }), "{replaced:?}");
    assert!(matches!(
        handle(
            &mut capped,
            Request::Cancel {
                account: A,
                order: orders[1],
            }
        )
        .await,
        Reply::Cancelled { .. }
    ));
    assert_eq!(
        refusal(try_handle(&mut capped, place(A, 4, Side::Buy, 9_900_004, 1)).await),
        Some(Reason::TooManyOpen),
        "two open orders are still at the cap"
    );
    assert!(matches!(
        handle(
            &mut capped,
            Request::Cancel {
                account: A,
                order: orders[2],
            }
        )
        .await,
        Reply::Cancelled { .. }
    ));
    accepted(&mut capped, place(A, 4, Side::Buy, 9_900_004, 1)).await;
    let records = capped.records().await.expect("records");
    let open = capped.engine().open_orders(A);
    capped.release().await.expect("a clean stop");
    let uncapped = w.start("c").await;
    assert_eq!(
        uncapped.records().await.expect("records"),
        records,
        "a restart without the setting reads the same journal"
    );
    assert_eq!(
        uncapped.engine().open_orders(A),
        open,
        "and replays it to the same orders"
    );
}

/// A field of a CBOR map, or `None`.
fn read_field<'a>(value: &'a ciborium::Value, key: &str) -> Option<&'a ciborium::Value> {
    match value {
        ciborium::Value::Map(map) => map
            .iter()
            .find(|(k, _)| k.as_text() == Some(key))
            .map(|(_, v)| v),
        _ => None,
    }
}

fn array_of(value: Option<&ciborium::Value>) -> &[ciborium::Value] {
    match value {
        Some(ciborium::Value::Array(items)) => items.as_slice(),
        _ => &[],
    }
}

fn pair_of(value: &ciborium::Value) -> &[ciborium::Value] {
    match value {
        ciborium::Value::Array(items) => items.as_slice(),
        _ => &[],
    }
}

fn batch_of(value: &ciborium::Value) -> Option<u64> {
    value.as_integer().and_then(|n| u64::try_from(n).ok())
}

/// K of a state: the `open.batch` of every live order, every rotation value, and the sealed
/// batch and its orders' batches (spec 001zz section 5, S2).
fn kept_batches(book: &ciborium::Value) -> std::collections::BTreeSet<u64> {
    let engine = read_field(book, "engine");
    let mut keep = std::collections::BTreeSet::new();
    for live in array_of(engine.and_then(|e| read_field(e, "live"))) {
        let open = pair_of(live).get(1).and_then(|v| read_field(v, "open"));
        if let Some(b) = open.and_then(|o| read_field(o, "batch")).and_then(batch_of) {
            keep.insert(b);
        }
    }
    for rotation in array_of(engine.and_then(|e| read_field(e, "rotation"))) {
        if let Some(b) = pair_of(rotation).get(1).and_then(batch_of) {
            keep.insert(b);
        }
    }
    if let Some(sealed) = engine.and_then(|e| read_field(e, "sealed"))
        && !matches!(sealed, ciborium::Value::Null)
    {
        if let Some(b) = read_field(sealed, "batch").and_then(batch_of) {
            keep.insert(b);
        }
        for order in array_of(read_field(sealed, "orders")) {
            if let Some(b) = read_field(order, "batch").and_then(batch_of) {
                keep.insert(b);
            }
        }
    }
    keep
}

/// The `open.batch` of every live order in an encoding-4/5 state's book, the batches that rest.
fn live_batches(book: &ciborium::Value) -> std::collections::BTreeSet<u64> {
    let engine = read_field(book, "engine");
    array_of(engine.and_then(|e| read_field(e, "live")))
        .iter()
        .filter_map(|live| pair_of(live).get(1).and_then(|v| read_field(v, "open")))
        .filter_map(|open| read_field(open, "batch").and_then(batch_of))
        .collect()
}

/// A position in an encoding-4/5 state: its generation and sequence number.
fn position_in(value: &ciborium::Value) -> Option<(u128, u64)> {
    let ciborium::Value::Bytes(bytes) = read_field(value, "gen")? else {
        return None;
    };
    let generation = u128::from_be_bytes(<[u8; 16]>::try_from(bytes.as_slice()).ok()?);
    Some((generation, batch_of(read_field(value, "seq")?)?))
}

/// The `batches` map of an encoding-4/5 object's book: each batch id and its seal position.
fn batches_of(book: &ciborium::Value) -> std::collections::BTreeMap<u64, (u128, u64)> {
    array_of(read_field(book, "batches"))
        .iter()
        .filter_map(|entry| {
            let pair = pair_of(entry);
            Some((batch_of(pair.first()?)?, position_in(pair.get(1)?)?))
        })
        .collect()
}

/// An encoding-4 object as encoding 5 of the same state: `format` 5 and `book.batches` cut to K.
fn encoding_5_object(four: &[u8]) -> Vec<u8> {
    let parsed = cbor(four);
    let keep = kept_batches(read_field(&parsed, "book").expect("a book"));
    let mut value = parsed;
    *field(&mut value, "format") = int(5);
    if let ciborium::Value::Array(batches) = field(field(&mut value, "book"), "batches") {
        batches.retain(|entry| {
            pair_of(entry)
                .first()
                .and_then(batch_of)
                .is_some_and(|b| keep.contains(&b))
        });
    }
    cbor_bytes(&value)
}

impl World {
    /// Appends, alone, the encoding-5 `snapshot` record that switches the book, and stores its
    /// object at `covers`. `four` is encoding 4 of the state at `covers`, so the switch's digest
    /// is the projection every reader must recompute (spec 001zz section 5, S2).
    async fn forge_switch(&self, four: &[u8], covers: Position) -> Position {
        self.forge_switch_at(four, covers, UtcMicros::new(T0 + 400_000_000))
            .await
    }

    /// [`World::forge_switch`] with the switch record written at `time`.
    async fn forge_switch_at(&self, four: &[u8], covers: Position, time: UtcMicros) -> Position {
        let five = encoding_5_object(four);
        let mut db = JournalDb::connect(&self.writer_url, "forger", LEASE)
            .await
            .expect("the lease is free");
        let mut chain = Chain::resume(
            db.tail().await.expect("tail").expect("a journal"),
            RecordFormat::Two,
            None,
        );
        assert_eq!(chain.head().position, covers, "the switch covers the head");
        self.store
            .put_snapshot(covers, &five, UtcMicros::new(T0))
            .await
            .expect("put");
        let record = chain
            .append(
                time,
                None,
                Body::Snapshot {
                    covers,
                    digest: digest(&five),
                    format: 5,
                },
            )
            .expect("a switch record");
        db.append(&[record])
            .await
            .expect("the database takes any chained record");
        db.release().await.expect("the forger gives the lease back");
        covers
    }
}

/// A format-2 journal with orders resting across batches, a no-trade seal whose orders rest on,
/// and a clearing outcome: the state a switch projects.
async fn switch_scene(w: &World) -> Writer {
    let mut writer = fee_writer(w).await;
    accepted(&mut writer, place(A, 11, Side::Buy, 9_000_000, 2)).await;
    accepted(&mut writer, place(FF, 11, Side::Sell, 11_000_000, 2)).await;
    writer
        .snapshot(UtcMicros::new(T0 + 170_000_000))
        .await
        .expect("an encoding-4 snapshot");
    writer
        .seal(
            UtcMicros::new(T0 + 175_000_000),
            UtcMicros::new(T0 + 175_000_100),
            REF,
        )
        .await
        .expect("a seal");
    writer
        .outcome(UtcMicros::new(T0 + 175_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("a no-trade outcome");
    crossing(&mut writer, 12, T0 + 180_000_000).await;
    writer
        .outcome(UtcMicros::new(T0 + 180_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("a clearing outcome");
    accepted(&mut writer, place(A, 13, Side::Buy, 9_500_000, 1)).await;
    writer
}

/// Two worlds run [`switch_scene`]; the twin snapshots its head, giving encoding 4 of the state
/// the switch covers in the other (the pattern [`twin_script`] uses).
async fn switch_bytes(w: &World, twin: &World) -> (Position, Vec<u8>) {
    let first = switch_scene(w).await;
    let mut same = switch_scene(twin).await;
    let at = same
        .snapshot(UtcMicros::new(T0 + 190_000_000))
        .await
        .expect("the twin's snapshot at the switch head");
    assert_eq!(at, first.head(), "the twins reached the same head");
    let four = twin.store.snapshot(at).await.expect("get").expect("there");
    same.release()
        .await
        .expect("a clean stop gives the lease back");
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    (at, four)
}

/// Recovers into a new generation at the journal's tail, restarts, and writes a clearing outcome
/// and an encoding-5 snapshot: the record the differential's newest snapshot covers.
async fn recover_after_the_switch(w: &World) -> Position {
    let mut db = JournalDb::connect(&w.writer_url, "recovery", LEASE)
        .await
        .expect("the lease is free");
    let tail = db.tail().await.expect("tail").expect("a journal");
    let g3 = Generation::new(0x51a2_b3c4_d5e6_f708_192a_3b4c_5d6e_7f80);
    let (_, recovery) = Chain::recover(
        g3,
        Checkpoint::new(tail.position, tail.hash),
        RecordFormat::Two,
        Vec::new(),
        UtcMicros::new(T0 + 380_000_000),
        None,
    )
    .expect("a recovery record after the switch");
    db.append(&[recovery]).await.expect("append");
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    let mut writer = w
        .start_format_2_with("c", signed_custody(regtest()))
        .await
        .expect("a restart into the recovery's generation");
    crossing(&mut writer, 15, T0 + 400_000_000).await;
    writer
        .outcome(UtcMicros::new(T0 + 400_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("a clearing outcome in the recovery's generation");
    let after = writer
        .snapshot(UtcMicros::new(T0 + 410_000_000))
        .await
        .expect("an encoding-5 snapshot after the recovery");
    let Body::Snapshot { format, .. } = last_body(&writer).await else {
        panic!("a snapshot record")
    };
    assert_eq!(
        format, 5,
        "the recovery's generation keeps the pruned book in encoding 5"
    );
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    after
}

/// Recovers the journal into `generation` at its tail, before any writer restarts into it.
async fn recover_into(w: &World, generation: Generation, at: u64) -> Position {
    let mut db = JournalDb::connect(&w.writer_url, "recovery", LEASE)
        .await
        .expect("the lease is free");
    let tail = db.tail().await.expect("tail").expect("a journal");
    let (_, recovery) = Chain::recover(
        generation,
        Checkpoint::new(tail.position, tail.hash),
        RecordFormat::Two,
        Vec::new(),
        UtcMicros::new(at),
        None,
    )
    .expect("a recovery record");
    let position = recovery.position;
    db.append(&[recovery]).await.expect("append");
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    position
}

#[tokio::test]
async fn the_drill_decodes_encoding_5() {
    let w = world().await;
    let twin = world().await;
    let (at, four) = Box::pin(switch_bytes(&w, &twin)).await;
    let covers = w.forge_switch(&four, at).await;
    let only = bucket_with_only(&w, covers, false).await;
    let drilled = start_on(&w, &only.store, "drill").await;
    assert_eq!(
        drilled.restored_from(),
        Some(covers),
        "the drill decoded the encoding-5 object at its position"
    );
    let found = drilled.check_snapshots().await.expect("checked");
    assert!(
        found.iter().all(|(at, _)| *at != covers),
        "the encoding-5 object at {covers} is present and decodes: {found:?}"
    );
    drilled
        .release()
        .await
        .expect("a clean stop gives the lease back");
}

const SWITCH_FIXTURE: &str = include_str!("../../../check/switch_fixture.json");

fn shared_switch_fixture() -> (Vec<Record>, Vec<u8>, Position) {
    let value: serde_json::Value =
        serde_json::from_str(SWITCH_FIXTURE).expect("the switch fixture parses");
    let records = value["journal"]
        .as_array()
        .expect("the fixture's journal")
        .iter()
        .map(|item| {
            let text = item["line"].as_str().expect("a record line");
            let record = Record::parse_line(text).expect("the fixture's record parses");
            assert_eq!(
                record.hash().expect("a record hash").to_string(),
                item["hash"].as_str().expect("a record hash"),
                "the fixture's line hashes to its published hash"
            );
            record
        })
        .collect::<Vec<_>>();
    let object = unhex(value["object"].as_str().expect("the object's hex"));
    let named = unhex(value["sha256"].as_str().expect("the object's digest"));
    assert_eq!(
        digest(&object).as_slice(),
        named.as_slice(),
        "the fixture object hashes to its published digest"
    );
    let Body::Snapshot {
        digest: record_digest,
        covers,
        ..
    } = &records[2].body
    else {
        panic!("the fixture's third record is the switch")
    };
    assert_eq!(
        record_digest.as_slice(),
        named.as_slice(),
        "the switch names the fixture object's digest"
    );
    let covers = *covers;
    (records, object, covers)
}

#[tokio::test]
async fn the_shared_switch_fixture_restores_and_stays_switched() {
    let w = world().await;
    let (records, object, covers) = shared_switch_fixture();
    let mut db = JournalDb::connect(&w.writer_url, "fixture", LEASE)
        .await
        .expect("the lease is free");
    db.append(&records)
        .await
        .expect("the fixture's journal appends");
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    w.store
        .put_snapshot(covers, &object, UtcMicros::new(T0))
        .await
        .expect("the fixture's object");
    let mut writer = Writer::start(
        JournalDb::connect(&w.writer_url, "reader", LEASE)
            .await
            .expect("the lease is free"),
        w.store.clone(),
        covers.generation(),
        records.last().expect("a record").time,
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("the switch fixture restores");
    assert_eq!(
        writer.restored_from(),
        Some(covers),
        "the fixture's switch object is the one the restore reads"
    );
    assert!(
        writer.passed_over().is_empty(),
        "{:?}",
        writer.passed_over()
    );
    writer
        .snapshot(UtcMicros::new(
            records.last().expect("a record").time.get() + 1_000_000,
        ))
        .await
        .expect("a snapshot after the restore");
    let Body::Snapshot { format, .. } = last_body(&writer).await else {
        panic!("a snapshot record")
    };
    assert_eq!(format, 5, "a restored encoding-5 book stays switched");
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
}

const SWITCH_FALLBACK_FIXTURE: &str = include_str!("../../../check/switch_fallback_fixture.json");

fn lower_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut text, b| {
        write!(text, "{b:02x}").expect("a string takes hex");
        text
    })
}

fn fixture_object(seq: u64, object: &[u8]) -> serde_json::Value {
    serde_json::json!({
        "covers_seq": seq,
        "object": lower_hex(object),
        "sha256": lower_hex(&digest(object)),
    })
}

/// The shared fixture's launch and listing, an encoding-4 snapshot of the listing, and the
/// switch covering that snapshot record: the journal the rehearsal's fallback stage loads.
async fn fallback_fixture_from_the_writer(records: &[Record]) -> serde_json::Value {
    let launch = records[0].position.generation();
    let start = records[1].time.get();
    let w = world().await;
    let twin = world().await;
    let mut started = Vec::new();
    for world in [&w, &twin] {
        let mut db = JournalDb::connect(&world.writer_url, "fixture", LEASE)
            .await
            .expect("the lease is free");
        db.append(&records[..2])
            .await
            .expect("the launch and the listing append");
        db.release()
            .await
            .expect("a clean stop gives the lease back");
        let mut writer = Writer::start(
            JournalDb::connect(&world.writer_url, "fixture-writer", LEASE)
                .await
                .expect("the lease is free"),
            world.store.clone(),
            launch,
            UtcMicros::new(start),
            TEST_CLOCK_ERROR_NS,
        )
        .await
        .expect("the listing replays");
        let older = writer
            .snapshot(UtcMicros::new(start + 1_000_000))
            .await
            .expect("an encoding-4 snapshot of the listing");
        started.push((writer, older));
    }
    let (mut same, _) = started.pop().expect("the twin");
    let (first, older) = started.pop().expect("the world");
    let at = same
        .snapshot(UtcMicros::new(start + 2_000_000))
        .await
        .expect("the twin's snapshot of the older snapshot's record");
    assert_eq!(at, first.head(), "the twins reached the same head");
    let four = twin.store.snapshot(at).await.expect("get").expect("there");
    same.release()
        .await
        .expect("a clean stop gives the lease back");
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let switch = w
        .forge_switch_at(&four, at, UtcMicros::new(start + 3_000_000))
        .await;
    let db = JournalDb::connect(&w.writer_url, "fixture-scan", LEASE)
        .await
        .expect("the lease is free");
    let journal = db
        .records(1)
        .await
        .expect("records")
        .iter()
        .map(|r| {
            serde_json::json!({
                "line": r.to_line().expect("a record line"),
                "hash": r.hash().expect("a record hash").to_string(),
            })
        })
        .collect::<Vec<_>>();
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    let older_object = w.store.snapshot(older).await.expect("get").expect("there");
    let switch_object = w.store.snapshot(switch).await.expect("get").expect("there");
    serde_json::json!({
        "journal": journal,
        "older": fixture_object(older.seq(), &older_object),
        "switch": fixture_object(switch.seq(), &switch_object),
    })
}

#[tokio::test]
async fn the_fallback_switch_fixture_restores_from_encoding_4_across_a_missing_switch_object() {
    let (records, _, _) = shared_switch_fixture();
    let produced = Box::pin(fallback_fixture_from_the_writer(&records)).await;
    let committed: serde_json::Value =
        serde_json::from_str(SWITCH_FALLBACK_FIXTURE).expect("the fallback fixture parses");
    assert_eq!(
        committed,
        produced,
        "check/switch_fallback_fixture.json is the writer's own journal and objects: {}",
        serde_json::to_string(&produced).expect("json")
    );
    Box::pin(fallback_restores_across_the_switch(&committed)).await;
}

const SWITCH_RETIMED_SAMPLE: &str = include_str!("../../../check/switch_retimed_sample.json");

fn sample_records(journal: &serde_json::Value) -> Vec<Record> {
    journal
        .as_array()
        .expect("a journal")
        .iter()
        .map(|item| Record::parse_line(item["line"].as_str().expect("a line")).expect("a record"))
        .collect()
}

/// The shared switch fixture's journal through the switch, made by the writer from a launch and
/// listing: a twin's encoding-4 snapshot of the listing projected to encoding 5 at `time`.
async fn switch_fixture_from_the_writer(records: &[Record], time: UtcMicros) -> serde_json::Value {
    let launch = records[0].position.generation();
    let w = world().await;
    let twin = world().await;
    for world in [&w, &twin] {
        let mut db = JournalDb::connect(&world.writer_url, "fixture", LEASE)
            .await
            .expect("the lease is free");
        db.append(&records[..2])
            .await
            .expect("the launch and the listing append");
        db.release()
            .await
            .expect("a clean stop gives the lease back");
    }
    let mut same = fixture_writer(&twin, "twin", launch, records[1].time.get())
        .await
        .expect("the listing replays");
    let at = same
        .snapshot(time)
        .await
        .expect("the twin's snapshot of the listing");
    let four = twin.store.snapshot(at).await.expect("get").expect("there");
    same.release()
        .await
        .expect("a clean stop gives the lease back");
    let switch = w.forge_switch_at(&four, at, time).await;
    let db = JournalDb::connect(&w.writer_url, "fixture-scan", LEASE)
        .await
        .expect("the lease is free");
    let journal = db
        .records(1)
        .await
        .expect("records")
        .iter()
        .map(|r| {
            serde_json::json!({
                "line": r.to_line().expect("a record line"),
                "hash": r.hash().expect("a record hash").to_string(),
            })
        })
        .collect::<Vec<_>>();
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    let object = w.store.snapshot(switch).await.expect("get").expect("there");
    serde_json::json!({
        "journal": journal,
        "objects": { switch.seq().to_string(): lower_hex(&object) },
    })
}

#[tokio::test]
async fn the_retimed_switch_fixtures_are_what_the_writer_writes_at_the_shifted_time() {
    let sample: serde_json::Value =
        serde_json::from_str(SWITCH_RETIMED_SAMPLE).expect("the retimed sample parses");
    let switch = &sample["switch"];
    let records = sample_records(&switch["journal"]);
    let produced = Box::pin(switch_fixture_from_the_writer(&records, records[2].time)).await;
    assert_eq!(
        produced["journal"].as_array().expect("a journal")[..],
        switch["journal"].as_array().expect("a journal")[..3],
        "the rehearsal's retimed switch journal is the writer's at the shifted time"
    );
    assert_eq!(
        produced["objects"], switch["objects"],
        "the rehearsal's retimed switch object is the writer's at the shifted time"
    );
    let fallback = &sample["fallback"];
    let records = sample_records(&fallback["journal"]);
    let produced = Box::pin(fallback_fixture_from_the_writer(&records)).await;
    assert_eq!(
        produced["journal"], fallback["journal"],
        "the rehearsal's retimed fallback journal is the writer's at the shifted time"
    );
    for name in ["older", "switch"] {
        let seq = produced[name]["covers_seq"].as_u64().expect("a sequence");
        assert_eq!(
            produced[name]["object"],
            fallback["objects"][seq.to_string()],
            "the rehearsal's retimed {name} object is the writer's at the shifted time"
        );
    }
}

async fn fixture_writer(
    w: &World,
    holder: &str,
    launch: Generation,
    now: u64,
) -> Result<Writer, WriterError> {
    let db = JournalDb::connect(&w.writer_url, holder, LEASE)
        .await
        .expect("the lease is free");
    Writer::start(
        db,
        w.store.clone(),
        launch,
        UtcMicros::new(now),
        TEST_CLOCK_ERROR_NS,
    )
    .await
}

/// Loads the fallback fixture with only its encoding-4 object: the restore falls back past the
/// missing switch object, equals a full replay, and writes encoding 5 next.
async fn fallback_restores_across_the_switch(committed: &serde_json::Value) {
    let records = committed["journal"]
        .as_array()
        .expect("the fixture's journal")
        .iter()
        .map(|item| Record::parse_line(item["line"].as_str().expect("a line")).expect("a record"))
        .collect::<Vec<_>>();
    let launch = records[0].position.generation();
    let last = records.last().expect("a record").time.get();
    let seq = |name: &str| committed[name]["covers_seq"].as_u64().expect("a sequence");
    let older = Position::new(launch, seq("older"));
    let switch = Position::new(launch, seq("switch"));
    let only = world().await;
    let mut db = JournalDb::connect(&only.writer_url, "fixture", LEASE)
        .await
        .expect("the lease is free");
    db.append(&records)
        .await
        .expect("the fixture's journal appends");
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    only.store
        .put_snapshot(
            older,
            &unhex(committed["older"]["object"].as_str().expect("hex")),
            UtcMicros::new(T0),
        )
        .await
        .expect("the older object alone");
    let restored = fixture_writer(&only, "restored", launch, last)
        .await
        .expect("the fallback restores across the switch");
    assert_eq!(
        restored.restored_from(),
        Some(older),
        "the restore fell back past the switch to the encoding-4 object"
    );
    assert!(
        restored
            .passed_over()
            .iter()
            .any(|(at, why)| *at == switch && why.as_str() == "the object is missing"),
        "the switch object is missing and reported: {:?}",
        restored.passed_over()
    );
    let engine = restored.engine().clone();
    restored
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let full = Writer::start_from_launch(
        JournalDb::connect(&only.writer_url, "full", LEASE)
            .await
            .expect("the lease is free"),
        only.store.clone(),
        launch,
        UtcMicros::new(last),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("the whole fixture replays");
    assert_eq!(
        full.engine(),
        &engine,
        "the fallback replays the switch to the state a full replay reaches"
    );
    full.release()
        .await
        .expect("a clean stop gives the lease back");
    let mut again = fixture_writer(&only, "again", launch, last)
        .await
        .expect("the fallback restores again");
    again
        .snapshot(UtcMicros::new(last + 1_000_000))
        .await
        .expect("a snapshot after the fallback");
    let Body::Snapshot { format, .. } = last_body(&again).await else {
        panic!("a snapshot record")
    };
    assert_eq!(
        format, 5,
        "the fallback replayed the switch and stays switched"
    );
    again
        .release()
        .await
        .expect("a clean stop gives the lease back");
}

#[tokio::test]
async fn s2a_writes_encoding_5_after_the_switch() {
    let w = world().await;
    let twin = world().await;
    let (at, four) = Box::pin(switch_bytes(&w, &twin)).await;
    let covers = w.forge_switch(&four, at).await;
    let mut writer = w
        .start_format_2_with("b", signed_custody(regtest()))
        .await
        .expect("a restart across the switch");
    assert_eq!(
        writer.restored_from(),
        Some(covers),
        "the restart read the switch's object"
    );
    accepted(&mut writer, place(A, 14, Side::Buy, 9_400_000, 1)).await;
    writer
        .snapshot(UtcMicros::new(T0 + 240_000_300))
        .await
        .expect("a snapshot after the switch");
    let Body::Snapshot { format, .. } = last_body(&writer).await else {
        panic!("a snapshot record")
    };
    assert_eq!(format, 5, "S2a writes encoding 5 once its book is pruned");
    assert_eq!(
        writer.check_snapshots().await.expect("checked"),
        Vec::new(),
        "the encoding-5 object it wrote decodes"
    );
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "every snapshot's restore, next snapshot and comparison reads as one differential"
)]
async fn a_restore_from_each_snapshot_equals_a_full_replay_to_the_same_record() {
    let w = world().await;
    let twin = world().await;
    let (at, four) = Box::pin(switch_bytes(&w, &twin)).await;
    let switch = w.forge_switch(&four, at).await;
    let mut writer = w
        .start_format_2_with("b", signed_custody(regtest()))
        .await
        .expect("a restart across the switch");
    crossing(&mut writer, 14, T0 + 240_000_000).await;
    writer
        .outcome(UtcMicros::new(T0 + 240_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("a clearing outcome after the switch");
    let post = writer
        .snapshot(UtcMicros::new(T0 + 240_000_300))
        .await
        .expect("an encoding-5 snapshot");
    assert_ne!(
        post, switch,
        "a snapshot after the switch covers newer records"
    );
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let after = recover_after_the_switch(&w).await;
    assert_ne!(
        after.generation(),
        G1,
        "the recovery started a new generation"
    );
    let db = JournalDb::connect(&w.writer_url, "scan", LEASE)
        .await
        .expect("the lease is free");
    let snapshots: Vec<Position> = db
        .records(1)
        .await
        .expect("records")
        .iter()
        .filter_map(|r| match &r.body {
            Body::Snapshot { covers, .. } => Some(*covers),
            _ => None,
        })
        .collect();
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    assert!(
        snapshots.len() >= 4
            && snapshots.contains(&switch)
            && snapshots.contains(&post)
            && snapshots.contains(&after),
        "a snapshot before the switch, the switch, one after it and one after the recovery: {snapshots:?}"
    );
    let db = JournalDb::connect(&w.writer_url, "full", LEASE)
        .await
        .expect("the lease is free");
    let full = Writer::start_from_launch(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("the whole journal replays");
    let engine = full.engine().clone();
    full.release()
        .await
        .expect("a clean stop gives the lease back");
    let next_at = UtcMicros::new(T0 + 500_000_000);
    let mut restored_lines = Vec::new();
    let mut restored_objects = Vec::new();
    for (k, covers) in snapshots.iter().enumerate() {
        let copy = journal_copy(&w).await;
        let only = bucket_with_only(&w, *covers, false).await;
        let mut restored = start_on(&copy, &only.store, &format!("r{k}")).await;
        assert_eq!(
            restored.restored_from(),
            Some(*covers),
            "snapshot {k}: {:?}",
            restored.passed_over()
        );
        assert_eq!(
            restored.engine(),
            &engine,
            "snapshot {k}: its tail crossed the switch to the same state as a full replay"
        );
        let next = restored
            .snapshot(next_at)
            .await
            .expect("the next snapshot each restore writes");
        let object = only
            .store
            .snapshot(next)
            .await
            .expect("get")
            .expect("there");
        restored_lines.push(last_line(&restored).await);
        restored_objects.push(object);
        restored
            .release()
            .await
            .expect("a clean stop gives the lease back");
    }
    let replay_world = journal_copy(&w).await;
    let db = JournalDb::connect(&replay_world.writer_url, "full", LEASE)
        .await
        .expect("the lease is free");
    let mut replay = Writer::start_from_launch(
        db,
        replay_world.store.clone(),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("the whole journal replays");
    let next = replay
        .snapshot(next_at)
        .await
        .expect("the full replay's next snapshot");
    let full_line = last_line(&replay).await;
    let full_object = replay_world
        .store
        .snapshot(next)
        .await
        .expect("get")
        .expect("there");
    replay
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let full_state = cbor(&full_object);
    let full_book = read_field(&full_state, "book").expect("a book");
    let full_batches = batches_of(full_book);
    for (k, (line, object)) in restored_lines.iter().zip(&restored_objects).enumerate() {
        assert_eq!(
            line, &full_line,
            "snapshot {k}: the next snapshot's record and digest are a full replay's"
        );
        assert_eq!(
            digest(object),
            digest(&full_object),
            "snapshot {k}: the next snapshot's digest is the full replay's"
        );
        let state = cbor(object);
        assert_eq!(
            read_field(&state, "format")
                .and_then(ciborium::Value::as_integer)
                .and_then(|n| u64::try_from(n).ok()),
            Some(5),
            "snapshot {k}: the restored book stays switched"
        );
        assert_eq!(
            batches_of(read_field(&state, "book").expect("a book")),
            full_batches,
            "snapshot {k}: the restored book's batch map is the full replay's"
        );
    }
}

#[tokio::test]
async fn a_restore_whose_newest_object_is_missing_or_refused_replays_across_the_switch_from_encoding_4()
 {
    let w = world().await;
    let twin = world().await;
    let (at, four) = Box::pin(switch_bytes(&w, &twin)).await;
    let switch = w.forge_switch(&four, at).await;
    let db = JournalDb::connect(&w.writer_url, "scan", LEASE)
        .await
        .expect("the lease is free");
    let before = db
        .records(1)
        .await
        .expect("records")
        .iter()
        .find_map(|r| match &r.body {
            Body::Snapshot {
                covers, format: 4, ..
            } => Some(*covers),
            _ => None,
        })
        .expect("an encoding-4 snapshot before the switch");
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    let db = JournalDb::connect(&w.writer_url, "full", LEASE)
        .await
        .expect("the lease is free");
    let full = Writer::start_from_launch(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("the whole journal replays");
    let engine = full.engine().clone();
    full.release()
        .await
        .expect("a clean stop gives the lease back");
    let only = bucket_with_only(&w, before, false).await;
    let restored = start_on(&w, &only.store, "r").await;
    assert_eq!(
        restored.restored_from(),
        Some(before),
        "the restore fell back past the switch to the encoding-4 object"
    );
    assert!(
        restored
            .passed_over()
            .iter()
            .any(|(at, why)| *at == switch && why.as_str() == "the object is missing"),
        "the switch object is missing and reported: {:?}",
        restored.passed_over()
    );
    assert_eq!(
        restored.engine(),
        &engine,
        "the fallback replays the switch to the state a full replay reaches"
    );
    restored
        .release()
        .await
        .expect("a clean stop gives the lease back");
}

#[tokio::test]
async fn a_commitment_after_the_switch_names_the_same_seal_positions_as_before() {
    let w = world().await;
    let twin = world().await;
    let first = switch_scene(&w).await;
    let same = switch_scene(&twin).await;
    assert_eq!(first.head(), same.head(), "the twins reached the same head");
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    same.release()
        .await
        .expect("a clean stop gives the lease back");
    let older = Generation::new(0x51a2_b3c4_d5e6_f708_192a_3b4c_5d6e_7f80);
    let recovered = recover_into(&w, older, T0 + 380_000_000).await;
    assert_eq!(
        recover_into(&twin, older, T0 + 380_000_000).await,
        recovered,
        "the twins recover at the same record"
    );
    let mut same = twin
        .start_format_2_with("b", signed_custody(regtest()))
        .await
        .expect("a restart into the recovery's generation");
    let covers = same
        .snapshot(UtcMicros::new(T0 + 390_000_000))
        .await
        .expect("an encoding-4 snapshot after the recovery");
    let four = twin
        .store
        .snapshot(covers)
        .await
        .expect("get")
        .expect("there");
    same.release()
        .await
        .expect("a clean stop gives the lease back");
    let switch = w.forge_switch(&four, covers).await;
    assert_ne!(
        covers.generation(),
        G2,
        "the switch is in the recovery's generation"
    );
    let before_state = cbor(&four);
    let before_book = read_field(&before_state, "book").expect("a book");
    let live = live_batches(before_book);
    let positions = batches_of(before_book);
    assert!(
        live.iter().any(|id| positions
            .get(id)
            .is_some_and(|(generation, _)| *generation == G2.get())),
        "a live order rests since before the recovery, in a batch of the older generation: live batches {live:?}, positions {positions:?}"
    );
    let mut before = twin
        .start_format_2_with("b", signed_custody(regtest()))
        .await
        .expect("the encoding-4 restart");
    assert_eq!(before.restored_from(), Some(covers));
    let mut after = w
        .start_format_2_with("c", signed_custody(regtest()))
        .await
        .expect("the encoding-5 restart");
    assert_eq!(after.restored_from(), Some(switch));
    let unswitched = seal_commitment_at(&mut before, T0 + 400_000_000, T0 + 400_000_100).await;
    let switched = seal_commitment_at(&mut after, T0 + 400_000_000, T0 + 400_000_100).await;
    assert_eq!(
        switched, unswitched,
        "the switch names the same seal positions the unpruned book committed to"
    );
    before
        .release()
        .await
        .expect("a clean stop gives the lease back");
    after
        .release()
        .await
        .expect("a clean stop gives the lease back");
}

#[tokio::test]
async fn the_sweep_keeps_every_batch_the_state_names_and_nothing_else() {
    let w = world().await;
    let twin = world().await;
    let (at, four) = Box::pin(switch_bytes(&w, &twin)).await;
    let switch = w.forge_switch(&four, at).await;
    assert_eq!(switch, at, "the switch covers the head");
    let db = JournalDb::connect(&w.writer_url, "scan", LEASE)
        .await
        .expect("the lease is free");
    let before = db
        .records(1)
        .await
        .expect("records")
        .iter()
        .find_map(|r| match &r.body {
            Body::Snapshot {
                covers, format: 4, ..
            } => Some(*covers),
            _ => None,
        })
        .expect("an encoding-4 snapshot before the switch");
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    let only = bucket_with_only(&w, before, false).await;
    let mut writer = start_on(&w, &only.store, "s").await;
    assert_eq!(
        writer.restored_from(),
        Some(before),
        "the restart replayed the switch's tail and pruned"
    );
    let post = writer
        .snapshot(UtcMicros::new(T0 + 310_000_000))
        .await
        .expect("an encoding-5 snapshot");
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let object = cbor(
        &only
            .store
            .snapshot(post)
            .await
            .expect("get")
            .expect("there"),
    );
    let book = read_field(&object, "book").expect("a book");
    let actual = batches_of(book);
    let keep = kept_batches(book);
    assert_eq!(
        actual
            .keys()
            .copied()
            .collect::<std::collections::BTreeSet<u64>>(),
        keep,
        "the object's batches are exactly K: every named batch and nothing else"
    );
    let before_state = cbor(&four);
    let before_book = read_field(&before_state, "book").expect("a book");
    let before = batches_of(before_book);
    let before_keep = kept_batches(before_book);
    let dropped: Vec<u64> = before
        .keys()
        .copied()
        .filter(|id| !before_keep.contains(id))
        .collect();
    assert!(
        !dropped.is_empty(),
        "the unpruned object holds batches K does not name"
    );
    for id in dropped {
        assert!(
            !actual.contains_key(&id),
            "batch {id}, outside K, was swept at the switch"
        );
    }
    for (id, at) in &actual {
        if let Some(earlier) = before.get(id) {
            assert_eq!(at, earlier, "kept batch {id} is never rewritten");
        }
    }
}

const BOUND: Duration = fbx_budget::STATEMENT_BOUND;

/// Opens its gate when dropped, so a failed assertion never leaves a planted rebuild blocked and
/// the runtime waiting for it at shutdown.
#[derive(Debug)]
struct Opens(fbx_io::RebuildGate);

impl Drop for Opens {
    fn drop(&mut self) {
        self.0.open();
    }
}

async fn wait_for(what: &str, done: impl Fn() -> bool) {
    let waiting = async {
        while !done() {
            #[expect(
                clippy::disallowed_methods,
                reason = "polls a planted gate every tick until the rebuild reaches it"
            )]
            tokio::time::sleep(fbx_budget::TICK).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), waiting)
        .await
        .unwrap_or_else(|_| panic!("{what} within 30 s"));
}

#[tokio::test]
async fn a_rebuild_held_past_the_lease_never_holds_the_writer_from_renewing() {
    let w = world().await;
    let gate = fbx_io::RebuildGate::default();
    let _opens = Opens(gate.clone());
    let db = JournalDb::connect(&w.writer_url, "a", LEASE)
        .await
        .expect("the lease is free");
    db.plant_rebuilds_for_test(vec![
        fbx_io::RebuildPlant {
            gate: Some(gate.clone()),
            ..fbx_io::RebuildPlant::default()
        },
        fbx_io::RebuildPlant::default(),
    ]);
    let mut writer = Writer::start(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start");
    handle(&mut writer, Request::OpenAccount(A)).await;
    let archiving = tokio::spawn(async move {
        let step = writer.archive().await;
        (step, writer)
    });
    wait_for("the rebuild reaches its gate", || gate.reached()).await;
    let two_thirds = LEASE / 3 * 2;
    advance_lease_clock(&w.admin_url, two_thirds).await;
    let (step, mut writer) = tokio::time::timeout(BOUND + fbx_budget::TICK, archiving)
        .await
        .expect("the archive step returns at its deadline while the rebuild is held")
        .expect("joined");
    assert!(step.is_err(), "the held rebuild's definition is late");
    writer
        .keep_lease()
        .await
        .expect("the writer renews inside its lease");
    advance_lease_clock(&w.admin_url, two_thirds).await;
    writer
        .keep_lease()
        .await
        .expect("still live: it renewed two thirds of a lease ago");
    gate.open();
}

#[derive(Debug, Clone, Default)]
struct Seen(std::sync::Arc<std::sync::Mutex<Vec<Headers>>>);

type Headers = Vec<(String, String)>;

impl aws_sdk_s3::config::Intercept for Seen {
    fn name(&self) -> &'static str {
        "the test's PutObject header log"
    }

    fn read_before_transmit(
        &self,
        context: &aws_sdk_s3::config::interceptors::BeforeTransmitInterceptorContextRef<'_>,
        _: &aws_sdk_s3::config::RuntimeComponents,
        _: &mut aws_sdk_s3::config::ConfigBag,
    ) -> Result<(), aws_sdk_s3::error::BoxError> {
        let request = context.request();
        if request.method() == "PUT" && request.uri().contains("x-id=PutObject") {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(
                    request
                        .headers()
                        .iter()
                        .map(|(k, v)| (k.to_lowercase(), v.to_owned()))
                        .collect(),
                );
        }
        Ok(())
    }
}

#[tokio::test]
async fn the_archive_parse_checksum_and_outcome_scan_run_off_the_calling_task() {
    use base64::Engine;
    use sha2::Digest;
    let w = world().await;
    let seen = Seen::default();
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
            .interceptor(seen.clone())
            .build(),
    );
    let trace = Trace::default();
    let db = JournalDb::connect(&w.writer_url, "a", LEASE)
        .await
        .expect("the lease is free")
        .traced(trace.clone());
    let mut writer = Writer::start(
        db,
        SegmentStore::new(s3.clone(), &w.bucket).traced(trace.clone()),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start");
    handle(&mut writer, Request::OpenAccount(A)).await;
    let (caller, writer) = tokio::spawn(async move {
        let caller = tokio::task::id();
        writer.archive().await.expect("archive");
        (caller, writer)
    })
    .await
    .expect("joined");
    let steps = trace.rebuild_steps();
    for op in [
        fbx_io::trace::Off::Parse,
        fbx_io::trace::Off::Sha,
        fbx_io::trace::Off::Scan,
    ] {
        let on: Vec<_> = steps
            .iter()
            .filter(|(step, _)| *step == op)
            .map(|(_, task)| *task)
            .collect();
        assert!(!on.is_empty(), "{op:?} was seen: {steps:?}");
        assert!(
            on.iter()
                .all(|task| task.is_some() && *task != Some(caller)),
            "{op:?} ran on a task of its own, not the archive's {caller}: {on:?}"
        );
    }
    let puts = seen
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert!(!puts.is_empty(), "the segment put was seen");
    assert!(
        writer.acknowledged().is_some(),
        "the segment was acknowledged"
    );
    let object = s3
        .get_object()
        .bucket(&w.bucket)
        .key(SegmentKey::new(G1, 1).to_string())
        .send()
        .await
        .expect("the segment")
        .body
        .collect()
        .await
        .expect("its bytes")
        .into_bytes();
    let ours = base64::engine::general_purpose::STANDARD.encode(sha2::Sha256::digest(&object));
    for headers in puts {
        let checksums: Vec<&(String, String)> = headers
            .iter()
            .filter(|(k, _)| {
                k.starts_with("x-amz-checksum-")
                    || k == "x-amz-sdk-checksum-algorithm"
                    || k == "x-amz-trailer"
            })
            .collect();
        assert_eq!(
            checksums,
            [&("x-amz-checksum-sha256".to_owned(), ours.clone())],
            "the only checksum is the worker's SHA-256: {headers:?}"
        );
    }
}

#[tokio::test]
async fn a_restart_over_a_large_inherited_tail_archives_it_within_the_start_bound_while_records_arrive()
 {
    let w = world().await;
    let lease = Duration::from_secs(15);
    let inherited = 12_000_u64;
    let db = JournalDb::connect(&w.writer_url, "a", lease)
        .await
        .expect("the lease is free");
    let mut killed = Writer::start(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start");
    while killed.head().seq() < inherited {
        let id = u128::from(killed.head().seq());
        handle(
            &mut killed,
            Request::OpenAccount(AccountId::new(id + 1_000_000)),
        )
        .await;
    }
    drop(killed);
    advance_lease_clock(&w.admin_url, lease + lease).await;
    let db = JournalDb::connect(&w.writer_url, "b", lease)
        .await
        .expect("the killed writer's lease has run out");
    db.plant_rebuilds_for_test(vec![fbx_io::RebuildPlant {
        parse_each: Duration::from_micros(1_500),
        ..fbx_io::RebuildPlant::default()
    }]);
    let mut writer = Writer::start(
        db,
        w.store.clone(),
        G1,
        UtcMicros::new(T0 + 100_000_000),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start");
    let admin = w.admin_url.clone();
    let clock = tokio::spawn(async move {
        loop {
            let from = std::time::Instant::now();
            #[expect(
                clippy::disallowed_methods,
                reason = "the lease clock moves with real time, a tick at a time, as a live writer's does"
            )]
            tokio::time::sleep(fbx_budget::TICK).await;
            advance_lease_clock(&admin, from.elapsed()).await;
        }
    });
    let started = std::time::Instant::now();
    let mut opened = 0_u64;
    while writer.acknowledged().map_or(0, |c| c.position.seq()) < inherited {
        assert!(
            started.elapsed() < fbx_budget::START_BOUND,
            "the inherited tail is acknowledged within the start bound; acknowledged {:?}",
            writer.acknowledged()
        );
        let due = u64::try_from(started.elapsed().as_millis()).expect("millis") * 150 / 1_000;
        while opened < due {
            opened += 1;
            handle(
                &mut writer,
                Request::OpenAccount(AccountId::new(u128::from(1_000 + opened))),
            )
            .await;
        }
        let _ = writer.archive().await;
        assert!(!writer.is_stopped(), "the writer keeps its lease");
    }
    clock.abort();
}

/// Encoding 4 of [`switch_scene`]'s head, written by a twin world, and that head.
async fn scene_four(twin: &World) -> (Position, Vec<u8>) {
    let mut same = switch_scene(twin).await;
    let at = same
        .snapshot(UtcMicros::new(T0 + 190_000_000))
        .await
        .expect("the twin's snapshot at the scene's head");
    let four = twin.store.snapshot(at).await.expect("get").expect("there");
    same.release()
        .await
        .expect("a clean stop gives the lease back");
    (at, four)
}

/// The batch keys an encoding-5 object at `at` holds and the set K its own state names.
async fn object_batches_and_keep(
    store: &SegmentStore,
    at: Position,
) -> (
    std::collections::BTreeSet<u64>,
    std::collections::BTreeSet<u64>,
    u64,
) {
    let object = cbor(&store.snapshot(at).await.expect("get").expect("there"));
    let format = read_field(&object, "format")
        .and_then(ciborium::Value::as_integer)
        .and_then(|n| u64::try_from(n).ok())
        .expect("a format");
    let book = read_field(&object, "book").expect("a book");
    (
        batches_of(book).keys().copied().collect(),
        kept_batches(book),
        format,
    )
}

/// A full replay of `w`'s journal, from a copy of it: its engine and the batch entries its book
/// holds. The replay re-encodes every snapshot record and refuses one whose digest differs.
async fn full_replay_of(w: &World) -> (fbx_core::engine::Engine, usize) {
    let copy = journal_copy(w).await;
    let db = JournalDb::connect(&copy.writer_url, "full", LEASE)
        .await
        .expect("the lease is free");
    let full = Writer::start_from_launch(
        db,
        copy.store.clone(),
        G1,
        UtcMicros::new(T0),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("the whole journal replays, every snapshot digest with it");
    let seen = (full.engine().clone(), full.batches_held());
    full.release()
        .await
        .expect("a clean stop gives the lease back");
    seen
}

#[tokio::test]
async fn s2b_makes_the_switch_at_its_first_format_2_snapshot() {
    let w = world().await;
    let twin = world().await;
    let (at, four) = Box::pin(scene_four(&twin)).await;
    let mut writer = switch_scene(&w).await;
    writer.set_pruned_snapshots(true);
    assert!(writer.pruned_snapshots(), "the setting reads back");
    let held_before = writer.batches_held();
    let covers = writer
        .snapshot(UtcMicros::new(T0 + 190_000_000))
        .await
        .expect("the switch");
    assert_eq!(covers, at, "the switch covers the scene's head");
    let Body::Snapshot {
        format,
        digest: named,
        ..
    } = last_body(&writer).await
    else {
        panic!("a snapshot record")
    };
    assert_eq!(format, 5, "S2b's first format-2 snapshot is encoding 5");
    let five = encoding_5_object(&four);
    assert_eq!(
        named,
        digest(&five),
        "the switch names encoding 5 of the state it covers: encoding 4 projected to K"
    );
    let (kept, keep, _) = object_batches_and_keep(&w.store, covers).await;
    assert_eq!(kept, keep, "the switch's object holds K's batches alone");
    assert!(
        held_before > keep.len(),
        "before the switch the book held batches outside K: {held_before} of {}",
        keep.len()
    );
    assert_eq!(
        writer.batches_held(),
        keep.len(),
        "after the switch the live book holds K's batches alone"
    );
    writer.set_pruned_snapshots(false);
    accepted(&mut writer, place(A, 14, Side::Buy, 9_400_000, 1)).await;
    let next = writer
        .snapshot(UtcMicros::new(T0 + 190_000_300))
        .await
        .expect("a snapshot after the switch");
    let Body::Snapshot { format, .. } = last_body(&writer).await else {
        panic!("a snapshot record")
    };
    assert_eq!(
        format, 5,
        "a switched book writes encoding 5 with the setting off"
    );
    let (kept, keep, _) = object_batches_and_keep(&w.store, next).await;
    assert_eq!(kept, keep, "the next object holds K's batches alone");
    assert_eq!(
        writer.check_snapshots().await.expect("checked"),
        Vec::new(),
        "both encoding-5 objects decode"
    );
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
}

#[tokio::test]
async fn the_live_writers_book_and_a_full_replays_book_are_equal_across_the_switch() {
    let w = world().await;
    let mut writer = switch_scene(&w).await;
    writer.set_pruned_snapshots(true);
    writer
        .snapshot(UtcMicros::new(T0 + 190_000_000))
        .await
        .expect("the switch");
    crossing(&mut writer, 14, T0 + 240_000_000).await;
    writer
        .outcome(UtcMicros::new(T0 + 240_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("a clearing outcome after the switch");
    accepted(&mut writer, place(A, 15, Side::Buy, 9_600_000, 1)).await;
    writer
        .snapshot(UtcMicros::new(T0 + 240_000_300))
        .await
        .expect("an encoding-5 snapshot after the switch");
    writer
        .seal(
            UtcMicros::new(T0 + 245_000_000),
            UtcMicros::new(T0 + 245_000_100),
            REF,
        )
        .await
        .expect("a seal");
    writer
        .outcome(UtcMicros::new(T0 + 245_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("an outcome");
    let engine = writer.engine().clone();
    let held = writer.batches_held();
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let (full, full_held) = full_replay_of(&w).await;
    assert_eq!(full, engine, "a full replay meets the live writer's engine");
    assert_eq!(
        full_held, held,
        "a full replay prunes at the switch record to the live writer's batch map"
    );
}

#[tokio::test]
async fn a_rollback_from_s2b_to_s2a_writes_encoding_5_and_never_4() {
    let w = world().await;
    let mut writer = switch_scene(&w).await;
    writer.set_pruned_snapshots(true);
    let covers = writer
        .snapshot(UtcMicros::new(T0 + 190_000_000))
        .await
        .expect("the switch");
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut back = w
        .start_format_2_with("b", signed_custody(regtest()))
        .await
        .expect("S2a starts across the switch S2b made");
    assert!(!back.pruned_snapshots(), "S2a: the setting is off");
    assert_eq!(
        back.restored_from(),
        Some(covers),
        "S2a started from the switch's object"
    );
    accepted(&mut back, place(A, 14, Side::Buy, 9_400_000, 1)).await;
    let next = back
        .snapshot(UtcMicros::new(T0 + 240_000_300))
        .await
        .expect("S2a's snapshot after the switch");
    let Body::Snapshot { format, .. } = last_body(&back).await else {
        panic!("a snapshot record")
    };
    assert_eq!(
        format, 5,
        "S2a writes encoding 5 after S2b's switch, never 4"
    );
    let (kept, keep, _) = object_batches_and_keep(&w.store, next).await;
    assert_eq!(kept, keep, "and its object holds K's batches alone");
    assert_eq!(
        back.check_snapshots().await.expect("checked"),
        Vec::new(),
        "every object the journal names decodes"
    );
    back.release()
        .await
        .expect("a clean stop gives the lease back");
}

#[tokio::test]
async fn a_writer_that_dies_inside_the_switchs_sweep_leaves_a_journal_any_successor_restores_as_a_full_replay()
 {
    for successor_prunes in [true, false] {
        let w = world().await;
        let mut writer = switch_scene(&w).await;
        writer.set_pruned_snapshots(true);
        let fired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let seen = std::sync::Arc::clone(&fired);
        let died = tokio::spawn(async move {
            let mut stop = move || {
                seen.store(true, std::sync::atomic::Ordering::SeqCst);
                panic!("the writer dies half way through the switch's sweep");
            };
            writer
                .snapshot_with(UtcMicros::new(T0 + 190_000_000), &mut stop)
                .await
                .map(|_| ())
        })
        .await;
        assert!(
            died.as_ref().is_err_and(tokio::task::JoinError::is_panic),
            "the writer died inside the step: {died:?}"
        );
        assert!(
            fired.load(std::sync::atomic::Ordering::SeqCst),
            "the stop point inside the sweep was reached"
        );
        advance_lease_clock(&w.admin_url, PAST_LEASE).await;
        let db = JournalDb::connect(&w.writer_url, "scan", LEASE)
            .await
            .expect("the dead writer's lease lapsed");
        let switch = db
            .records(1)
            .await
            .expect("records")
            .iter()
            .rev()
            .find_map(|r| match &r.body {
                Body::Snapshot {
                    covers, format: 5, ..
                } => Some(*covers),
                _ => None,
            });
        db.release()
            .await
            .expect("a clean stop gives the lease back");
        let switch = switch.expect("the switch record committed before the sweep began");
        let mut next = w
            .start_format_2_with("successor", signed_custody(regtest()))
            .await
            .expect("a successor starts after the dead writer's lease lapsed");
        next.set_pruned_snapshots(successor_prunes);
        assert_eq!(
            next.restored_from(),
            Some(switch),
            "the successor started from the switch's object (setting {successor_prunes})"
        );
        accepted(&mut next, place(A, 14, Side::Buy, 9_400_000, 1)).await;
        next.snapshot(UtcMicros::new(T0 + 240_000_300))
            .await
            .expect("the successor's next snapshot");
        let Body::Snapshot { format, .. } = last_body(&next).await else {
            panic!("a snapshot record")
        };
        assert_eq!(
            format, 5,
            "the successor stays switched (setting {successor_prunes})"
        );
        let engine = next.engine().clone();
        let held = next.batches_held();
        next.release()
            .await
            .expect("a clean stop gives the lease back");
        let (full, full_held) = full_replay_of(&w).await;
        assert_eq!(
            full, engine,
            "the successor's engine is a full replay's (setting {successor_prunes})"
        );
        assert_eq!(
            full_held, held,
            "the successor's batch map is a full replay's (setting {successor_prunes})"
        );
    }
}

#[tokio::test]
async fn a_switch_whose_put_is_refused_prunes_nothing_and_the_next_snapshot_switches() {
    let w = world().await;
    let mut writer = switch_scene(&w).await;
    writer.set_pruned_snapshots(true);
    let held = writer.batches_held();
    let covers = writer.head();
    w.store
        .put_snapshot(covers, b"not the switch's object", UtcMicros::new(T0))
        .await
        .expect("other bytes at the switch's key");
    let e = writer
        .snapshot(UtcMicros::new(T0 + 190_000_000))
        .await
        .expect_err("the switch's put finds other bytes");
    assert!(e.is_integrity_breach(), "an integrity breach, not {e}");
    assert_eq!(
        writer.batches_held(),
        held,
        "a switch whose record never committed prunes nothing"
    );
    let engine = writer.engine().clone();
    drop(writer);
    advance_lease_clock(&w.admin_url, PAST_LEASE).await;
    let db = JournalDb::connect(&w.writer_url, "scan", LEASE)
        .await
        .expect("the stopped writer's lease lapsed");
    let switched = db
        .records(1)
        .await
        .expect("records")
        .iter()
        .any(|r| matches!(r.body, Body::Snapshot { format: 5, .. }));
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    assert!(!switched, "the journal holds no switch");
    let mut next = w
        .start_format_2_with("successor", signed_custody(regtest()))
        .await
        .expect("a successor starts on the journal without the switch");
    assert_eq!(next.engine(), &engine, "nothing was dropped");
    assert_eq!(
        next.batches_held(),
        held,
        "the successor's book is unpruned"
    );
    next.set_pruned_snapshots(true);
    accepted(&mut next, place(A, 14, Side::Buy, 9_400_000, 1)).await;
    next.snapshot(UtcMicros::new(T0 + 240_000_300))
        .await
        .expect("the next snapshot retries the switch");
    let Body::Snapshot { format, .. } = last_body(&next).await else {
        panic!("a snapshot record")
    };
    assert_eq!(format, 5, "the next snapshot is the switch");
    assert!(next.batches_held() < held, "and it pruned");
    let engine = next.engine().clone();
    let pruned = next.batches_held();
    next.release()
        .await
        .expect("a clean stop gives the lease back");
    let (full, full_held) = full_replay_of(&w).await;
    assert_eq!(full, engine, "a full replay meets the successor's engine");
    assert_eq!(full_held, pruned, "and its batch map");
}

/// Plan 1zzc section 15, PR E review round 1 (Codex P2, issue #495): a recovery call with
/// receipt gas on a Bitcoin rail, as the `recovered` route sends one, is refused by the
/// completion's check, writes nothing and moves nothing: a snapshot right after it is reached by a
/// full replay from the launch.
#[tokio::test]
async fn a_recovery_with_gas_on_bitcoin_is_refused_and_moves_nothing() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, W27_SENT_AT).await;
    let bump = w27_ambiguous_with_bump(&mut writer, false).await;
    let count = writer.records().await.expect("records").len();
    refused_because(
        "a recovery completion with gas on Bitcoin",
        writer
            .recovery_prepared_with_gas(
                bump.event.clone(),
                Landing {
                    attempt: 2,
                    txid: bump.txid,
                    block: block(870_013),
                    network_fee: 21_000,
                },
                fbx_server::Gas {
                    used: 21_000,
                    price: 1,
                },
                pilot_later(),
            )
            .await,
        "receipt gas only on an Ethereum rail",
    );
    assert_eq!(
        writer.records().await.expect("records").len(),
        count,
        "the refusal writes nothing"
    );
    snapshot_after_the_refusal(&mut writer).await;
    let count = writer.records().await.expect("records").len();
    writer.release().await.expect("a clean stop");
    replays_every_snapshot_from_the_launch(&w, count).await;
}

/// Plan 1zzc section 15 (PR E review, question i): a recovery call whose final completion names
/// another attempt than its preparation, here the send's own completion beside the bump's
/// preparation, is refused before anything is checked or written, since replay refuses such a
/// transaction; the bump's own recovery is then taken and every snapshot replays.
#[tokio::test]
async fn a_recovery_whose_final_outcome_names_another_attempt_is_refused() {
    let w = world().await;
    let mut writer = mainnet_writer(&w, W27_SENT_AT).await;
    let bump = w27_ambiguous_with_bump(&mut writer, false).await;
    let count = writer.records().await.expect("records").len();
    refused_because(
        "a recovery of the bump with the send's completion",
        writer
            .recovery_prepared(
                bump.event.clone(),
                Landing {
                    attempt: 1,
                    txid: txid32(W27_SEND_TXID),
                    block: block(870_013),
                    network_fee: 1_410,
                },
                pilot_later(),
            )
            .await,
        "a recovery's final outcome names another attempt than its preparation",
    );
    assert_eq!(
        writer.records().await.expect("records").len(),
        count,
        "the refusal writes nothing"
    );
    w27_recovered(&mut writer, &bump).await;
    let count = writer.records().await.expect("records").len();
    writer.release().await.expect("a clean stop");
    replays_every_snapshot_from_the_launch(&w, count).await;
}

#[tokio::test]
async fn replay_refuses_a_seal_naming_rule_version_3_outside_a_format_3_generation() {
    let w = world().await;
    w.start("a")
        .await
        .release()
        .await
        .expect("a clean stop gives the lease back");
    assert!(
        !starts_after_a_forged_seal(&w, RecordFormat::One, 3, "b").await,
        "a format-1 seal naming 3"
    );
    let w = world().await;
    w.start("a")
        .await
        .release()
        .await
        .expect("a clean stop gives the lease back");
    w.start_format_2_with("b", signed_custody(regtest()))
        .await
        .expect("the upgrade")
        .release()
        .await
        .expect("a clean stop gives the lease back");
    assert!(
        !starts_after_a_forged_seal(&w, RecordFormat::Two, 3, "c").await,
        "a format-2 seal naming 3"
    );
}

#[tokio::test]
async fn a_format_2_chain_names_rule_version_1_then_2_in_its_seals_and_prices_a_resting_fill_at_the_aggressors_limit()
 {
    let w = world().await;
    let mut first = w.start("a").await;
    for account in [A, B] {
        handle(&mut first, Request::OpenAccount(account)).await;
        handle(&mut first, Request::Faucet(account, 0)).await;
    }
    first
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let mut writer = w.start_format_2("b", G2).await;
    accepted(&mut writer, place(B, 1, Side::Sell, 10_000_000, 1)).await;
    writer
        .seal(
            UtcMicros::new(T0 + 30_000_000),
            UtcMicros::new(T0 + 30_000_100),
            REF,
        )
        .await
        .expect("seal");
    writer
        .outcome(UtcMicros::new(T0 + 30_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("no trade, the offer rests");
    accepted(&mut writer, place(A, 1, Side::Buy, 10_500_000, 1)).await;
    writer
        .seal(
            UtcMicros::new(T0 + 60_000_000),
            UtcMicros::new(T0 + 60_000_100),
            REF,
        )
        .await
        .expect("seal");
    writer
        .outcome(UtcMicros::new(T0 + 60_000_200), TEST_CLOCK_ERROR_NS)
        .await
        .expect("outcome");
    let records = writer.records().await.expect("records");
    let versions: Vec<u32> = records
        .iter()
        .filter_map(|r| match r.body {
            Body::Seal { rule_version, .. } => Some(rule_version),
            _ => None,
        })
        .collect();
    assert_eq!(
        versions,
        vec![1, 2],
        "the batch open at the upgrade, then version 2"
    );
    let prices: Vec<u64> = records
        .iter()
        .filter_map(|r| match r.body {
            Body::Outcome {
                outcome: fbx_journal::RecordedOutcome::Clear { price, .. },
                ..
            } => Some(price.ticks()),
            _ => None,
        })
        .collect();
    assert_eq!(
        prices,
        vec![10_500_000],
        "today's price, the aggressor's limit"
    );
    writer
        .release()
        .await
        .expect("a clean stop gives the lease back");
    let again = w.start_format_2("c", G3).await;
    assert_eq!(
        again.records().await.expect("records"),
        records,
        "the chain replays"
    );
}
