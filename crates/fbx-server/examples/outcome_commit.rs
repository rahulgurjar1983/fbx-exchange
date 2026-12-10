//! The settlement transaction of a book in which every open order fills (spec 1zu section 13).
//!
//! For each book size N, on the test database and bucket of `check/test_env.sh`: N accounts
//! each place one order in one batch. Half sell one lot each, good till cancelled, below the
//! reference at distinct prices; the other half buy two lots each, immediate or cancel, all at one
//! price above it, so the buyers ask for twice what the sellers offer and each buy that fills only
//! in part expires the rest (the kinds line says what the outcome wrote). Five batches run under
//! bounds that never fire and give the records the outcome's transaction writes, by kind, the writer's time for
//! `Writer::outcome`, and the database's own time for the transaction's one `fbx_append`
//! (`pg_stat_user_functions` with `track_functions`, read once the writer's session has ended, so
//! that each batch's seal and outcome are the only two appends counted). A sixth runs under the
//! production bounds (`JournalBounds::PRODUCTION`, the 2 s `transaction_timeout`), and if that
//! outcome fails, a start under the same bounds tries it again.
//!
//! `cargo run --release --locked -p fbx-server --example outcome_commit [N]...`

use std::collections::BTreeMap;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use aws_sdk_s3::Client as S3;
use aws_sdk_s3::config::{BehaviorVersion, Credentials, Region};
use aws_sdk_s3::types::{
    DefaultRetention, ObjectLockConfiguration, ObjectLockEnabled, ObjectLockRetentionMode,
    ObjectLockRule,
};
use fbx_core::engine::{Place, Reply, TimeInForce};
use fbx_core::{AccountId, Lots, Price, Side};
use fbx_io::{JournalBounds, JournalDb, SegmentStore, install};
use fbx_journal::{Generation, UtcMicros};
use fbx_server::{Request, Writer};
use fbx_test_db::{Dropped, advance_lease_clock, freeze_lease_clock};
use rand::Rng;
use tokio_postgres::NoTls;

const SIZES: [usize; 5] = [500, 1_000, 2_000, 5_000, 10_000];
const RUNS: u64 = 5;
const T0: u64 = 1_793_836_800_000_000;
const REF: u64 = 10_000_000;
const CLOCK_ERROR_NS: u64 = 1_000;
const LEASE: Duration = Duration::from_secs(5);
const G1: Generation = Generation::new(0x6f1c_3e2a_9b8d_4f7e_0a1b_2c3d_4e5f_6071);

fn env(name: &str) -> String {
    std::env::var(name)
        .unwrap_or_else(|_| panic!("{name} is required: eval \"$(check/test_env.sh)\" first"))
}

struct World {
    role: String,
    writer_url: String,
    admin_url: String,
    store: SegmentStore,
    _database: Dropped,
}

async fn connect(url: &str) -> tokio_postgres::Client {
    let (client, connection) = tokio_postgres::connect(url, NoTls)
        .await
        .expect("PostgreSQL accepts the connection");
    tokio::spawn(connection);
    client
}

async fn world() -> World {
    let tag: u64 = rand::rng().random();
    let base = env("FBX_TEST_DATABASE_URL");
    let name = format!("fbx_measure_{tag:016x}");
    let root = connect(&base).await;
    root.batch_execute(&format!("CREATE DATABASE {name}"))
        .await
        .expect("a database");
    root.batch_execute(&format!(
        "ALTER DATABASE {name} SET track_functions = 'all'"
    ))
    .await
    .expect("a database that counts its functions' time");
    let database = Dropped::new(&base, &name);
    let (prefix, _) = base.rsplit_once('/').expect("a URL with a database");
    let admin_url = format!("{prefix}/{name}");
    let role = format!("fbx_writer_{tag:016x}");
    let password = format!("pw{tag:016x}");
    install(&mut connect(&admin_url).await, &role, &password)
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
                "measure",
            ))
            .force_path_style(true)
            .build(),
    );
    let bucket = format!("fbx-measure-{tag:016x}");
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
        role,
        admin_url,
        store: SegmentStore::new(s3, &bucket),
        _database: database,
    }
}

