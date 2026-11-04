#![doc = "The writer against `PostgreSQL` 17 and `MinIO`: journaling, restart by replay, and the outcome after a crash (spec 1 Records 3 and 4)."]

use std::time::Duration;

use aws_sdk_s3::Client as S3;
use aws_sdk_s3::config::{BehaviorVersion, Credentials, Region};
use aws_sdk_s3::types::{
    DefaultRetention, ObjectLockConfiguration, ObjectLockEnabled, ObjectLockRetentionMode,
    ObjectLockRule,
};
use fbx_core::engine::{Place, Reject, Reply, TimeInForce};
use fbx_core::{AccountId, Lots, OrderId, Price, Side};
use fbx_io::{JournalDb, SegmentStore, install};
use fbx_journal::{Body, Checkpoint, Generation, UtcMicros, walk};
use fbx_server::{Request, Writer};
use rand::Rng;
use tokio_postgres::{Client, NoTls};

const G1: Generation = Generation::new(0x6f1c_3e2a_9b8d_4f7e_0a1b_2c3d_4e5f_6071);
const T0: u64 = 1_793_836_800_000_000;
const REF: Option<Price> = Some(Price::new(10_000_000));
const A: AccountId = AccountId::new(1);
const B: AccountId = AccountId::new(2);
const LEASE: Duration = Duration::from_secs(3);
const PAST_LEASE: Duration = Duration::from_millis(3500);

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
    store: SegmentStore,
}

async fn world() -> World {
    let tag: u64 = rand::rng().random();
    let base = env("FBX_TEST_DATABASE_URL");
    let root = connect(&base).await;
    let name = format!("fbx_test_{tag:016x}");
    root.batch_execute(&format!("CREATE DATABASE {name}"))
        .await
        .expect("a test database");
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
        store: SegmentStore::new(s3, &bucket),
    }
}

impl World {
    async fn start(&self, holder: &str) -> Writer {
        let db = JournalDb::connect(&self.writer_url, holder, LEASE)
            .await
            .expect("the lease is free");
        Writer::start(db, self.store.clone(), G1, UtcMicros::new(T0))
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
    w.outcome(UtcMicros::new(T0 + 60_000_200))
        .await
        .expect("outcome");
    accepted(w, place(B, 2, Side::Sell, 10_400_000, 3)).await;
}

#[tokio::test]
async fn a_restart_replays_the_journal_into_the_same_engine() {
    let w = world().await;
    let mut first = w.start("a").await;
    session(&mut first).await;
    let before = first.engine().clone();
    drop(first);
    tokio::time::sleep(PAST_LEASE).await;
    let second = w.start("b").await;
    assert_eq!(second.engine(), &before);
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
    tokio::time::sleep(PAST_LEASE).await;
    let restarted = w.start("b").await;
    assert!(
        !restarted.engine().is_sealed(),
        "the restart computed the outcome"
    );
    assert_eq!(restarted.engine().funds(A).btc_available_lots, 1_005);
    drop(restarted);
    tokio::time::sleep(PAST_LEASE).await;
    let again = w.start("c").await;
    assert_eq!(
        again.engine().funds(A).btc_available_lots,
        1_005,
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
    drop(first);
    tokio::time::sleep(PAST_LEASE).await;
    let mut second = w.start("b").await;
    assert_eq!(
        handle(&mut second, place(A, 7, Side::Buy, 10_000_000, 5)).await,
        Reply::Accepted { order }
    );
    assert_eq!(
        handle(&mut second, place(A, 8, Side::Buy, 10_000_000, 1)).await,
        Reply::Rejected(Reject::Funds),
        "a rejection is remembered too"
    );
    assert_eq!(second.engine().open_orders(A).len(), 1);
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
    );
    assert_eq!(walked.records, records);
}