impl World {
    async fn start(&self, holder: &str, bounds: JournalBounds) -> Result<Writer, String> {
        let db = JournalDb::connect_with(&self.writer_url, holder, LEASE, bounds)
            .await
            .map_err(|e| format!("connect: {e}"))?;
        Writer::start(
            db,
            self.store.clone(),
            G1,
            UtcMicros::new(T0),
            CLOCK_ERROR_NS,
        )
        .await
        .map_err(|e| format!("start: {e}"))
    }

    /// The calls of `fbx_append` and their total time in microseconds, once no session of the
    /// writer's role is left, so each ended session has flushed its counts.
    async fn appends(&self) -> (i64, i64) {
        let admin = connect(&self.admin_url).await;
        loop {
            let left: i64 = admin
                .query_one(
                    "SELECT count(*) FROM pg_stat_activity WHERE usename = $1",
                    &[&self.role],
                )
                .await
                .expect("the sessions")
                .get(0);
            if left == 0 {
                break;
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "waits for the writer's ended sessions to leave pg_stat_activity"
            )]
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let row = admin
            .query_one(
                "SELECT calls, (total_time * 1000)::bigint FROM pg_stat_user_functions \
                 WHERE funcname = 'fbx_append'",
                &[],
            )
            .await
            .expect("fbx_append is counted");
        (row.get(0), row.get(1))
    }
}

async fn handle(writer: &mut Writer, request: Request) -> Reply {
    writer
        .handle(request, UtcMicros::new(T0 + 1_000), Some(Price::new(REF)))
        .await
        .expect("a request")
        .answer
        .reply
}

fn account(i: usize) -> AccountId {
    AccountId::new(u128::try_from(i).expect("a count") + 1)
}

async fn place(writer: &mut Writer, n: usize, round: u64) {
    let half = n / 2;
    let mut sold = 0;
    for i in 0..n {
        if (i < half) == (round % 2 == 1) {
            let sell = (
                Side::Sell,
                REF - 1 - sold,
                1,
                TimeInForce::GoodTillCancelled,
            );
            order(writer, i, round, sell).await;
            sold += 1;
        } else {
            let buy = (Side::Buy, REF + 1, 2, TimeInForce::ImmediateOrCancel);
            order(writer, i, round, buy).await;
        }
    }
}

async fn order(
    writer: &mut Writer,
    i: usize,
    round: u64,
    (side, price, lots, tif): (Side, u64, u64, TimeInForce),
) {
    let reply = handle(
        writer,
        Request::Place(Place {
            account: account(i),
            client_id: round + 1,
            side,
            price: Price::new(price),
            lots: Lots::new(lots),
            tif,
        }),
    )
    .await;
    assert!(
        matches!(reply, Reply::Accepted { .. }),
        "order {i} of round {round}: {reply:?}"
    );
}

async fn seal(writer: &mut Writer, slot: u64) -> UtcMicros {
    let scheduled = T0 + 60_000_000 * (slot + 1);
    writer
        .seal(
            UtcMicros::new(scheduled),
            UtcMicros::new(scheduled + 100),
            Some(Price::new(REF)),
        )
        .await
        .expect("seal");
    UtcMicros::new(scheduled + 200)
}

struct Settled {
    records: u64,
    took: Duration,
}

async fn settle(writer: &mut Writer, at: UtcMicros) -> Result<Settled, (String, Duration)> {
    let before = writer.head().seq();
    let started = Instant::now();
    let result = writer.outcome(at, CLOCK_ERROR_NS).await;
    let took = started.elapsed();
    result.map_err(|e| (e.to_string(), took))?;
    Ok(Settled {
        records: writer.head().seq() - before,
        took,
    })
}

async fn kinds(writer: &Writer, after: u64) -> BTreeMap<String, u64> {
    let mut by_kind = BTreeMap::new();
    for record in writer.records().await.expect("records") {
        if record.position.seq() <= after {
            continue;
        }
        let line: serde_json::Value =
            serde_json::from_str(&record.to_line().expect("a line")).expect("a JSON line");
        let kind = line["kind"].as_str().expect("a kind").to_owned();
        *by_kind.entry(kind).or_insert(0) += 1;
    }
    by_kind
}

fn ms(d: Duration) -> u128 {
    d.as_millis()
}

async fn patient(w: &World) -> Writer {
    w.start("patient", JournalBounds::patient())
        .await
        .expect("a start")
}

async fn measure(n: usize) -> bool {
    let w = world().await;
    let mut writer = patient(&w).await;
    for i in 0..n {
        assert_eq!(
            handle(&mut writer, Request::OpenAccount(account(i))).await,
            Reply::Done
        );
        handle(&mut writer, Request::Faucet(account(i), 0)).await;
    }
    let mut times = Vec::new();
    let mut database = Vec::new();
    let mut records = Vec::new();
    let mut counted = true;
    for round in 0..RUNS {
        place(&mut writer, n, round).await;
        writer.release().await.expect("a clean stop");
        let (calls, micros) = w.appends().await;
        let mut settling = patient(&w).await;
        let at = seal(&mut settling, round).await;
        let sealed = settling.head().seq();
        let settled = settle(&mut settling, at)
            .await
            .unwrap_or_else(|(e, _)| panic!("a patient outcome: {e}"));
        if round == 0 {
            println!("N={n} kinds {:?}", kinds(&settling, sealed).await);
        }
        settling.release().await.expect("a clean stop");
        let (calls_after, micros_after) = w.appends().await;
        counted &= calls_after - calls == 2;
        database.push(Duration::from_micros(
            u64::try_from(micros_after - micros).expect("a time"),
        ));
        records.push(settled.records);
        times.push(settled.took);
        writer = patient(&w).await;
    }
    writer.release().await.expect("a clean stop");
    times.sort();
    database.sort();
    let median = times[times.len() / 2];
    let worst = times[times.len() - 1];
    let rows = records[0];
    let same = records.iter().all(|r| *r == rows);
    let mut production = w
        .start("production", JournalBounds::PRODUCTION)
        .await
        .expect("a production start");
    place(&mut production, n, RUNS).await;
    let at = seal(&mut production, RUNS).await;
    let (verdict, restart) = match settle(&mut production, at).await {
        Ok(s) => (format!("commits in {} ms", ms(s.took)), String::from("-")),
        Err((e, took)) => {
            drop(production);
            advance_lease_clock(&w.admin_url, LEASE * 2).await;
            let started = Instant::now();
            let again = w.start("restart", JournalBounds::PRODUCTION).await;
            let restart = match again {
                Ok(_) => format!("start settles it in {} ms", ms(started.elapsed())),
                Err(e) => format!("start fails after {} ms: {e}", ms(started.elapsed())),
            };
            (format!("FAILS after {} ms: {e}", ms(took)), restart)
        }
    };
    let db_median = database[database.len() / 2];
    println!(
        "| {n} | {rows}{} | {} | {} | {} | {} | {} | {verdict} | {restart} |",
        if same { "" } else { " (varied)" },
        ms(median),
        ms(worst),
        ms(db_median),
        ms(database[database.len() - 1]),
        db_median.as_micros() / u128::from(rows),
    );
    if !counted {
        println!("N={n}: a batch's seal and outcome were not the only two appends counted");
    }
    same && counted
}

#[tokio::main]
async fn main() -> ExitCode {
    let sizes: Vec<usize> = std::env::args()
        .skip(1)
        .map(|a| a.parse().expect("a book size"))
        .collect();
    let sizes = if sizes.is_empty() {
        SIZES.to_vec()
    } else {
        sizes
    };
    println!(
        "| N | records in the outcome's transaction | Writer::outcome median ms ({RUNS} runs) | worst ms | database median ms (seal and outcome appends) | worst ms | database microseconds per record (median) | under the production bounds | the start after |"
    );
    println!("| --- | --- | --- | --- | --- | --- | --- | --- | --- |");
    let mut steady = true;
    for n in sizes {
        steady &= Box::pin(measure(n)).await;
    }
    if steady {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
