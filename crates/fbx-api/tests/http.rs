#![doc = "The HTTP API with signed keys (spec 1 part 2, \"Signing a request\", \"Endpoints\", \"Limits\")."]

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aws_sdk_s3::Client as S3;
use aws_sdk_s3::config::{BehaviorVersion, Credentials, Region};
use aws_sdk_s3::types::{
    DefaultRetention, ObjectLockConfiguration, ObjectLockEnabled, ObjectLockRetentionMode,
    ObjectLockRule,
};
use ed25519_dalek::{Signer, SigningKey};
use fbx_api::auth::Holdings;
use fbx_api::http::{App, AppConfig, CsrfKeys, SessionConfig, Startup, TrustedHop};
use fbx_api::keys::{Fence, FenceHook, FencePoint, Keys, MasterKey, Permissions, Scope};
use fbx_api::signing::{hex, sign};
use fbx_api::{
    BackupSource, Clock, ClockHealth, CustodyError, FixedFeed, ManualClock, Quote, Refusal,
    ServiceConfig, SystemClock,
};
use fbx_core::{AccountId, Price};
use fbx_io::{ArchiveReader, JournalBounds, JournalDb, SegmentStore, install};
use fbx_journal::{
    AdjustReason, Asset, AssetLimits, AttemptKind, Block, Body, BroadcastResult, Chain, Checkpoint,
    Custody, CustodyEvent, Feed, Generation, Identity, Limits, MarketLimits, OperatorKey,
    OperatorSignature, PilotBlock, PilotEvent, PilotKind, PilotSignature, Position, ProofAttempt,
    Record, RecordFormat, RecordHash, SNAPSHOT_FORMAT_2, Segment, SegmentKey, Spender, Stop,
    UtcMicros, walk,
};
use fbx_server::{AccountOpenMax, BookOpenMax, Landing, Request, Writer};
use fbx_test_db::Dropped;
use rand::RngExt;
use serde_json::{Value, json};
use tokio_postgres::{Client, NoTls};

mod agent_league;
mod batch_start;

/// The one list of internal calls the acceptance matrix runs (spec 1o Done when 15, 17, 20 and
/// 22).
mod house_journey;
mod house_routes;
mod internal_calls;
mod read_journal;

const TEST_CLOCK_ERROR_NS: u64 = 1_000;
const G1: Generation = Generation::new(0x6f1c_3e2a_9b8d_4f7e_0a1b_2c3d_4e5f_6071);
const A: AccountId = AccountId::new(1);
const B: AccountId = AccountId::new(2);
const C: AccountId = AccountId::new(3);
const LEASE: Duration = Duration::from_secs(5);
const HEALTHY: ClockHealth = ClockHealth {
    offset_ns: 0,
    error_ns: 1_000,
    synced: true,
};

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| {
        panic!("{name} must be set: run `env=$(check/test_env.sh) && eval \"$env\"` first")
    })
}

async fn connect(url: &str) -> Client {
    let (client, connection) = tokio_postgres::connect(url, NoTls)
        .await
        .expect("PostgreSQL accepts the connection");
    tokio::spawn(connection);
    client
}

async fn database(tag: u64, what: &str) -> (String, Dropped) {
    let base = env("FBX_TEST_DATABASE_URL");
    let root = connect(&base).await;
    let name = format!("fbx_{what}_{tag:016x}");
    root.batch_execute(&format!("CREATE DATABASE {name}"))
        .await
        .expect("a test database");
    let (prefix, _) = base.rsplit_once('/').expect("a URL with a database");
    (format!("{prefix}/{name}"), Dropped::new(&base, &name))
}

fn with_role(url: &str, role: &str, password: &str) -> String {
    let (scheme, rest) = url.split_once("://").expect("a URL");
    let (_, host) = rest.split_once('@').expect("credentials");
    format!("{scheme}://{role}:{password}@{host}")
}

fn s3_at(endpoint: &str) -> S3 {
    S3::from_conf(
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
    )
}

async fn make_bucket(s3: &S3, name: &str) {
    s3.create_bucket()
        .bucket(name)
        .object_lock_enabled_for_bucket(true)
        .send()
        .await
        .expect("a bucket");
    s3.put_object_lock_configuration()
        .bucket(name)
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
        .expect("retention");
}

/// A TCP proxy in front of `MinIO` or `PostgreSQL`, so a test can cut it off, bring it back, or
/// leave its open connections silent.
struct Cut {
    addr: SocketAddr,
    blocked: Arc<AtomicBool>,
    stalled: Arc<AtomicBool>,
    quiet: tokio::sync::watch::Sender<bool>,
    arrived: Arc<std::sync::atomic::AtomicUsize>,
    refused: Arc<std::sync::atomic::AtomicUsize>,
    hold: tokio::sync::watch::Sender<bool>,
    links: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
}

impl Cut {
    async fn new(upstream: String) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a port");
        let addr = listener.local_addr().expect("an address");
        let blocked = Arc::new(AtomicBool::new(false));
        let stalled = Arc::new(AtomicBool::new(false));
        let links: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>> = Arc::default();
        let quiet = tokio::sync::watch::Sender::new(false);
        let arrived: Arc<std::sync::atomic::AtomicUsize> = Arc::default();
        let refused: Arc<std::sync::atomic::AtomicUsize> = Arc::default();
        let turned = Arc::clone(&refused);
        let seen = Arc::clone(&arrived);
        let pause = tokio::sync::watch::Sender::new(false);
        let holding = pause.clone();
        let (c, s, l, q) = (
            Arc::clone(&blocked),
            Arc::clone(&stalled),
            Arc::clone(&links),
            quiet.clone(),
        );
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((mut inbound, _)) = listener.accept().await {
                if s.load(Ordering::SeqCst) {
                    held.push(inbound);
                    continue;
                }
                if c.load(Ordering::SeqCst) {
                    turned.fetch_add(1, Ordering::SeqCst);
                    continue;
                }
                let upstream = upstream.clone();
                let mut hushed = q.subscribe();
                let gate = (Arc::clone(&seen), holding.subscribe());
                let link = tokio::spawn(async move {
                    if let Ok(mut out) = tokio::net::TcpStream::connect(upstream).await {
                        tokio::select! {
                            () = forward(&mut inbound, &mut out, gate) => {}
                            _ = hushed.wait_for(|q| *q) => {}
                        }
                        let silent = *hushed.borrow();
                        if silent {
                            std::future::pending::<()>().await;
                        }
                    }
                });
                l.lock().expect("links").push(link);
            }
        });
        Self {
            addr,
            blocked,
            stalled,
            quiet,
            arrived,
            refused,
            hold: pause,
            links,
        }
    }

    fn arrived(&self) -> usize {
        self.arrived.load(Ordering::SeqCst)
    }

    fn hold(&self, held: bool) {
        self.hold.send_replace(held);
    }

    fn silence(&self) {
        self.quiet.send_replace(true);
    }

    fn stall(&self) {
        self.stalled.store(true, Ordering::SeqCst);
        for link in self.links.lock().expect("links").drain(..) {
            link.abort();
        }
    }

    fn cut(&self) {
        self.blocked.store(true, Ordering::SeqCst);
        for link in self.links.lock().expect("links").drain(..) {
            link.abort();
        }
    }

    fn mend(&self) {
        self.blocked.store(false, Ordering::SeqCst);
    }
}

async fn forward(
    inbound: &mut tokio::net::TcpStream,
    out: &mut tokio::net::TcpStream,
    (seen, mut paused): (
        Arc<std::sync::atomic::AtomicUsize>,
        tokio::sync::watch::Receiver<bool>,
    ),
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (mut from_client, mut to_client) = inbound.split();
    let (mut from_server, mut to_server) = out.split();
    let up = async {
        let mut buf = vec![0; 64 * 1024];
        while let Ok(n) = from_client.read(&mut buf).await {
            if n == 0 {
                break;
            }
            seen.fetch_add(1, Ordering::SeqCst);
            let _ = paused.wait_for(|h| !*h).await;
            let Some(chunk) = buf.get(..n) else { break };
            if to_server.write_all(chunk).await.is_err() {
                break;
            }
        }
    };
    let down = tokio::io::copy(&mut from_server, &mut to_client);
    tokio::select! {
        () = up => {}
        _ = down => {}
    }
}

struct Parts {
    hook: Option<FenceHook>,
    lease: Duration,
    journal_admin: String,
    journal_url: String,
    api_journal_url: String,
    role: String,
    identity_admin: String,
    store: SegmentStore,
    bucket: String,
    cut: Cut,
    _databases: [Dropped; 2],
}

async fn parts() -> Parts {
    let tag: u64 = rand::rng().random();
    let (journal_admin, journal_db) = database(tag, "journal").await;
    let mut admin = connect(&journal_admin).await;
    let role = format!("fbx_writer_{tag:016x}");
    let password = format!("pw{tag:016x}");
    install(&mut admin, &role, &password)
        .await
        .expect("install");
    let journal_url = with_role(&journal_admin, &role, &password);
    let name = format!("fbx-http-{tag:016x}");
    make_bucket(&s3_at(&env("FBX_TEST_S3_ENDPOINT")), &name).await;
    let upstream = env("FBX_TEST_S3_ENDPOINT")
        .trim_start_matches("http://")
        .to_owned();
    let cut = Cut::new(upstream).await;
    let store = SegmentStore::new(s3_at(&format!("http://{}", cut.addr)), &name);
    let (identity_admin, identity_db) = database(tag, "identity").await;
    let mut identity = connect(&identity_admin).await;
    Keys::install(&mut identity)
        .await
        .expect("the identity schema");
    Parts {
        hook: None,
        lease: fbx_budget::MAX_LEASE,
        journal_admin,
        api_journal_url: journal_url.clone(),
        journal_url,
        role,
        identity_admin,
        store,
        bucket: name,
        cut,
        _databases: [journal_db, identity_db],
    }
}

/// Parts whose writers hold the 5 s [`LEASE`], for a test that restarts its writer or needs it
/// to renew often, on a frozen lease clock (#317): no lease lapses however long the host takes,
/// and [`wait_for_lease`] ends a dropped writer's lease by moving the clock past it.
async fn short_lease_parts() -> Parts {
    let mut p = parts().await;
    p.lease = LEASE;
    fbx_test_db::freeze_lease_clock(&p.journal_admin).await;
    p
}

fn now_micros() -> UtcMicros {
    UtcMicros::new(
        u64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("after 1970")
                .as_micros(),
        )
        .expect("in range"),
    )
}

struct Key {
    id: [u8; 16],
    secret: [u8; 32],
}

struct Server {
    app: App,
    addr: SocketAddr,
    keys: Keys,
    generation: String,
    nonce: std::sync::atomic::AtomicU64,
    http: reqwest_lite::Client,
    parts: Parts,
}

mod reqwest_lite {
    use std::net::SocketAddr;

    use http_body_util::{BodyExt, Full};
    use hyper::body::Bytes;
    use hyper_util::client::legacy::Client as Hyper;
    use hyper_util::client::legacy::connect::HttpConnector;
    use hyper_util::rt::TokioExecutor;

    pub struct Client(Hyper<HttpConnector, Full<Bytes>>);

    impl Client {
        pub fn new() -> Self {
            Self(Hyper::builder(TokioExecutor::new()).build_http())
        }

        pub async fn send(
            &self,
            addr: SocketAddr,
            method: &str,
            target: &str,
            headers: &[(&str, String)],
            body: Vec<u8>,
        ) -> (u16, Vec<u8>) {
            let (status, _, body) = self
                .send_with_headers(addr, method, target, headers, body)
                .await;
            (status, body)
        }

        pub async fn send_with_headers(
            &self,
            addr: SocketAddr,
            method: &str,
            target: &str,
            headers: &[(&str, String)],
            body: Vec<u8>,
        ) -> (u16, axum::http::HeaderMap, Vec<u8>) {
            let mut b = hyper::Request::builder()
                .method(method)
                .uri(format!("http://{addr}{target}"));
            for (k, v) in headers {
                b = b.header(*k, v);
            }
            let req = b.body(Full::new(Bytes::from(body))).expect("a request");
            let res = self.0.request(req).await.expect("an answer");
            let status = res.status().as_u16();
            let headers = res.headers().clone();
            let body = res
                .into_body()
                .collect()
                .await
                .expect("a body")
                .to_bytes()
                .to_vec();
            (status, headers, body)
        }
    }
}

async fn server() -> Server {
    let p = parts().await;
    serve_on(p, Arc::new(SystemClock::with_health(HEALTHY))).await
}

fn config() -> AppConfig {
    AppConfig {
        requests_per_second: 20,
        key_management_burst: 5,
        key_management_per_minute: 5,
        withdrawal_burst: 5,
        withdrawal_per_minute: 5,
        peer_requests_per_second: 100,
        trusted_hop: TrustedHop::Loopback,
        faucet: true,
        make_keys: true,
        sessions: None,
        daily: fbx_api::sign_up::Daily::default(),
        open_registration: false,
        invites_enforced: false,
        lookup_bound: Duration::from_mins(1),
        request_queue: fbx_budget::REQUEST_QUEUE,
    }
}

async fn serve_on<C: Clock + Send + Sync + 'static>(p: Parts, clock: Arc<C>) -> Server {
    serve_with(p, clock, config()).await
}

async fn serve_with<C: Clock + Send + Sync + 'static>(
    p: Parts,
    clock: Arc<C>,
    config: AppConfig,
) -> Server {
    let db = JournalDb::connect(&p.journal_url, "http", p.lease)
        .await
        .expect("the lease is free");
    let writer = Writer::start(db, p.store.clone(), G1, now_micros(), TEST_CLOCK_ERROR_NS)
        .await
        .expect("start");
    Box::pin(serve_writer(p, clock, config, writer)).await
}

/// The App's key store fenced as `main.rs` fences it: the writer's generation and its lease
/// epoch, advanced before serving.
async fn fenced_keys(p: &Parts, generation: u128) -> Keys {
    let epoch: i64 = connect(&p.journal_admin)
        .await
        .query_one("SELECT epoch FROM lease WHERE id = 1", &[])
        .await
        .expect("the lease")
        .get(0);
    let client = connect(&p.identity_admin).await;
    let master = MasterKey::from_bytes([9; 32]);
    let fence = Fence { generation, epoch };
    let keys = if let Some(hook) = &p.hook {
        Keys::with_fence_hook(client, master, fence, Arc::clone(hook))
    } else {
        Keys::with_fence(client, master, fence)
    };
    keys.advance_fence().await.expect("the key fence");
    keys
}

/// Serves `writer` with no position source on a test journal, and with a verifier's on a
/// mainnet journal, the only source its start takes (spec 1o section 1).
async fn serve_writer<C: Clock + Send + Sync + 'static>(
    p: Parts,
    clock: Arc<C>,
    config: AppConfig,
    writer: Writer,
) -> Server {
    let backup = if writer.mainnet() {
        BackupSource::Verifier("backup".to_owned())
    } else {
        BackupSource::None
    };
    Box::pin(serve_writer_with(p, clock, config, writer, backup)).await
}

async fn serve_writer_with<C: Clock + Send + Sync + 'static>(
    p: Parts,
    clock: Arc<C>,
    config: AppConfig,
    writer: Writer,
    backup: BackupSource,
) -> Server {
    Box::pin(serve_writer_with_service(
        p,
        clock,
        config,
        writer,
        backup,
        ServiceConfig {
            seal_interval: Duration::from_hours(1),
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
    ))
    .await
}

async fn serve_writer_with_service<C: Clock + Send + Sync + 'static>(
    p: Parts,
    clock: Arc<C>,
    config: AppConfig,
    writer: Writer,
    backup: BackupSource,
    service: ServiceConfig,
) -> Server {
    let feed = Arc::new(FixedFeed::new(Some(Quote {
        mid: Price::new(10_000_000),
        time: now_micros(),
    })));
    Box::pin(serve_writer_with_feed(
        p, clock, config, writer, backup, service, feed,
    ))
    .await
}

async fn serve_writer_with_feed<C: Clock + Send + Sync + 'static>(
    p: Parts,
    clock: Arc<C>,
    config: AppConfig,
    writer: Writer,
    backup: BackupSource,
    service: ServiceConfig,
    feed: Arc<FixedFeed>,
) -> Server {
    let fence_generation = writer.head().generation().get();
    let generation = format!("{:032x}", writer.head().generation().get());
    let keys = Keys::new(
        connect(&p.identity_admin).await,
        MasterKey::from_bytes([9; 32]),
    );
    let app = App::start(
        writer,
        clock,
        feed,
        service,
        Startup {
            keys: fenced_keys(&p, fence_generation).await,
            journal: connect(&p.api_journal_url).await,
            config,
            backup,
        },
    )
    .await
    .expect("the app starts");
    listen(p, app, keys, generation).await
}

async fn listen(p: Parts, app: App, keys: Keys, generation: String) -> Server {
    let router = app.router();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let addr = listener.local_addr().expect("an address");
    tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .expect("serves");
    });
    Server {
        app,
        addr,
        keys,
        generation,
        nonce: std::sync::atomic::AtomicU64::new(1),
        http: reqwest_lite::Client::new(),
        parts: p,
    }
}

fn now_millis() -> u64 {
    u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after 1970")
            .as_millis(),
    )
    .expect("in range")
}

impl Server {
    async fn key(&self, account: AccountId, scope: Scope, ranges: &[&str]) -> Key {
        let ranges: Vec<_> = ranges.iter().map(|r| r.parse().expect("a range")).collect();
        let (id, secret) = self
            .keys
            .create(account, scope, &ranges)
            .await
            .expect("create");
        self.keys.activate(id).await.expect("activate");
        Key { id, secret }
    }

    async fn withdraw_key(&self, account: AccountId, ranges: &[&str]) -> Key {
        let ranges: Vec<_> = ranges.iter().map(|r| r.parse().expect("a range")).collect();
        let permissions = Permissions::new(&["read", "withdraw"]).expect("permissions");
        let (id, secret) = self
            .keys
            .create(account, permissions, &ranges)
            .await
            .expect("create");
        self.keys.activate(id).await.expect("activate");
        Key { id, secret }
    }

    async fn signed(
        &self,
        key: &Key,
        nonce: u64,
        method: &str,
        target: &str,
        body: &Value,
    ) -> (u16, Value) {
        self.signed_with(key, nonce, method, target, body, &[])
            .await
    }

    async fn signed_with(
        &self,
        key: &Key,
        nonce: u64,
        method: &str,
        target: &str,
        body: &Value,
        extra: &[(&str, String)],
    ) -> (u16, Value) {
        let (status, _, body) = self
            .signed_with_headers(key, nonce, method, target, body, extra)
            .await;
        (status, body)
    }

    async fn signed_with_headers(
        &self,
        key: &Key,
        nonce: u64,
        method: &str,
        target: &str,
        body: &Value,
        extra: &[(&str, String)],
    ) -> (u16, axum::http::HeaderMap, Value) {
        let body = if body.is_null() {
            Vec::new()
        } else {
            serde_json::to_vec(body).expect("json")
        };
        let ts = now_millis();
        let sig = sign(
            &key.secret,
            &self.generation,
            ts,
            nonce,
            method,
            target,
            &body,
        );
        let mut headers = vec![
            ("fbx-key", hex(&key.id)),
            ("fbx-generation", self.generation.clone()),
            ("fbx-timestamp", ts.to_string()),
            ("fbx-nonce", nonce.to_string()),
            ("fbx-signature", sig),
            ("content-type", "application/json".to_owned()),
        ];
        headers.extend(extra.iter().cloned());
        let (status, headers, bytes) = self
            .http
            .send_with_headers(self.addr, method, target, &headers, body)
            .await;
        let v = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).expect("a JSON answer")
        };
        (status, headers, v)
    }

    async fn call_headers(
        &self,
        key: &Key,
        method: &str,
        target: &str,
        body: &Value,
    ) -> (u16, reqwest::header::HeaderMap) {
        let nonce = self.nonce.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let bytes = if body.is_null() {
            Vec::new()
        } else {
            serde_json::to_vec(body).expect("json")
        };
        let ts = now_millis();
        let sig = sign(
            &key.secret,
            &self.generation,
            ts,
            nonce,
            method,
            target,
            &bytes,
        );
        let r = reqwest::Client::new()
            .request(
                method.parse().expect("a method"),
                format!("http://{}{target}", self.addr),
            )
            .header("fbx-key", hex(&key.id))
            .header("fbx-generation", self.generation.clone())
            .header("fbx-timestamp", ts.to_string())
            .header("fbx-nonce", nonce.to_string())
            .header("fbx-signature", sig)
            .header("content-type", "application/json")
            .body(bytes)
            .send()
            .await
            .expect("an answer");
        (r.status().as_u16(), r.headers().clone())
    }

    async fn call(&self, key: &Key, method: &str, target: &str, body: Value) -> (u16, Value) {
        let n = self.nonce.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.signed(key, n, method, target, &body).await
    }

    async fn call_from(&self, key: &Key, target: &str, forwarded: &[&str]) -> (u16, Value) {
        let n = self.nonce.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let extra: Vec<_> = forwarded
            .iter()
            .map(|v| ("x-forwarded-for", (*v).to_owned()))
            .collect();
        self.signed_with(key, n, "GET", target, &Value::Null, &extra)
            .await
    }
}

async fn trader(s: &Server, account: AccountId) -> Key {
    s.app.open_account(account).await.expect("provisioned");
    let key = s.key(account, Scope::Trade, &[]).await;
    let (status, v) = s.call(&key, "POST", "/v1/faucet", Value::Null).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["reply"], "done");
    key
}

fn order(client_id: u64, side: &str, price: u64, lots: u64) -> Value {
    json!({"client_id": client_id, "side": side, "price": price, "lots": lots, "tif": "gtc"})
}

#[tokio::test]
async fn a_signed_place_answers_with_the_watermark_of_its_record_once_archived() {
    let s = server().await;
    let key = trader(&s, A).await;
    let (status, v) = s
        .call(&key, "POST", "/v1/orders", order(7, "buy", 10_000_000, 2))
        .await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["reply"], "accepted");
    assert_eq!(v["order"], v["watermark"]["seq"]);
    assert_eq!(v["watermark"]["gen"], s.generation);
    assert_eq!(v["generation"], s.generation);
    let (status, again) = s
        .call(&key, "POST", "/v1/orders", order(7, "buy", 10_000_000, 2))
        .await;
    assert_eq!(status, 200);
    assert_eq!(again["order"], v["order"], "a repeated client order id");
    assert_eq!(again["watermark"], v["watermark"]);
    let (status, balance) = s.call(&key, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 200, "{balance}");
    assert_eq!(balance["usdt_reserved"], "20004000");
    assert_eq!(balance["fee_reserved"], "4000");
    assert_eq!(
        balance["btc_available"], "10000000",
        "BTC in satoshis, as a decimal string like USDT (record format 1)"
    );
    assert_eq!(balance["btc_reserved"], "0");
    let (status, open) = s.call(&key, "GET", "/v1/orders/open", Value::Null).await;
    assert_eq!(status, 200);
    assert_eq!(open["orders"][0]["id"], v["order"]);
    assert_eq!(open["orders"][0]["fee_reserved"], "4000");
}

#[tokio::test]
async fn every_answer_to_a_signed_request_is_no_store() {
    let s = server().await;
    let key = trader(&s, A).await;
    let history = format!("/v1/history?from_gen={}&from_seq=1", s.generation);
    let cases = [
        ("GET", "/v1/balance", Value::Null, 200),
        ("GET", "/v1/orders/open", Value::Null, 200),
        ("GET", history.as_str(), Value::Null, 200),
        ("GET", "/v1/markets", Value::Null, 200),
        ("POST", "/v1/orders", order(31, "buy", 10_000_000, 1), 200),
        ("POST", "/v1/orders", json!({"client_id": 32}), 400),
        ("DELETE", "/v1/orders/999999", Value::Null, 409),
        ("POST", "/v1/faucet", Value::Null, 409),
    ];
    for (method, target, body, want) in cases {
        let (status, headers) = s.call_headers(&key, method, target, &body).await;
        assert_eq!(status, want, "{method} {target}");
        assert_eq!(
            headers
                .get_all("cache-control")
                .iter()
                .map(|v| v.to_str().expect("ascii"))
                .collect::<Vec<_>>(),
            ["no-store"],
            "{method} {target}: an answer to a signed request is no-store (spec 1h)"
        );
    }
}

#[tokio::test]
async fn modify_cancel_and_cancel_all_answer_as_the_engine_does() {
    let s = server().await;
    let key = trader(&s, A).await;
    let (_, placed) = s
        .call(&key, "POST", "/v1/orders", order(1, "buy", 10_000_000, 5))
        .await;
    let id = placed["order"].as_u64().expect("an id");
    let (status, m) = s
        .call(
            &key,
            "PATCH",
            &format!("/v1/orders/{id}"),
            json!({"price": 10_000_000, "lots": 3, "expected": 5}),
        )
        .await;
    assert_eq!(status, 200, "{m}");
    assert_eq!(m["reply"], "modified");
    let (status, c) = s
        .call(&key, "DELETE", &format!("/v1/orders/{id}"), Value::Null)
        .await;
    assert_eq!(status, 200);
    assert_eq!(c["reply"], "cancelled");
    let (status, again) = s
        .call(&key, "DELETE", &format!("/v1/orders/{id}"), Value::Null)
        .await;
    assert_eq!(status, 409, "{again}");
    assert_eq!(again["code"], "already_cancelled");
    s.call(&key, "POST", "/v1/orders", order(2, "buy", 9_900_000, 1))
        .await;
    let (status, all) = s.call(&key, "DELETE", "/v1/orders", Value::Null).await;
    assert_eq!(status, 200, "{all}");
    assert_eq!(all["cancelled"].as_array().map(Vec::len), Some(1));
    assert_eq!(all["queued"], json!([]));
}

#[tokio::test]
async fn history_returns_the_accounts_own_records_in_pages_without_gaps() {
    let s = server().await;
    let a = trader(&s, A).await;
    let b = trader(&s, B).await;
    for i in 0..5 {
        s.call(&a, "POST", "/v1/orders", order(i + 1, "buy", 9_900_000, 1))
            .await;
        s.call(
            &b,
            "POST",
            "/v1/orders",
            order(i + 1, "sell", 10_100_000, 1),
        )
        .await;
    }
    let mut seen = Vec::new();
    let mut from = 1;
    loop {
        let (status, page) = s
            .call(
                &a,
                "GET",
                &format!(
                    "/v1/history?from_gen={}&from_seq={from}&limit=3",
                    s.generation
                ),
                Value::Null,
            )
            .await;
        assert_eq!(status, 200, "{page}");
        let entries = page["entries"].as_array().expect("entries").clone();
        if entries.is_empty() {
            break;
        }
        assert!(entries.len() <= 3);
        for e in &entries {
            seen.push(e["position"]["seq"].as_u64().expect("a seq"));
        }
        from = page["next"]["seq"].as_u64().expect("next");
    }
    let mut sorted = seen.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted, seen, "oldest first, no repeats");
    let accepted = seen.len();
    assert!(
        accepted >= 5 + 2,
        "five orders, the account, the faucet: {accepted}"
    );
    let (_, all) = s
        .call(
            &a,
            "GET",
            &format!(
                "/v1/history?from_gen={}&from_seq=1&limit=1000",
                s.generation
            ),
            Value::Null,
        )
        .await;
    for e in all["entries"].as_array().expect("entries") {
        assert!(
            e["body"]["side"] != "sell",
            "account A never sees B's sells: {e}"
        );
    }
}

#[tokio::test]
async fn a_bad_signature_a_replayed_nonce_and_a_revoked_key_are_refused() {
    let s = server().await;
    let key = trader(&s, A).await;
    let (status, v) = s
        .signed(&key, 1_000_000, "GET", "/v1/balance", &Value::Null)
        .await;
    assert_eq!(status, 200, "{v}");
    let (status, v) = s
        .signed(&key, 1_000_000, "GET", "/v1/balance", &Value::Null)
        .await;
    assert_eq!((status, v["code"].clone()), (401, json!("nonce")));
    let (status, v) = s
        .signed(&key, 999_999, "GET", "/v1/balance", &Value::Null)
        .await;
    assert_eq!((status, v["code"].clone()), (401, json!("nonce")));
    let wrong = Key {
        id: key.id,
        secret: [1; 32],
    };
    let (status, v) = s
        .signed(&wrong, 2_000_000, "GET", "/v1/balance", &Value::Null)
        .await;
    assert_eq!((status, v["code"].clone()), (401, json!("signature")));
    let unknown = Key {
        id: [7; 16],
        secret: key.secret,
    };
    let (status, v) = s
        .signed(&unknown, 2_000_001, "GET", "/v1/balance", &Value::Null)
        .await;
    assert_eq!((status, v["code"].clone()), (401, json!("key")));
    s.keys.revoke(key.id).await.expect("revoke");
    let (status, v) = s
        .signed(&key, 3_000_000, "GET", "/v1/balance", &Value::Null)
        .await;
    assert_eq!((status, v["code"].clone()), (401, json!("nonce")));
    let (status, v) = s
        .http
        .send(s.addr, "GET", "/v1/balance", &[], Vec::new())
        .await;
    assert_eq!(status, 401, "{}", String::from_utf8_lossy(&v));
}

#[tokio::test]
async fn a_read_key_cannot_trade_and_a_key_works_only_from_its_ranges() {
    let s = server().await;
    trader(&s, A).await;
    let read = s.key(A, Scope::Read, &[]).await;
    let (status, _) = s.call(&read, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 200);
    let (status, v) = s
        .call(&read, "POST", "/v1/orders", order(1, "buy", 10_000_000, 1))
        .await;
    assert_eq!((status, v["code"].clone()), (403, json!("scope")));
    let elsewhere = s.key(A, Scope::Trade, &["10.0.0.0/8"]).await;
    let (status, v) = s.call(&elsewhere, "GET", "/v1/balance", Value::Null).await;
    assert_eq!((status, v["code"].clone()), (403, json!("address")));
    let here = s.key(A, Scope::Trade, &["127.0.0.0/8", "::1/128"]).await;
    let (status, _) = s.call(&here, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 200);
}

#[tokio::test]
async fn a_number_the_journal_cannot_hold_is_refused_as_range() {
    let s = server().await;
    let key = trader(&s, A).await;
    let (status, v) = s
        .call(
            &key,
            "POST",
            "/v1/orders",
            json!({"client_id": 9_007_199_254_740_992_u64, "side": "buy", "price": 1, "lots": 1, "tif": "gtc"}),
        )
        .await;
    assert_eq!((status, v["code"].clone()), (400, json!("range")));
}

#[tokio::test]
async fn markets_needs_no_key_and_states_the_fee() {
    let s = server().await;
    let (status, body) = s
        .http
        .send(s.addr, "GET", "/v1/markets", &[], Vec::new())
        .await;
    assert_eq!(status, 200);
    let v: Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(v["market"], "BTC/USDT");
    assert_eq!(v["taker_fee_micros"], 4_000);
    assert_eq!(v["seal_interval_ms"], 3_600_000);
}

async fn markets_with(config: AppConfig) -> Value {
    let p = parts().await;
    let db = JournalDb::connect(&p.journal_url, "http", p.lease)
        .await
        .expect("the lease is free");
    let writer = Writer::start(db, p.store.clone(), G1, now_micros(), TEST_CLOCK_ERROR_NS)
        .await
        .expect("start");
    let s = Box::pin(serve_writer_with_feed(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config,
        writer,
        BackupSource::None,
        ServiceConfig {
            seal_interval: Duration::from_hours(1),
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
        Arc::new(FixedFeed::new(None)),
    ))
    .await;
    markets_of(&s).await
}

#[tokio::test]
async fn markets_say_whether_sign_up_is_open_or_by_invitation() {
    let mut invited = markets_with(AppConfig {
        invites_enforced: true,
        ..config()
    })
    .await;
    let mut open = markets_with(config()).await;
    assert_eq!(invited["sign_up"], "invited", "{invited}");
    assert_eq!(open["sign_up"], "open", "{open}");
    for body in [&mut invited, &mut open] {
        let fields = body.as_object_mut().expect("an object");
        fields.remove("sign_up");
        fields.remove("server_time").expect("a server time");
        fields.remove("watermark").expect("a watermark");
    }
    assert_eq!(invited, open, "the setting changes nothing else");
}

#[tokio::test]
async fn markets_carries_the_journal_listing() {
    let s = server().await;
    let (status, body) = s
        .http
        .send(s.addr, "GET", "/v1/markets", &[], Vec::new())
        .await;
    assert_eq!(status, 200);
    let v: Value = serde_json::from_slice(&body).expect("json");
    let at = UtcMicros::new(1_793_836_800_000_000);
    let (mut chain, _) = Chain::launch(Generation::new(1), at, 1).expect("a launch");
    let listed = chain
        .append(at, None, Body::BookListed)
        .expect("the listing");
    let line: Value = serde_json::from_str(&listed.to_line().expect("a line")).expect("json");
    let body = &line["body"];
    assert_eq!(
        v["book_listed"],
        json!({
            "book": body["book"],
            "tick": body["tick"],
            "lot": body["lot"],
            "max_lots": body["max_lots"],
        })
    );
    assert_eq!(v["book_listed"]["book"], "BTC-USDT");
}

#[tokio::test]
async fn one_account_gets_twenty_requests_a_second_over_all_its_keys() {
    let p = parts().await;
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = serve_on(p, Arc::clone(&clock)).await;
    let setting_up = Arc::new(AtomicBool::new(true));
    let (ticking, flag) = (Arc::clone(&clock), Arc::clone(&setting_up));
    let ticker = tokio::spawn(async move {
        while flag.load(Ordering::SeqCst) {
            ticking.advance(Duration::from_millis(50));
            #[expect(
                clippy::disallowed_methods,
                reason = "paces the ticker: the manual clock moves 50 ms per 50 ms of real time while the keys are set up"
            )]
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
    let a1 = trader(&s, A).await;
    let a2 = s.key(A, Scope::Read, &[]).await;
    setting_up.store(false, Ordering::SeqCst);
    ticker.await.expect("the ticker stops");
    clock.advance(Duration::from_secs(2));
    let tally = |ok: &mut u32, refused: &mut u32, status: u16, v: &Value| match status {
        200 => *ok += 1,
        429 => {
            assert_eq!(v["code"], "rate");
            *refused += 1;
        }
        other => panic!("{other}: {v}"),
    };
    let (mut ok, mut refused) = (0_u32, 0_u32);
    for i in 0..60 {
        let key = if i % 2 == 0 { &a1 } else { &a2 };
        let (status, v) = s.call(key, "GET", "/v1/balance", Value::Null).await;
        tally(&mut ok, &mut refused, status, &v);
    }
    assert_eq!(
        (ok, refused),
        (20, 40),
        "on a still clock one account gets 20 over both its keys"
    );
    clock.advance(Duration::from_millis(500));
    let (mut ok, mut refused) = (0_u32, 0_u32);
    for i in 0..20 {
        let key = if i % 2 == 0 { &a1 } else { &a2 };
        let (status, v) = s.call(key, "GET", "/v1/balance", Value::Null).await;
        tally(&mut ok, &mut refused, status, &v);
    }
    assert_eq!((ok, refused), (10, 10), "half a second refills ten");
}

async fn until<F, Fut>(what: &str, mut f: F) -> (u16, Value)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Option<(u16, Value)>>,
{
    for _ in 0..200 {
        if let Some(found) = f().await {
            return found;
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "the 100 ms poll of `until`; 200 polls are the failure bound"
        )]
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("not within 20 s: {what}");
}

#[tokio::test]
async fn a_waiting_answer_gets_records_unavailable_pending_and_new_requests_are_refused_until_the_bucket_is_back()
 {
    let s = server().await;
    let a = trader(&s, A).await;
    let (_, before) = s.call(&a, "GET", "/v1/balance", Value::Null).await;
    let acked = before["watermark"].clone();
    s.parts.cut.cut();
    let started = std::time::Instant::now();
    let (status, v) = s
        .call(&a, "POST", "/v1/orders", order(1, "buy", 9_900_000, 1))
        .await;
    assert_eq!(status, 503, "{v}");
    assert_eq!(v["code"], "records_unavailable_pending", "{v}");
    assert!(v.get("reply").is_none(), "no result is given: {v}");
    assert!(
        started.elapsed() >= Duration::from_secs(5),
        "the answer waited for the bucket"
    );
    assert_eq!(v["watermark"], acked, "the last acknowledged position");
    let (status, v) = s.call(&a, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(
        (status, v["code"].clone()),
        (503, json!("records_unavailable")),
        "{v}"
    );
    s.parts.cut.mend();
    until("the balance again", || async {
        let (status, v) = s.call(&a, "GET", "/v1/balance", Value::Null).await;
        (status == 200).then_some((status, v))
    })
    .await;
}

#[tokio::test]
async fn once_the_writer_stops_every_request_is_refused_as_stopped() {
    let s = server().await;
    let a = trader(&s, A).await;
    connect(&env("FBX_TEST_DATABASE_URL"))
        .await
        .execute(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE usename = $1",
            &[&s.parts.role],
        )
        .await
        .expect("the writer's sessions end");
    s.call(&a, "POST", "/v1/orders", order(1, "buy", 9_900_000, 1))
        .await;
    let (_, v) = until("a stopped answer", || async {
        let (status, v) = s.call(&a, "GET", "/v1/balance", Value::Null).await;
        (status == 503 && v["code"] == "stopped").then_some((status, v))
    })
    .await;
    assert_eq!(
        v["message"], "the writer has stopped",
        "no internal detail: {v}"
    );
}

#[tokio::test]
async fn a_stopped_writer_still_answers_stopped_long_after() {
    let s = server().await;
    let a = trader(&s, A).await;
    connect(&env("FBX_TEST_DATABASE_URL"))
        .await
        .execute(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE usename = $1",
            &[&s.parts.role],
        )
        .await
        .expect("the writer's sessions end");
    s.call(&a, "POST", "/v1/orders", order(1, "buy", 9_900_000, 1))
        .await;
    until("a stopped answer", || async {
        let (status, v) = s.call(&a, "GET", "/v1/balance", Value::Null).await;
        (status == 503 && v["code"] == "stopped").then_some((status, v))
    })
    .await;
    #[expect(
        clippy::disallowed_methods,
        reason = "lets the 5 s lease pass in real time after the stop, so the stopped answer is shown to outlast it (#166)"
    )]
    tokio::time::sleep(Duration::from_millis(5_500)).await;
    let (status, v) = s.call(&a, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(
        (status, v["code"].clone()),
        (503, json!("stopped")),
        "a stop is not a records outage, however long ago: {v}"
    );
}

#[tokio::test]
async fn a_short_lease_server_starts_however_long_the_host_takes_before_the_app_starts() {
    let p = short_lease_parts().await;
    let db = JournalDb::connect(&p.journal_url, "http", p.lease)
        .await
        .expect("the lease is free");
    let writer = Writer::start(db, p.store.clone(), G1, now_micros(), TEST_CLOCK_ERROR_NS)
        .await
        .expect("start");
    #[expect(
        clippy::disallowed_methods,
        reason = "stands in for a loaded host: more real time than the 5 s lease passes between the writer's start and the app's (#317)"
    )]
    tokio::time::sleep(LEASE + Duration::from_millis(500)).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    let (status, body) = s
        .http
        .send(s.addr, "GET", "/v1/markets", &[], Vec::new())
        .await;
    assert_eq!(
        status,
        200,
        "the app serves after a slow start: {}",
        String::from_utf8_lossy(&body)
    );
}

struct Recovered {
    s: Server,
    a: Key,
    in_g1: usize,
    recovery_seq: u64,
}

async fn recovered() -> Recovered {
    let p = parts().await;
    let (g2, in_g1, recovery_seq) = journal_recovered(&p).await;
    let s = serve_on(p, Arc::new(SystemClock::with_health(HEALTHY))).await;
    assert_eq!(s.generation, format!("{:032x}", g2.get()));
    let a = s.key(A, Scope::Trade, &[]).await;
    until("a placed order in the new generation", || async {
        let (status, v) = s
            .call(&a, "POST", "/v1/orders", order(1, "buy", 9_900_000, 1))
            .await;
        (status == 200).then_some((status, v))
    })
    .await;
    Recovered {
        s,
        a,
        in_g1,
        recovery_seq,
    }
}

async fn journal_recovered(p: &Parts) -> (Generation, usize, u64) {
    let (generation, count, seq, _) = journal_recovered_with_creation(p, 0).await;
    (generation, count, seq)
}

async fn journal_recovered_with_creation(
    p: &Parts,
    create: u8,
) -> (Generation, usize, u64, Option<Key>) {
    fbx_test_db::freeze_lease_clock(&p.journal_admin).await;
    let mut first = if create > 0 {
        format_2_writer(p).await
    } else {
        let db = JournalDb::connect(&p.journal_url, "first", LEASE)
            .await
            .expect("the lease is free");
        Writer::start(db, p.store.clone(), G1, now_micros(), TEST_CLOCK_ERROR_NS)
            .await
            .expect("start")
    };
    first
        .handle(fbx_server::Request::OpenAccount(A), now_micros(), None)
        .await
        .expect("open");
    first
        .handle(fbx_server::Request::Faucet(A, 0), now_micros(), None)
        .await
        .expect("faucet");
    if create == 3 {
        archive_all(&mut first).await;
    }
    let creation = if matches!(create, 2 | 3) {
        Some(journal_creation(p, &mut first, [95; 16], &["127.0.0.1/32", "10.0.0.0/8"]).await)
    } else {
        None
    };
    if create != 3 {
        archive_all(&mut first).await;
    }
    let records: Vec<Record> = first.records().await.expect("records");
    let last = records.last().expect("a record");
    let parent = Checkpoint::new(last.position, last.hash().expect("a hash"));
    let in_g1 = records.iter().filter(|r| r.account == Some(A)).count();
    let (creation, orphaned) = if create == 1 {
        let orphan = journal_creation(p, &mut first, [94; 16], &[]).await;
        archive_all(&mut first).await;
        (
            Some(orphan),
            vec![SegmentKey::new(G1, parent.position.seq() + 1)],
        )
    } else {
        (creation, Vec::new())
    };
    drop(first);
    wait_for_lease(&p.journal_admin).await;
    if create == 1 {
        let admin = connect(&p.journal_admin).await;
        let tail = i64::try_from(parent.position.seq()).expect("a sequence in range");
        admin
            .execute("DELETE FROM segment WHERE first > $1", &[&tail])
            .await
            .expect("the lost region's segment rows");
        admin
            .execute("DELETE FROM journal WHERE seq > $1", &[&tail])
            .await
            .expect("the lost region's tail");
    }
    let mut db = JournalDb::connect(&p.journal_url, "recovery", LEASE)
        .await
        .expect("the lease is free");
    let g2 = Generation::new(0x7a2c_4f3b_0c9e_5a8f_1b2c_3d4e_5f60_7182);
    let format = if create > 0 {
        RecordFormat::Two
    } else {
        RecordFormat::One
    };
    let (_, recovery) = Chain::recover(g2, parent, format, orphaned, now_micros(), None)
        .expect("a recovery record");
    let recovery_seq = recovery.position.seq();
    db.append(&[recovery]).await.expect("append");
    drop(db);
    wait_for_lease(&p.journal_admin).await;
    (g2, in_g1, recovery_seq, creation)
}

async fn archive_all(writer: &mut Writer) {
    while writer.acknowledged().map(|c| c.position) != Some(writer.head()) {
        writer.archive().await.expect("archive");
    }
}

async fn journal_creation(
    p: &Parts,
    writer: &mut Writer,
    operation_id: [u8; 16],
    ranges: &[&str],
) -> Key {
    let keys = fenced_keys(p, G1.get()).await;
    let ranges: Vec<_> = ranges.iter().map(|r| r.parse().expect("a range")).collect();
    let made = keys
        .create_production(A, operation_id, Scope::Read.into(), &ranges)
        .await
        .expect("creation");
    let pending = keys
        .pending_creations()
        .await
        .expect("pending")
        .into_iter()
        .find(|row| row.id == made.id)
        .expect("creation");
    writer
        .create_key(
            A,
            made.id,
            pending.operation_id,
            pending.permissions,
            pending.ranges,
            now_micros(),
        )
        .await
        .expect("journal creation");
    Key {
        id: made.id,
        secret: made.secret.expect("secret"),
    }
}

#[tokio::test]
async fn history_pages_across_a_region_loss_recovery_and_an_orphaned_position_names_the_recovery_point()
 {
    let Recovered {
        s,
        a,
        in_g1,
        recovery_seq,
    } = Box::pin(recovered()).await;
    let g1 = format!("{:032x}", G1.get());
    let (status, page) = s
        .call(
            &a,
            "GET",
            &format!("/v1/history?from_gen={g1}&from_seq=1&limit={in_g1}"),
            Value::Null,
        )
        .await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["entries"].as_array().expect("entries").len(), in_g1);
    assert_eq!(
        page["next"],
        json!({"gen": s.generation, "seq": recovery_seq}),
        "the next position is the recovery's, in its generation"
    );
    let (status, page) = s
        .call(
            &a,
            "GET",
            &format!(
                "/v1/history?from_gen={}&from_seq={recovery_seq}&limit=10",
                s.generation
            ),
            Value::Null,
        )
        .await;
    assert_eq!(status, 200, "{page}");
    assert!(
        page["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .any(|e| e["kind"] == "order_accepted"),
        "{page}"
    );
    let (status, v) = s
        .call(
            &a,
            "GET",
            &format!("/v1/history?from_gen={g1}&from_seq={recovery_seq}&limit=10"),
            Value::Null,
        )
        .await;
    assert_eq!(
        (status, v["code"].clone()),
        (409, json!("off_chain")),
        "{v}"
    );
    assert_eq!(
        v["recovery"],
        json!({"gen": s.generation, "seq": recovery_seq}),
        "{v}"
    );
    let (status, v) = s
        .call(
            &a,
            "GET",
            &format!("/v1/history?from_gen={g1}&from_seq=999999&limit=10"),
            Value::Null,
        )
        .await;
    assert_eq!(
        (status, v["code"].clone()),
        (409, json!("off_chain")),
        "a position of the old generation past the recovered tail is orphaned too: {v}"
    );
    assert_eq!(
        v["recovery"],
        json!({"gen": s.generation, "seq": recovery_seq})
    );
}

#[tokio::test]
async fn a_request_carrying_an_op_is_refused_until_ops_are_journaled() {
    let s = server().await;
    let a = trader(&s, A).await;
    let (_, placed) = s
        .call(&a, "POST", "/v1/orders", order(1, "buy", 9_900_000, 2))
        .await;
    let id = placed["order"].as_u64().expect("an order id");
    let (status, v) = s
        .call(
            &a,
            "PATCH",
            &format!("/v1/orders/{id}"),
            json!({"price": 9_900_000, "lots": 1, "expected": 2, "op": 7}),
        )
        .await;
    assert_eq!((status, v["code"].clone()), (400, json!("body")), "{v}");
    let (status, v) = s
        .call(&a, "DELETE", &format!("/v1/orders/{id}"), json!({"op": 8}))
        .await;
    assert_eq!((status, v["code"].clone()), (400, json!("body")), "{v}");
}

#[tokio::test]
async fn the_peer_limit_stops_unknown_keys_before_the_key_database() {
    let p = parts().await;
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = serve_on(p, clock).await;
    let mut codes = Vec::new();
    for i in 0..120_u64 {
        let stranger = Key {
            id: rand::rng().random(),
            secret: [7; 32],
        };
        let (_, v) = s
            .signed(&stranger, i + 1, "GET", "/v1/balance", &Value::Null)
            .await;
        codes.push(v["code"].as_str().unwrap_or_default().to_owned());
    }
    let keys = codes.iter().filter(|c| *c == "key").count();
    let rate = codes.iter().filter(|c| *c == "rate").count();
    assert_eq!(
        (keys, rate),
        (100, 20),
        "100 a second from one address, on a still clock"
    );
}

#[tokio::test]
async fn a_key_never_shows_its_secret_when_printed() {
    let s = server().await;
    let key = s.key(A, Scope::Trade, &[]).await;
    let found = s.keys.find(key.id).await.expect("find").expect("the key");
    let printed = format!("{found:?}");
    assert!(!printed.contains(&hex(&key.secret)), "{printed}");
    assert!(!printed.contains(&format!("{:?}", key.secret)), "{printed}");
}

#[tokio::test]
async fn history_at_its_end_has_no_next_and_numbers_outside_the_range_are_refused() {
    let s = server().await;
    let a = trader(&s, A).await;
    let (status, page) = s
        .call(
            &a,
            "GET",
            &format!(
                "/v1/history?from_gen={}&from_seq=100000&limit=5",
                s.generation
            ),
            Value::Null,
        )
        .await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["entries"], json!([]));
    assert!(page["next"].is_null(), "{page}");
    for query in [
        "from_seq=-1&limit=5",
        "from_seq=1&limit=-5",
        "from_seq=9007199254740992&limit=5",
        "from_seq=1&limit=9007199254740992",
    ] {
        let (status, v) = s
            .call(
                &a,
                "GET",
                &format!("/v1/history?from_gen={}&{query}", s.generation),
                Value::Null,
            )
            .await;
        assert_eq!(
            (status, v["code"].clone()),
            (400, json!("range")),
            "{query}: {v}"
        );
    }
}

async fn plan(
    s: &Server,
    sql: &str,
    params: &[&(dyn tokio_postgres::types::ToSql + Sync)],
) -> String {
    let admin = connect(&s.parts.journal_admin).await;
    admin
        .batch_execute("SET enable_seqscan = off")
        .await
        .expect("planner setting");
    admin
        .query(&format!("EXPLAIN {sql}"), params)
        .await
        .expect("explain")
        .iter()
        .map(|r| r.get::<_, String>(0))
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn an_accounts_history_query_reads_its_index() {
    let s = server().await;
    trader(&s, A).await;
    let account = format!("{:032x}", A.get());
    let shown = plan(
        &s,
        fbx_api::http::HISTORY_SQL,
        &[&1_i64, &1_000_i64, &account, &10_i64],
    )
    .await;
    assert!(shown.contains("journal_account_seq"), "{shown}");
    assert!(!shown.contains("Seq Scan"), "{shown}");
}

#[tokio::test]
async fn an_accounts_opened_query_reads_one_row_of_its_index() {
    let s = server().await;
    trader(&s, A).await;
    let account = format!("{:032x}", A.get());
    let shown = plan(&s, fbx_api::http::OPENED_SQL, &[&account]).await;
    assert!(shown.contains("journal_account_seq"), "{shown}");
    assert!(!shown.contains("journal_kind_seq"), "{shown}");
    assert!(!shown.contains("Seq Scan"), "{shown}");
    assert!(
        !shown.contains("Filter"),
        "the first index row is the answer, so nothing is read and dropped: {shown}"
    );
}

#[tokio::test]
async fn a_key_store_failure_is_answered_without_its_details() {
    let s = server().await;
    let a = trader(&s, A).await;
    connect(&s.parts.identity_admin)
        .await
        .batch_execute("ALTER TABLE api_key RENAME TO api_key_gone")
        .await
        .expect("the key table goes");
    let (status, v) = s.call(&a, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(
        (status, v["code"].clone()),
        (503, json!("unavailable")),
        "{v}"
    );
    assert_eq!(v["message"], "the key store is unavailable", "{v}");
}

async fn raw(s: &Server, request: &str) -> (u16, Value) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(s.addr)
        .await
        .expect("connects");
    stream.write_all(request.as_bytes()).await.expect("writes");
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.expect("reads");
    let text = String::from_utf8_lossy(&answer).into_owned();
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    let body = text
        .split_once("\r\n\r\n")
        .and_then(|(_, b)| serde_json::from_str(b).ok())
        .unwrap_or(Value::Null);
    (status, body)
}

fn signed_headers(s: &Server, key: &Key, nonce: u64, method: &str, target: &str) -> String {
    let ts = now_millis();
    let sig = sign(&key.secret, &s.generation, ts, nonce, method, target, b"");
    format!(
        "fbx-key: {}\r\nfbx-generation: {}\r\nfbx-timestamp: {ts}\r\nfbx-nonce: {nonce}\r\nfbx-signature: {sig}\r\n",
        hex(&key.id),
        s.generation
    )
}

#[tokio::test]
async fn ambiguous_framing_and_a_repeated_header_are_refused() {
    let s = server().await;
    let a = trader(&s, A).await;
    let h = signed_headers(&s, &a, 2_000_001, "GET", "/v1/balance");
    let (status, v) = raw(
        &s,
        &format!("GET /v1/balance HTTP/1.1\r\nHost: x\r\n{h}Content-Length: 0\r\nContent-Length: 5\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert!(
        status == 400 && (v.is_null() || v["code"] == "framing"),
        "two Content-Length headers that differ: {status} {v}"
    );
    let h = signed_headers(&s, &a, 2_000_002, "GET", "/v1/balance");
    let (status, v) = raw(
        &s,
        &format!(
            "GET /v1/balance HTTP/1.1\r\nHost: x\r\n{h}fbx-key: {}\r\nConnection: close\r\n\r\n",
            hex(&a.id)
        ),
    )
    .await;
    assert_eq!(
        (status, v["code"].clone()),
        (401, json!("header")),
        "a repeated key header: {v}"
    );
    let (status, v) = s.call(&a, "DELETE", "/v1/orders", json!({"op": 9})).await;
    assert_eq!(
        (status, v["code"].clone()),
        (400, json!("body")),
        "cancel-all with an op: {v}"
    );
}

#[tokio::test]
async fn a_body_that_is_not_an_object_or_a_number_out_of_range_is_refused() {
    let s = server().await;
    let a = trader(&s, A).await;
    let (_, placed) = s
        .call(&a, "POST", "/v1/orders", order(1, "buy", 9_900_000, 1))
        .await;
    let id = placed["order"].as_u64().expect("an order id");
    for body in [json!([]), json!("x"), json!(5)] {
        let (status, v) = s
            .call(&a, "DELETE", &format!("/v1/orders/{id}"), body.clone())
            .await;
        assert_eq!(
            (status, v["code"].clone()),
            (400, json!("body")),
            "{body}: {v}"
        );
        let (status, v) = s.call(&a, "DELETE", "/v1/orders", body.clone()).await;
        assert_eq!(
            (status, v["code"].clone()),
            (400, json!("body")),
            "{body}: {v}"
        );
    }
    for price in [json!(-1), json!(1.5)] {
        let (status, v) = s
            .call(
                &a,
                "POST",
                "/v1/orders",
                json!({"client_id": 2, "side": "buy", "price": price, "lots": 1, "tif": "gtc"}),
            )
            .await;
        assert_eq!(
            (status, v["code"].clone()),
            (400, json!("range")),
            "{price}: {v}"
        );
    }
}

#[tokio::test]
async fn history_refuses_a_generation_that_is_not_32_hex_and_the_recovery_lookup_is_indexed() {
    let s = server().await;
    let a = trader(&s, A).await;
    let (status, v) = s
        .call(
            &a,
            "GET",
            "/v1/history?from_gen=zz&from_seq=1&limit=5",
            Value::Null,
        )
        .await;
    assert_eq!((status, v["code"].clone()), (400, json!("range")), "{v}");
    let shown = plan(&s, fbx_api::http::RECOVERY_SQL, &[&10_i64]).await;
    assert!(shown.contains("journal_recovery_seq"), "{shown}");
    assert!(!shown.contains("Seq Scan"), "{shown}");
}

#[tokio::test]
async fn the_candles_read_walks_fills_newest_first_and_stops_at_its_limit() {
    let s = server().await;
    trader(&s, A).await;
    let shown = plan(&s, fbx_api::http::CANDLES_SQL, &[&1_000_i64, &500_i64]).await;
    assert!(shown.contains("journal_kind_seq"), "{shown}");
    assert!(shown.contains("Index Scan Backward"), "{shown}");
    assert!(shown.contains("Limit"), "{shown}");
    assert!(!shown.contains("Seq Scan"), "{shown}");
}

async fn sparse_trade_journal() -> (Dropped, Client) {
    let tag: u64 = rand::rng().random();
    let (url, db) = database(tag, "sparse_trades").await;
    let mut client = connect(&url).await;
    install(&mut client, &format!("fbx_writer_{tag:016x}"), "test")
        .await
        .expect("install the journal");
    client
        .batch_execute(
            "INSERT INTO journal (seq, generation, line, hash, epoch)
             SELECT seq, decode(repeat('01', 16), 'hex'),
                 CASE
                     WHEN seq IN (2, 40006) THEN '{\"kind\":\"outcome\",\"body\":{\"result\":\"clear\"}}'
                     WHEN seq IN (3, 4, 40007, 40008) THEN '{\"kind\":\"fill\"}'
                     WHEN seq % 2 = 0 THEN '{\"kind\":\"outcome\",\"body\":{\"result\":\"no_trade\"}}'
                     ELSE '{\"kind\":\"seal\"}'
                 END,
                 sha256(seq::text::bytea), 1
             FROM generate_series(1, 40008) AS seq;
             ANALYZE journal",
        )
        .await
        .expect("two clears with 20,000 empty batches between them");
    (db, client)
}

fn market_read_sql(name: &str) -> String {
    let declaration = format!("const {name}: &str = \"");
    let (_, source) = include_str!("../src/http.rs")
        .split_once(declaration.as_str())
        .expect("the query used by the route");
    let (query, _) = source.split_once("\";").expect("the end of the query");
    query.replace("\\\n", " ")
}

async fn assert_market_read_blocks(
    client: &Client,
    name: &str,
    query: &str,
    params: &[&(dyn tokio_postgres::types::ToSql + Sync)],
) {
    let plan = client
        .query(
            &format!("EXPLAIN (ANALYZE, BUFFERS, COSTS OFF, TIMING OFF, SUMMARY OFF) {query}"),
            params,
        )
        .await
        .expect("execute the lookup")
        .iter()
        .map(|row| row.get::<_, String>(0))
        .collect::<Vec<_>>()
        .join("\n");
    let blocks: u64 = plan
        .lines()
        .find_map(|line| line.trim_start().strip_prefix("Buffers: shared "))
        .expect("journal buffers in the plan")
        .split_whitespace()
        .filter_map(|field| {
            field
                .strip_prefix("hit=")
                .or_else(|| field.strip_prefix("read="))
        })
        .map(|count| count.parse::<u64>().expect("a buffer count"))
        .sum();
    assert!(blocks <= 64, "{name} touched {blocks} blocks: {plan}");
    assert!(plan.contains("journal_kind_seq"), "{plan}");
}

#[tokio::test]
async fn the_trades_read_skips_empty_batches_between_clears() {
    let (_db, client) = sparse_trade_journal().await;
    let query = market_read_sql("TRADES_SQL");
    assert_market_read_blocks(
        &client,
        "two trades",
        &query,
        &[&40_006_i64, &2_i64, &None::<&str>],
    )
    .await;
    for (upper, fetch, expected) in [
        (40_008_i64, 1_i64, vec![40_006_i64]),
        (40_006, 2, vec![40_006, 2]),
        (40_005, 2, vec![2]),
        (1, 2, vec![]),
    ] {
        let outcomes: Vec<i64> = client
            .query(&query, &[&upper, &fetch, &None::<&str>])
            .await
            .expect("read the trade page")
            .iter()
            .map(|row| row.get(0))
            .collect();
        assert_eq!(outcomes, expected, "upper {upper}, fetch {fetch}");
    }
}

#[tokio::test]
async fn the_leaderboard_reads_only_one_sequence_window_across_many_batches() {
    let (_db, client) = sparse_trade_journal().await;
    client
        .batch_execute("DROP INDEX journal_kind_seq; SET enable_seqscan = off")
        .await
        .expect("exercise the journal's sequence index");
    let query = market_read_sql("LEADERBOARD_SQL");
    let kinds = vec!["fill".to_owned()];
    let upper = 40_008_i64;
    let width = 64_i64;
    for (cursor, expected) in [
        (0_i64, vec![3_i64, 4]),
        (4, vec![]),
        (40_006, vec![40_007, 40_008]),
    ] {
        let params: &[&(dyn tokio_postgres::types::ToSql + Sync)] =
            &[&kinds, &cursor, &upper, &width];
        let plan = client
            .query(
                &format!("EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF) {query}"),
                params,
            )
            .await
            .expect("execute the page")
            .iter()
            .map(|row| row.get::<_, String>(0))
            .collect::<Vec<_>>()
            .join("\n");
        let seen: Vec<i64> = client
            .query(&query, params)
            .await
            .expect("one page")
            .iter()
            .map(|row| row.get(0))
            .collect();
        assert!(plan.contains("Index Scan using journal_pkey"), "{plan}");
        let filtered: i64 = plan
            .lines()
            .find_map(|line| line.trim_start().strip_prefix("Rows Removed by Filter: "))
            .map_or(0, |count| count.parse().expect("a row count"));
        let examined = i64::try_from(seen.len()).expect("rows returned") + filtered;
        assert!(
            examined <= width,
            "the page examined {examined} rows, bound {width}: {plan}"
        );
        assert_eq!(seen, expected, "fills within {width} sequences of {cursor}");
    }
}

#[tokio::test]
async fn private_market_reads_seek_the_outcome_of_a_late_fill() {
    let (_db, client) = sparse_trade_journal().await;
    let owner = format!("{:032x}", A.get());
    client
        .execute(
            "INSERT INTO journal (seq, generation, line, hash, epoch)
             SELECT seq, decode(repeat('01', 16), 'hex'),
                 CASE
                     WHEN seq = 40009 THEN '{\"kind\":\"order_accepted\"}'
                     WHEN seq = 40010 THEN '{\"kind\":\"seal\"}'
                     WHEN seq = 40011 THEN '{\"kind\":\"outcome\",\"body\":{\"result\":\"clear\",\"batch_seq\":40010}}'
                     ELSE jsonb_build_object('kind', 'fill', 'body', jsonb_build_object('order', 40009),
                         'account', CASE WHEN seq = 48011 THEN $1::text END)::text
                 END,
                 sha256(seq::text::bytea), 1
             FROM generate_series(40009, 48011) AS seq",
            &[&owner],
        )
        .await
        .expect("a clear with 8,000 fills");
    client
        .batch_execute("ANALYZE journal")
        .await
        .expect("analyze");
    let params: &[&(dyn tokio_postgres::types::ToSql + Sync)] = &[&owner, &48_011_i64, &2_i64];
    for name in ["FILLS_SQL", "ORDERS_HISTORY_SQL"] {
        let query = market_read_sql(name);
        assert_market_read_blocks(&client, name, &query, params).await;
        let row = client.query_one(&query, params).await.expect("one fill");
        assert_eq!(row.get::<_, i64>(0), 48_011, "{name}");
        assert_eq!(row.get::<_, Option<bool>>(2), Some(true), "{name}");
    }
}

#[tokio::test]
async fn a_chunked_body_is_refused_as_ambiguous_framing() {
    let s = server().await;
    let a = trader(&s, A).await;
    let h = signed_headers(&s, &a, 3_000_001, "GET", "/v1/balance");
    let (status, v) = raw(
        &s,
        &format!(
            "GET /v1/balance HTTP/1.1\r\nHost: x\r\n{h}Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n0\r\n\r\n"
        ),
    )
    .await;
    assert_eq!((status, v["code"].clone()), (400, json!("framing")), "{v}");
}

#[tokio::test]
async fn every_request_is_answered_while_the_service_loop_is_wedged_in_the_bucket() {
    let mut p = parts().await;
    p.lease = Duration::from_secs(15);
    let s = serve_on(p, Arc::new(SystemClock::with_health(HEALTHY))).await;
    let a = trader(&s, A).await;
    s.parts.cut.stall();
    let target = format!("/v1/history?from_gen={}&from_seq=1&limit=5", s.generation);
    let wedging = async {
        tokio::time::timeout(
            Duration::from_secs(8),
            s.call(&a, "POST", "/v1/orders", order(1, "buy", 9_900_000, 1)),
        )
        .await
        .expect("the write is answered within 8 s")
    };
    let probes = async {
        #[expect(
            clippy::disallowed_methods,
            reason = "sends the probes 6 s into the write while the service loop is wedged in the bucket"
        )]
        tokio::time::sleep(Duration::from_secs(6)).await;
        let history = s.call(&a, "GET", &target, Value::Null).await;
        let balance = tokio::time::timeout(
            Duration::from_secs(3),
            s.call(&a, "GET", "/v1/balance", Value::Null),
        )
        .await
        .expect("the read is answered at once");
        let (markets, body) = reqwest_lite::Client::new()
            .send(s.addr, "GET", "/v1/markets", &[], Vec::new())
            .await;
        let markets_code = serde_json::from_slice::<Value>(&body).expect("json")["code"].clone();
        (history, balance, (markets, markets_code))
    };
    let ((status, v), ((hs, hv), (bs, bv), (ms, mc))) = tokio::join!(wedging, probes);
    assert_eq!(
        (status, v["code"].clone()),
        (503, json!("records_unavailable_pending")),
        "the write was taken and may be recorded: {v}"
    );
    for (what, got) in [
        ("history", (hs, hv["code"].clone())),
        ("balance", (bs, bv["code"].clone())),
        ("markets", (ms, mc)),
    ] {
        assert_eq!(
            got,
            (503, json!("records_unavailable")),
            "{what}: the loop has not finished a step in 6 s"
        );
    }
}

#[tokio::test]
async fn a_read_waiting_when_records_go_out_is_refused_as_unavailable_not_pending() {
    let mut p = parts().await;
    p.lease = Duration::from_secs(15);
    let s = serve_on(p, Arc::new(SystemClock::with_health(HEALTHY))).await;
    let a = trader(&s, A).await;
    s.parts.cut.cut();
    let write = s.call(&a, "POST", "/v1/orders", order(1, "buy", 9_900_000, 1));
    let read = async {
        #[expect(
            clippy::disallowed_methods,
            reason = "gives the write 200 ms to reach the cut records before the read is sent"
        )]
        tokio::time::sleep(Duration::from_millis(200)).await;
        s.call(&a, "GET", "/v1/balance", Value::Null).await
    };
    let ((ws, wv), (rs, rv)) = tokio::join!(write, read);
    assert_eq!(
        (ws, wv["code"].clone()),
        (503, json!("records_unavailable_pending")),
        "{wv}"
    );
    assert_eq!(
        (rs, rv["code"].clone()),
        (503, json!("records_unavailable")),
        "a read records nothing: {rv}"
    );
}

#[tokio::test]
async fn a_target_the_grammar_refuses_is_answered_in_the_api_error_shape() {
    let s = server().await;
    let a = trader(&s, A).await;
    for (method, target) in [
        ("DELETE", "/v1/orders/%ff"),
        ("GET", "/v1/history?from_gen=%zz&from_seq=1&limit=5"),
    ] {
        let (status, v) = s.call(&a, method, target, Value::Null).await;
        assert_eq!(
            (status, v["code"].clone()),
            (400, json!("target")),
            "{target}: {v}"
        );
        assert!(v.get("generation").is_some(), "{v}");
    }
}

#[tokio::test]
async fn markets_states_the_acknowledged_position_before_the_first_step() {
    let p = short_lease_parts().await;
    let db = JournalDb::connect(&p.journal_url, "first", LEASE)
        .await
        .expect("the lease is free");
    let mut first = Writer::start(db, p.store.clone(), G1, now_micros(), TEST_CLOCK_ERROR_NS)
        .await
        .expect("start");
    first
        .handle(fbx_server::Request::OpenAccount(A), now_micros(), None)
        .await
        .expect("open");
    while first.acknowledged().map(|c| c.position) != Some(first.head()) {
        first.archive().await.expect("archive");
    }
    let acknowledged = first.head().seq();
    drop(first);
    wait_for_lease(&p.journal_admin).await;
    let db = JournalDb::connect(&p.journal_url, "second", LEASE)
        .await
        .expect("the lease is free");
    let mut second = Writer::start(db, p.store.clone(), G1, now_micros(), TEST_CLOCK_ERROR_NS)
        .await
        .expect("start");
    second
        .handle(fbx_server::Request::Faucet(A, 0), now_micros(), None)
        .await
        .expect("an unarchived record");
    p.cut.stall();
    let app = App::start(
        second,
        Arc::new(SystemClock::with_health(HEALTHY)),
        Arc::new(FixedFeed::new(None)),
        ServiceConfig {
            seal_interval: Duration::from_hours(1),
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
        Startup {
            keys: Keys::new(
                connect(&p.identity_admin).await,
                MasterKey::from_bytes([9; 32]),
            ),
            journal: connect(&p.journal_url).await,
            config: config(),
            backup: BackupSource::None,
        },
    )
    .await
    .expect("the app starts");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let addr = listener.local_addr().expect("an address");
    let router = app.router();
    tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .expect("serves");
    });
    let (status, body) = reqwest_lite::Client::new()
        .send(addr, "GET", "/v1/markets", &[], Vec::new())
        .await;
    let v: Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(
        status, 200,
        "a record this writer wrote moments ago is not an inherited backlog, so no outage yet: {v}"
    );
    assert_eq!(
        v["watermark"]["seq"],
        json!(acknowledged),
        "the first step is stuck archiving, but the start already knew this: {v}"
    );
}

#[tokio::test]
async fn behind_the_front_a_key_works_only_from_the_last_forwarded_address() {
    let s = server().await;
    trader(&s, A).await;
    let key = s.key(A, Scope::Read, &["203.0.113.0/24"]).await;
    let (status, v) = s.call_from(&key, "/v1/balance", &[]).await;
    assert_eq!(
        (status, v["code"].clone()),
        (403, json!("address")),
        "with no header the request is local: {v}"
    );
    let (status, v) = s
        .call_from(&key, "/v1/balance", &["198.51.100.7, 203.0.113.9"])
        .await;
    assert_eq!(status, 200, "{v}");
    let (status, v) = s
        .call_from(&key, "/v1/balance", &["203.0.113.9", "198.51.100.7"])
        .await;
    assert_eq!(
        (status, v["code"].clone()),
        (403, json!("address")),
        "the last entry over every header line is the client: {v}"
    );
    let (status, v) = s
        .call_from(&key, "/v1/balance", &["::ffff:203.0.113.9"])
        .await;
    assert_eq!(
        status, 200,
        "an IPv4-mapped address is its IPv4 address: {v}"
    );
    for malformed in [
        "203.0.113.9, not-an-address",
        "203.0.113.9,",
        "203.0.113.9:443",
    ] {
        let (status, v) = s.call_from(&key, "/v1/balance", &[malformed]).await;
        assert_eq!(
            (status, v["code"].clone()),
            (401, json!("header")),
            "{malformed}: {v}"
        );
    }
}

#[tokio::test]
async fn behind_the_front_each_forwarded_address_gets_its_own_hundred_a_second() {
    let p = parts().await;
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = serve_on(p, Arc::clone(&clock)).await;
    let unknown = Key {
        id: [7; 16],
        secret: [1; 32],
    };
    for i in 0..100 {
        let (status, v) = s
            .call_from(&unknown, "/v1/balance", &["198.51.100.7"])
            .await;
        assert_eq!((status, v["code"].clone()), (401, json!("key")), "{i}: {v}");
    }
    let (status, v) = s
        .call_from(&unknown, "/v1/balance", &["198.51.100.7"])
        .await;
    assert_eq!((status, v["code"].clone()), (429, json!("rate")), "{v}");
    let (status, v) = s
        .call_from(&unknown, "/v1/balance", &["198.51.100.8"])
        .await;
    assert_eq!(
        (status, v["code"].clone()),
        (401, json!("key")),
        "another client behind the same front has its own bucket: {v}"
    );
}

#[tokio::test]
async fn behind_a_load_balancer_its_header_is_required_and_from_any_other_peer_ignored() {
    let lb = AppConfig {
        trusted_hop: TrustedHop::Ranges(vec!["127.0.0.0/8".parse().expect("a range")]),
        ..config()
    };
    let s = serve_with(
        parts().await,
        Arc::new(SystemClock::with_health(HEALTHY)),
        lb,
    )
    .await;
    s.app.open_account(A).await.expect("provisioned");
    let key = s.key(A, Scope::Read, &["203.0.113.0/24"]).await;
    let (status, v) = s.call_from(&key, "/v1/balance", &["203.0.113.9"]).await;
    assert_eq!(status, 200, "{v}");
    for header in [&[][..], &["not-an-address"][..]] {
        let (status, v) = s.call_from(&key, "/v1/balance", header).await;
        assert_eq!(
            (status, v["code"].clone()),
            (400, json!("framing")),
            "{header:?}: {v}"
        );
    }
    let elsewhere = AppConfig {
        trusted_hop: TrustedHop::Ranges(vec!["10.0.0.0/8".parse().expect("a range")]),
        ..config()
    };
    let s = serve_with(
        parts().await,
        Arc::new(SystemClock::with_health(HEALTHY)),
        elsewhere,
    )
    .await;
    s.app.open_account(A).await.expect("provisioned");
    let key = s.key(A, Scope::Read, &["127.0.0.0/8"]).await;
    let (status, v) = s.call_from(&key, "/v1/balance", &["203.0.113.9"]).await;
    assert_eq!(
        status, 200,
        "a peer outside the load balancer's ranges is its own address: {v}"
    );
    let (status, v) = s.call_from(&key, "/v1/balance", &["not-an-address"]).await;
    assert_eq!(status, 200, "and its header is not read at all: {v}");
}

#[tokio::test]
async fn a_generation_no_recovery_explains_is_refused_as_range_not_off_chain() {
    let s = server().await;
    let a = trader(&s, A).await;
    let other = "0123456789abcdef0123456789abcdef";
    for from_seq in [0, 1, 999_999] {
        let (status, v) = s
            .call(
                &a,
                "GET",
                &format!("/v1/history?from_gen={other}&from_seq={from_seq}&limit=5"),
                Value::Null,
            )
            .await;
        assert_eq!(
            (status, v["code"].clone()),
            (400, json!("range")),
            "{from_seq}: {v}"
        );
        assert!(v.get("recovery").is_none(), "{v}");
    }
}

fn through(url: &str, proxy: SocketAddr) -> String {
    let (head, rest) = url.rsplit_once('@').expect("credentials");
    let (_, database) = rest.split_once('/').expect("a database");
    format!("{head}@{proxy}/{database}")
}

fn host_port(url: &str) -> String {
    let (_, rest) = url.rsplit_once('@').expect("credentials");
    rest.split_once('/').expect("a database").0.to_owned()
}

#[tokio::test]
async fn a_key_store_that_stops_answering_is_unavailable_within_the_bound() {
    let mut p = parts().await;
    let pg = Cut::new(host_port(&p.identity_admin)).await;
    p.identity_admin = through(&p.identity_admin, pg.addr);
    let s = serve_with(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        AppConfig {
            lookup_bound: fbx_budget::LOOKUP_BOUND,
            ..config()
        },
    )
    .await;
    let key = trader(&s, A).await;
    pg.silence();
    let started = std::time::Instant::now();
    let (status, v) = tokio::time::timeout(
        Duration::from_secs(10),
        s.call(&key, "GET", "/v1/balance", Value::Null),
    )
    .await
    .expect("answered, not hung on the silent connection");
    assert_eq!(
        (status, v["code"].clone()),
        (503, json!("unavailable")),
        "{v}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn a_silent_key_store_is_waited_on_for_the_bound_the_config_gives() {
    let mut p = parts().await;
    let pg = Cut::new(host_port(&p.identity_admin)).await;
    p.identity_admin = through(&p.identity_admin, pg.addr);
    let s = Arc::new(serve_on(p, Arc::new(SystemClock::with_health(HEALTHY))).await);
    let key = trader(&s, A).await;
    let before = pg.arrived();
    pg.hold(true);
    let asking = Arc::clone(&s);
    let waiting =
        tokio::spawn(async move { asking.call(&key, "GET", "/v1/balance", Value::Null).await });
    for _ in 0..600 {
        if pg.arrived() > before {
            break;
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "polls every 50 ms until the silent key store has the request; 600 polls are the failure bound"
        )]
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(pg.arrived() > before, "the key lookup reached the store");
    let waited = tokio::time::timeout(fbx_budget::LOOKUP_BOUND.saturating_mul(2), waiting).await;
    pg.hold(false);
    assert!(
        waited.is_err(),
        "with a minute's bound the lookup, once it reached the store, is still waiting at twice the server's: {waited:?}"
    );
}

#[tokio::test]
async fn an_api_journal_that_stops_answering_is_unavailable_within_the_bound() {
    let mut p = parts().await;
    let pg = Cut::new(host_port(&p.journal_url)).await;
    p.api_journal_url = through(&p.journal_url, pg.addr);
    let s = serve_with(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        AppConfig {
            lookup_bound: fbx_budget::LOOKUP_BOUND,
            ..config()
        },
    )
    .await;
    let key = trader(&s, A).await;
    pg.silence();
    let started = std::time::Instant::now();
    let (status, v) = tokio::time::timeout(
        Duration::from_secs(10),
        s.call(
            &key,
            "GET",
            &format!("/v1/history?from_gen={}&from_seq=1&limit=5", s.generation),
            Value::Null,
        ),
    )
    .await
    .expect("answered, not hung on the silent connection");
    assert_eq!(
        (status, v["code"].clone()),
        (503, json!("unavailable")),
        "{v}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn an_order_id_that_is_a_number_out_of_range_is_refused_as_range() {
    let s = server().await;
    let a = trader(&s, A).await;
    for id in ["-1", "18446744073709551616", "9007199254740992"] {
        let (status, v) = s
            .call(&a, "DELETE", &format!("/v1/orders/{id}"), Value::Null)
            .await;
        assert_eq!(
            (status, v["code"].clone()),
            (400, json!("range")),
            "{id}: {v}"
        );
    }
    for id in ["abc", "1-2", "-"] {
        let (status, v) = s
            .call(&a, "DELETE", &format!("/v1/orders/{id}"), Value::Null)
            .await;
        assert_eq!(
            (status, v["code"].clone()),
            (404, json!("not_found")),
            "{id}: {v}"
        );
    }
}

async fn lapse_while_reading(target: impl FnOnce(&Server) -> String) -> (u16, Value) {
    let mut p = short_lease_parts().await;
    let pg = Cut::new(host_port(&p.journal_url)).await;
    p.api_journal_url = through(&p.journal_url, pg.addr);
    let s = Arc::new(serve_on(p, Arc::new(SystemClock::with_health(HEALTHY))).await);
    let key = trader(&s, A).await;
    let target = target(&s);
    pg.hold(true);
    let before = pg.arrived();
    let asking = Arc::clone(&s);
    let page = tokio::spawn(async move { asking.call(&key, "GET", &target, Value::Null).await });
    until(
        "the page is past its first gate, its journal query held",
        || async { (pg.arrived() > before).then_some((0, Value::Null)) },
    )
    .await;
    connect(&s.parts.journal_admin)
        .await
        .batch_execute(&format!(
            "REVOKE EXECUTE ON FUNCTION public.fbx_renew(bigint, bigint) FROM {}",
            s.parts.role
        ))
        .await
        .expect("the writer may no longer renew");
    until("the writer stops at its next renewal", || async {
        let (status, body) = s
            .http
            .send(s.addr, "GET", "/v1/markets", &[], Vec::new())
            .await;
        let v: Value = serde_json::from_slice(&body).ok()?;
        (status == 503 && v["code"] == "stopped").then_some((status, v))
    })
    .await;
    pg.hold(false);
    page.await.expect("the page task")
}

#[tokio::test]
async fn a_history_page_is_not_released_once_the_lease_is_gone() {
    let (status, v) = lapse_while_reading(|s| {
        format!("/v1/history?from_gen={}&from_seq=1&limit=5", s.generation)
    })
    .await;
    assert_eq!(
        (status, v["code"].clone()),
        (503, json!("stopped")),
        "the page was read while the lease held but must not leave after it lapsed: {v}"
    );
}

#[tokio::test]
async fn a_history_refusal_is_not_released_once_the_lease_is_gone() {
    let (status, v) = lapse_while_reading(|_| {
        "/v1/history?from_gen=0123456789abcdef0123456789abcdef&from_seq=1&limit=5".to_owned()
    })
    .await;
    assert_eq!(
        (status, v["code"].clone()),
        (503, json!("stopped")),
        "the refusal was decided while the lease held but must not leave after it lapsed: {v}"
    );
}

#[tokio::test]
async fn an_api_without_the_faucet_has_no_faucet_route() {
    let request =
        "POST /v1/faucet HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let with = server().await;
    let (status, _) = raw(&with, request).await;
    assert_eq!(status, 401, "with the faucet, an unsigned claim is refused");
    let without = serve_with(
        parts().await,
        Arc::new(SystemClock::with_health(HEALTHY)),
        AppConfig {
            faucet: false,
            ..config()
        },
    )
    .await;
    let (status, _) = raw(&without, request).await;
    assert_eq!(status, 404, "without it, the route does not exist");
}

#[tokio::test]
async fn a_write_the_journal_refuses_stops_the_api_naming_the_cause() {
    let s = server().await;
    let a = trader(&s, A).await;
    connect(&s.parts.journal_admin)
        .await
        .batch_execute(&format!(
            "REVOKE EXECUTE ON FUNCTION public.fbx_append(bigint, text[]) FROM {}",
            s.parts.role
        ))
        .await
        .expect("the writer may no longer append");
    let (status, v) = s
        .call(&a, "POST", "/v1/orders", order(1, "buy", 9_900_000, 1))
        .await;
    assert_eq!(status, 503, "{v}");
    let cause = tokio::time::timeout(Duration::from_secs(10), s.app.stopped())
        .await
        .expect("the API stops");
    assert!(cause.contains("fbx_append"), "{cause}");
}

const CSRF_KEY: [u8; 32] = [7; 32];
const OLD_CSRF_KEY: [u8; 32] = [8; 32];
const ORIGIN: &str = "http://127.0.0.1:8080";

type Sessions = Arc<Mutex<std::collections::HashMap<String, (u16, Value)>>>;

async fn kratos_whoami(sessions: Sessions) -> String {
    let app = axum::Router::new().route(
        "/sessions/whoami",
        axum::routing::get(move |headers: axum::http::HeaderMap| {
            let sessions = Arc::clone(&sessions);
            async move {
                let cookie = headers
                    .get(axum::http::header::COOKIE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_owned();
                let found = sessions.lock().expect("sessions").get(&cookie).cloned();
                let (status, body) = found.unwrap_or((
                    401,
                    json!({"error": {"code": 401, "message": "no session"}}),
                ));
                (
                    axum::http::StatusCode::from_u16(status).expect("a status"),
                    axum::Json(body),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let url = format!("http://{}/", listener.local_addr().expect("an address"));
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serves") });
    url
}

fn kratos_session(
    id: &str,
    identity: &str,
    aal: &str,
    active: bool,
    verified: bool,
) -> (u16, Value) {
    (
        200,
        json!({
            "id": id,
            "active": active,
            "authenticator_assurance_level": aal,
            "identity": {
                "id": identity,
                "state": "active",
                "verifiable_addresses": [{"value": "a@example.test", "verified": verified, "via": "email"}],
            },
        }),
    )
}

fn csrf_for(key: &[u8; 32], session: &str) -> String {
    use hmac::{Hmac, KeyInit, Mac};
    let mut mac = <Hmac<sha2::Sha256> as KeyInit>::new_from_slice(key).expect("a key");
    mac.update(session.as_bytes());
    hex(&mac.finalize().into_bytes())
}

fn session_config(kratos: &str, previous_until_millis: Option<u64>) -> AppConfig {
    AppConfig {
        sessions: Some(SessionConfig {
            kratos_public: kratos.parse().expect("a URL"),
            csrf: CsrfKeys {
                current: CSRF_KEY,
                previous: previous_until_millis.map(|until| (OLD_CSRF_KEY, until)),
            },
            origin: ORIGIN.to_owned(),
            sign_in_bound: fbx_budget::SIGN_IN_BOUND,
            open_wait: fbx_budget::ANSWER_WAIT,
        }),
        ..config()
    }
}

const HELD: Duration = Duration::from_hours(1);

async fn journaled_opens(s: &Server) -> i64 {
    connect(&s.parts.journal_admin)
        .await
        .query_one(
            "SELECT count(*) FROM journal WHERE (line::jsonb ->> 'kind') = 'account_opened'",
            &[],
        )
        .await
        .expect("a count")
        .get(0)
}

async fn until_open_written(s: &Server, before: i64) {
    for _ in 0..400 {
        if journaled_opens(s).await > before {
            return;
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "polls every 50 ms until the account open is journaled"
        )]
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the open's record never reached the journal");
}

async fn held_open_server(
    sessions: &Sessions,
    sign_in_bound: Duration,
) -> (Server, Arc<ManualClock>) {
    let kratos = kratos_whoami(Arc::clone(sessions)).await;
    let mut config = session_config(&kratos, None);
    let set = config.sessions.as_mut().expect("sessions");
    set.sign_in_bound = sign_in_bound;
    set.open_wait = HELD;
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = serve_with(parts().await, Arc::clone(&clock), config).await;
    ticking(&clock, until_archived(&s)).await;
    (s, clock)
}

async fn session_server(sessions: &Sessions, previous_until_millis: Option<u64>) -> Server {
    let kratos = kratos_whoami(Arc::clone(sessions)).await;
    serve_with(
        parts().await,
        Arc::new(SystemClock::with_health(HEALTHY)),
        session_config(&kratos, previous_until_millis),
    )
    .await
}

impl Server {
    async fn with_cookie(
        &self,
        cookie: &str,
        method: &str,
        target: &str,
        extra: &[(&str, String)],
        body: &Value,
    ) -> (u16, Value, reqwest::header::HeaderMap) {
        let client = reqwest::Client::new();
        let mut req = client
            .request(
                method.parse().expect("a method"),
                format!("http://{}{target}", self.addr),
            )
            .header("cookie", cookie)
            .header("content-type", "application/json");
        for (k, v) in extra {
            req = req.header(*k, v.as_str());
        }
        if !body.is_null() {
            req = req.body(serde_json::to_vec(body).expect("json"));
        }
        let r = req.send().await.expect("an answer");
        let status = r.status().as_u16();
        let headers = r.headers().clone();
        let bytes = r.bytes().await.expect("a body");
        let v = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).expect("a JSON answer")
        };
        (status, v, headers)
    }

    async fn call_unsigned(&self, method: &str, target: &str) -> (u16, Value) {
        let (status, bytes) = self
            .http
            .send(self.addr, method, target, &[], Vec::new())
            .await;
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn opened_at(&self, account: &str) -> (i64, String) {
        let row = connect(&self.parts.journal_admin)
            .await
            .query_one(
                "SELECT seq, encode(generation, 'hex') FROM journal \
                 WHERE (line::jsonb ->> 'kind') = 'account_opened' \
                 AND (line::jsonb ->> 'account') = $1",
                &[&account],
            )
            .await
            .expect("one account_opened record");
        (row.get(0), row.get(1))
    }

    async fn opened(&self, account: &str) -> i64 {
        connect(&self.parts.journal_admin)
            .await
            .query_one(
                "SELECT count(*) FROM journal WHERE (line::jsonb ->> 'kind') = 'account_opened' \
                 AND (line::jsonb ->> 'account') = $1",
                &[&account],
            )
            .await
            .expect("a count")
            .get(0)
    }
}

const IDENTITY_X: &str = "0e0db065-4e6d-4b0a-a26e-2d9d9eac20ca";
const IDENTITY_Y: &str = "5e87f6eb-0431-4b7c-b101-8c8e690d894c";

#[tokio::test]
async fn a_first_aal2_session_opens_its_account_once_and_then_reads_it() {
    let sessions: Sessions = Arc::default();
    sessions.lock().expect("sessions").insert(
        "ory_kratos_session=s1".to_owned(),
        kratos_session("sess-1", IDENTITY_X, "aal2", true, true),
    );
    let s = session_server(&sessions, None).await;
    let (status, v, headers) = s
        .with_cookie(
            "ory_kratos_session=s1",
            "GET",
            "/v1/session",
            &[],
            &Value::Null,
        )
        .await;
    assert_eq!(status, 200, "{v}");
    let account = v["account"].as_str().expect("an account").to_owned();
    assert_eq!(account.len(), 32, "{v}");
    assert_eq!(
        v["csrf"],
        csrf_for(&CSRF_KEY, "sess-1"),
        "the CSRF token is the HMAC of the session id"
    );
    assert_eq!(
        headers
            .get("cache-control")
            .map(hyper::http::HeaderValue::as_bytes),
        Some(&b"no-store"[..])
    );
    assert!(
        headers.get("access-control-allow-origin").is_none(),
        "no CORS"
    );
    assert_eq!(s.opened(&account).await, 1, "account_opened journaled once");
    let (seq, generation) = s.opened_at(&account).await;
    assert_eq!(
        v["opened"],
        json!({"gen": generation, "seq": seq}),
        "the session names its account_opened record's position (spec 1h)"
    );
    let (status, history, _) = s
        .with_cookie(
            "ory_kratos_session=s1",
            "GET",
            &format!("/v1/history?from_gen={generation}&from_seq={seq}"),
            &[],
            &Value::Null,
        )
        .await;
    assert_eq!(status, 200, "{history}");
    assert_eq!(
        history["entries"][0]["kind"], "account_opened",
        "a history read from opened starts at the account's first record: {history}"
    );
    let (status, v, headers) = s
        .with_cookie(
            "ory_kratos_session=s1",
            "GET",
            "/v1/balance",
            &[],
            &Value::Null,
        )
        .await;
    assert_eq!(status, 200, "{v}");
    assert!(v["usdt_available"].is_string(), "{v}");
    assert_eq!(
        headers
            .get("cache-control")
            .map(hyper::http::HeaderValue::as_bytes),
        Some(&b"no-store"[..]),
        "an answer to a session is no-store (spec 1h)"
    );
    let (status, again, _) = s
        .with_cookie(
            "ory_kratos_session=s1",
            "GET",
            "/v1/session",
            &[],
            &Value::Null,
        )
        .await;
    assert_eq!(
        (status, again["account"].as_str()),
        (200, Some(account.as_str()))
    );
    assert_eq!(
        s.opened(&account).await,
        1,
        "a second session opens nothing"
    );
}

#[tokio::test]
async fn racing_first_sessions_open_one_account() {
    let sessions: Sessions = Arc::default();
    for n in 0..8 {
        sessions.lock().expect("sessions").insert(
            format!("ory_kratos_session=r{n}"),
            kratos_session(&format!("sess-r{n}"), IDENTITY_X, "aal2", true, true),
        );
    }
    let s = Arc::new(session_server(&sessions, None).await);
    let mut tasks = tokio::task::JoinSet::new();
    for n in 0..8 {
        let s = Arc::clone(&s);
        tasks.spawn(async move {
            s.with_cookie(
                &format!("ory_kratos_session=r{n}"),
                "GET",
                "/v1/session",
                &[],
                &Value::Null,
            )
            .await
        });
    }
    let mut accounts = std::collections::BTreeSet::new();
    while let Some(done) = tasks.join_next().await {
        let (status, v, _) = done.expect("a task");
        match status {
            200 => {
                accounts.insert(v["account"].as_str().expect("an account").to_owned());
            }
            503 => assert_eq!(v["code"], "opening", "{v}"),
            other => panic!("{other}: {v}"),
        }
    }
    let v = until_session(&s, "ory_kratos_session=r0").await;
    accounts.insert(v["account"].as_str().expect("an account").to_owned());
    assert_eq!(accounts.len(), 1, "{accounts:?}");
    let account = accounts.into_iter().next().expect("one");
    assert_eq!(s.opened(&account).await, 1);
}

#[tokio::test]
async fn a_session_must_be_active_verified_and_aal2() {
    let sessions: Sessions = Arc::default();
    {
        let mut map = sessions.lock().expect("sessions");
        map.insert(
            "ory_kratos_session=aal1".to_owned(),
            kratos_session("a1", IDENTITY_X, "aal1", true, true),
        );
        map.insert(
            "ory_kratos_session=off".to_owned(),
            kratos_session("a2", IDENTITY_X, "aal2", false, true),
        );
        map.insert(
            "ory_kratos_session=unverified".to_owned(),
            kratos_session("a3", IDENTITY_X, "aal2", true, false),
        );
        map.insert(
            "ory_kratos_session=stepup".to_owned(),
            (
                403,
                json!({"error": {"id": "session_aal2_required", "code": 403}}),
            ),
        )
    };
    let s = session_server(&sessions, None).await;
    for (cookie, want) in [
        ("ory_kratos_session=aal1", (403, "aal")),
        ("ory_kratos_session=stepup", (403, "aal")),
        ("ory_kratos_session=off", (401, "session")),
        ("ory_kratos_session=unverified", (401, "session")),
        ("ory_kratos_session=unknown", (401, "session")),
    ] {
        for target in ["/v1/session", "/v1/balance"] {
            let (status, v, _) = s
                .with_cookie(cookie, "GET", target, &[], &Value::Null)
                .await;
            assert_eq!(
                (status, v["code"].as_str().unwrap_or_default()),
                want,
                "{cookie} {target}: {v}"
            );
        }
    }
    let n: i64 = connect(&s.parts.journal_admin)
        .await
        .query_one(
            "SELECT count(*) FROM journal WHERE (line::jsonb ->> 'kind') = 'account_opened'",
            &[],
        )
        .await
        .expect("a count")
        .get(0);
    assert_eq!(n, 0, "no refused session opens an account");
}

#[tokio::test]
async fn a_session_write_needs_its_csrf_token_and_the_page_origin() {
    let sessions: Sessions = Arc::default();
    sessions.lock().expect("sessions").insert(
        "ory_kratos_session=w1".to_owned(),
        kratos_session("sess-w1", IDENTITY_X, "aal2", true, true),
    );
    let s = session_server(&sessions, None).await;
    let cookie = "ory_kratos_session=w1";
    let (status, v, _) = s
        .with_cookie(cookie, "GET", "/v1/session", &[], &Value::Null)
        .await;
    assert_eq!(status, 200, "{v}");
    let token = v["csrf"].as_str().expect("a token").to_owned();
    let origin = ("origin", ORIGIN.to_owned());
    for (extra, why) in [
        (vec![origin.clone()], "no token"),
        (
            vec![
                ("x-csrf-token", csrf_for(&CSRF_KEY, "sess-other")),
                origin.clone(),
            ],
            "another session's token",
        ),
        (
            vec![("x-csrf-token", "00".repeat(32)), origin.clone()],
            "a wrong token",
        ),
        (vec![("x-csrf-token", token.clone())], "no origin"),
        (
            vec![
                ("x-csrf-token", token.clone()),
                ("origin", "http://evil.example".to_owned()),
            ],
            "another origin",
        ),
        (
            vec![
                ("x-csrf-token", csrf_for(&OLD_CSRF_KEY, "sess-w1")),
                origin.clone(),
            ],
            "a retired key with no previous key set",
        ),
    ] {
        let (status, v, _) = s
            .with_cookie(cookie, "POST", "/v1/faucet", &extra, &Value::Null)
            .await;
        assert_eq!(
            (status, v["code"].as_str()),
            (403, Some("csrf")),
            "{why}: {v}"
        );
    }
    let (status, v, _) = s
        .with_cookie(
            cookie,
            "POST",
            "/v1/faucet",
            &[("x-csrf-token", token), origin],
            &Value::Null,
        )
        .await;
    assert_eq!((status, v["reply"].as_str()), (200, Some("done")), "{v}");
}

#[tokio::test]
async fn the_previous_csrf_key_holds_until_its_day_ends() {
    let sessions: Sessions = Arc::default();
    sessions.lock().expect("sessions").insert(
        "ory_kratos_session=p1".to_owned(),
        kratos_session("sess-p1", IDENTITY_X, "aal2", true, true),
    );
    let old = [
        ("x-csrf-token", csrf_for(&OLD_CSRF_KEY, "sess-p1")),
        ("origin", ORIGIN.to_owned()),
    ];
    let still = session_server(&sessions, Some(now_millis() + 3_600_000)).await;
    let (status, v, _) = still
        .with_cookie(
            "ory_kratos_session=p1",
            "POST",
            "/v1/faucet",
            &old,
            &Value::Null,
        )
        .await;
    assert_eq!(status, 200, "inside its day: {v}");
    let past = session_server(&sessions, Some(now_millis() - 1)).await;
    let (status, v, _) = past
        .with_cookie(
            "ory_kratos_session=p1",
            "POST",
            "/v1/faucet",
            &old,
            &Value::Null,
        )
        .await;
    assert_eq!(
        (status, v["code"].as_str()),
        (403, Some("csrf")),
        "after its day: {v}"
    );
}

#[tokio::test]
async fn provisioning_cut_at_each_step_opens_the_account_once() {
    let sessions: Sessions = Arc::default();
    {
        let mut map = sessions.lock().expect("sessions");
        map.insert(
            "ory_kratos_session=x".to_owned(),
            kratos_session("sx", IDENTITY_X, "aal2", true, true),
        );
        map.insert(
            "ory_kratos_session=y".to_owned(),
            kratos_session("sy", IDENTITY_Y, "aal2", true, true),
        )
    };
    let s = session_server(&sessions, None).await;
    let identity = connect(&s.parts.identity_admin).await;
    let row_only = AccountId::new(0x1111);
    let opened_too = AccountId::new(0x2222);
    identity
        .execute(
            "INSERT INTO account (identity, account, state) VALUES ($1, $2, 'opening')",
            &[&IDENTITY_X, &row_only.get().to_be_bytes().as_slice()],
        )
        .await
        .expect("a row cut after its insert");
    s.app
        .open_account(opened_too)
        .await
        .expect("opened before the cut");
    identity
        .execute(
            "INSERT INTO account (identity, account, state) VALUES ($1, $2, 'opening')",
            &[&IDENTITY_Y, &opened_too.get().to_be_bytes().as_slice()],
        )
        .await
        .expect("a row cut after the open");
    for (cookie, account) in [
        ("ory_kratos_session=x", row_only),
        ("ory_kratos_session=y", opened_too),
    ] {
        let want = format!("{:032x}", account.get());
        let (status, v, _) = s
            .with_cookie(cookie, "GET", "/v1/session", &[], &Value::Null)
            .await;
        assert_eq!(
            (status, v["account"].as_str()),
            (200, Some(want.as_str())),
            "{cookie}: {v}"
        );
        assert_eq!(s.opened(&want).await, 1, "{cookie}: opened once");
        let state: String = identity
            .query_one(
                "SELECT state FROM account WHERE account = $1",
                &[&account.get().to_be_bytes().as_slice()],
            )
            .await
            .expect("the row")
            .get(0);
        assert_eq!(state, "open", "{cookie}");
    }
}

async fn row_state(s: &Server, identity: &str) -> Option<String> {
    connect(&s.parts.identity_admin)
        .await
        .query_opt(
            "SELECT state FROM account WHERE identity = $1",
            &[&identity],
        )
        .await
        .expect("a query")
        .map(|r| r.get(0))
}

async fn until_session(s: &Server, cookie: &str) -> Value {
    for _ in 0..120 {
        let (status, v, _) = s
            .with_cookie(cookie, "GET", "/v1/session", &[], &Value::Null)
            .await;
        if status == 200 {
            return v;
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "polls every 250 ms until the session is served"
        )]
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    panic!("the session never opened its account");
}

#[tokio::test]
async fn a_first_session_while_the_bucket_is_cut_answers_opening_and_opens_once_it_is_back() {
    let sessions: Sessions = Arc::default();
    sessions.lock().expect("sessions").insert(
        "ory_kratos_session=z".to_owned(),
        kratos_session("sz", IDENTITY_X, "aal2", true, true),
    );
    let s = session_server(&sessions, None).await;
    s.parts.cut.cut();
    for target in ["/v1/session", "/v1/balance"] {
        let (status, v, _) = s
            .with_cookie("ory_kratos_session=z", "GET", target, &[], &Value::Null)
            .await;
        assert_eq!(
            (status, v["code"].as_str()),
            (503, Some("opening")),
            "{target}: {v}"
        );
    }
    assert_eq!(row_state(&s, IDENTITY_X).await.as_deref(), Some("opening"));
    s.parts.cut.mend();
    let v = until_session(&s, "ory_kratos_session=z").await;
    let account = v["account"].as_str().expect("an account").to_owned();
    assert_eq!(s.opened(&account).await, 1);
    assert_eq!(row_state(&s, IDENTITY_X).await.as_deref(), Some("open"));
}

async fn wait_for_startup_archive(s: &Server) {
    let db = connect(&s.parts.journal_admin).await;
    tokio::time::timeout(Duration::from_secs(10), async {
        let sample: i64 = loop {
            let sample: Option<i64> = db
                .query_one(
                    "SELECT max(seq) FROM journal WHERE kind = 'clock_sample'",
                    &[],
                )
                .await
                .expect("the startup sample")
                .get(0);
            if let Some(sample) = sample {
                break sample;
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "polls each tick until the startup archive sample is taken"
            )]
            tokio::time::sleep(fbx_budget::TICK).await;
        };
        loop {
            let (status, body) = reqwest_lite::Client::new()
                .send(s.addr, "GET", "/v1/markets", &[], Vec::new())
                .await;
            let v: Value = serde_json::from_slice(&body).expect("json");
            let archived = status == 200
                && v["watermark"]["seq"]
                    .as_u64()
                    .is_some_and(|seq| i64::try_from(seq).is_ok_and(|seq| seq >= sample));
            if archived {
                break;
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "polls each tick until markets shows the startup sample archived"
            )]
            tokio::time::sleep(fbx_budget::TICK).await;
        }
    })
    .await
    .expect("the startup step is archived before the bucket is interrupted");
}

#[tokio::test]
async fn an_account_already_journaled_is_not_used_before_its_record_is_in_the_bucket() {
    let sessions: Sessions = Arc::default();
    sessions.lock().expect("sessions").insert(
        "ory_kratos_session=j".to_owned(),
        kratos_session("sj", IDENTITY_Y, "aal2", true, true),
    );
    let s = Arc::new(session_server(&sessions, None).await);
    let account = AccountId::new(0x3333);
    let want = format!("{account:032x}", account = account.get());
    wait_for_startup_archive(&s).await;
    s.parts.cut.cut();
    let opener = Arc::clone(&s);
    let opening = tokio::spawn(async move { opener.app.open_account(account).await });
    assert!(
        matches!(
            opening.await.expect("opening task completes"),
            Err(fbx_api::Refusal::RecordsUnavailable)
        ),
        "the open is journaled but cannot be acknowledged while the bucket is cut"
    );
    assert_eq!(
        s.opened(&want).await,
        1,
        "the open is journaled, not yet archived"
    );
    connect(&s.parts.identity_admin)
        .await
        .execute(
            "INSERT INTO account (identity, account, state) VALUES ($1, $2, 'opening')",
            &[&IDENTITY_Y, &account.get().to_be_bytes().as_slice()],
        )
        .await
        .expect("a row cut after the open");
    let (status, v, _) = s
        .with_cookie(
            "ory_kratos_session=j",
            "GET",
            "/v1/session",
            &[],
            &Value::Null,
        )
        .await;
    assert_eq!(
        (status, v["code"].as_str()),
        (503, Some("opening")),
        "account_exists must wait for the record to reach the bucket: {v}"
    );
    assert_eq!(row_state(&s, IDENTITY_Y).await.as_deref(), Some("opening"));
    s.parts.cut.mend();
    let v = until_session(&s, "ory_kratos_session=j").await;
    assert_eq!(v["account"].as_str(), Some(want.as_str()));
    assert_eq!(s.opened(&want).await, 1, "still opened once");
}

#[tokio::test]
async fn a_kratos_answer_that_is_not_a_session_is_unavailable_not_signed_out() {
    let sessions: Sessions = Arc::default();
    sessions.lock().expect("sessions").insert(
        "ory_kratos_session=odd".to_owned(),
        (200, json!({"unexpected": true})),
    );
    let s = session_server(&sessions, None).await;
    let (status, v, _) = s
        .with_cookie(
            "ory_kratos_session=odd",
            "GET",
            "/v1/session",
            &[],
            &Value::Null,
        )
        .await;
    assert_eq!(
        (status, v["code"].as_str()),
        (503, Some("unavailable")),
        "{v}"
    );
}

async fn frozen_session_server(sessions: &Sessions) -> (Server, Arc<ManualClock>) {
    let kratos = kratos_whoami(Arc::clone(sessions)).await;
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = serve_with(
        parts().await,
        Arc::clone(&clock),
        session_config(&kratos, None),
    )
    .await;
    (s, clock)
}

async fn ticking<T, F: std::future::Future<Output = T>>(clock: &Arc<ManualClock>, work: F) -> T {
    let running = Arc::new(AtomicBool::new(true));
    let (tick, flag) = (Arc::clone(clock), Arc::clone(&running));
    let ticker = tokio::spawn(async move {
        while flag.load(Ordering::SeqCst) {
            tick.advance(Duration::from_millis(50));
            #[expect(
                clippy::disallowed_methods,
                reason = "paces `ticking`: the manual clock moves 50 ms per 50 ms of real time while its work runs"
            )]
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
    let out = work.await;
    running.store(false, Ordering::SeqCst);
    ticker.await.expect("the ticker stops");
    out
}

#[tokio::test]
async fn the_apps_holdings_clock_is_the_service_clock() {
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = serve_on(parts().await, Arc::clone(&clock)).await;
    let before = Holdings::monotonic(&s.app);
    assert_eq!(
        before,
        clock.monotonic(),
        "the holdings clock reads the service clock"
    );
    clock.advance(fbx_budget::SIGN_IN_WINDOW);
    assert_eq!(
        Holdings::monotonic(&s.app),
        before + fbx_budget::SIGN_IN_WINDOW,
        "a step of the service clock moves the holdings clock by the same step"
    );
}

#[tokio::test]
async fn the_faucet_day_is_the_service_clocks_day() {
    const DAY: u64 = 86_400_000_000;
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let (s, key) = ticking(
        &clock,
        Box::pin(async {
            let s = serve_on(parts().await, Arc::clone(&clock)).await;
            s.app.open_account(A).await.expect("provisioned");
            let key = s.key(A, Scope::Trade, &[]).await;
            (s, key)
        }),
    )
    .await;
    let midnight = (now_micros().get() / DAY + 2) * DAY;
    clock.set_now(UtcMicros::new(midnight - 600_000_000));
    let (status, v) = ticking(&clock, s.call(&key, "POST", "/v1/faucet", Value::Null)).await;
    assert_eq!(
        (status, v["reply"].as_str()),
        (200, Some("done")),
        "ten minutes before midnight: {v}"
    );
    let (status, v) = s.call(&key, "POST", "/v1/faucet", Value::Null).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (409, Some("faucet_used")),
        "a second claim the same service-clock day: {v}"
    );
    clock.set_now(UtcMicros::new(midnight));
    let (status, v) = ticking(&clock, s.call(&key, "POST", "/v1/faucet", Value::Null)).await;
    assert_eq!(
        (status, v["reply"].as_str()),
        (200, Some("done")),
        "midnight on the service clock starts a new day: {v}"
    );
    let admin = connect(&s.parts.journal_admin).await;
    let credits: Vec<(u64, UtcMicros)> = journal_records(&admin)
        .await
        .iter()
        .filter(|r| r.account == Some(A))
        .filter_map(|r| match r.body {
            Body::FaucetCredit { day, .. } => Some((u64::from(day), r.time)),
            _ => None,
        })
        .collect();
    for (day, time) in &credits {
        assert_eq!(
            *day,
            fbx_server::utc_day(*time),
            "each credit's day is the UTC day of its record's time"
        );
    }
    let days: Vec<u64> = credits.iter().map(|(day, _)| *day).collect();
    let today = midnight / DAY;
    assert_eq!(
        days,
        [today - 1, today],
        "each credit's day is the service clock's UTC day at its claim"
    );
}

#[tokio::test]
async fn one_account_gets_twenty_requests_a_second_over_its_keys_and_sessions_together() {
    let sessions: Sessions = Arc::default();
    sessions.lock().expect("sessions").insert(
        "ory_kratos_session=b".to_owned(),
        kratos_session("sb", IDENTITY_X, "aal2", true, true),
    );
    let (s, clock) = frozen_session_server(&sessions).await;
    let key = ticking(&clock, async {
        let (status, v, _) = s
            .with_cookie(
                "ory_kratos_session=b",
                "GET",
                "/v1/session",
                &[],
                &Value::Null,
            )
            .await;
        assert_eq!(status, 200, "{v}");
        let hex = v["account"].as_str().expect("an account").to_owned();
        let account = AccountId::new(u128::from_str_radix(&hex, 16).expect("hex"));
        s.key(account, Scope::Read, &[]).await
    })
    .await;
    clock.advance(Duration::from_secs(2));
    let (mut ok, mut refused) = (0_u32, 0_u32);
    for i in 0..60 {
        let status = if i % 2 == 0 {
            let (status, v, _) = s
                .with_cookie(
                    "ory_kratos_session=b",
                    "GET",
                    "/v1/balance",
                    &[],
                    &Value::Null,
                )
                .await;
            if status == 429 {
                assert_eq!(v["code"], "rate", "{v}");
            }
            status
        } else {
            let (status, v) = s.call(&key, "GET", "/v1/balance", Value::Null).await;
            if status == 429 {
                assert_eq!(v["code"], "rate", "{v}");
            }
            status
        };
        match status {
            200 => ok += 1,
            429 => refused += 1,
            other => panic!("{other}"),
        }
    }
    assert_eq!(
        (ok, refused),
        (20, 40),
        "on a still clock the session and the key share 20"
    );
}

#[tokio::test]
async fn one_address_gets_its_hundred_before_kratos_is_asked_on_a_still_clock() {
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&asked);
    let app = axum::Router::new().route(
        "/sessions/whoami",
        axum::routing::get(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            async {
                (
                    axum::http::StatusCode::UNAUTHORIZED,
                    axum::Json(json!({"error": {"code": 401}})),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let kratos = format!("http://{}/", listener.local_addr().expect("an address"));
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serves") });
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = serve_with(
        parts().await,
        Arc::clone(&clock),
        session_config(&kratos, None),
    )
    .await;
    clock.advance(Duration::from_secs(2));
    let mut limited = 0;
    for n in 0..300 {
        let target = if n % 2 == 0 {
            "/v1/balance"
        } else {
            "/v1/session"
        };
        let (status, v, _) = s.with_cookie("x=1", "GET", target, &[], &Value::Null).await;
        if status == 429 {
            assert_eq!(v["code"], "rate", "{v}");
            limited += 1;
        }
    }
    assert_eq!(
        (limited, asked.load(Ordering::SeqCst)),
        (200, 100),
        "100 reach Kratos, 200 are refused before it"
    );
}

#[tokio::test]
async fn a_slow_kratos_and_a_cut_bucket_still_answer_within_the_sign_in_bound() {
    let app = axum::Router::new().route(
        "/sessions/whoami",
        axum::routing::get(|| async {
            #[expect(
                clippy::disallowed_methods,
                reason = "a Kratos stand-in that answers one second inside `KRATOS_BOUND`"
            )]
            tokio::time::sleep(fbx_budget::KRATOS_BOUND.saturating_sub(Duration::from_secs(1)))
                .await;
            let (_, body) = kratos_session("slow", IDENTITY_Y, "aal2", true, true);
            (axum::http::StatusCode::OK, axum::Json(body))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let kratos = format!("http://{}/", listener.local_addr().expect("an address"));
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serves") });
    let s = serve_with(
        parts().await,
        Arc::new(SystemClock::with_health(HEALTHY)),
        session_config(&kratos, None),
    )
    .await;
    until_archived(&s).await;
    s.parts.cut.cut();
    let started = std::time::Instant::now();
    let (status, v, _) = s
        .with_cookie(
            "ory_kratos_session=slow",
            "GET",
            "/v1/session",
            &[],
            &Value::Null,
        )
        .await;
    let took = started.elapsed();
    assert_eq!((status, v["code"].as_str()), (503, Some("opening")), "{v}");
    assert!(
        took < fbx_budget::SIGN_IN_BOUND + Duration::from_millis(500),
        "a sign-in is answered within its bound: {took:?}"
    );
}

#[tokio::test]
async fn an_open_account_costs_no_identity_write() {
    let sessions: Sessions = Arc::default();
    sessions.lock().expect("sessions").insert(
        "ory_kratos_session=n".to_owned(),
        kratos_session("sn", IDENTITY_X, "aal2", true, true),
    );
    let s = session_server(&sessions, None).await;
    let (status, v, _) = s
        .with_cookie(
            "ory_kratos_session=n",
            "GET",
            "/v1/session",
            &[],
            &Value::Null,
        )
        .await;
    assert_eq!(status, 200, "{v}");
    connect(&s.parts.identity_admin)
        .await
        .batch_execute(
            "CREATE FUNCTION refuse_insert() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN RAISE EXCEPTION 'no insert once the account is open'; END $$; \
             CREATE TRIGGER refuse_insert BEFORE INSERT ON account FOR EACH ROW EXECUTE FUNCTION refuse_insert();",
        )
        .await
        .expect("a trigger that refuses any insert");
    for target in ["/v1/session", "/v1/balance", "/v1/session"] {
        let (status, v, _) = s
            .with_cookie("ory_kratos_session=n", "GET", target, &[], &Value::Null)
            .await;
        assert_eq!(
            status, 200,
            "{target} writes nothing for an open account: {v}"
        );
    }
}

#[tokio::test]
async fn a_first_session_after_the_writer_stops_is_answered_stopped() {
    let sessions: Sessions = Arc::default();
    sessions.lock().expect("sessions").insert(
        "ory_kratos_session=q".to_owned(),
        kratos_session("sq", IDENTITY_Y, "aal2", true, true),
    );
    let s = session_server(&sessions, None).await;
    connect(&env("FBX_TEST_DATABASE_URL"))
        .await
        .execute(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE usename = $1",
            &[&s.parts.role],
        )
        .await
        .expect("the writer's sessions end");
    let (_, v) = until("a stopped answer to a first session", || async {
        let (status, v, _) = s
            .with_cookie(
                "ory_kratos_session=q",
                "GET",
                "/v1/session",
                &[],
                &Value::Null,
            )
            .await;
        (status == 503 && v["code"] == "stopped").then_some((status, v))
    })
    .await;
    assert_eq!(v["code"], "stopped");
}

#[tokio::test]
async fn concurrent_first_sessions_for_one_identity_open_it_once_and_the_rest_answer_opening_at_once()
 {
    let sessions: Sessions = Arc::default();
    for n in 0..8 {
        sessions.lock().expect("sessions").insert(
            format!("ory_kratos_session=c{n}"),
            kratos_session(&format!("sess-c{n}"), IDENTITY_X, "aal2", true, true),
        );
    }
    let (s, clock) = held_open_server(&sessions, HELD).await;
    let s = Arc::new(s);
    count_account_inserts(&s.parts.identity_admin).await;
    let before = journaled_opens(&s).await;
    s.parts.cut.cut();
    let mut tasks = tokio::task::JoinSet::new();
    for n in 0..8 {
        let s = Arc::clone(&s);
        tasks.spawn(async move {
            let (status, v, _) = s
                .with_cookie(
                    &format!("ory_kratos_session=c{n}"),
                    "GET",
                    "/v1/session",
                    &[],
                    &Value::Null,
                )
                .await;
            (n, status, v)
        });
    }
    let mut answered = std::collections::BTreeSet::new();
    for _ in 0..7 {
        let (n, status, v) = tasks.join_next().await.expect("an answer").expect("a task");
        assert_eq!(
            (status, v["code"].as_str()),
            (503, Some("opening")),
            "the open is held by the cut and both bounds are an hour, so only a request that is not the opener can answer now, and it answers without waiting: {v}"
        );
        answered.insert(n);
    }
    let opener = (0..8)
        .find(|n| !answered.contains(n))
        .expect("one request still waits");
    until_open_written(&s, before).await;
    #[expect(
        clippy::disallowed_methods,
        reason = "gives every held request the sign-in bound to send a second open, which the test shows none did"
    )]
    tokio::time::sleep(fbx_budget::SIGN_IN_BOUND.max(fbx_budget::ANSWER_WAIT)).await;
    assert!(
        tasks.try_join_next().is_none(),
        "past the production bounds the opener c{opener} still waits: the open is held by the cut on a still service clock, not by a timer"
    );
    s.parts.cut.mend();
    let (n, status, v) = ticking(&clock, tasks.join_next())
        .await
        .expect("the opener's answer")
        .expect("a task");
    assert_eq!(n, opener, "the last answer is the opener's");
    assert_eq!(
        account_inserts(&s.parts.identity_admin).await,
        1,
        "only the one request that opens the account makes its row"
    );
    assert_eq!(
        status, 200,
        "the one open ends once the bucket is back: {v}"
    );
    let account = v["account"].as_str().expect("an account").to_owned();
    assert_eq!(s.opened(&account).await, 1, "account_opened journaled once");
}

async fn until_archived(s: &Server) {
    let journal = connect(&s.parts.journal_admin).await;
    let mut archived = false;
    for _ in 0..200 {
        let head: i64 = journal
            .query_one("SELECT coalesce(max(seq), 0) FROM journal", &[])
            .await
            .expect("the head")
            .get(0);
        let (_, markets) = s.call_unsigned("GET", "/v1/markets").await;
        if markets["watermark"]["seq"].as_i64() == Some(head) {
            archived = true;
            break;
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "polls every 50 ms until markets shows the head archived"
        )]
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        archived,
        "the launch records reached the bucket before the cut"
    );
}

async fn count_account_inserts(identity_admin: &str) {
    connect(identity_admin)
        .await
        .batch_execute(
            "CREATE TABLE account_inserts (n bigint NOT NULL); INSERT INTO account_inserts VALUES (0); \
             CREATE FUNCTION counted_insert() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN UPDATE account_inserts SET n = n + 1; RETURN NEW; END $$; \
             CREATE TRIGGER counted_insert BEFORE INSERT ON account FOR EACH ROW EXECUTE FUNCTION counted_insert();",
        )
        .await
        .expect("a trigger that counts each insert");
}

async fn account_inserts(identity_admin: &str) -> i64 {
    connect(identity_admin)
        .await
        .query_one("SELECT n FROM account_inserts", &[])
        .await
        .expect("the count")
        .get(0)
}

async fn hold_account_inserts(identity_admin: &str) -> Client {
    connect(identity_admin)
        .await
        .batch_execute(
            "CREATE FUNCTION held_insert() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN PERFORM pg_advisory_xact_lock_shared(4242); RETURN NEW; END $$; \
             CREATE TRIGGER held_insert BEFORE INSERT ON account FOR EACH ROW EXECUTE FUNCTION held_insert();",
        )
        .await
        .expect("a trigger that holds each insert on a lock");
    let holder = connect(identity_admin).await;
    holder
        .execute("SELECT pg_advisory_lock(4242)", &[])
        .await
        .expect("the lock that holds every insert");
    holder
}

async fn until_waiting(identity_admin: &str, n: i64) {
    let watch = connect(identity_admin).await;
    for _ in 0..400 {
        let waiting: i64 = watch
            .query_one(
                "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND objid = 4242 AND NOT granted",
                &[],
            )
            .await
            .expect("a count")
            .get(0);
        if waiting >= n {
            return;
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "polls every 25 ms until enough sessions wait on the identity lock"
        )]
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("{n} inserts never reached the lock");
}

#[tokio::test]
async fn racing_inserts_for_one_identity_settle_on_one_account() {
    let p = parts().await;
    let holder = hold_account_inserts(&p.identity_admin).await;
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let url = p.identity_admin.clone();
        tasks.spawn(async move {
            let keys = Keys::new(connect(&url).await, MasterKey::from_bytes([9; 32]));
            keys.account_for(IDENTITY_X).await.expect("an account")
        });
    }
    until_waiting(&p.identity_admin, 8).await;
    holder
        .execute("SELECT pg_advisory_unlock(4242)", &[])
        .await
        .expect("all eight inserts go on together");
    let mut accounts = std::collections::BTreeSet::new();
    while let Some(done) = tasks.join_next().await {
        accounts.insert(done.expect("a task").0.get());
    }
    assert_eq!(accounts.len(), 1, "{accounts:?}");
}

#[tokio::test]
async fn a_second_first_session_answers_opening_at_once_while_the_first_is_held_in_its_insert() {
    let sessions: Sessions = Arc::default();
    for n in 0..2 {
        sessions.lock().expect("sessions").insert(
            format!("ory_kratos_session=h{n}"),
            kratos_session(&format!("sess-h{n}"), IDENTITY_X, "aal2", true, true),
        );
    }
    let s = Arc::new(session_server(&sessions, None).await);
    let holder = hold_account_inserts(&s.parts.identity_admin).await;
    let first = {
        let s = Arc::clone(&s);
        tokio::spawn(async move {
            s.with_cookie(
                "ory_kratos_session=h0",
                "GET",
                "/v1/session",
                &[],
                &Value::Null,
            )
            .await
        })
    };
    until_waiting(&s.parts.identity_admin, 1).await;
    let (status, v, _) = s
        .with_cookie(
            "ory_kratos_session=h1",
            "GET",
            "/v1/session",
            &[],
            &Value::Null,
        )
        .await;
    let held = !first.is_finished();
    holder
        .execute("SELECT pg_advisory_unlock(4242)", &[])
        .await
        .expect("the first insert goes on");
    assert_eq!(
        (status, v["code"].as_str()),
        (503, Some("opening")),
        "the second answered with no database work: one would wait behind the held insert and end unavailable: {v}"
    );
    assert!(
        held,
        "the second answered while the first was still held in its insert"
    );
    let _ = first.await;
}

#[tokio::test]
async fn a_retry_after_the_sign_in_bound_sends_no_second_open() {
    let sessions: Sessions = Arc::default();
    sessions.lock().expect("sessions").insert(
        "ory_kratos_session=t".to_owned(),
        kratos_session("st", IDENTITY_Y, "aal2", true, true),
    );
    let (s, clock) = held_open_server(&sessions, fbx_budget::SIGN_IN_BOUND).await;
    let before = journaled_opens(&s).await;
    s.parts.cut.cut();
    let (status, v, _) = s
        .with_cookie(
            "ory_kratos_session=t",
            "GET",
            "/v1/session",
            &[],
            &Value::Null,
        )
        .await;
    assert_eq!(
        (status, v["code"].as_str()),
        (503, Some("opening")),
        "the sign-in bound ran out while the open was held by the cut: {v}"
    );
    until_open_written(&s, before).await;
    #[expect(
        clippy::disallowed_methods,
        reason = "gives the retry `ANSWER_WAIT` to send a second open, which the test shows it did not"
    )]
    tokio::time::sleep(fbx_budget::ANSWER_WAIT).await;
    let lock = connect(&s.parts.identity_admin).await;
    lock.batch_execute("BEGIN; LOCK TABLE account IN ACCESS EXCLUSIVE MODE")
        .await
        .expect("the account table locked");
    let (status, v, _) = s
        .with_cookie(
            "ory_kratos_session=t",
            "GET",
            "/v1/session",
            &[],
            &Value::Null,
        )
        .await;
    lock.batch_execute("COMMIT")
        .await
        .expect("the lock released");
    assert_eq!(
        (status, v["code"].as_str()),
        (503, Some("opening")),
        "the first open outlived its request and is still in flight, so the retry answers opening with no database work (one would wait on the locked table and end unavailable) and sends no open of its own: {v}"
    );
    s.parts.cut.mend();
    let account = ticking(&clock, async {
        for _ in 0..200 {
            let (status, v, _) = s
                .with_cookie(
                    "ory_kratos_session=t",
                    "GET",
                    "/v1/session",
                    &[],
                    &Value::Null,
                )
                .await;
            if status == 200 {
                return v["account"].as_str().map(str::to_owned);
            }
            assert_eq!((status, v["code"].as_str()), (503, Some("opening")), "{v}");
            #[expect(
                clippy::disallowed_methods,
                reason = "polls every 50 ms while the account answers opening"
            )]
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        None
    })
    .await;
    let account = account.expect("the account opens once the bucket is back");
    assert_eq!(s.opened(&account).await, 1, "account_opened journaled once");
}

#[tokio::test]
async fn behind_the_front_two_addresses_in_one_64_share_a_bucket_and_another_64_has_its_own() {
    let p = parts().await;
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = serve_on(p, Arc::clone(&clock)).await;
    let unknown = Key {
        id: [7; 16],
        secret: [1; 32],
    };
    for i in 0..100 {
        let (status, v) = s
            .call_from(&unknown, "/v1/balance", &["2001:db8:7:1::1"])
            .await;
        assert_eq!((status, v["code"].clone()), (401, json!("key")), "{i}: {v}");
    }
    let (status, v) = s
        .call_from(&unknown, "/v1/balance", &["2001:db8:7:1::2"])
        .await;
    assert_eq!(
        (status, v["code"].clone()),
        (429, json!("rate")),
        "another address in the same /64 shares its bucket: {v}"
    );
    let (status, v) = s
        .call_from(&unknown, "/v1/balance", &["2001:db8:7:2::1"])
        .await;
    assert_eq!(
        (status, v["code"].clone()),
        (401, json!("key")),
        "another /64 has its own bucket: {v}"
    );
}

#[derive(Debug, Default)]
struct LockingKratos {
    deleted: Mutex<Vec<String>>,
}

impl fbx_api::auth::Transport for LockingKratos {
    fn send(
        &self,
        call: fbx_api::auth::Call,
    ) -> std::pin::Pin<Box<dyn Future<Output = Option<fbx_api::auth::Reply>> + Send + '_>> {
        Box::pin(async move {
            let mut headers = axum::http::HeaderMap::new();
            headers.insert(
                axum::http::header::CONTENT_TYPE,
                axum::http::HeaderValue::from_static("application/json"),
            );
            let form: Value = call
                .body
                .as_deref()
                .and_then(|b| serde_json::from_slice(b).ok())
                .unwrap_or(Value::Null);
            let (status, body) = match (call.method.as_str(), call.url.path()) {
                ("POST", "/self-service/login") if form["method"] == "password" => {
                    headers.insert(
                        axum::http::header::SET_COOKIE,
                        axum::http::HeaderValue::from_static("ory_kratos_session=locked; Path=/"),
                    );
                    (
                        422,
                        json!({"error": {"id": "browser_location_change_required"}}),
                    )
                }
                ("POST", "/self-service/login") => (
                    400,
                    json!({"ui": {"messages": [], "nodes": [{"messages": [{"id": 4_000_008}]}]}}),
                ),
                ("GET", "/admin/identities") => (200, json!([{"id": IDENTITY_X}])),
                ("DELETE", path) => {
                    self.deleted.lock().expect("deleted").push(path.to_owned());
                    (204, Value::Null)
                }
                _ => (404, json!({})),
            };
            Some(fbx_api::auth::Reply {
                status: axum::http::StatusCode::from_u16(status).expect("a status"),
                headers,
                body: if body.is_null() {
                    axum::body::Bytes::new()
                } else {
                    axum::body::Bytes::from(body.to_string())
                },
            })
        })
    }
}

#[tokio::test]
async fn a_signed_request_on_an_api_key_is_admitted_after_its_identity_is_locked_out() {
    use tower::ServiceExt;
    let s = serve_with(
        parts().await,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
    )
    .await;
    let key = trader(&s, A).await;
    let kratos = Arc::new(LockingKratos::default());
    let proxy = fbx_api::auth::Proxy::with_transport(
        fbx_api::auth::Kratos {
            public: "http://kratos-public/".parse().expect("a URL"),
            admin: "http://kratos-admin/".parse().expect("a URL"),
        },
        Arc::new(s.app.clone()),
        {
            let k: Arc<dyn fbx_api::auth::Transport> = Arc::<LockingKratos>::clone(&kratos);
            k
        },
        fbx_api::auth::Limits::default(),
    );
    let submit = async |body: Value, cookie: Option<&str>| {
        let mut request = axum::http::Request::post("/auth/self-service/login?flow=f")
            .header("content-type", "application/json");
        if let Some(c) = cookie {
            request = request.header("cookie", c);
        }
        let mut request = request
            .body(axum::body::Body::from(body.to_string()))
            .expect("a request");
        request
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(SocketAddr::from((
                [127, 0, 0, 1],
                40_000,
            ))));
        proxy
            .router()
            .oneshot(request)
            .await
            .expect("a router never fails")
            .status()
            .as_u16()
    };
    let stepped = submit(
        json!({"method": "password", "identifier": "a@x.test", "password": "p", "csrf_token": "t"}),
        None,
    )
    .await;
    assert_eq!(stepped, 422);
    for _ in 0..5 {
        let status = submit(
            json!({"method": "totp", "totp_code": "000000", "csrf_token": "t"}),
            Some("ory_kratos_session=locked"),
        )
        .await;
        assert_eq!(status, 400);
    }
    for _ in 0..100 {
        if !kratos.deleted.lock().expect("deleted").is_empty() {
            break;
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "polls every 10 ms until the Kratos stand-in has the session delete"
        )]
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        *kratos.deleted.lock().expect("deleted"),
        [format!("/admin/identities/{IDENTITY_X}/sessions")],
        "the identity is locked out and its sessions ended"
    );
    let (status, v) = s.call(&key, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 200, "the API key still works: {v}");
}

fn unhex<const N: usize>(s: &str) -> [u8; N] {
    let mut out = [0_u8; N];
    assert_eq!(s.len(), N * 2, "{s}");
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).expect("hex");
    }
    out
}

struct Page {
    s: Server,
    cookie: String,
    write: Vec<(&'static str, String)>,
}

async fn page_server(make_keys: bool) -> Page {
    page_server_with(make_keys, fbx_api::sign_up::Daily::default()).await
}

async fn page_server_with(make_keys: bool, daily: fbx_api::sign_up::Daily) -> Page {
    let sessions: Sessions = Arc::default();
    sessions.lock().expect("sessions").insert(
        "ory_kratos_session=k1".to_owned(),
        kratos_session("sess-k1", IDENTITY_X, "aal2", true, true),
    );
    sessions.lock().expect("sessions").insert(
        "ory_kratos_session=k2".to_owned(),
        kratos_session("sess-k2", IDENTITY_Y, "aal2", true, true),
    );
    let kratos = kratos_whoami(Arc::clone(&sessions)).await;
    let s = serve_with(
        parts().await,
        Arc::new(SystemClock::with_health(HEALTHY)),
        AppConfig {
            requests_per_second: 1_000,
            make_keys,
            daily,
            ..session_config(&kratos, None)
        },
    )
    .await;
    let cookie = "ory_kratos_session=k1".to_owned();
    let (status, v, _) = s
        .with_cookie(&cookie, "GET", "/v1/session", &[], &Value::Null)
        .await;
    assert_eq!(status, 200, "{v}");
    let write = vec![
        (
            "x-csrf-token",
            v["csrf"].as_str().expect("a token").to_owned(),
        ),
        ("origin", ORIGIN.to_owned()),
    ];
    Page { s, cookie, write }
}

impl Page {
    async fn make(&self, body: &Value) -> (u16, Value) {
        let (status, v, _) = self
            .s
            .with_cookie(&self.cookie, "POST", "/v1/keys", &self.write, body)
            .await;
        (status, v)
    }

    async fn key(&self, scope: &str) -> (Key, String) {
        let (status, v) = self.make(&json!({"scope": scope, "ranges": []})).await;
        assert_eq!(status, 200, "{v}");
        let id = v["id"].as_str().expect("an id").to_owned();
        let secret = v["secret"].as_str().expect("a secret");
        (
            Key {
                id: unhex(&id),
                secret: unhex(secret),
            },
            id,
        )
    }

    async fn list(&self) -> Vec<Value> {
        let (status, v, _) = self
            .s
            .with_cookie(&self.cookie, "GET", "/v1/keys", &[], &Value::Null)
            .await;
        assert_eq!(status, 200, "{v}");
        v["keys"].as_array().expect("keys").clone()
    }

    async fn delete(&self, target: &str) -> (u16, Value) {
        let (status, v, _) = self
            .s
            .with_cookie(&self.cookie, "DELETE", target, &self.write, &Value::Null)
            .await;
        (status, v)
    }
}

#[tokio::test]
async fn the_page_makes_lists_and_revokes_its_own_account_keys() {
    let p = page_server(true).await;
    let (key, id) = p.key("trade").await;
    let (status, v) = p.s.call(&key, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 200, "the page-made key signs: {v}");
    let listed = p.list().await;
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(
        (
            listed[0]["id"].as_str(),
            listed[0]["scope"].as_str(),
            listed[0]["state"].as_str(),
            listed[0]["ranges"].clone(),
            listed[0]["addresses"].clone()
        ),
        (
            Some(id.as_str()),
            Some("trade"),
            Some("active"),
            json!([]),
            json!(["127.0.0.1"])
        ),
        "{listed:?}"
    );
    assert!(
        listed[0].get("secret").is_none(),
        "a list never shows a secret"
    );
    let (status, v, _) =
        p.s.with_cookie(
            "ory_kratos_session=k2",
            "GET",
            "/v1/keys",
            &[],
            &Value::Null,
        )
        .await;
    assert_eq!(
        (status, v["keys"].clone()),
        (200, json!([])),
        "another account sees none of them"
    );
    let (status, other, _) =
        p.s.with_cookie(
            "ory_kratos_session=k2",
            "GET",
            "/v1/session",
            &[],
            &Value::Null,
        )
        .await;
    assert_eq!(status, 200, "{other}");
    for target in [format!("/v1/keys/{id}"), format!("/v1/keys/{id}/addresses")] {
        let (status, v, _) =
            p.s.with_cookie(
                "ory_kratos_session=k2",
                "DELETE",
                &target,
                &[
                    (
                        "x-csrf-token",
                        other["csrf"].as_str().expect("a token").to_owned(),
                    ),
                    ("origin", ORIGIN.to_owned()),
                ],
                &Value::Null,
            )
            .await;
        assert_eq!(
            (status, v["code"].as_str()),
            (404, Some("not_found")),
            "another account's {target}: {v}"
        );
    }
    assert_eq!(
        p.list().await[0]["state"],
        "active",
        "another account cannot revoke it"
    );
    assert_eq!(
        p.list().await[0]["addresses"],
        json!(["127.0.0.1"]),
        "nor clear its addresses"
    );
    let (status, v) = p.delete(&format!("/v1/keys/{}", "0".repeat(32))).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (404, Some("not_found")),
        "{v}"
    );
    let (status, v) = p.delete(&format!("/v1/keys/{id}")).await;
    assert_eq!((status, v["done"].clone()), (200, json!(true)), "{v}");
    let (status, v) = p.s.call(&key, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (401, Some("nonce")),
        "a revoked key is refused: {v}"
    );
    assert_eq!(p.list().await[0]["state"], "revoked");
}

#[tokio::test]
async fn keys_are_made_only_by_a_signed_in_page_with_its_token_and_a_valid_body() {
    let p = page_server(true).await;
    let (status, v, _) =
        p.s.with_cookie(
            &p.cookie,
            "POST",
            "/v1/keys",
            &[("origin", ORIGIN.to_owned())],
            &json!({"scope": "read", "ranges": []}),
        )
        .await;
    assert_eq!((status, v["code"].as_str()), (403, Some("csrf")), "{v}");
    for body in [
        json!({"scope": "admin", "ranges": []}),
        json!({"scope": "read"}),
        json!({"scope": "read", "ranges": ["not-a-range"]}),
        json!({"scope": "read", "ranges": [], "extra": 1}),
    ] {
        let (status, v) = p.make(&body).await;
        assert_eq!(
            (status, v["code"].as_str()),
            (400, Some("body")),
            "{body}: {v}"
        );
    }
    let (key, _) = p.key("read").await;
    for (method, target) in [("GET", "/v1/keys"), ("POST", "/v1/keys")] {
        let (status, v) =
            p.s.call(&key, method, target, json!({"scope": "read", "ranges": []}))
                .await;
        assert_eq!(
            (status, v["code"].as_str()),
            (403, Some("scope")),
            "{method} {target} by a key: {v}"
        );
    }
    assert_eq!(p.list().await.len(), 1, "no key made by a refused request");
}

#[tokio::test]
async fn production_rejects_the_development_key_form_and_writes_no_row() {
    let p = page_server(false).await;
    let (status, v) = p.make(&json!({"scope": "trade", "ranges": []})).await;
    assert_eq!((status, v["code"].as_str()), (400, Some("body")), "{v}");
    assert!(p.list().await.is_empty());
}

#[tokio::test]
async fn a_key_without_ranges_is_served_from_its_first_64_address_units_and_no_more() {
    let p = page_server(true).await;
    let (key, id) = p.key("read").await;
    for n in 0..64 {
        let (status, v) =
            p.s.call_from(&key, "/v1/balance", &[&format!("198.51.100.{n}")])
                .await;
        assert_eq!(status, 200, "address {n}: {v}");
    }
    let (status, v) =
        p.s.call_from(&key, "/v1/balance", &["198.51.100.200"])
            .await;
    assert_eq!(
        (status, v["code"].as_str()),
        (403, Some("address")),
        "the 65th: {v}"
    );
    let (status, v) = p.s.call_from(&key, "/v1/balance", &["198.51.100.7"]).await;
    assert_eq!(status, 200, "a remembered address still works: {v}");
    let listed = p.list().await;
    let addresses = listed[0]["addresses"].as_array().expect("addresses");
    assert_eq!(addresses.len(), 64, "{addresses:?}");
    assert!(!addresses.contains(&json!("198.51.100.200")));
    let (status, v) = p.delete(&format!("/v1/keys/{id}/addresses")).await;
    assert_eq!((status, v["done"].clone()), (200, json!(true)), "{v}");
    assert_eq!(p.list().await[0]["addresses"], json!([]));
    let (status, v) =
        p.s.call_from(&key, "/v1/balance", &["198.51.100.200"])
            .await;
    assert_eq!(
        status, 200,
        "served from a new address after the clear: {v}"
    );
}

#[tokio::test]
async fn an_unadmitted_request_from_a_new_address_leaves_no_row_and_one_64_is_one_entry() {
    let p = page_server(true).await;
    let (key, _) = p.key("read").await;
    let forged = Key {
        id: key.id,
        secret: [7; 32],
    };
    let (status, v) =
        p.s.call_from(&forged, "/v1/balance", &["203.0.113.1"])
            .await;
    assert_eq!(
        (status, v["code"].as_str()),
        (401, Some("signature")),
        "{v}"
    );
    let (status, v) =
        p.s.signed_with(
            &key,
            1,
            "GET",
            "/v1/balance",
            &Value::Null,
            &[("x-forwarded-for", "203.0.113.2".to_owned())],
        )
        .await;
    assert_eq!(status, 200, "{v}");
    let (status, v) =
        p.s.signed_with(
            &key,
            1,
            "GET",
            "/v1/balance",
            &Value::Null,
            &[("x-forwarded-for", "203.0.113.3".to_owned())],
        )
        .await;
    assert_eq!(
        (status, v["code"].as_str()),
        (401, Some("nonce")),
        "a reused nonce: {v}"
    );
    for from in ["2001:db8:9:1::1", "2001:db8:9:1::2"] {
        let (status, v) = p.s.call_from(&key, "/v1/balance", &[from]).await;
        assert_eq!(status, 200, "{from}: {v}");
    }
    assert_eq!(
        p.list().await[0]["addresses"],
        json!(["203.0.113.2", "2001:db8:9:1::"]),
        "the refused requests left no row; one /64 is one entry"
    );
}

#[tokio::test]
async fn every_key_write_needs_the_session_token_and_the_page_origin_and_every_answer_its_position()
{
    let p = page_server(true).await;
    let (key, id) = p.key("read").await;
    let (status, v) = p.s.call(&key, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(
        status, 200,
        "the key is used once, so it remembers an address: {v}"
    );
    let token = p.write[0].1.clone();
    let refusals: Vec<(Vec<(&str, String)>, &str)> = vec![
        (vec![("origin", ORIGIN.to_owned())], "no token"),
        (
            vec![
                ("x-csrf-token", "00".repeat(32)),
                ("origin", ORIGIN.to_owned()),
            ],
            "a wrong token",
        ),
        (vec![("x-csrf-token", token.clone())], "no origin"),
        (
            vec![
                ("x-csrf-token", token.clone()),
                ("origin", "http://evil.example".to_owned()),
            ],
            "another origin",
        ),
    ];
    for (extra, why) in &refusals {
        for (method, target, body) in [
            (
                "POST",
                "/v1/keys".to_owned(),
                json!({"scope": "read", "ranges": []}),
            ),
            ("DELETE", format!("/v1/keys/{id}"), Value::Null),
            ("DELETE", format!("/v1/keys/{id}/addresses"), Value::Null),
        ] {
            let (status, v, _) =
                p.s.with_cookie(&p.cookie, method, &target, extra, &body)
                    .await;
            assert_eq!(
                (status, v["code"].as_str()),
                (403, Some("csrf")),
                "{method} {target}, {why}: {v}"
            );
        }
    }
    let listed = p.list().await;
    assert_eq!(listed.len(), 1, "no refused write made a key: {listed:?}");
    assert_eq!(listed[0]["state"], "active", "no refused write revoked it");
    assert_eq!(
        listed[0]["addresses"],
        json!(["127.0.0.1"]),
        "no refused clear erased its addresses"
    );
    let (status, v, _) =
        p.s.with_cookie(&p.cookie, "GET", "/v1/keys", &[], &Value::Null)
            .await;
    assert_eq!(status, 200);
    let (made_status, made) = p.make(&json!({"scope": "read", "ranges": []})).await;
    let (cleared_status, cleared) = p.delete(&format!("/v1/keys/{id}/addresses")).await;
    let (revoked_status, revoked) = p.delete(&format!("/v1/keys/{id}")).await;
    for (status, answer, what) in [
        (status, &v, "a list"),
        (made_status, &made, "a creation"),
        (cleared_status, &cleared, "a clear"),
        (revoked_status, &revoked, "a revocation"),
    ] {
        assert_eq!(status, 200, "{what}: {answer}");
        assert_eq!(
            answer["generation"].as_str(),
            Some(p.s.generation.as_str()),
            "{what}: {answer}"
        );
        assert!(
            answer["watermark"]["seq"].is_u64(),
            "{what} carries the watermark: {answer}"
        );
    }
}

async fn key_state(identity_admin: &str, id: [u8; 16]) -> (String, Option<Vec<u8>>) {
    let row = connect(identity_admin)
        .await
        .query_one(
            "SELECT state, suspended_for FROM api_key WHERE id = $1",
            &[&id.as_slice()],
        )
        .await
        .expect("a key");
    (row.get(0), row.get(1))
}

struct RecoveredKeys {
    s: Server,
    keys: Keys,
    identity_admin: String,
    g2: Generation,
    trade: Key,
    ranged: [u8; 16],
    revoked: [u8; 16],
    creation: Option<Key>,
}

async fn recovered_keys() -> RecoveredKeys {
    recovered_keys_with_creation(0).await
}

async fn recovered_keys_with_creation(create: u8) -> RecoveredKeys {
    let p = short_lease_parts().await;
    let keys = Keys::new(
        connect(&p.identity_admin).await,
        MasterKey::from_bytes([9; 32]),
    );
    let (g2, _, _, creation) = journal_recovered_with_creation(&p, create).await;
    let (trade, secret) = keys
        .create_active(A, Scope::Trade, &[])
        .await
        .expect("a key");
    let (ranged, _) = keys
        .create_active(
            A,
            Scope::Read,
            &["198.51.100.0/24".parse().expect("a range")],
        )
        .await
        .expect("a key");
    let (revoked, _) = keys
        .create_active(A, Scope::Read, &[])
        .await
        .expect("a key");
    assert!(keys.revoke(revoked).await.expect("revoked"));
    connect(&p.identity_admin)
        .await
        .execute(
            "INSERT INTO account (identity, account, state) VALUES ($1, $2, 'open')",
            &[&IDENTITY_X, &A.get().to_be_bytes().as_slice()],
        )
        .await
        .expect("the identity holds account A");
    let identity_admin = p.identity_admin.clone();
    let sessions: Sessions = Arc::default();
    sessions.lock().expect("sessions").insert(
        "ory_kratos_session=r1".to_owned(),
        kratos_session("sess-r1", IDENTITY_X, "aal2", true, true),
    );
    sessions.lock().expect("sessions").insert(
        "ory_kratos_session=r2".to_owned(),
        kratos_session("sess-r2", IDENTITY_Y, "aal2", true, true),
    );
    let kratos = kratos_whoami(Arc::clone(&sessions)).await;
    let clock = Arc::new(SystemClock::with_health(HEALTHY));
    let s = if create == 3 {
        let db = JournalDb::connect(&p.journal_url, "http", p.lease)
            .await
            .expect("the lease is free");
        let writer = Writer::start(db, p.store.clone(), G1, now_micros(), TEST_CLOCK_ERROR_NS)
            .await
            .expect("start");
        p.cut.cut();
        Box::pin(serve_writer(
            p,
            clock,
            session_config(&kratos, None),
            writer,
        ))
        .await
    } else {
        serve_with(p, clock, session_config(&kratos, None)).await
    };
    assert_eq!(s.generation, format!("{:032x}", g2.get()));
    RecoveredKeys {
        s,
        keys,
        identity_admin,
        g2,
        trade: Key { id: trade, secret },
        ranged,
        revoked,
        creation,
    }
}

impl RecoveredKeys {
    async fn write(&self) -> Vec<(&'static str, String)> {
        let (status, v, _) = self
            .s
            .with_cookie(
                "ory_kratos_session=r1",
                "GET",
                "/v1/session",
                &[],
                &Value::Null,
            )
            .await;
        assert_eq!(status, 200, "{v}");
        vec![
            (
                "x-csrf-token",
                v["csrf"].as_str().expect("a token").to_owned(),
            ),
            ("origin", ORIGIN.to_owned()),
        ]
    }

    async fn post(&self, target: &str, extra: &[(&str, String)], body: &Value) -> (u16, Value) {
        let (status, v, _) = self
            .s
            .with_cookie("ory_kratos_session=r1", "POST", target, extra, body)
            .await;
        (status, v)
    }

    async fn state(&self, id: [u8; 16]) -> Option<String> {
        let (_, listed, _) = self
            .s
            .with_cookie(
                "ory_kratos_session=r1",
                "GET",
                "/v1/keys",
                &[],
                &Value::Null,
            )
            .await;
        listed["keys"]
            .as_array()
            .expect("keys")
            .iter()
            .find(|k| k["id"] == hex(&id))
            .map(|k| k["state"].as_str().unwrap_or_default().to_owned())
    }
}

#[tokio::test]
async fn after_a_region_loss_recovery_every_active_key_is_suspended_until_its_account_confirms_it()
{
    let r = recovered_keys().await;
    let (status, v) = r.s.call(&r.trade, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (401, Some("nonce")),
        "the first request after the start: the sweep ran before the generation was served: {v}"
    );
    assert_eq!(r.state(r.trade.id).await.as_deref(), Some("suspended"));
    assert_eq!(
        r.state(r.ranged).await.as_deref(),
        Some("suspended"),
        "a key with ranges too"
    );
    assert_eq!(
        r.state(r.revoked).await.as_deref(),
        Some("revoked"),
        "a revoked key stays revoked"
    );
    let write = r.write().await;
    let confirm = |id: [u8; 16]| format!("/v1/keys/{}/confirm", hex(&id));
    let other = until_session(&r.s, "ory_kratos_session=r2").await;
    let (status, v, _) =
        r.s.with_cookie(
            "ory_kratos_session=r2",
            "POST",
            &confirm(r.trade.id),
            &[
                (
                    "x-csrf-token",
                    other["csrf"].as_str().expect("a token").to_owned(),
                ),
                ("origin", ORIGIN.to_owned()),
            ],
            &Value::Null,
        )
        .await;
    assert_eq!(
        (status, v["code"].as_str()),
        (404, Some("not_found")),
        "another account cannot confirm it: {v}"
    );
    assert_eq!(r.state(r.trade.id).await.as_deref(), Some("suspended"));
    let (status, v) = r.post(&confirm(r.revoked), &write, &Value::Null).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (409, Some("state")),
        "a revoked key cannot be confirmed: {v}"
    );
    let (status, v) = r
        .post(
            &confirm(r.trade.id),
            &[("origin", ORIGIN.to_owned())],
            &Value::Null,
        )
        .await;
    assert_eq!(
        (status, v["code"].as_str()),
        (403, Some("csrf")),
        "a confirm is a session write: {v}"
    );
    let (status, v) = r.post(&confirm(r.trade.id), &write, &Value::Null).await;
    assert_eq!((status, v["done"].clone()), (200, json!(true)), "{v}");
    let (status, v) = r.s.call(&r.trade, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 200, "the confirmed key signs again: {v}");
    let (status, v) = r.post(&confirm(r.trade.id), &write, &Value::Null).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (409, Some("state")),
        "an active key is not confirmed again: {v}"
    );
    let (status, made) = r
        .post("/v1/keys", &write, &json!({"scope": "read", "ranges": []}))
        .await;
    assert_eq!(status, 200, "{made}");
    let made: [u8; 16] = unhex(made["id"].as_str().expect("an id"));
    assert_eq!(
        r.keys
            .recover(r.g2.get(), &[])
            .await
            .expect("the sweep again"),
        0,
        "a restart mid-recovery runs the sweep again and touches no key"
    );
    assert_eq!(
        key_state(&r.identity_admin, r.trade.id).await.0,
        "active",
        "the confirmed key stays active"
    );
    assert_eq!(
        key_state(&r.identity_admin, made).await.0,
        "active",
        "a key made after the recovery's sweep is not swept again"
    );
}

#[tokio::test]
async fn a_key_suspended_for_one_recovery_and_never_confirmed_is_suspended_again_for_the_next() {
    let p = parts().await;
    let keys = Keys::new(
        connect(&p.identity_admin).await,
        MasterKey::from_bytes([9; 32]),
    );
    let (g2, g3) = (
        0x0bad_c0de_0000_0000_0000_0000_0000_0002_u128,
        0x0bad_c0de_0000_0000_0000_0000_0000_0003_u128,
    );
    let (key, _) = keys
        .create_active(A, Scope::Read, &[])
        .await
        .expect("a key");
    let (revoked, _) = keys
        .create_active(A, Scope::Read, &[])
        .await
        .expect("a key");
    assert!(keys.revoke(revoked).await.expect("revoked"));
    assert_eq!(
        keys.recover(g2, &[]).await.expect("G2's sweep"),
        1,
        "the one active key"
    );
    assert_eq!(
        key_state(&p.identity_admin, key).await,
        ("suspended".to_owned(), Some(g2.to_be_bytes().to_vec()))
    );
    assert_eq!(
        keys.recover(g3, &[]).await.expect("G3's sweep"),
        1,
        "the key G2 suspended, never confirmed"
    );
    assert_eq!(
        key_state(&p.identity_admin, key).await,
        ("suspended".to_owned(), Some(g3.to_be_bytes().to_vec()))
    );
    assert!(
        !keys.confirm(revoked, g3).await.expect("a confirm"),
        "a revoked key is not confirmed"
    );
    assert!(
        !keys.confirm(key, g2).await.expect("a confirm"),
        "a confirm for G2 arriving after G3's sweep"
    );
    assert_eq!(
        key_state(&p.identity_admin, key).await.0,
        "suspended",
        "a stale confirm changes nothing"
    );
    assert!(
        keys.confirm(key, g3).await.expect("a confirm"),
        "confirmed during G3"
    );
    assert_eq!(
        keys.recover(g3, &[]).await.expect("G3's sweep again"),
        0,
        "a restart mid-G3"
    );
    assert_eq!(
        key_state(&p.identity_admin, key).await,
        ("active".to_owned(), Some(g3.to_be_bytes().to_vec()))
    );
    assert_eq!(key_state(&p.identity_admin, revoked).await.0, "revoked");
}

#[tokio::test]
async fn a_start_with_no_recovery_suspends_no_key() {
    let p = parts().await;
    let keys = Keys::new(
        connect(&p.identity_admin).await,
        MasterKey::from_bytes([9; 32]),
    );
    let (id, secret) = keys
        .create_active(A, Scope::Read, &[])
        .await
        .expect("a key");
    let identity_admin = p.identity_admin.clone();
    let s = serve_on(p, Arc::new(SystemClock::with_health(HEALTHY))).await;
    s.app.open_account(A).await.expect("provisioned");
    let (status, v) = s
        .call(&Key { id, secret }, "GET", "/v1/balance", Value::Null)
        .await;
    assert_eq!(
        status, 200,
        "a key made before an ordinary start still signs: {v}"
    );
    assert_eq!(
        key_state(&identity_admin, id).await,
        ("active".to_owned(), None)
    );
}

#[tokio::test]
async fn a_key_the_command_makes_after_the_sweep_is_not_swept_again() {
    let p = parts().await;
    let keys = Keys::new(
        connect(&p.identity_admin).await,
        MasterKey::from_bytes([9; 32]),
    );
    let g2 = 0x0bad_c0de_0000_0000_0000_0000_0000_0002_u128;
    let (before, _) = keys
        .create_active(A, Scope::Read, &[])
        .await
        .expect("a key");
    assert_eq!(keys.recover(g2, &[]).await.expect("G2's sweep"), 1);
    let (after, _) = keys
        .create_active(A, Scope::Read, &[])
        .await
        .expect("a key made in G2");
    assert_eq!(
        keys.recover(g2, &[]).await.expect("G2's sweep again"),
        0,
        "a restart mid-G2"
    );
    assert_eq!(key_state(&p.identity_admin, after).await.0, "active");
    assert_eq!(key_state(&p.identity_admin, before).await.0, "suspended");
}

#[tokio::test]
async fn the_start_cannot_serve_until_its_sweep_has_run() {
    let p = parts().await;
    let keys = Keys::new(
        connect(&p.identity_admin).await,
        MasterKey::from_bytes([9; 32]),
    );
    let (g2, _, _) = journal_recovered(&p).await;
    let (id, secret) = keys
        .create_active(A, Scope::Read, &[])
        .await
        .expect("a key");
    let identity_admin = p.identity_admin.clone();
    let holder = connect(&identity_admin).await;
    holder
        .batch_execute("BEGIN; LOCK TABLE api_key IN EXCLUSIVE MODE")
        .await
        .expect("the key table held");
    let starting = tokio::spawn(serve_on(p, Arc::new(SystemClock::with_health(HEALTHY))));
    let watch = connect(&identity_admin).await;
    let mut waiting = false;
    for _ in 0..400 {
        let n: i64 = watch
            .query_one(
                "SELECT count(*) FROM pg_locks l JOIN pg_class c ON c.oid = l.relation \
                 WHERE c.relname = 'api_key' AND NOT l.granted",
                &[],
            )
            .await
            .expect("a count")
            .get(0);
        if n > 0 {
            waiting = true;
            break;
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "polls every 25 ms until the start waits on its sweep"
        )]
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(waiting, "the start's sweep reached the held table");
    assert!(
        !starting.is_finished(),
        "the start has not returned while its sweep waits"
    );
    holder.batch_execute("COMMIT").await.expect("released");
    let s = starting.await.expect("the start");
    assert_eq!(s.generation, format!("{:032x}", g2.get()));
    let (status, v) = s
        .call(&Key { id, secret }, "GET", "/v1/balance", Value::Null)
        .await;
    assert_eq!((status, v["code"].as_str()), (401, Some("nonce")), "{v}");
}

#[tokio::test]
async fn once_the_writer_stops_no_key_is_made_revoked_cleared_or_confirmed() {
    let p = page_server(true).await;
    let (key, id) = p.key("trade").await;
    let (status, v) = p.s.call(&key, "POST", "/v1/faucet", Value::Null).await;
    assert_eq!(status, 200, "the account is funded: {v}");
    let (status, v) = p.s.call(&key, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 200, "{v}");
    connect(&env("FBX_TEST_DATABASE_URL"))
        .await
        .execute(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE usename = $1",
            &[&p.s.parts.role],
        )
        .await
        .expect("the writer's sessions end");
    p.s.call(&key, "POST", "/v1/orders", order(1, "buy", 9_900_000, 1))
        .await;
    until("a stopped answer", || async {
        let (status, v) = p.s.call(&key, "GET", "/v1/balance", Value::Null).await;
        (status == 503 && v["code"] == "stopped").then_some((status, v))
    })
    .await;
    let (status, v) = p.make(&json!({"scope": "read", "ranges": []})).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (503, Some("stopped")),
        "no key made: {v}"
    );
    for target in [format!("/v1/keys/{id}"), format!("/v1/keys/{id}/addresses")] {
        let (status, v) = p.delete(&target).await;
        assert_eq!(
            (status, v["code"].as_str()),
            (503, Some("stopped")),
            "{target}: {v}"
        );
    }
    let (status, v, _) =
        p.s.with_cookie(
            &p.cookie,
            "POST",
            &format!("/v1/keys/{id}/confirm"),
            &p.write,
            &Value::Null,
        )
        .await;
    assert_eq!(
        (status, v["code"].as_str()),
        (503, Some("stopped")),
        "confirm: {v}"
    );
    let listed = p.list().await;
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0]["state"], "active");
    assert_eq!(listed[0]["addresses"], json!(["127.0.0.1"]));
}

fn operator_keys() -> [SigningKey; 2] {
    let mut keys = [7_u8, 8].map(|b| SigningKey::from_bytes(&[b; 32]));
    keys.sort_by_key(|k| k.verifying_key().to_bytes());
    keys
}

async fn format_2_writer(p: &Parts) -> Writer {
    let db = JournalDb::connect(&p.journal_url, "http", p.lease)
        .await
        .expect("the lease is free");
    let keys = operator_keys().map(|k| OperatorKey::from_bytes(k.verifying_key().to_bytes()));
    Writer::start_format_2(
        db,
        p.store.clone(),
        G1,
        now_micros(),
        TEST_CLOCK_ERROR_NS,
        Custody::new(Vec::new(), keys).expect("custody terms"),
    )
    .await
    .expect("a format-2 launch")
}

const LOWERED: MarketLimits = MarketLimits {
    max_lots: 100,
    max_open: 50,
    max_price: 11_000_000,
    max_value: 500_000_000,
    min_price: 9_000_000,
};

fn lowered_change() -> CustodyEvent {
    let limits = Box::new(Limits::certification().with_markets(LOWERED));
    let blank = OperatorSignature {
        operator: OperatorKey::from_bytes([0; 32]),
        signature: [0; 64],
    };
    let message = CustodyEvent::LimitsChanged {
        limits: limits.clone(),
        nonce: 1,
        operators: [blank; 2],
    }
    .signed_message()
    .expect("a limits_changed");
    let mut operators = operator_keys().map(|k| OperatorSignature {
        operator: OperatorKey::from_bytes(k.verifying_key().to_bytes()),
        signature: k.sign(&message).to_bytes(),
    });
    operators.sort_by_key(|s| s.operator);
    CustodyEvent::LimitsChanged {
        limits,
        nonce: 1,
        operators,
    }
}

async fn markets_of(s: &Server) -> Value {
    let (status, body) = s
        .http
        .send(s.addr, "GET", "/v1/markets", &[], Vec::new())
        .await;
    assert_eq!(status, 200);
    serde_json::from_slice(&body).expect("json")
}

fn ccxt(amount: (&str, &str), cost: Option<&str>, price: Option<(&str, &str)>) -> Value {
    json!({
        "amount": {"max": amount.1, "min": amount.0},
        "cost": {"max": cost, "min": null},
        "leverage": {"max": null, "min": null},
        "price": {"max": price.map(|p| p.1), "min": price.map(|p| p.0)},
    })
}

#[tokio::test]
async fn markets_publishes_the_limits_in_force_and_next_under_ccxts_keys() {
    let v = markets_of(&server().await).await;
    assert_eq!(
        v["limits"],
        ccxt(("0.0001", "1000"), None, None),
        "rule version 1"
    );
    assert_eq!(
        (v["max_lots"].clone(), v["max_open_orders"].clone()),
        (json!(10_000_000), json!(200))
    );
    assert_eq!(
        (v["limits_next"].clone(), v["max_open_orders_next"].clone()),
        (Value::Null, Value::Null)
    );

    let p = parts().await;
    let writer = format_2_writer(&p).await;
    let healthy = Arc::new(SystemClock::with_health(HEALTHY));
    let v =
        markets_of(&Box::pin(serve_writer(p, Arc::clone(&healthy), config(), writer)).await).await;
    let certification = ccxt(
        ("0.0001", "1"),
        Some("1000000"),
        Some(("0.01", "100000000")),
    );
    assert_eq!(v["limits"], certification);
    assert_eq!(v["max_lots"], 10_000, "the max_lots in force");
    assert_eq!(v["book_listed"]["max_lots"], 10_000_000, "the listing term");
    assert_eq!(v["limits_next"], Value::Null);

    let p = parts().await;
    let mut writer = format_2_writer(&p).await;
    let changed = writer
        .change_limits(lowered_change(), now_micros())
        .await
        .expect("both operators lower the market limits");
    let v =
        markets_of(&Box::pin(serve_writer(p, Arc::clone(&healthy), config(), writer)).await).await;
    let lowered = ccxt(("0.0001", "0.01"), Some("500"), Some(("90000", "110000")));
    assert_eq!(
        v["limits"], certification,
        "the change waits for the next seal"
    );
    assert_eq!(
        (v["limits_next"].clone(), v["max_open_orders_next"].clone()),
        (lowered.clone(), json!(50))
    );
    assert!(
        v["watermark"]["seq"].as_u64().expect("a seq") >= changed.seq(),
        "the watermark covers the change: {v}"
    );

    let p = parts().await;
    let mut writer = format_2_writer(&p).await;
    writer
        .change_limits(lowered_change(), now_micros())
        .await
        .expect("the change");
    let scheduled = UtcMicros::new(now_micros().get().next_multiple_of(60_000_000));
    writer
        .seal(scheduled, scheduled, Some(Price::new(10_000_000)))
        .await
        .expect("seal");
    writer
        .outcome(scheduled, TEST_CLOCK_ERROR_NS)
        .await
        .expect("outcome");
    let v = markets_of(&Box::pin(serve_writer(p, healthy, config(), writer)).await).await;
    assert_eq!(v["limits"], lowered, "the seal moved them in");
    assert_eq!(
        (v["max_lots"].clone(), v["max_open_orders"].clone()),
        (json!(100), json!(50))
    );
    assert_eq!(v["limits_next"], Value::Null);
}

#[tokio::test]
async fn markets_never_shows_a_change_the_archive_has_not_taken() {
    let p = parts().await;
    let mut writer = format_2_writer(&p).await;
    writer.archive().await.expect("the launch is archived");
    writer
        .change_limits(lowered_change(), now_micros())
        .await
        .expect("the change");
    p.cut.hold(true);
    let healthy = Arc::new(SystemClock::with_health(HEALTHY));
    let s = Box::pin(serve_writer(p, healthy, config(), writer)).await;
    let (status, body) = s
        .http
        .send(s.addr, "GET", "/v1/markets", &[], Vec::new())
        .await;
    let v: Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(
        (status, v["code"].clone()),
        (503, json!("records_unavailable")),
        "a change the archive has not taken is never shown: {v}"
    );
}

const FF_OPENING: u128 = 0xff00_0000_0000_0000_0000_0000_0000_ab01;

/// A format-2 session server whose identity X has an `opening` row holding an `ff` id, which
/// the format-1 writer journaled before the upgrade when `journaled`.
async fn ff_opening_server(sessions: &Sessions, journaled: bool) -> Server {
    let p = short_lease_parts().await;
    connect(&p.identity_admin)
        .await
        .execute(
            "INSERT INTO account (identity, account, state) VALUES ($1, $2, 'opening')",
            &[&IDENTITY_X, &FF_OPENING.to_be_bytes().as_slice()],
        )
        .await
        .expect("an opening row");
    let writer = if journaled {
        let db = JournalDb::connect(&p.journal_url, "http", p.lease)
            .await
            .expect("the lease is free");
        let mut first = Writer::start(db, p.store.clone(), G1, now_micros(), TEST_CLOCK_ERROR_NS)
            .await
            .expect("start");
        first
            .handle(
                Request::OpenAccount(AccountId::new(FF_OPENING)),
                now_micros(),
                None,
            )
            .await
            .expect("opened under format 1");
        drop(first);
        wait_for_lease(&p.journal_admin).await;
        let db = JournalDb::connect(&p.journal_url, "http", p.lease)
            .await
            .expect("the lease is free");
        let keys = operator_keys().map(|k| OperatorKey::from_bytes(k.verifying_key().to_bytes()));
        Writer::start_format_2(
            db,
            p.store.clone(),
            Generation::new(0x2222_2222_2222_2222_2222_2222_2222_2222),
            now_micros(),
            TEST_CLOCK_ERROR_NS,
            Custody::new(Vec::new(), keys).expect("custody terms"),
        )
        .await
        .expect("the upgrade")
    } else {
        format_2_writer(&p).await
    };
    let kratos = kratos_whoami(Arc::clone(sessions)).await;
    Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        session_config(&kratos, None),
        writer,
    ))
    .await
}

#[tokio::test]
async fn an_opening_row_holding_an_ff_id_opens_under_format_2_with_its_id_if_journaled_else_a_new_one()
 {
    for journaled in [true, false] {
        let sessions: Sessions = Arc::default();
        sessions.lock().expect("sessions").insert(
            "ory_kratos_session=s1".to_owned(),
            kratos_session("sess-1", IDENTITY_X, "aal2", true, true),
        );
        let s = ff_opening_server(&sessions, journaled).await;
        let (status, v, _) = s
            .with_cookie(
                "ory_kratos_session=s1",
                "GET",
                "/v1/session",
                &[],
                &Value::Null,
            )
            .await;
        assert_eq!(status, 200, "journaled {journaled}: {v}");
        let account = v["account"].as_str().expect("an account").to_owned();
        let old = format!("{FF_OPENING:032x}");
        if journaled {
            assert_eq!(
                account, old,
                "the account opened under format 1 keeps its id"
            );
        } else {
            assert!(!account.starts_with("ff"), "a new id outside ff: {account}");
        }
        assert_eq!(s.opened(&account).await, 1, "journaled {journaled}");
        let row = connect(&s.parts.identity_admin)
            .await
            .query_one(
                "SELECT account, state FROM account WHERE identity = $1",
                &[&IDENTITY_X],
            )
            .await
            .expect("the row");
        let stored: Vec<u8> = row.get(0);
        let state: String = row.get(1);
        assert_eq!(
            (hex(&stored), state.as_str()),
            (account.clone(), "open"),
            "the row holds the opened id, open"
        );
        sessions.lock().expect("sessions").insert(
            "ory_kratos_session=s2".to_owned(),
            kratos_session("sess-2", IDENTITY_X, "aal2", true, true),
        );
        let (status, again, _) = s
            .with_cookie(
                "ory_kratos_session=s2",
                "GET",
                "/v1/session",
                &[],
                &Value::Null,
            )
            .await;
        assert_eq!(status, 200, "{again}");
        assert_eq!(
            again["account"],
            account.as_str(),
            "a later session reads the one account"
        );
        assert_eq!(s.opened(&account).await, 1, "still journaled once");
    }
}

#[tokio::test]
async fn withdraw_keys_have_ip_ranges_in_the_database() {
    let p = parts().await;
    let keys = Keys::new(
        connect(&p.identity_admin).await,
        MasterKey::from_bytes([9; 32]),
    );
    let (id, _) = keys
        .create_active(A, Scope::Read, &[])
        .await
        .expect("a key");
    let db = connect(&p.identity_admin).await;
    let permissions = vec!["read", "withdraw"];
    db.execute(
        "UPDATE api_key SET permissions = $2 WHERE id = $1",
        &[&id.as_slice(), &permissions],
    )
    .await
    .expect_err("withdraw requires ranges");
    let ranges = vec!["198.51.100.0/24"];
    db.execute(
        "UPDATE api_key SET permissions = $2, ranges = $3 WHERE id = $1",
        &[&id.as_slice(), &permissions, &ranges],
    )
    .await
    .expect("withdraw with a range");
    db.execute(
        "UPDATE api_key SET ranges = '{}' WHERE id = $1",
        &[&id.as_slice()],
    )
    .await
    .expect_err("withdraw requires ranges");
}

async fn production_server() -> Server {
    Box::pin(production_server_on(parts().await)).await
}

async fn production_server_on(p: Parts) -> Server {
    let writer = format_2_writer(&p).await;
    Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await
}

async fn production_keys(s: &Server) -> Keys {
    let epoch: i64 = connect(&s.parts.journal_admin)
        .await
        .query_one("SELECT epoch FROM lease WHERE id = 1", &[])
        .await
        .expect("lease")
        .get(0);
    let keys = Keys::with_fence(
        connect(&s.parts.identity_admin).await,
        MasterKey::from_bytes([9; 32]),
        Fence {
            generation: G1.get(),
            epoch,
        },
    );
    keys.advance_fence().await.expect("key fence");
    keys
}

async fn created_count(s: &Server, id: [u8; 16]) -> i64 {
    connect(&s.parts.journal_admin)
        .await
        .query_one(
            "SELECT count(*) FROM journal WHERE line::jsonb ->> 'kind' = 'key_created' \
             AND line::jsonb -> 'body' ->> 'key_id' = encode($1::bytea, 'hex')",
            &[&id.as_slice()],
        )
        .await
        .expect("creation count")
        .get(0)
}

async fn wait_for_creation(s: &Server, id: [u8; 16]) {
    for _ in 0..200 {
        if created_count(s, id).await == 1 {
            return;
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "polls every 50 ms until the key creation is journaled"
        )]
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("creation was not journaled");
}

async fn wait_for_active(s: &Server, id: [u8; 16]) {
    wait_for_key_state(s, id, "active").await;
}

async fn wait_for_key_state(s: &Server, id: [u8; 16], state: &str) {
    for _ in 0..200 {
        if key_state(&s.parts.identity_admin, id).await.0 == state {
            return;
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "polls every 50 ms until the key reaches the state"
        )]
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("key did not become {state}");
}

#[tokio::test]
async fn a_production_key_is_active_only_after_its_creation_record_is_archived() {
    let s = Box::pin(production_server()).await;
    until_archived(&s).await;
    let keys = production_keys(&s).await;
    s.parts.cut.cut();
    let made = keys
        .create_production(A, [1; 16], Scope::Read.into(), &[])
        .await
        .expect("create production key");
    s.app.provision(made.id);
    wait_for_creation(&s, made.id).await;
    assert_eq!(
        key_state(&s.parts.identity_admin, made.id).await.0,
        "creating"
    );
    assert!(!keys.consume_delivery(made.id).await.expect("delivery"));
    s.parts.cut.mend();
    wait_for_active(&s, made.id).await;
    assert_eq!(created_count(&s, made.id).await, 1);
    assert!(keys.consume_delivery(made.id).await.expect("delivery"));
}

#[tokio::test]
async fn a_provision_interrupted_by_a_restart_activates_the_same_key_once() {
    let p = short_lease_parts().await;
    let s = Box::pin(production_server_on(p)).await;
    until_archived(&s).await;
    let keys = production_keys(&s).await;
    s.parts.cut.cut();
    let made = keys
        .create_production(A, [2; 16], Scope::Read.into(), &[])
        .await
        .expect("create production key");
    s.app.provision(made.id);
    wait_for_creation(&s, made.id).await;
    assert_eq!(
        key_state(&s.parts.identity_admin, made.id).await.0,
        "creating"
    );
    connect(&s.parts.journal_admin).await.execute(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE usename = $1 AND pid <> pg_backend_pid()",
        &[&s.parts.role],
    ).await.expect("stop writer connections");
    let Server { parts, .. } = s;
    drop(keys);
    wait_for_lease(&parts.journal_admin).await;
    parts.cut.mend();
    let s = Box::pin(serve_on(parts, Arc::new(SystemClock::with_health(HEALTHY)))).await;
    wait_for_active(&s, made.id).await;
    assert_eq!(created_count(&s, made.id).await, 1);
    let count: i64 = connect(&s.parts.identity_admin)
        .await
        .query_one(
            "SELECT count(*) FROM api_key WHERE account = $1",
            &[&A.get().to_be_bytes().as_slice()],
        )
        .await
        .expect("key count")
        .get(0);
    assert_eq!(count, 1);
}

async fn production_page() -> Page {
    production_page_with_hook(None).await
}

async fn production_page_with_hook(hook: Option<FenceHook>) -> Page {
    production_page_with_limit(hook, 5, 5).await
}

async fn production_page_with_limit(hook: Option<FenceHook>, burst: u32, per_minute: u32) -> Page {
    Box::pin(production_page_with_limit_on(
        hook,
        burst,
        per_minute,
        Arc::new(SystemClock::with_health(HEALTHY)),
    ))
    .await
}

async fn production_page_with_limit_on<C: Clock + Send + Sync + 'static>(
    hook: Option<FenceHook>,
    burst: u32,
    per_minute: u32,
    clock: Arc<C>,
) -> Page {
    Box::pin(production_page_on(
        parts().await,
        hook,
        burst,
        per_minute,
        clock,
    ))
    .await
}

async fn production_page_on<C: Clock + Send + Sync + 'static>(
    mut p: Parts,
    hook: Option<FenceHook>,
    burst: u32,
    per_minute: u32,
    clock: Arc<C>,
) -> Page {
    let sessions: Sessions = Arc::default();
    sessions.lock().expect("sessions").insert(
        "ory_kratos_session=k1".to_owned(),
        kratos_session("sess-k1", IDENTITY_X, "aal2", true, true),
    );
    sessions.lock().expect("sessions").insert(
        "ory_kratos_session=aal1".to_owned(),
        kratos_session("sess-a1", IDENTITY_X, "aal1", true, true),
    );
    sessions.lock().expect("sessions").insert(
        "ory_kratos_session=k2".to_owned(),
        kratos_session("sess-k2", IDENTITY_Y, "aal2", true, true),
    );
    let kratos = kratos_whoami(sessions).await;
    p.hook = hook;
    let writer = format_2_writer(&p).await;
    let s = Box::pin(serve_writer(
        p,
        clock,
        AppConfig {
            make_keys: false,
            key_management_burst: burst,
            key_management_per_minute: per_minute,
            ..session_config(&kratos, None)
        },
        writer,
    ))
    .await;
    let cookie = "ory_kratos_session=k1".to_owned();
    let (_, v, _) = s
        .with_cookie(&cookie, "GET", "/v1/session", &[], &Value::Null)
        .await;
    let write = vec![
        ("x-csrf-token", v["csrf"].as_str().expect("csrf").to_owned()),
        ("origin", ORIGIN.to_owned()),
    ];
    Page { s, cookie, write }
}

fn production_form() -> Value {
    json!({"operation_id": "01010101010101010101010101010101", "permissions": ["read"], "ip_ranges": [], "withdraw": false})
}

#[tokio::test]
async fn an_account_over_the_key_management_limit_is_refused_429_on_every_key_route() {
    let p = Box::pin(production_page_with_limit(None, 1, 1)).await;
    let (status, made) = p.make(&production_form()).await;
    assert_eq!(status, 201, "{made}");
    let target = format!("/v1/keys/{}", made["key_id"].as_str().expect("id"));
    let before = p.list().await;
    let written = requested(&p.s).await;
    for (method, path, body) in [
        ("POST", "/v1/keys".to_owned(), production_form()),
        (
            "PATCH",
            target.clone(),
            json!({"permissions": ["read"], "ip_ranges": [], "withdraw": false}),
        ),
        ("DELETE", target.clone(), Value::Null),
        ("POST", format!("{target}/confirm"), Value::Null),
    ] {
        let (status, body, _) =
            p.s.with_cookie(&p.cookie, method, &path, &p.write, &body)
                .await;
        assert_eq!(status, 429, "{body}");
        assert_eq!(body["code"], "rate");
        assert_eq!(body["message"], "over the key_management limit");
    }
    assert_eq!(p.list().await, before);
    assert_eq!(requested(&p.s).await, written);
}

#[tokio::test]
async fn one_accounts_key_management_limit_leaves_another_account_its_own() {
    let p = Box::pin(production_page_with_limit(None, 1, 1)).await;
    assert_eq!(p.make(&production_form()).await.0, 201);
    assert_eq!(p.make(&production_form()).await.0, 429);
    let cookie = "ory_kratos_session=k2";
    let (status, session, _) =
        p.s.with_cookie(cookie, "GET", "/v1/session", &[], &Value::Null)
            .await;
    assert_eq!(status, 200, "{session}");
    let write = [
        (
            "x-csrf-token",
            session["csrf"].as_str().expect("csrf").to_owned(),
        ),
        ("origin", ORIGIN.to_owned()),
    ];
    let (status, body, _) =
        p.s.with_cookie(cookie, "POST", "/v1/keys", &write, &production_form())
            .await;
    assert_eq!(status, 201, "{body}");
}

#[tokio::test]
#[should_panic(expected = "key_management_burst must be above 0")]
async fn a_zero_key_management_burst_stops_the_start() {
    Box::pin(production_page_with_limit(None, 0, 5)).await;
}

#[tokio::test]
#[should_panic(expected = "key_management_per_minute must be above 0")]
async fn a_zero_key_management_refill_stops_the_start() {
    Box::pin(production_page_with_limit(None, 5, 0)).await;
}

#[tokio::test]
async fn the_key_management_limit_refills() {
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let setting_up = Arc::new(AtomicBool::new(true));
    let (ticking, flag) = (Arc::clone(&clock), Arc::clone(&setting_up));
    let ticker = tokio::spawn(async move {
        while flag.load(Ordering::SeqCst) {
            ticking.advance(Duration::from_millis(50));
            #[expect(
                clippy::disallowed_methods,
                reason = "paces the ticker: the manual clock moves 50 ms per 50 ms of real time while the fixture is set up"
            )]
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
    let p = Box::pin(production_page_with_limit_on(
        None,
        1,
        600,
        Arc::clone(&clock),
    ))
    .await;
    setting_up.store(false, Ordering::SeqCst);
    ticker.await.expect("the ticker stops");
    assert_eq!(p.make(&Value::Null).await.0, 400);
    assert_eq!(
        p.make(&Value::Null).await.0,
        429,
        "on a still clock the burst of one is spent"
    );
    #[expect(
        clippy::disallowed_methods,
        reason = "150 ms of real time that must bring no token back while the service clock stands still"
    )]
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        p.make(&Value::Null).await.0,
        429,
        "150 ms of real time on a still service clock brings no token back"
    );
    clock.advance(Duration::from_millis(99));
    assert_eq!(
        p.make(&Value::Null).await.0,
        429,
        "99 ms after the first request no token is back"
    );
    clock.advance(Duration::from_millis(1));
    assert_eq!(
        p.make(&Value::Null).await.0,
        400,
        "100 ms after the first request, a tenth of a second at 600 a minute, one token is back"
    );
}

#[tokio::test]
#[should_panic(expected = "withdrawal_burst must be above 0")]
async fn a_zero_withdrawal_burst_stops_the_start() {
    let p = parts().await;
    let settings = AppConfig {
        withdrawal_burst: 0,
        ..config()
    };
    serve_with(p, Arc::new(SystemClock::with_health(HEALTHY)), settings).await;
}

#[tokio::test]
#[should_panic(expected = "withdrawal_per_minute must be above 0")]
async fn a_zero_withdrawal_refill_stops_the_start() {
    let p = parts().await;
    let settings = AppConfig {
        withdrawal_per_minute: 0,
        ..config()
    };
    serve_with(p, Arc::new(SystemClock::with_health(HEALTHY)), settings).await;
}

#[tokio::test]
async fn production_creation_waits_for_the_bucket() {
    let p = Box::pin(production_page()).await;
    until_archived(&p.s).await;
    p.s.parts.cut.cut();
    let (status, v) = p.make(&production_form()).await;
    assert_eq!(status, 202, "{v}");
    assert!(v.get("secret").is_none());
    let id = unhex(v["key_id"].as_str().expect("id"));
    assert_eq!(key_state(&p.s.parts.identity_admin, id).await.0, "creating");
    p.s.parts.cut.mend();
    wait_for_active(&p.s, id).await;
    let (status, retry) = p.make(&production_form()).await;
    assert_eq!(status, 200, "{retry}");
    assert!(retry.get("secret").is_none());
}

#[tokio::test]
async fn a_lost_response_makes_no_duplicate() {
    let ending = short_lease_parts().await;
    let p = Box::pin(production_page_on(
        ending,
        None,
        5,
        5,
        Arc::new(SystemClock::with_health(HEALTHY)),
    ))
    .await;
    let body = production_form();
    let (a, b) = tokio::join!(p.make(&body), p.make(&body));
    assert!([a.0, b.0].contains(&201), "{a:?} {b:?}");
    assert!([a.0, b.0].contains(&200), "{a:?} {b:?}");
    let id = unhex(a.1["key_id"].as_str().expect("id"));
    assert_eq!(a.1["key_id"], b.1["key_id"]);
    assert_eq!(created_count(&p.s, id).await, 1);
    let count: i64 = connect(&p.s.parts.identity_admin)
        .await
        .query_one("SELECT count(*) FROM api_key", &[])
        .await
        .expect("count")
        .get(0);
    assert_eq!(count, 1);
    connect(&p.s.parts.journal_admin).await.execute(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE usename = $1 AND pid <> pg_backend_pid()",
        &[&p.s.parts.role],
    ).await.expect("stop writer");
    let Server { parts, .. } = p.s;
    wait_for_lease(&parts.journal_admin).await;
    let sessions: Sessions = Arc::default();
    sessions.lock().expect("sessions").insert(
        p.cookie.clone(),
        kratos_session("sess-k1", IDENTITY_X, "aal2", true, true),
    );
    let kratos = kratos_whoami(sessions).await;
    let writer = format_2_writer(&parts).await;
    let s = Box::pin(serve_writer(
        parts,
        Arc::new(SystemClock::with_health(HEALTHY)),
        AppConfig {
            make_keys: false,
            ..session_config(&kratos, None)
        },
        writer,
    ))
    .await;
    let (status, retry, _) = s
        .with_cookie(&p.cookie, "POST", "/v1/keys", &p.write, &body)
        .await;
    assert_eq!(status, 200, "{retry}");
    assert!(retry.get("secret").is_none());
}

#[tokio::test]
async fn an_operation_id_binds_its_request() {
    let p = Box::pin(production_page()).await;
    assert_eq!(p.make(&production_form()).await.0, 201);
    let mut mismatch = production_form();
    mismatch["withdraw"] = json!(true);
    assert_eq!(p.make(&mismatch).await.0, 400);
    for body in [
        json!({"operation_id":"01010101010101010101010101010101", "permissions":["trade"], "ip_ranges":[], "withdraw":false}),
        json!({"operation_id":"01010101010101010101010101010101", "permissions":["read"], "ip_ranges":["192.0.2.0/24"], "withdraw":false}),
    ] {
        assert_eq!(p.make(&body).await.0, 409);
    }
    let count: i64 = connect(&p.s.parts.identity_admin)
        .await
        .query_one("SELECT count(*) FROM api_key", &[])
        .await
        .expect("count")
        .get(0);
    assert_eq!(count, 1);
}

#[tokio::test]
async fn secrets_appear_once() {
    let p = Box::pin(production_page()).await;
    let (status, v, headers) =
        p.s.with_cookie(&p.cookie, "POST", "/v1/keys", &p.write, &production_form())
            .await;
    assert_eq!(status, 201, "{v}");
    assert_eq!(headers["cache-control"], "no-store");
    let secret = v["secret"].as_str().expect("secret");
    assert!(
        !p.list()
            .await
            .iter()
            .any(|v| v.to_string().contains(secret))
    );
    assert!(
        !p.make(&production_form())
            .await
            .1
            .to_string()
            .contains(secret)
    );
    let lines: Vec<String> = connect(&p.s.parts.journal_admin)
        .await
        .query("SELECT line FROM journal", &[])
        .await
        .expect("journal")
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert!(!lines.iter().any(|line| line.contains(secret)));
}

#[tokio::test]
async fn production_creation_requires_aal2_and_csrf() {
    let p = Box::pin(production_page()).await;
    for (cookie, headers) in [
        ("ory_kratos_session=aal1", p.write.as_slice()),
        (p.cookie.as_str(), &[][..]),
    ] {
        let (status, _, response) =
            p.s.with_cookie(cookie, "POST", "/v1/keys", headers, &production_form())
                .await;
        assert_eq!(status, 403);
        assert_eq!(response["cache-control"], "no-store");
    }
    assert!(p.list().await.is_empty(), "a refused request writes no key");
    let (status, v) = p.make(&production_form()).await;
    assert!(
        [201, 202].contains(&status),
        "the same form with AAL2 and CSRF is taken: {status} {v}"
    );
}

#[tokio::test]
async fn a_revoked_key_cannot_change_scopes() {
    let p = Box::pin(production_page()).await;
    let (status, made) = p.make(&production_form()).await;
    assert_eq!(status, 201, "{made}");
    let target = format!("/v1/keys/{}", made["key_id"].as_str().expect("id"));
    assert_eq!(p.delete(&target).await.0, 200);
    let (status, body, _) =
        p.s.with_cookie(
            &p.cookie,
            "PATCH",
            &target,
            &p.write,
            &json!({"permissions": ["read"], "ip_ranges": [], "withdraw": false}),
        )
        .await;
    assert_eq!(status, 409, "{body}");
}

#[tokio::test]
async fn a_repeated_revocation_writes_one_record() {
    let p = Box::pin(production_page()).await;
    let (status, made) = p.make(&production_form()).await;
    assert_eq!(status, 201, "{made}");
    let id = made["key_id"].as_str().expect("id");
    let target = format!("/v1/keys/{id}");
    assert_eq!(p.delete(&target).await.0, 200);
    assert_eq!(p.delete(&target).await.0, 200);
    let count: i64 = connect(&p.s.parts.journal_admin).await.query_one(
        "SELECT count(*) FROM journal WHERE line::jsonb ->> 'kind' = 'key_revoked' AND line::jsonb -> 'body' ->> 'key_id' = $1",
        &[&id],
    ).await.expect("revocation count").get(0);
    assert_eq!(count, 1);
}

#[tokio::test]
async fn revocation_refuses_signed_requests_before_archival() {
    let p = Box::pin(production_page()).await;
    let (status, made) = p.make(&production_form()).await;
    assert_eq!(status, 201, "{made}");
    let id = made["key_id"].as_str().expect("id");
    let key = Key {
        id: unhex(id),
        secret: unhex(made["secret"].as_str().expect("secret")),
    };
    until_archived(&p.s).await;
    p.s.parts.cut.cut();
    let (status, body) = p.delete(&format!("/v1/keys/{id}")).await;
    assert_eq!(status, 202, "{body}");
    assert_eq!(
        p.s.call(&key, "GET", "/v1/balance", Value::Null).await.0,
        401
    );
    p.s.parts.cut.mend();
}

#[tokio::test]
async fn removing_trade_blocks_signed_orders_before_archival() {
    let p = Box::pin(production_page()).await;
    let mut form = production_form();
    form["permissions"] = json!(["read", "trade"]);
    let (status, made) = p.make(&form).await;
    assert_eq!(status, 201, "{made}");
    let id = made["key_id"].as_str().expect("id");
    let key = Key {
        id: unhex(id),
        secret: unhex(made["secret"].as_str().expect("secret")),
    };
    until_archived(&p.s).await;
    p.s.parts.cut.cut();
    let (status, body, _) =
        p.s.with_cookie(
            &p.cookie,
            "PATCH",
            &format!("/v1/keys/{id}"),
            &p.write,
            &json!({"permissions": ["read"], "ip_ranges": [], "withdraw": false}),
        )
        .await;
    assert_eq!(status, 202, "{body}");
    assert_eq!(
        p.s.call(&key, "POST", "/v1/orders", order(1, "buy", 10_000_000, 1))
            .await
            .0,
        403
    );
    p.s.parts.cut.mend();
}

#[tokio::test]
async fn granted_withdraw_is_usable_only_after_archival() {
    let p = Box::pin(production_page()).await;
    let (status, made) = p.make(&production_form()).await;
    assert_eq!(status, 201, "{made}");
    let id = made["key_id"].as_str().expect("id");
    let key_id = unhex(id);
    until_archived(&p.s).await;
    p.s.parts.cut.cut();
    let (status, body, _) = p.s.with_cookie(
        &p.cookie, "PATCH", &format!("/v1/keys/{id}"), &p.write,
        &json!({"permissions": ["read", "withdraw"], "ip_ranges": ["192.0.2.0/24"], "withdraw": true}),
    ).await;
    assert_eq!(status, 202, "{body}");
    assert!(
        !p.s.keys
            .find(key_id)
            .await
            .expect("store")
            .expect("key")
            .permissions
            .can_withdraw()
    );
    p.s.parts.cut.mend();
    for _ in 0..200 {
        if p.s
            .keys
            .find(key_id)
            .await
            .expect("store")
            .expect("key")
            .permissions
            .can_withdraw()
        {
            return;
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "polls every 50 ms until the granted withdraw is archived and usable"
        )]
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("withdraw grant was not installed after archival");
}

fn listed_permissions(listed: &[Value], id: &str) -> (Value, Value, Value, Value) {
    let key = listed
        .iter()
        .find(|k| k["id"].as_str() == Some(id))
        .unwrap_or_else(|| panic!("key {id} is listed: {listed:?}"));
    (
        key["scope"].clone(),
        key["permissions"].clone(),
        key["withdraw"].clone(),
        key["ranges"].clone(),
    )
}

#[tokio::test]
async fn the_keys_list_names_every_permission_and_whether_a_key_can_withdraw() {
    let p = Box::pin(production_page()).await;
    let mut made = Vec::new();
    for (operation, permissions, ranges, withdraw) in [
        (
            "01010101010101010101010101010101",
            json!(["read"]),
            json!([]),
            false,
        ),
        (
            "02020202020202020202020202020202",
            json!(["read", "trade"]),
            json!([]),
            false,
        ),
        (
            "03030303030303030303030303030303",
            json!(["read", "withdraw"]),
            json!(["192.0.2.0/24"]),
            true,
        ),
        (
            "04040404040404040404040404040404",
            json!(["read", "trade", "withdraw"]),
            json!(["192.0.2.0/24"]),
            true,
        ),
    ] {
        let (status, v) = p
            .make(&json!({"operation_id": operation, "permissions": permissions, "ip_ranges": ranges, "withdraw": withdraw}))
            .await;
        assert_eq!(status, 201, "{v}");
        made.push(v["key_id"].as_str().expect("id").to_owned());
    }
    let listed = p.list().await;
    assert_eq!(
        made.iter()
            .map(|id| listed_permissions(&listed, id))
            .collect::<Vec<_>>(),
        vec![
            (json!("read"), json!(["read"]), json!(false), json!([])),
            (
                json!("trade"),
                json!(["read", "trade"]),
                json!(false),
                json!([])
            ),
            (
                json!("read"),
                json!(["read", "withdraw"]),
                json!(true),
                json!(["192.0.2.0/24"])
            ),
            (
                json!("trade"),
                json!(["read", "trade", "withdraw"]),
                json!(true),
                json!(["192.0.2.0/24"])
            ),
        ],
        "{listed:?}"
    );
}

fn listed_pending(listed: &[Value], id: &str) -> (Value, Value, Value) {
    let key = listed
        .iter()
        .find(|k| k["id"].as_str() == Some(id))
        .unwrap_or_else(|| panic!("key {id} is listed: {listed:?}"));
    (
        key["permissions"].clone(),
        key["withdraw"].clone(),
        key.get("pending").cloned().unwrap_or(json!("absent")),
    )
}

async fn a_pending_change_is_listed_until_archived(
    form: &Value,
    change: &Value,
    before: (Value, Value),
    during: Value,
    pending: Value,
    after: (Value, Value),
) {
    let p = Box::pin(production_page()).await;
    let (status, made) = p.make(form).await;
    assert_eq!(status, 201, "{made}");
    let id = made["key_id"].as_str().expect("id").to_owned();
    let listed = p.list().await;
    assert_eq!(
        listed_pending(&listed, &id),
        (before.0, before.1, Value::Null),
        "{listed:?}"
    );
    until_archived(&p.s).await;
    p.s.parts.cut.cut();
    let (status, answer, _) =
        p.s.with_cookie(
            &p.cookie,
            "PATCH",
            &format!("/v1/keys/{id}"),
            &p.write,
            change,
        )
        .await;
    assert_eq!(status, 202, "{answer}");
    let listed = p.list().await;
    assert_eq!(
        listed_pending(&listed, &id),
        (during, json!(false), pending),
        "{listed:?}"
    );
    p.s.parts.cut.mend();
    for _ in 0..200 {
        let listed = p.list().await;
        if listed_pending(&listed, &id).2.is_null() {
            assert_eq!(
                listed_pending(&listed, &id),
                (after.0, after.1, Value::Null),
                "{listed:?}"
            );
            return;
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "polls every 50 ms until the archived scope change is installed, as granted_withdraw_is_usable_only_after_archival does"
        )]
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the scope change was still pending after archival");
}

#[tokio::test]
async fn a_pending_withdraw_grant_is_listed_until_it_is_archived() {
    a_pending_change_is_listed_until_archived(
        &production_form(),
        &json!({"permissions": ["read", "withdraw"], "ip_ranges": ["192.0.2.0/24"], "withdraw": true}),
        (json!(["read"]), json!(false)),
        json!(["read"]),
        json!({"permissions": ["read", "withdraw"], "withdraw": true, "ranges": ["192.0.2.0/24"]}),
        (json!(["read", "withdraw"]), json!(true)),
    )
    .await;
}

#[tokio::test]
async fn a_pending_narrowing_is_listed_until_it_is_archived() {
    a_pending_change_is_listed_until_archived(
        &json!({"operation_id": "02020202020202020202020202020202", "permissions": ["read", "trade"], "ip_ranges": [], "withdraw": false}),
        &json!({"permissions": ["read"], "ip_ranges": [], "withdraw": false}),
        (json!(["read", "trade"]), json!(false)),
        json!(["read"]),
        json!({"permissions": ["read"], "withdraw": false, "ranges": []}),
        (json!(["read"]), json!(false)),
    )
    .await;
}

#[tokio::test]
async fn a_key_upgraded_to_withdraw_is_listed_as_able_to_withdraw() {
    let p = Box::pin(production_page()).await;
    let (status, made) = p.make(&production_form()).await;
    assert_eq!(status, 201, "{made}");
    let id = made["key_id"].as_str().expect("id").to_owned();
    assert_eq!(
        listed_permissions(&p.list().await, &id),
        (json!("read"), json!(["read"]), json!(false), json!([]))
    );
    until_archived(&p.s).await;
    let (status, body, _) = p.s.with_cookie(
        &p.cookie, "PATCH", &format!("/v1/keys/{id}"), &p.write,
        &json!({"permissions": ["read", "withdraw"], "ip_ranges": ["192.0.2.0/24"], "withdraw": true}),
    ).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        listed_permissions(&p.list().await, &id),
        (
            json!("read"),
            json!(["read", "withdraw"]),
            json!(true),
            json!(["192.0.2.0/24"])
        )
    );
}

#[tokio::test]
async fn pending_scope_change_resumed_after_restart_is_journaled_once() {
    let ending = short_lease_parts().await;
    let p = Box::pin(production_page_on(
        ending,
        None,
        5,
        5,
        Arc::new(SystemClock::with_health(HEALTHY)),
    ))
    .await;
    let (status, made) = p.make(&production_form()).await;
    assert_eq!(status, 201, "{made}");
    let id = made["key_id"].as_str().expect("id").to_owned();
    let key_id = unhex(&id);
    until_archived(&p.s).await;
    p.s.parts.cut.cut();
    let (status, body, _) = p.s.with_cookie(
        &p.cookie, "PATCH", &format!("/v1/keys/{id}"), &p.write,
        &json!({"permissions": ["read", "withdraw"], "ip_ranges": ["192.0.2.0/24"], "withdraw": true}),
    ).await;
    assert_eq!(status, 202, "{body}");
    let db = connect(&p.s.parts.identity_admin).await;
    let stored: bool = db.query_one("SELECT pending_generation IS NOT NULL AND pending_seq IS NOT NULL FROM api_key WHERE id = $1", &[&key_id.as_slice()]).await.expect("position").get(0);
    assert!(stored);
    connect(&p.s.parts.journal_admin).await.execute(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE usename = $1 AND pid <> pg_backend_pid()",
        &[&p.s.parts.role],
    ).await.expect("stop writer");
    let Server { parts, .. } = p.s;
    wait_for_lease(&parts.journal_admin).await;
    parts.cut.mend();
    let writer = format_2_writer(&parts).await;
    parts.cut.cut();
    let s = Box::pin(serve_writer(
        parts,
        Arc::new(SystemClock::with_health(HEALTHY)),
        AppConfig {
            make_keys: false,
            ..config()
        },
        writer,
    ))
    .await;
    s.parts.cut.mend();
    for _ in 0..200 {
        if s.keys
            .find(key_id)
            .await
            .expect("store")
            .expect("key")
            .permissions
            .can_withdraw()
        {
            let count: i64 = connect(&s.parts.journal_admin).await.query_one(
                "SELECT count(*) FROM journal WHERE line::jsonb ->> 'kind' = 'key_scopes_changed' AND line::jsonb -> 'body' ->> 'key_id' = $1", &[&id],
            ).await.expect("scope count").get(0);
            assert_eq!(count, 1);
            return;
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "polls every 50 ms until the resumed scope change is journaled"
        )]
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("scope change was not installed");
}

#[tokio::test]
async fn a_signed_order_waiting_at_admission_is_refused_once_trade_is_removed() {
    let entered = Arc::new(tokio::sync::Notify::new());
    let resume = Arc::new(tokio::sync::Notify::new());
    let armed = Arc::new(AtomicBool::new(false));
    let hook: FenceHook = {
        let (entered, resume, armed) = (
            Arc::clone(&entered),
            Arc::clone(&resume),
            Arc::clone(&armed),
        );
        Arc::new(move |point| {
            let (entered, resume, armed) = (
                Arc::clone(&entered),
                Arc::clone(&resume),
                Arc::clone(&armed),
            );
            Box::pin(async move {
                if point == FencePoint::Admit && armed.load(Ordering::SeqCst) {
                    entered.notify_one();
                    resume.notified().await;
                }
            })
        })
    };
    let p = Arc::new(Box::pin(production_page_with_hook(Some(hook))).await);
    let mut form = production_form();
    form["permissions"] = json!(["read", "trade"]);
    let (status, made) = p.make(&form).await;
    assert_eq!(status, 201, "{made}");
    let id = made["key_id"].as_str().expect("id").to_owned();
    let key = Key {
        id: unhex(&id),
        secret: unhex(made["secret"].as_str().expect("secret")),
    };
    until_archived(&p.s).await;
    armed.store(true, Ordering::SeqCst);
    let order = {
        let p = Arc::clone(&p);
        tokio::spawn(async move {
            p.s.call(&key, "POST", "/v1/orders", order(1, "buy", 10_000_000, 1))
                .await
        })
    };
    entered.notified().await;
    let (status, body, _) =
        p.s.with_cookie(
            &p.cookie,
            "PATCH",
            &format!("/v1/keys/{id}"),
            &p.write,
            &json!({"permissions": ["read"], "ip_ranges": [], "withdraw": false}),
        )
        .await;
    assert!([200, 202].contains(&status), "{body}");
    resume.notify_one();
    assert_eq!(order.await.expect("task").0, 403);
}

#[tokio::test]
async fn a_key_revoked_before_its_creation_was_journaled_leaves_nothing_pending() {
    let p = parts().await;
    let writer = format_2_writer(&p).await;
    let keys = fenced_keys(&p, writer.head().generation().get()).await;
    let made = keys
        .create_production(A, [91; 16], Scope::Read.into(), &[])
        .await
        .expect("creation");
    assert_eq!(
        keys.begin_revoke(made.id, A).await.expect("revoke"),
        Some(true)
    );
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    assert!(
        keys.pending_changes()
            .await
            .expect("pending changes")
            .is_empty()
    );
    assert_eq!(created_count(&s, made.id).await, 0);
    assert_eq!(revoked_count(&s, made.id).await, 0);
}

async fn journal_key(
    p: &Parts,
    operation: [u8; 16],
) -> (Writer, Keys, fbx_api::keys::ProductionCreation) {
    let mut writer = format_2_writer(p).await;
    writer
        .handle(fbx_server::Request::OpenAccount(A), now_micros(), None)
        .await
        .expect("account");
    let keys = fenced_keys(p, writer.head().generation().get()).await;
    let made = keys
        .create_production(A, operation, Scope::Read.into(), &[])
        .await
        .expect("creation");
    writer
        .create_key(
            A,
            made.id,
            operation,
            vec!["read".into()],
            vec![],
            now_micros(),
        )
        .await
        .expect("journal creation");
    (writer, keys, made)
}

async fn revoked_count(s: &Server, id: [u8; 16]) -> i64 {
    connect(&s.parts.journal_admin).await.query_one("SELECT count(*) FROM journal WHERE line::jsonb ->> 'kind' = 'key_revoked' AND line::jsonb -> 'body' ->> 'key_id' = encode($1::bytea, 'hex')", &[&id.as_slice()]).await.expect("revocations").get(0)
}

#[tokio::test]
async fn at_a_start_a_key_the_store_revoked_is_revoked_in_the_journal_too() {
    let p = short_lease_parts().await;
    let (writer, keys, made) = journal_key(&p, [92; 16]).await;
    assert!(keys.revoke(made.id).await.expect("revoke"));
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    assert_eq!(revoked_count(&s, made.id).await, 1);
    connect(&s.parts.journal_admin).await.execute("SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE usename = $1 AND pid <> pg_backend_pid()", &[&s.parts.role]).await.expect("stop writer");
    let Server { parts, .. } = s;
    drop(keys);
    wait_for_lease(&parts.journal_admin).await;
    let s = Box::pin(serve_on(parts, Arc::new(SystemClock::with_health(HEALTHY)))).await;
    assert_eq!(revoked_count(&s, made.id).await, 1);
}

#[tokio::test]
async fn a_creation_repeated_after_its_row_was_lost_is_revoked_and_never_signs() {
    let p = parts().await;
    let operation = [93; 16];
    let (writer, keys, made) = journal_key(&p, operation).await;
    connect(&p.identity_admin)
        .await
        .execute("DELETE FROM api_key WHERE id = $1", &[&made.id.as_slice()])
        .await
        .expect("lose row");
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    assert_eq!(revoked_count(&s, made.id).await, 1);
    let repeated = keys
        .create_production(A, operation, Scope::Read.into(), &[])
        .await
        .expect("repeat");
    s.app.provision(repeated.id);
    wait_for_key_state(&s, repeated.id, "revoked").await;
    assert_eq!(
        key_state(&s.parts.identity_admin, repeated.id).await.0,
        "revoked"
    );
    assert_eq!(created_count(&s, repeated.id).await, 0);
    let key = Key {
        id: repeated.id,
        secret: repeated.secret.expect("secret"),
    };
    let (status, _) = s.call(&key, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 401);
}

#[tokio::test]
async fn after_a_recovery_an_orphaned_creation_is_revoked_and_no_record_is_written_for_it() {
    let r = recovered_keys_with_creation(1).await;
    let key = r.creation.as_ref().expect("creation");
    until_archived(&r.s).await;
    let line: String = connect(&r.s.parts.journal_admin)
        .await
        .query_one(
            "SELECT line FROM journal WHERE kind = 'region_loss_recovery'",
            &[],
        )
        .await
        .expect("one recovery record")
        .get(0);
    let Body::RegionLossRecovery { parent, orphaned } =
        Record::parse_line(&line).expect("a record").body
    else {
        panic!("not a recovery: {line}");
    };
    let orphan = SegmentKey::new(G1, parent.position.seq() + 1);
    assert_eq!(
        orphaned,
        vec![orphan],
        "the recovery names the discarded segment"
    );
    let bytes =
        r.s.parts
            .store
            .get(orphan)
            .await
            .expect("the bucket answers")
            .expect("the discarded segment is in the bucket");
    let discarded = Segment::parse(&orphan, &bytes).expect("a segment");
    assert!(
        discarded.iter().any(|record| matches!(
            &record.body,
            Body::Custody(CustodyEvent::KeyCreated { key_id, .. }) if *key_id == key.id
        )),
        "the discarded segment holds the key's creation record"
    );
    let archive = walk(
        &r.s.parts.store.list().await.expect("the bucket"),
        Checkpoint::before_launch(G1),
        None,
    );
    assert_eq!(archive.stop, Stop::End);
    assert_eq!(
        archive.unreached,
        vec![orphan],
        "the active chain passes the discarded segment by"
    );
    assert_eq!(key_state(&r.identity_admin, key.id).await.0, "revoked");
    assert_eq!(created_count(&r.s, key.id).await, 0);
    let (status, _) = r.s.call(key, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 401);
}

#[tokio::test]
async fn after_a_recovery_a_surviving_creation_needs_confirmation_before_it_signs() {
    let r = recovered_keys_with_creation(2).await;
    let key = r.creation.as_ref().expect("creation");
    until_archived(&r.s).await;
    wait_for_key_state(&r.s, key.id, "suspended").await;
    let state = key_state(&r.identity_admin, key.id).await;
    assert_eq!(
        state,
        (
            "suspended".to_owned(),
            Some(r.g2.get().to_be_bytes().to_vec())
        )
    );
    let (status, _) = r.s.call(key, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 401);
    let write = r.write().await;
    let (status, answer) = r
        .post(
            &format!("/v1/keys/{}/confirm", hex(&key.id)),
            &write,
            &Value::Null,
        )
        .await;
    assert_eq!(status, 200, "{answer}");
    let (status, answer) = r.s.call(key, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 200, "{answer}");
}

#[tokio::test]
async fn after_a_recovery_a_surviving_creation_stays_creating_until_its_record_is_in_the_bucket() {
    let r = recovered_keys_with_creation(3).await;
    let key = r.creation.as_ref().expect("creation");
    let marked = Some(r.g2.get().to_be_bytes().to_vec());
    let later = fenced_keys(&r.s.parts, r.g2.get())
        .await
        .create_production(A, [96; 16], Scope::Read.into(), &[])
        .await
        .expect("a later creation");
    r.s.app.provision(later.id);
    wait_for_creation(&r.s, later.id).await;
    let (status, _) = r.s.call(key, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 401);
    assert_eq!(
        key_state(&r.identity_admin, key.id).await,
        ("creating".to_owned(), marked.clone()),
        "the record is not in the bucket"
    );
    r.s.parts.cut.mend();
    until_archived(&r.s).await;
    wait_for_key_state(&r.s, key.id, "suspended").await;
    assert_eq!(
        key_state(&r.identity_admin, key.id).await,
        ("suspended".to_owned(), marked)
    );
    let (status, _) = r.s.call(key, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 401);
    let write = r.write().await;
    let (status, answer) = r
        .post(
            &format!("/v1/keys/{}/confirm", hex(&key.id)),
            &write,
            &Value::Null,
        )
        .await;
    assert_eq!(status, 200, "{answer}");
    let (status, answer) = r.s.call(key, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 200, "{answer}");
}

/// Ends a dropped writer's 5 s lease by moving the lease clock of the journal `journal_admin`
/// reaches past it, so the next writer takes it at once (#166, #317).
async fn wait_for_lease(journal_admin: &str) {
    fbx_test_db::advance_lease_clock(journal_admin, LEASE + Duration::from_millis(500)).await;
}

#[tokio::test]
async fn withdrawal_writes_require_withdraw_permission_and_spend_nonces() {
    let s = server().await;
    s.app.open_account(A).await.expect("provisioned");
    let read = s.key(A, Scope::Read, &[]).await;
    let trade = s.key(A, Scope::Trade, &[]).await;
    let body = json!({"client_id": 1, "asset": "BTC", "network": "bitcoin-regtest", "to": "invalid", "amount": "1"});
    for key in [&read, &trade] {
        for (nonce, method, target, payload) in [
            (10, "POST", "/v1/withdrawals", &body),
            (11, "DELETE", "/v1/withdrawals/1", &Value::Null),
        ] {
            let (status, answer) = s.signed(key, nonce, method, target, payload).await;
            assert_eq!((status, answer["code"].clone()), (403, json!("scope")));
            let (status, answer) = s.signed(key, nonce, method, target, payload).await;
            assert_eq!((status, answer["code"].clone()), (401, json!("nonce")));
        }
    }
}

#[tokio::test]
async fn balance_shows_zero_withdrawal_holds_for_a_new_account() {
    let s = server().await;
    s.app.open_account(A).await.expect("provisioned");
    let key = s.key(A, Scope::Read, &[]).await;
    let (status, balance) = s.call(&key, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 200, "{balance}");
    assert_eq!(balance["btc_held"], "0");
    assert_eq!(balance["usdt_held"], "0");
}

#[tokio::test]
async fn deposit_address_refuses_unknown_and_gas_rails() {
    let p = parts().await;
    let db = JournalDb::connect(&p.journal_url, "http", p.lease)
        .await
        .expect("lease");
    let keys = operator_keys().map(|k| OperatorKey::from_bytes(k.verifying_key().to_bytes()));
    let custody = Custody::new(
        vec![fbx_journal::Rail {
            id: "ETH/ethereum-anvil".to_owned(),
            minimum: 0,
            token: None,
        }],
        keys,
    )
    .expect("custody terms");
    let writer = Writer::start_format_2(
        db,
        p.store.clone(),
        G1,
        now_micros(),
        TEST_CLOCK_ERROR_NS,
        custody,
    )
    .await
    .expect("launch");
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    s.app.open_account(A).await.expect("provisioned");
    let key = s.key(A, Scope::Read, &[]).await;
    for (nonce, target) in [
        (1, "/v1/deposit-address?asset=UNKNOWN&network=unknown"),
        (2, "/v1/deposit-address?asset=ETH&network=ethereum-anvil"),
    ] {
        let (status, answer) = s.signed(&key, nonce, "GET", target, &Value::Null).await;
        assert_eq!((status, answer["code"].as_str()), (400, Some("rail")));
    }
}

async fn rails_of(s: &Server, nonce: u64) -> (u16, Value) {
    let key = s.key(A, Scope::Read, &[]).await;
    s.signed(&key, nonce, "GET", "/v1/rails", &Value::Null)
        .await
}

async fn served_rails(writer: Writer, p: Parts) -> Server {
    Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await
}

fn rail_row(asset: &str, network: &str, minimum: &str, day: &str, exchange: Option<&str>) -> Value {
    json!({
        "asset": asset,
        "network": network,
        "minimum": minimum,
        "account_day_limit": day,
        "exchange_day_limit": exchange,
    })
}

/// Each rail's minimum and limits from a `/v1/rails` answer, without the fields plan 1zp added
/// (state, finality and the day's remainder), which their own tests check.
fn limit_rows(rails: &Value) -> Value {
    let keys = [
        "asset",
        "network",
        "minimum",
        "account_day_limit",
        "exchange_day_limit",
    ];
    Value::Array(
        rails
            .as_array()
            .expect("rails")
            .iter()
            .map(|r| {
                keys.iter()
                    .map(|k| ((*k).to_owned(), r[*k].clone()))
                    .collect()
            })
            .collect(),
    )
}

fn asset_limits_change_call(nonce: u128, asset: Asset, limits: fbx_journal::AssetLimits) -> Value {
    let event = CustodyEvent::LimitsChanged {
        limits: Box::new(Limits::certification().with(asset, limits)),
        nonce,
        operators: [BLANK_OPERATOR_SIGNATURE; 2],
    };
    let operators = signed_operators(&event);
    let Value::Object(mut text) = json!({
        "BTC": {"ceiling": "2100000000000000", "day": "5000000", "exchange_day": null, "net": null},
        "ETH": {"ceiling": "1000000000000000000000000000", "day": null, "exchange_day": null, "net": null},
        "TRX": {"ceiling": "1000000000000000000", "day": null, "exchange_day": null, "net": null},
        "USDT": {"ceiling": "1000000000000000000", "day": "5000000000", "exchange_day": null, "net": null},
    }) else {
        unreachable!()
    };
    let id = match asset {
        Asset::Btc => "BTC",
        Asset::Eth => "ETH",
        Asset::Trx => "TRX",
        Asset::Usdt => "USDT",
    };
    let unit = |v: Option<u128>| v.map_or(Value::Null, |v| json!(v.to_string()));
    text.insert(
        id.to_owned(),
        json!({
            "ceiling": limits.ceiling.to_string(),
            "day": unit(limits.day),
            "exchange_day": unit(limits.exchange_day),
            "net": unit(limits.net),
        }),
    );
    let markets = MarketLimits::certification();
    json!({
        "limits": text,
        "markets": {
            "BTC-USDT": {
                "max_lots": markets.max_lots,
                "max_open": markets.max_open,
                "max_price": markets.max_price,
                "max_value": markets.max_value.to_string(),
                "min_price": markets.min_price,
            },
        },
        "nonce": format!("{nonce:032x}"),
        "operators": operators,
    })
}

#[tokio::test]
async fn rails_route_lists_each_user_rail_with_minimum_and_live_asset_limits() {
    let p = parts().await;
    let writer = custody_writer_with_extra_rails(&p, true).await;
    let s = served_rails(writer, p).await;
    let (status, v) = rails_of(&s, 1).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(
        limit_rows(&v["rails"]),
        json!([
            rail_row("BTC", "bitcoin-regtest", "0.0001", "0.05", None),
            rail_row("USDT", "ethereum-anvil", "1", "5000", None),
            rail_row("USDT", "tron-nile", "1", "5000", None),
        ]),
        "{v}"
    );
    let mut keys: Vec<_> = v.as_object().expect("an object").keys().cloned().collect();
    keys.sort();
    assert_eq!(
        keys,
        ["generation", "rails", "watermark"],
        "no operator-only data: {v}"
    );
}

#[tokio::test]
async fn rails_route_shows_a_changed_limit_after_limits_changed() {
    let p = parts().await;
    let mut writer = custody_address_writer(&p).await;
    archive_all(&mut writer).await;
    let s = served_rails(writer, p).await;
    let (status, before) = rails_of(&s, 1).await;
    assert_eq!(status, 200, "{before}");
    assert_eq!(
        limit_rows(&before["rails"]),
        json!([rail_row("BTC", "bitcoin-regtest", "0.0001", "0.05", None)]),
        "{before}"
    );
    let operator = || fbx_api::internal::operator_api(s.app.service_handle());
    let changed = fbx_journal::AssetLimits {
        ceiling: 2_100_000_000_000_000,
        day: Some(40_000),
        exchange_day: Some(90_000),
        net: None,
    };
    let (status, first) = post_json(
        operator(),
        "/operator/v1/limits_change",
        asset_limits_change_call(3, Asset::Btc, changed),
    )
    .await;
    assert_eq!(status, 200, "{first}");
    let (status, after) = rails_of(&s, 2).await;
    assert_eq!(status, 200, "{after}");
    assert_eq!(
        limit_rows(&after["rails"]),
        json!([rail_row(
            "BTC",
            "bitcoin-regtest",
            "0.0001",
            "0.0004",
            Some("0.0009")
        )]),
        "the live limits, not the launch's: {after}"
    );
}

#[tokio::test]
async fn rails_route_gives_two_rails_of_one_asset_the_same_asset_limit() {
    let p = parts().await;
    let mut writer = custody_writer_with_extra_rails(&p, true).await;
    archive_all(&mut writer).await;
    let s = served_rails(writer, p).await;
    let operator = || fbx_api::internal::operator_api(s.app.service_handle());
    let changed = fbx_journal::AssetLimits {
        ceiling: 1_000_000_000_000_000_000,
        day: Some(1_250_000),
        exchange_day: Some(7_500_000),
        net: None,
    };
    let (status, first) = post_json(
        operator(),
        "/operator/v1/limits_change",
        asset_limits_change_call(4, Asset::Usdt, changed),
    )
    .await;
    assert_eq!(status, 200, "{first}");
    let (status, v) = rails_of(&s, 1).await;
    assert_eq!(status, 200, "{v}");
    let usdt: Vec<_> = v["rails"]
        .as_array()
        .expect("rails")
        .iter()
        .filter(|r| r["asset"] == "USDT")
        .map(|r| {
            (
                r["network"].clone(),
                r["account_day_limit"].clone(),
                r["exchange_day_limit"].clone(),
            )
        })
        .collect();
    assert_eq!(
        usdt,
        [
            (json!("ethereum-anvil"), json!("1.25"), json!("7.5")),
            (json!("tron-nile"), json!("1.25"), json!("7.5")),
        ],
        "{v}"
    );
}

#[tokio::test]
async fn rails_route_leaves_out_gas_rails() {
    let p = parts().await;
    let writer = custody_writer_with_extra_rails(&p, true).await;
    let s = served_rails(writer, p).await;
    let (status, v) = rails_of(&s, 1).await;
    assert_eq!(status, 200, "{v}");
    let ids: Vec<_> = v["rails"]
        .as_array()
        .expect("rails")
        .iter()
        .map(|r| {
            format!(
                "{}/{}",
                r["asset"].as_str().unwrap_or(""),
                r["network"].as_str().unwrap_or("")
            )
        })
        .collect();
    assert_eq!(
        ids,
        [
            "BTC/bitcoin-regtest",
            "USDT/ethereum-anvil",
            "USDT/tron-nile"
        ],
        "ETH/ethereum-anvil is a gas rail: {v}"
    );
}

#[tokio::test]
async fn rails_route_is_empty_on_a_format_1_journal() {
    let s = server().await;
    s.app.open_account(A).await.expect("provisioned");
    let (status, v) = rails_of(&s, 1).await;
    assert_eq!((status, v["rails"].clone()), (200, json!([])), "{v}");
}

#[tokio::test]
async fn rails_route_needs_an_aal2_session_or_a_read_key() {
    let sessions: Sessions = Arc::default();
    for (cookie, level) in [("aal1", "aal1"), ("aal2", "aal2")] {
        sessions.lock().expect("sessions").insert(
            format!("ory_kratos_session={cookie}"),
            kratos_session(cookie, IDENTITY_X, level, true, true),
        );
    }
    let kratos = kratos_whoami(Arc::clone(&sessions)).await;
    let p = parts().await;
    let writer = custody_address_writer(&p).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        session_config(&kratos, None),
        writer,
    ))
    .await;
    let (status, v, _) = s
        .with_cookie(
            "ory_kratos_session=aal1",
            "GET",
            "/v1/rails",
            &[],
            &Value::Null,
        )
        .await;
    assert_eq!((status, v["code"].as_str()), (403, Some("aal")), "{v}");
    let (status, v, _) = s
        .with_cookie(
            "ory_kratos_session=aal2",
            "GET",
            "/v1/rails",
            &[],
            &Value::Null,
        )
        .await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["rails"][0]["network"], "bitcoin-regtest", "{v}");
    let (status, v, _) = s
        .with_cookie(
            "ory_kratos_session=none",
            "GET",
            "/v1/rails",
            &[],
            &Value::Null,
        )
        .await;
    assert_eq!(status, 401, "{v}");
    let (status, v) = rails_of(&s, 1).await;
    assert_eq!(status, 200, "a read key: {v}");
}

async fn custody_address_writer(p: &Parts) -> Writer {
    custody_writer_with_extra_rails(p, false).await
}

async fn funded_faucet_writer(p: &Parts) -> Writer {
    let db = JournalDb::connect(&p.journal_url, "http", p.lease)
        .await
        .expect("lease");
    let keys = operator_keys().map(|k| OperatorKey::from_bytes(k.verifying_key().to_bytes()));
    let custody = Custody::new(
        vec![fbx_journal::Rail {
            id: "BTC/bitcoin-regtest".to_owned(),
            minimum: 10_000,
            token: None,
        }],
        keys,
    )
    .expect("custody terms")
    .with_faucet_assets(vec![Asset::Btc])
    .expect("a BTC faucet");
    let mut writer = Writer::start_format_2(
        db,
        p.store.clone(),
        G1,
        now_micros(),
        TEST_CLOCK_ERROR_NS,
        custody,
    )
    .await
    .expect("launch");
    let house = "bcrt1qhouseaddressforoperatoraaaaaaaaaaaa";
    writer
        .house_address("BTC/bitcoin-regtest", house.to_owned(), now_micros())
        .await
        .expect("house address");
    writer
        .credit(
            "BTC/bitcoin-regtest",
            writer_identity(10_000_000, 1, house, None),
            Block {
                hash: [1; 32],
                height: 1,
            },
            now_micros(),
        )
        .await
        .expect("house funded");
    writer
}

async fn custody_writer_with_extra_rails(p: &Parts, extra: bool) -> Writer {
    let db = JournalDb::connect(&p.journal_url, "http", p.lease)
        .await
        .expect("lease");
    let keys = operator_keys().map(|k| OperatorKey::from_bytes(k.verifying_key().to_bytes()));
    let mut rails = vec![fbx_journal::Rail {
        id: "BTC/bitcoin-regtest".to_owned(),
        minimum: 10_000,
        token: None,
    }];
    if extra {
        rails.push(fbx_journal::Rail {
            id: "ETH/ethereum-anvil".to_owned(),
            minimum: 0,
            token: None,
        });
        rails.extend(
            ["USDT/ethereum-anvil", "USDT/tron-nile"].map(|id| fbx_journal::Rail {
                id: id.to_owned(),
                minimum: 1_000_000,
                token: Some("0x5FbDB2315678afecb367f032d93F642f64180aa3".to_owned()),
            }),
        );
    }
    let custody = Custody::new(rails, keys).expect("custody terms");
    let mut writer = Writer::start_format_2(
        db,
        p.store.clone(),
        G1,
        now_micros(),
        TEST_CLOCK_ERROR_NS,
        custody,
    )
    .await
    .expect("launch");
    writer
        .handle(Request::OpenAccount(A), now_micros(), None)
        .await
        .expect("account");
    writer
}

#[tokio::test]
async fn deposit_address_is_pending_until_its_record_is_verified() {
    let p = parts().await;
    let mut writer = custody_address_writer(&p).await;
    let before = writer
        .records()
        .await
        .expect("records")
        .last()
        .expect("record")
        .clone();
    writer
        .request_address(A, "BTC/bitcoin-regtest")
        .expect("ask");
    writer
        .address(
            A,
            "BTC/bitcoin-regtest",
            "bcrt1qdepositaddressforaccountaaaaaaaaaa".to_owned(),
            now_micros(),
        )
        .await
        .expect("address");
    let address = writer
        .records()
        .await
        .expect("records")
        .last()
        .expect("record")
        .clone();
    archive_all(&mut writer).await;
    let clock = Arc::new(SystemClock::with_health(HEALTHY));
    let s = Box::pin(serve_writer(p, Arc::clone(&clock), config(), writer)).await;
    let key = s.key(A, Scope::Read, &[]).await;
    let target = "/v1/deposit-address?asset=BTC&network=bitcoin-regtest";
    let checkpoint = |r: &Record| fbx_api::BackupPosition {
        bucket: "backup".to_owned(),
        checkpoint: Checkpoint::new(r.position, r.hash().expect("hash")),
        verified_at: clock.now(),
    };
    s.app
        .configure_backup("backup".to_owned())
        .await
        .expect("configuration");
    assert!(
        s.app
            .verified_run(checkpoint(&before))
            .await
            .expect("submission")
    );
    let (_, answer) = s.signed(&key, 1, "GET", target, &Value::Null).await;
    assert_eq!(answer["state"], "pending");
    assert!(
        s.app
            .verified_run(checkpoint(&address))
            .await
            .expect("submission")
    );
    let (_, answer) = s.signed(&key, 2, "GET", target, &Value::Null).await;
    assert_eq!(
        (answer["state"].as_str(), answer["address"].as_str()),
        (
            Some("ready"),
            Some("bcrt1qdepositaddressforaccountaaaaaaaaaa")
        )
    );
}

#[tokio::test]
async fn deposit_address_uses_the_configured_backup_position_from_start() {
    let p = parts().await;
    let mut writer = custody_address_writer(&p).await;
    let before = writer
        .records()
        .await
        .expect("records")
        .last()
        .expect("record")
        .clone();
    writer
        .request_address(A, "BTC/bitcoin-regtest")
        .expect("ask");
    writer
        .address(
            A,
            "BTC/bitcoin-regtest",
            "bcrt1qdepositaddressforaccountaaaaaaaaaa".to_owned(),
            now_micros(),
        )
        .await
        .expect("address");
    let address = writer
        .records()
        .await
        .expect("records")
        .last()
        .expect("record")
        .clone();
    archive_all(&mut writer).await;
    let clock = Arc::new(SystemClock::with_health(HEALTHY));
    let s = Box::pin(serve_writer_with(
        p,
        Arc::clone(&clock),
        config(),
        writer,
        BackupSource::Verifier("backup".to_owned()),
    ))
    .await;
    let key = s.key(A, Scope::Read, &[]).await;
    let target = "/v1/deposit-address?asset=BTC&network=bitcoin-regtest";
    let checkpoint = |r: &Record| fbx_api::BackupPosition {
        bucket: "backup".to_owned(),
        checkpoint: Checkpoint::new(r.position, r.hash().expect("hash")),
        verified_at: clock.now(),
    };
    assert!(
        s.app
            .verified_run(checkpoint(&before))
            .await
            .expect("submission")
    );
    let (_, answer) = s.signed(&key, 1, "GET", target, &Value::Null).await;
    assert_eq!(answer["state"], "pending");
    assert!(
        s.app
            .verified_run(checkpoint(&address))
            .await
            .expect("submission")
    );
    let (_, answer) = s.signed(&key, 2, "GET", target, &Value::Null).await;
    assert_eq!(
        (answer["state"].as_str(), answer["address"].as_str()),
        (
            Some("ready"),
            Some("bcrt1qdepositaddressforaccountaaaaaaaaaa")
        )
    );
}

#[tokio::test]
async fn primary_backup_uses_the_archived_checkpoint() {
    let p = parts().await;
    let mut writer = custody_address_writer(&p).await;
    writer
        .request_address(A, "BTC/bitcoin-regtest")
        .expect("ask");
    writer
        .address(
            A,
            "BTC/bitcoin-regtest",
            "bcrt1qdepositaddressforaccountaaaaaaaaaa".to_owned(),
            now_micros(),
        )
        .await
        .expect("address");
    archive_all(&mut writer).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    s.app.configure_primary().await.expect("primary");
    let key = s.key(A, Scope::Read, &[]).await;
    let (status, answer) = s
        .signed(
            &key,
            1,
            "GET",
            "/v1/deposit-address?asset=BTC&network=bitcoin-regtest",
            &Value::Null,
        )
        .await;
    assert_eq!((status, answer["state"].as_str()), (200, Some("ready")));
}

#[tokio::test]
async fn address_waiting_for_archive_is_rechecked_after_checkpoint_stales() {
    Box::pin(tokio::time::timeout(Duration::from_mins(1), async {
        let p = parts().await;
        let mut writer = custody_address_writer(&p).await;
        writer
            .request_address(A, "BTC/bitcoin-regtest")
            .expect("ask");
        writer
            .address(
                A,
                "BTC/bitcoin-regtest",
                "bcrt1qdepositaddressforaccountaaaaaaaaaa".to_owned(),
                now_micros(),
            )
            .await
            .expect("address");
        let record = writer
            .records()
            .await
            .expect("records")
            .last()
            .expect("record")
            .clone();
        archive_all(&mut writer).await;
        writer
            .handle(Request::OpenAccount(B), now_micros(), None)
            .await
            .expect("another account");
        p.cut.cut();
        let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
        let s = Box::pin(serve_writer(p, Arc::clone(&clock), config(), writer)).await;
        s.app
            .configure_backup("backup".to_owned())
            .await
            .expect("configuration");
        assert!(
            s.app
                .verified_run(fbx_api::BackupPosition {
                    bucket: "backup".to_owned(),
                    checkpoint: Checkpoint::new(record.position, record.hash().expect("hash")),
                    verified_at: clock.now()
                })
                .await
                .expect("submission")
        );
        let key = s.key(A, Scope::Read, &[]).await;
        let answer = s.signed(
            &key,
            1,
            "GET",
            "/v1/deposit-address?asset=BTC&network=bitcoin-regtest",
            &Value::Null,
        );
        tokio::pin!(answer);
        let waiting = async {
            loop {
                if s.app
                    .pending_deposit_answers()
                    .await
                    .expect("pending replies")
                    > 0
                {
                    break;
                }
                #[expect(
                    clippy::disallowed_methods,
                    reason = "polls every 10 ms until an address answer waits on the archive"
                )]
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::select! {
            result = &mut answer => panic!("answer escaped the archive wait: {result:?}"),
            () = waiting => {}
        }
        clock.set_now(UtcMicros::new(
            clock.now().get().checked_add(300_000_001).expect("time"),
        ));
        s.parts.cut.mend();
        let (status, answer) =
            tokio::time::timeout(Duration::from_secs(20), ticking(&clock, &mut answer))
                .await
                .expect("the archive retry releases the answer");
        assert_eq!((status, answer["state"].as_str()), (200, Some("pending")));
    }))
    .await
    .expect("the test completes within its bound");
}

#[tokio::test]
async fn restored_deposit_address_stays_pending_until_verified() {
    let p = short_lease_parts().await;
    let mut writer = custody_address_writer(&p).await;
    writer
        .request_address(A, "BTC/bitcoin-regtest")
        .expect("ask");
    writer
        .address(
            A,
            "BTC/bitcoin-regtest",
            "bcrt1qdepositaddressforaccountaaaaaaaaaa".to_owned(),
            now_micros(),
        )
        .await
        .expect("address");
    let record = writer
        .records()
        .await
        .expect("records")
        .last()
        .expect("record")
        .clone();
    archive_all(&mut writer).await;
    writer.snapshot(now_micros()).await.expect("snapshot");
    archive_all(&mut writer).await;
    drop(writer);
    wait_for_lease(&p.journal_admin).await;
    let db = JournalDb::connect(&p.journal_url, "restored", p.lease)
        .await
        .expect("lease");
    let writer = Writer::start(db, p.store.clone(), G1, now_micros(), TEST_CLOCK_ERROR_NS)
        .await
        .expect("restore");
    let clock = Arc::new(SystemClock::with_health(HEALTHY));
    let s = Box::pin(serve_writer(p, Arc::clone(&clock), config(), writer)).await;
    let key = s.key(A, Scope::Read, &[]).await;
    let target = "/v1/deposit-address?asset=BTC&network=bitcoin-regtest";
    let (_, pending) = s.signed(&key, 1, "GET", target, &Value::Null).await;
    assert_eq!(pending["state"], "pending");
    s.app
        .configure_backup("backup".to_owned())
        .await
        .expect("configuration");
    assert!(
        s.app
            .verified_run(fbx_api::BackupPosition {
                bucket: "backup".to_owned(),
                checkpoint: Checkpoint::new(record.position, record.hash().expect("hash")),
                verified_at: clock.now()
            })
            .await
            .expect("submission")
    );
    let (_, ready) = s.signed(&key, 2, "GET", target, &Value::Null).await;
    assert_eq!(ready["state"], "ready");
}

#[tokio::test]
async fn recovered_deposit_address_stays_pending_until_new_generation_is_verified() {
    let p = short_lease_parts().await;
    let mut writer = custody_address_writer(&p).await;
    writer
        .request_address(A, "BTC/bitcoin-regtest")
        .expect("ask");
    writer
        .address(
            A,
            "BTC/bitcoin-regtest",
            "bcrt1qdepositaddressforaccountaaaaaaaaaa".to_owned(),
            now_micros(),
        )
        .await
        .expect("address");
    archive_all(&mut writer).await;
    let parent_record = writer
        .records()
        .await
        .expect("records")
        .last()
        .expect("record")
        .clone();
    let parent = Checkpoint::new(parent_record.position, parent_record.hash().expect("hash"));
    drop(writer);
    wait_for_lease(&p.journal_admin).await;
    let mut db = JournalDb::connect(&p.journal_url, "recovery", p.lease)
        .await
        .expect("lease");
    let generation = Generation::new(0x7a2c_4f3b_0c9e_5a8f_1b2c_3d4e_5f60_7182);
    let (_, recovery) = Chain::recover(
        generation,
        parent,
        RecordFormat::Two,
        Vec::new(),
        now_micros(),
        None,
    )
    .expect("recovery");
    let checkpoint = Checkpoint::new(recovery.position, recovery.hash().expect("hash"));
    db.append(&[recovery]).await.expect("append");
    drop(db);
    wait_for_lease(&p.journal_admin).await;
    let db = JournalDb::connect(&p.journal_url, "restored", p.lease)
        .await
        .expect("lease");
    let mut writer = Writer::start(db, p.store.clone(), G1, now_micros(), TEST_CLOCK_ERROR_NS)
        .await
        .expect("recovery");
    archive_all(&mut writer).await;
    let clock = Arc::new(SystemClock::with_health(HEALTHY));
    let s = Box::pin(serve_writer(p, Arc::clone(&clock), config(), writer)).await;
    let key = s.key(A, Scope::Read, &[]).await;
    let target = "/v1/deposit-address?asset=BTC&network=bitcoin-regtest";
    let (_, pending) = s.signed(&key, 1, "GET", target, &Value::Null).await;
    assert_eq!(pending["state"], "pending");
    s.app
        .configure_backup("backup".to_owned())
        .await
        .expect("configuration");
    assert!(
        !s.app
            .verified_run(fbx_api::BackupPosition {
                bucket: "backup".to_owned(),
                checkpoint: Checkpoint::new(
                    fbx_journal::Position::new(generation, parent.position.seq()),
                    fbx_journal::RecordHash::ZERO
                ),
                verified_at: clock.now(),
            })
            .await
            .expect("submission")
    );
    assert!(
        s.app
            .verified_run(fbx_api::BackupPosition {
                bucket: "backup".to_owned(),
                checkpoint: Checkpoint::new(
                    fbx_journal::Position::new(generation, parent.position.seq()),
                    parent.hash
                ),
                verified_at: clock.now(),
            })
            .await
            .expect("submission")
    );
    assert!(
        s.app
            .verified_run(fbx_api::BackupPosition {
                bucket: "backup".to_owned(),
                checkpoint,
                verified_at: clock.now()
            })
            .await
            .expect("submission")
    );
    let (_, ready) = s.signed(&key, 2, "GET", target, &Value::Null).await;
    assert_eq!(ready["state"], "ready");
}

#[tokio::test]
async fn deposit_address_fails_closed_when_time_is_stale_future_or_untrusted() {
    let p = parts().await;
    let mut writer = custody_address_writer(&p).await;
    writer
        .request_address(A, "BTC/bitcoin-regtest")
        .expect("ask");
    writer
        .address(
            A,
            "BTC/bitcoin-regtest",
            "bcrt1qdepositaddressforaccountaaaaaaaaaa".to_owned(),
            now_micros(),
        )
        .await
        .expect("address");
    let record = writer
        .records()
        .await
        .expect("records")
        .last()
        .expect("record")
        .clone();
    archive_all(&mut writer).await;
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = Box::pin(serve_writer(p, Arc::clone(&clock), config(), writer)).await;
    let key = s.key(A, Scope::Read, &[]).await;
    let target = "/v1/deposit-address?asset=BTC&network=bitcoin-regtest";
    let (_, pending) = s.signed(&key, 1, "GET", target, &Value::Null).await;
    assert_eq!(pending["state"], "pending");
    s.app
        .configure_backup("backup".to_owned())
        .await
        .expect("configuration");
    let now = clock.now();
    assert!(
        s.app
            .verified_run(fbx_api::BackupPosition {
                bucket: "backup".to_owned(),
                checkpoint: Checkpoint::new(record.position, record.hash().expect("hash")),
                verified_at: now
            })
            .await
            .expect("submission")
    );
    clock.set_now(UtcMicros::new(now.get().checked_sub(1).expect("time")));
    let (_, future) = s.signed(&key, 2, "GET", target, &Value::Null).await;
    assert_eq!(future["state"], "pending");
    clock.set_now(UtcMicros::new(
        now.get().checked_add(300_000_001).expect("time"),
    ));
    let (_, stale) = s.signed(&key, 3, "GET", target, &Value::Null).await;
    assert_eq!(stale["state"], "pending");
    clock.set_now(now);
    clock.set_health(ClockHealth {
        synced: false,
        ..HEALTHY
    });
    let (_, untrusted) = ticking(&clock, s.signed(&key, 4, "GET", target, &Value::Null)).await;
    assert_eq!(untrusted["state"], "pending");
}

#[tokio::test]
async fn deposit_address_reports_records_during_archive_outage() {
    Box::pin(tokio::time::timeout(Duration::from_mins(1), async {
        let p = parts().await;
        let mut writer = custody_address_writer(&p).await;
        archive_all(&mut writer).await;
        writer
            .handle(Request::OpenAccount(B), now_micros(), None)
            .await
            .expect("another account");
        p.cut.cut();
        let s = Box::pin(serve_writer(
            p,
            Arc::new(SystemClock::with_health(HEALTHY)),
            config(),
            writer,
        ))
        .await;
        let key = s.key(A, Scope::Read, &[]).await;
        let (status, answer) = until("a deposit address during a records outage", || async {
            let result = s
                .call(
                    &key,
                    "GET",
                    "/v1/deposit-address?asset=BTC&network=bitcoin-regtest",
                    Value::Null,
                )
                .await;
            (result.0 == 503).then_some(result)
        })
        .await;
        assert_eq!((status, answer["code"].as_str()), (503, Some("records")));
    }))
    .await
    .expect("the test completes within its bound");
}

#[tokio::test]
async fn verifier_submissions_are_checked_against_the_journal_and_keep_the_latest() {
    let p = parts().await;
    let mut writer = custody_address_writer(&p).await;
    let earlier = writer
        .records()
        .await
        .expect("records")
        .last()
        .expect("record")
        .clone();
    writer
        .request_address(A, "BTC/bitcoin-regtest")
        .expect("ask");
    writer
        .address(
            A,
            "BTC/bitcoin-regtest",
            "bcrt1qdepositaddressforaccountaaaaaaaaaa".to_owned(),
            now_micros(),
        )
        .await
        .expect("address");
    let latest = writer
        .records()
        .await
        .expect("records")
        .last()
        .expect("record")
        .clone();
    archive_all(&mut writer).await;
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = Box::pin(serve_writer(p, Arc::clone(&clock), config(), writer)).await;
    s.app
        .configure_backup("backup".to_owned())
        .await
        .expect("configuration");
    let now = clock.now();
    let valid = fbx_api::BackupPosition {
        bucket: "backup".to_owned(),
        checkpoint: Checkpoint::new(latest.position, latest.hash().expect("hash")),
        verified_at: now,
    };
    assert!(s.app.verified_run(valid.clone()).await.expect("submit"));
    let wrong_bucket = fbx_api::BackupPosition {
        bucket: "other".to_owned(),
        ..valid.clone()
    };
    let wrong_generation = fbx_api::BackupPosition {
        checkpoint: Checkpoint::new(
            fbx_journal::Position::new(Generation::new(99), latest.position.seq()),
            valid.checkpoint.hash,
        ),
        ..valid.clone()
    };
    let wrong_hash = fbx_api::BackupPosition {
        checkpoint: Checkpoint::new(latest.position, fbx_journal::RecordHash::ZERO),
        ..valid.clone()
    };
    let behind = fbx_api::BackupPosition {
        checkpoint: Checkpoint::new(earlier.position, earlier.hash().expect("hash")),
        ..valid.clone()
    };
    let future = fbx_api::BackupPosition {
        verified_at: UtcMicros::new(now.get().checked_add(1).expect("time")),
        ..valid
    };
    for candidate in [wrong_bucket, wrong_generation, wrong_hash, behind, future] {
        assert!(!s.app.verified_run(candidate).await.expect("submit"));
    }
    let key = s.key(A, Scope::Read, &[]).await;
    let (status, answer) = s
        .signed(
            &key,
            1,
            "GET",
            "/v1/deposit-address?asset=BTC&network=bitcoin-regtest",
            &Value::Null,
        )
        .await;
    assert_eq!((status, answer["state"].as_str()), (200, Some("ready")));
}

#[tokio::test]
async fn asking_twice_queues_once_without_journaling() {
    let p = parts().await;
    let mut writer = custody_address_writer(&p).await;
    archive_all(&mut writer).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    let key = s.key(A, Scope::Read, &[]).await;
    let journal = connect(&s.parts.journal_admin).await;
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let sampled: bool = journal
                .query_one(
                    "SELECT EXISTS (SELECT 1 FROM journal WHERE kind = 'clock_sample')",
                    &[],
                )
                .await
                .expect("sample")
                .get(0);
            if sampled {
                break;
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "polls every 10 ms until the archive sample is taken"
            )]
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the service starts");
    until_archived(&s).await;
    let before = requested(&s).await;
    for nonce in 1..=2 {
        let (status, answer) = s
            .signed(
                &key,
                nonce,
                "GET",
                "/v1/deposit-address?asset=BTC&network=bitcoin-regtest",
                &Value::Null,
            )
            .await;
        assert_eq!((status, answer["state"].as_str()), (200, Some("pending")));
    }
    assert_eq!(
        s.app
            .address_requests("BTC/bitcoin-regtest".to_owned())
            .await
            .expect("requests"),
        vec![A]
    );
    assert_eq!(requested(&s).await, before);
}

#[tokio::test]
async fn address_waiting_for_archive_is_pending_after_recovery() {
    Box::pin(tokio::time::timeout(Duration::from_mins(1), async {
        let mut recovered = short_lease_parts().await;
        let mut replacement = custody_address_writer(&recovered).await;
        replacement.request_address(A, "BTC/bitcoin-regtest").expect("ask");
        replacement.address(A, "BTC/bitcoin-regtest", "bcrt1qdepositaddressforaccountaaaaaaaaaa".to_owned(), now_micros()).await.expect("address");
        replacement.handle(Request::OpenAccount(B), now_micros(), None).await.expect("second account");
        for id in 10..20 {
            replacement.handle(Request::OpenAccount(AccountId::new(id)), now_micros(), None).await.expect("additional account");
        }
        archive_all(&mut replacement).await;
        let record = replacement.records().await.expect("records").last().expect("record").clone();
        let parent = Checkpoint::new(record.position, record.hash().expect("hash"));
        drop(replacement);
        wait_for_lease(&recovered.journal_admin).await;
        let mut db = JournalDb::connect(&recovered.journal_url, "recovery", recovered.lease).await.expect("lease");
        let generation = Generation::new(0x7a2c_4f3b_0c9e_5a8f_1b2c_3d4e_5f60_7182);
        let (_, recovery) = Chain::recover(generation, parent, RecordFormat::Two, Vec::new(), now_micros(), None).expect("recovery");
        db.append(&[recovery]).await.expect("append");
        drop(db);
        wait_for_lease(&recovered.journal_admin).await;
        recovered.lease = Duration::from_secs(30);
        let db = JournalDb::connect(&recovered.journal_url, "replacement", recovered.lease).await.expect("lease");
        let mut replacement = Writer::start(db, recovered.store.clone(), G1, now_micros(), TEST_CLOCK_ERROR_NS).await.expect("recovered writer");
        archive_all(&mut replacement).await;

        let p = parts().await;
        let mut writer = custody_address_writer(&p).await;
        writer.request_address(A, "BTC/bitcoin-regtest").expect("ask");
        writer.address(A, "BTC/bitcoin-regtest", "bcrt1qdepositaddressforaccountaaaaaaaaaa".to_owned(), now_micros()).await.expect("address");
        let record = writer.records().await.expect("records").last().expect("record").clone();
        archive_all(&mut writer).await;
        writer.handle(Request::OpenAccount(B), now_micros(), None).await.expect("second account");
        assert!(replacement.acknowledged().expect("archive").position.seq() >= writer.head().seq());
        p.cut.cut();
        let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
        let s = Box::pin(serve_writer(p, Arc::clone(&clock), config(), writer)).await;
        s.app.configure_backup("backup".to_owned()).await.expect("configuration");
        assert!(s.app.verified_run(fbx_api::BackupPosition { bucket: "backup".to_owned(), checkpoint: Checkpoint::new(record.position, record.hash().expect("hash")), verified_at: clock.now() }).await.expect("checkpoint"));
        let key = s.key(A, Scope::Read, &[]).await;
        let answer = s.signed(&key, 1, "GET", "/v1/deposit-address?asset=BTC&network=bitcoin-regtest", &Value::Null);
        tokio::pin!(answer);
        #[expect(clippy::disallowed_methods, reason = "polls every 10 ms until the address answer waits on the archive")]
        let waiting = async { loop { if s.app.pending_deposit_answers().await.expect("pending") > 0 { break; } tokio::time::sleep(Duration::from_millis(10)).await; } };
        tokio::select! { result = &mut answer => panic!("answer escaped archive wait: {result:?}"), () = waiting => {} }
        assert!(replacement.acknowledged().expect("archive").position.seq() >= s.app.journal_head().await.expect("head").seq());
        s.app.replace_writer_for_test(replacement).await.expect("replace writer");
        let (status, answer) = tokio::time::timeout(Duration::from_secs(20), &mut answer).await.expect("answer");
        assert_eq!((status, answer["state"].as_str()), (200, Some("pending")));
        drop(recovered);
    })).await.expect("test completes");
}

async fn recovery_wait_fixture(survives: bool) -> (Parts, Writer, Record, Checkpoint) {
    let p = parts().await;
    let mut writer = custody_address_writer(&p).await;
    archive_all(&mut writer).await;
    let parent_before = writer.acknowledged().expect("archived parent");
    writer
        .request_address(A, "BTC/bitcoin-regtest")
        .expect("ask");
    writer
        .address(
            A,
            "BTC/bitcoin-regtest",
            "bcrt1qdepositaddressforaccountaaaaaaaaaa".to_owned(),
            now_micros(),
        )
        .await
        .expect("address");
    let address_record = writer
        .records()
        .await
        .expect("records")
        .last()
        .expect("record")
        .clone();
    if survives {
        archive_all(&mut writer).await;
    }
    let parent = if survives {
        writer.acknowledged().expect("archived address")
    } else {
        parent_before
    };
    writer
        .handle(Request::OpenAccount(B), now_micros(), None)
        .await
        .expect("second account");
    p.cut.cut();
    (p, writer, address_record, parent)
}

async fn recover_waiting_journal(
    s: &Server,
    parent: Checkpoint,
    archived: bool,
) -> (Writer, Checkpoint) {
    let admin = connect(&s.parts.journal_admin).await;
    admin
        .execute(
            "UPDATE lease SET expires_at = clock_timestamp() - interval '1 second' WHERE id = 1",
            &[],
        )
        .await
        .expect("expire lease");
    let tail = i64::try_from(parent.position.seq()).expect("sequence");
    admin
        .execute("DELETE FROM segment WHERE first > $1", &[&tail])
        .await
        .expect("orphan segments");
    admin
        .execute("DELETE FROM journal WHERE seq > $1", &[&tail])
        .await
        .expect("orphan records");
    s.parts.cut.mend();
    let mut db = JournalDb::connect(&s.parts.journal_url, "recovery", s.parts.lease)
        .await
        .expect("recovery lease");
    let generation = Generation::new(0x7a2c_4f3b_0c9e_5a8f_1b2c_3d4e_5f60_7182);
    let (_, recovery) = Chain::recover(
        generation,
        parent,
        RecordFormat::Two,
        Vec::new(),
        now_micros(),
        None,
    )
    .expect("recovery");
    db.append(&[recovery]).await.expect("append recovery");
    drop(db);
    admin
        .execute(
            "UPDATE lease SET expires_at = clock_timestamp() - interval '1 second' WHERE id = 1",
            &[],
        )
        .await
        .expect("expire recovery lease");
    let db = JournalDb::connect(&s.parts.journal_url, "replacement", s.parts.lease)
        .await
        .expect("replacement lease");
    let mut replacement = Writer::start(
        db,
        s.parts.store.clone(),
        G1,
        now_micros(),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("recovered writer");
    if archived {
        archive_all(&mut replacement).await;
    }
    let checkpoint = replacement.acknowledged().expect("acknowledged recovery");
    (replacement, checkpoint)
}

#[derive(Clone, Copy)]
enum Bind {
    Survives,
    Discarded,
    Fresh,
}

struct RecoveryWait {
    primary: bool,
    archived: bool,
    bind: Bind,
}

impl RecoveryWait {
    const fn ordinary(primary: bool, survives: bool) -> Self {
        Self {
            primary,
            archived: true,
            bind: if survives {
                Bind::Survives
            } else {
                Bind::Discarded
            },
        }
    }
}

async fn recovered_writer(
    s: &Server,
    parent: Checkpoint,
    waiting_head: Position,
    archived: bool,
    bind: Bind,
) -> (Writer, Checkpoint) {
    let (mut replacement, checkpoint) = recover_waiting_journal(s, parent, archived).await;
    assert_eq!(
        replacement
            .deposit_address(A, "BTC/bitcoin-regtest")
            .is_some(),
        matches!(bind, Bind::Survives)
    );
    if matches!(bind, Bind::Survives) {
        assert!(checkpoint.position.seq() <= waiting_head.seq());
    } else {
        assert!(
            checkpoint.position.seq() < waiting_head.seq(),
            "the recovered chain is shorter than the wait's head"
        );
    }
    if matches!(bind, Bind::Fresh) {
        write_fresh_binding(&mut replacement, checkpoint).await;
    }
    (replacement, checkpoint)
}

async fn write_fresh_binding(replacement: &mut Writer, checkpoint: Checkpoint) {
    replacement
        .request_address(A, "BTC/bitcoin-regtest")
        .expect("fresh ask");
    let position = replacement
        .address(
            A,
            "BTC/bitcoin-regtest",
            "bcrt1qfreshaddressforaccountaaaaaaaaaaaa".to_owned(),
            now_micros(),
        )
        .await
        .expect("fresh address");
    assert!(
        checkpoint.position.seq() < position.seq(),
        "the fresh binding is outside the acknowledged checkpoint"
    );
    assert_eq!(
        replacement
            .deposit_address(A, "BTC/bitcoin-regtest")
            .map(|(address, _)| address)
            .as_deref(),
        Some("bcrt1qfreshaddressforaccountaaaaaaaaaaaa")
    );
}

async fn recovery_wait_binding_case(wait: RecoveryWait) {
    let RecoveryWait {
        primary,
        archived,
        bind,
    } = wait;
    let survives = matches!(bind, Bind::Survives);
    let fresh = matches!(bind, Bind::Fresh);
    let mut standby_parts = parts().await;
    standby_parts.lease = Duration::from_secs(30);
    let standby = custody_address_writer(&standby_parts).await;
    let (p, writer, address_record, parent) = recovery_wait_fixture(survives).await;
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = Box::pin(serve_writer(p, Arc::clone(&clock), config(), writer)).await;
    if primary {
        s.app.configure_primary().await.expect("primary");
    } else {
        s.app
            .configure_backup("backup".to_owned())
            .await
            .expect("backup");
        assert!(
            s.app
                .verified_run(fbx_api::BackupPosition {
                    bucket: "backup".to_owned(),
                    checkpoint: Checkpoint::new(
                        address_record.position,
                        address_record.hash().expect("hash")
                    ),
                    verified_at: clock.now()
                })
                .await
                .expect("checkpoint")
        );
    }
    s.app.set_answer_wait_for_test(Duration::from_secs(30));
    let key = s.key(A, Scope::Read, &[]).await;
    let answer = s.signed(
        &key,
        1,
        "GET",
        "/v1/deposit-address?asset=BTC&network=bitcoin-regtest",
        &Value::Null,
    );
    tokio::pin!(answer);
    let waiting = async {
        loop {
            if s.app.pending_deposit_answers().await.expect("pending") > 0 {
                break;
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "polls every 10 ms until a deposit answer waits on the archive"
            )]
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::select! { result = &mut answer => panic!("answer escaped archive wait: {result:?}"), () = waiting => {} }
    let waiting_head = s.app.journal_head().await.expect("head");
    s.app.pause_replies_for_test(true).await.expect("pause");
    s.app
        .replace_writer_for_test(standby)
        .await
        .expect("release old writer");
    let (replacement, checkpoint) =
        recovered_writer(&s, parent, waiting_head, archived, bind).await;
    s.app
        .replace_writer_for_test(replacement)
        .await
        .expect("install recovered writer");
    if !primary {
        assert!(
            s.app
                .verified_run(fbx_api::BackupPosition {
                    bucket: "backup".to_owned(),
                    checkpoint,
                    verified_at: clock.now()
                })
                .await
                .expect("recovery checkpoint")
        );
    }
    s.app.pause_replies_for_test(false).await.expect("release");
    let (status, body) = tokio::time::timeout(Duration::from_secs(20), &mut answer)
        .await
        .expect("answer");
    let ready = survives && archived;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["state"], if ready { "ready" } else { "pending" });
    if ready {
        assert_eq!(body["address"], "bcrt1qdepositaddressforaccountaaaaaaaaaa");
    }
    if fresh {
        assert!(
            body.get("address").is_none(),
            "an unacknowledged binding is not shown: {body}"
        );
    }
    drop(standby_parts);
}

#[tokio::test]
async fn primary_waiting_address_discarded_by_same_journal_recovery_is_pending() {
    Box::pin(tokio::time::timeout(
        Duration::from_mins(1),
        recovery_wait_binding_case(RecoveryWait::ordinary(true, false)),
    ))
    .await
    .expect("test completes");
}

#[tokio::test]
async fn verifier_waiting_address_discarded_by_same_journal_recovery_is_pending() {
    Box::pin(tokio::time::timeout(
        Duration::from_mins(1),
        recovery_wait_binding_case(RecoveryWait::ordinary(false, false)),
    ))
    .await
    .expect("test completes");
}

#[tokio::test]
async fn primary_waiting_address_surviving_same_journal_recovery_is_ready() {
    Box::pin(tokio::time::timeout(
        Duration::from_mins(1),
        recovery_wait_binding_case(RecoveryWait::ordinary(true, true)),
    ))
    .await
    .expect("test completes");
}

#[tokio::test]
async fn verifier_waiting_address_surviving_same_journal_recovery_is_ready() {
    Box::pin(tokio::time::timeout(
        Duration::from_mins(1),
        recovery_wait_binding_case(RecoveryWait::ordinary(false, true)),
    ))
    .await
    .expect("test completes");
}

#[tokio::test]
async fn primary_waiting_address_with_a_fresh_binding_after_same_journal_recovery_is_pending() {
    Box::pin(tokio::time::timeout(
        Duration::from_mins(1),
        recovery_wait_binding_case(RecoveryWait {
            primary: true,
            archived: true,
            bind: Bind::Fresh,
        }),
    ))
    .await
    .expect("test completes");
}

#[tokio::test]
async fn primary_waiting_address_with_an_unarchived_same_journal_recovery_is_pending() {
    Box::pin(tokio::time::timeout(
        Duration::from_mins(1),
        recovery_wait_binding_case(RecoveryWait {
            primary: true,
            archived: false,
            bind: Bind::Survives,
        }),
    ))
    .await
    .expect("test completes");
}

async fn funded_withdrawal_server() -> Server {
    funded_withdrawal_fixture(
        false,
        false,
        false,
        Arc::new(SystemClock::with_health(HEALTHY)),
    )
    .await
    .0
}

async fn reconcile_withdrawal(writer: &mut Writer, rail: &str, shortage: bool) {
    let cut = writer.cut(fbx_journal::Asset::Btc).expect("cut");
    let owed = if shortage {
        cut.owed.checked_sub(1).expect("shortage")
    } else {
        cut.owed
    };
    let holdings = u128::try_from(owed).expect("holdings");
    writer
        .reconcile(
            fbx_journal::Asset::Btc,
            cut.at,
            fbx_server::ChainReading {
                heights: vec![fbx_journal::RailHeight {
                    rail: rail.to_owned(),
                    block: fbx_journal::Block {
                        hash: [4; 32],
                        height: 2,
                    },
                }],
                holdings,
                final_unjournaled_in: Vec::new(),
                final_unjournaled_out: Vec::new(),
                foreign: Vec::new(),
            },
            now_micros(),
        )
        .await
        .expect("reconcile shortage");
}

async fn funded_withdrawal_server_with_freeze(
    frozen: bool,
    paused: bool,
) -> (Server, Option<u64>, Arc<ManualClock>) {
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let (server, first) =
        funded_withdrawal_fixture(frozen, paused, false, Arc::clone(&clock)).await;
    (server, first, clock)
}

async fn funded_withdrawal_fixture<C: Clock + Send + Sync + 'static>(
    frozen: bool,
    paused: bool,
    clear_shortage: bool,
    clock: Arc<C>,
) -> (Server, Option<u64>) {
    funded_withdrawal_fixture_with_rate(frozen, paused, clear_shortage, clock, 30).await
}

async fn fund_account_b(writer: &mut Writer, rail: &str) {
    writer
        .handle(Request::OpenAccount(B), now_micros(), None)
        .await
        .expect("account B");
    let address = "bcrt1qdepositaddressforaccountbbbbbbbbbb";
    writer.request_address(B, rail).expect("ask B");
    writer
        .address(B, rail, address.to_owned(), now_micros())
        .await
        .expect("address B");
    let identity = fbx_journal::Identity {
        amount: 100_000_000_u128.into(),
        k: 0,
        network: "bitcoin-regtest".to_owned(),
        to: address.to_owned(),
        token: None,
        txid: [9; 32],
    };
    writer
        .credit(
            rail,
            identity,
            fbx_journal::Block {
                hash: [2; 32],
                height: 1,
            },
            now_micros(),
        )
        .await
        .expect("credit B");
}

async fn funded_withdrawal_fixture_with_rate<C: Clock + Send + Sync + 'static>(
    frozen: bool,
    paused: bool,
    clear_shortage: bool,
    clock: Arc<C>,
    rate: u32,
) -> (Server, Option<u64>) {
    let p = parts().await;
    let mut writer = custody_writer_with_extra_rails(&p, true).await;
    let rail = "BTC/bitcoin-regtest";
    let address = "bcrt1qdepositaddressforaccountaaaaaaaaaa";
    writer.request_address(A, rail).expect("ask");
    writer
        .address(A, rail, address.to_owned(), now_micros())
        .await
        .expect("address");
    let identity = fbx_journal::Identity {
        amount: 100_000_000_u128.into(),
        k: 0,
        network: "bitcoin-regtest".to_owned(),
        to: address.to_owned(),
        token: None,
        txid: [1; 32],
    };
    writer
        .credit(
            rail,
            identity.clone(),
            fbx_journal::Block {
                hash: [2; 32],
                height: 1,
            },
            now_micros(),
        )
        .await
        .expect("credit");
    fund_account_b(&mut writer, rail).await;
    let first = if frozen || paused {
        let first = writer
            .request_withdrawal(
                A,
                rail,
                "bcrt1qqypqxpq9qcrsszg2pvxq6rs0zqg3yyc5phstwt".to_owned(),
                100_000,
                1,
                now_micros(),
            )
            .await
            .expect("first withdrawal");
        if frozen {
            writer
                .removed(identity, 1, now_micros())
                .await
                .expect("remove credit into debt");
        }
        Some(first.seq())
    } else {
        None
    };
    if paused && frozen {
        let second = fbx_journal::Identity {
            amount: 50_000_u128.into(),
            k: 0,
            network: "bitcoin-regtest".to_owned(),
            to: address.to_owned(),
            token: None,
            txid: [3; 32],
        };
        writer
            .credit(
                rail,
                second,
                fbx_journal::Block {
                    hash: [4; 32],
                    height: 2,
                },
                now_micros(),
            )
            .await
            .expect("partly repay debt");
    }
    if paused {
        reconcile_withdrawal(&mut writer, rail, true).await;
        if clear_shortage {
            reconcile_withdrawal(&mut writer, rail, false).await;
        }
    }
    archive_all(&mut writer).await;
    let mut cfg = config();
    cfg.withdrawal_burst = rate;
    cfg.withdrawal_per_minute = rate;
    let server = Box::pin(serve_writer(p, clock, cfg, writer)).await;
    (server, first)
}

fn withdrawal(amount: &str) -> Value {
    json!({"client_id": 1, "asset": "BTC", "network": "bitcoin-regtest", "to": "bcrt1qqypqxpq9qcrsszg2pvxq6rs0zqg3yyc5phstwt", "amount": amount})
}

#[tokio::test]
async fn withdrawal_request_route_refusals_leave_the_journal_unchanged() {
    let s = funded_withdrawal_server().await;
    let key = s.withdraw_key(A, &["127.0.0.1/32"]).await;
    let mut cases = Vec::new();
    let mut rail = withdrawal("0.001");
    rail["network"] = json!("unknown");
    cases.push(("unknown rail", rail, "rail"));
    let mut gas = withdrawal("0.001");
    gas["asset"] = json!("ETH");
    gas["network"] = json!("ethereum-anvil");
    cases.push(("gas rail", gas, "rail"));
    let mut address = withdrawal("0.001");
    address["to"] = json!("bcrt1qqypqxpq9qcrsszg2pvxq6rs0zqg3yyc5phstwu");
    cases.push(("bad checksum", address, "address"));
    let mut mainnet = withdrawal("0.001");
    mainnet["to"] = json!("bc1qqyqszqgpqyqszqgpqyqszqgpqyqszqgpyfl4f3");
    cases.push(("mainnet address on regtest", mainnet, "address"));
    for (name, network, to) in [
        (
            "wrong EIP-55 checksum",
            "ethereum-anvil",
            "0x5FbDB2315678afecb367f032d93F642f64180Aa3",
        ),
        (
            "zero address",
            "ethereum-anvil",
            "0x0000000000000000000000000000000000000000",
        ),
        (
            "wrong Tron version",
            "tron-nile",
            "TZJozAg1ruapycCicgz31GxvYJ1G1qELV7",
        ),
    ] {
        let mut body = withdrawal("1");
        body["asset"] = json!("USDT");
        body["network"] = json!(network);
        body["to"] = json!(to);
        cases.push((name, body, "address"));
    }
    cases.push(("invalid amount", withdrawal("0.000000001"), "amount"));
    cases.push(("below minimum", withdrawal("0.00001"), "amount"));
    let mut client = withdrawal("0.001");
    client["client_id"] = json!(0);
    cases.push(("client id out of range", client, "client_id"));
    let mut rail_amount = withdrawal("bad");
    rail_amount["network"] = json!("unknown");
    cases.push(("rail before amount", rail_amount, "rail"));
    let mut address_amount = withdrawal("bad");
    address_amount["to"] = json!("bad");
    cases.push(("address before amount", address_amount, "address"));
    let mut amount_client = withdrawal("bad");
    amount_client["client_id"] = json!(0);
    cases.push(("amount before client id", amount_client, "amount"));
    for (name, body, code) in cases {
        let before = requested(&s).await;
        let (status, answer) = s.call(&key, "POST", "/v1/withdrawals", body).await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (400, Some(code)),
            "{name}: {answer}"
        );
        assert_eq!(requested(&s).await, before, "{name}");
    }
    let before = requested(&s).await;
    let (status, answer) = s
        .call(&key, "POST", "/v1/withdrawals", withdrawal("2"))
        .await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (409, Some("insufficient")),
        "insufficient: {answer}"
    );
    assert_eq!(requested(&s).await, before, "insufficient");
}

#[tokio::test]
async fn a_tron_test_rail_still_validates_its_withdrawal_address() {
    let s = funded_withdrawal_server().await;
    let key = s.withdraw_key(A, &["127.0.0.1/32"]).await;
    for (name, to, code) in [
        (
            "a Tron address passes to the amount",
            "TR7NHqjeKQxGTCi8q8ZY4pL8otSzgjLj6t",
            "amount",
        ),
        (
            "a wrong Tron version",
            "TZJozAg1ruapycCicgz31GxvYJ1G1qELV7",
            "address",
        ),
        (
            "a wrong Tron checksum",
            "TR7NHqjeKQxGTCi8q8ZY4pL8otSzgjLj6u",
            "address",
        ),
        (
            "an Ethereum address on Tron",
            "0x5FbDB2315678afecb367f032d93F642f64180aa3",
            "address",
        ),
    ] {
        let mut body = withdrawal("bad");
        body["asset"] = json!("USDT");
        body["network"] = json!("tron-nile");
        body["to"] = json!(to);
        let before = requested(&s).await;
        let (status, answer) = s.call(&key, "POST", "/v1/withdrawals", body).await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (400, Some(code)),
            "{name}: {answer}"
        );
        assert_eq!(requested(&s).await, before, "{name}");
    }
}

#[tokio::test]
async fn withdrawal_repeat_and_limit_refusal_after_daily_limit_is_spent() {
    let (s, _, clock) = funded_withdrawal_server_with_freeze(false, false).await;
    let key = s.withdraw_key(A, &["127.0.0.1/32"]).await;
    let first_body = withdrawal("0.05");
    let (status, first) = ticking(
        &clock,
        s.call(&key, "POST", "/v1/withdrawals", first_body.clone()),
    )
    .await;
    assert_eq!(status, 201, "{first}");
    let before = requested(&s).await;
    let (status, repeat) = s.call(&key, "POST", "/v1/withdrawals", first_body).await;
    assert_eq!((status, &repeat["id"]), (200, &first["id"]));
    assert_eq!(requested(&s).await, before);
    let mut next = withdrawal("0.001");
    next["client_id"] = json!(2);
    let (status, answer) = s.call(&key, "POST", "/v1/withdrawals", next).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (409, Some("limit")),
        "{answer}"
    );
    assert_eq!(requested(&s).await, before);
    let earlier = clock
        .now()
        .get()
        .checked_sub(86_400_000_000)
        .expect("previous day");
    clock.set_now(UtcMicros::new(earlier));
    let mut past = withdrawal("0.001");
    past["client_id"] = json!(3);
    let (status, answer) = s.call(&key, "POST", "/v1/withdrawals", past).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (503, Some("clock")),
        "{answer}"
    );
    assert_eq!(requested(&s).await, before);
}

#[tokio::test]
async fn withdrawal_clock_precedes_a_spent_earlier_day_limit() {
    let (s, _, clock) = funded_withdrawal_server_with_freeze(false, false).await;
    let a = s.withdraw_key(A, &["127.0.0.1/32"]).await;
    let b = s.withdraw_key(B, &["127.0.0.1/32"]).await;
    let day_d = clock.now().get();
    let earlier = day_d.checked_sub(86_400_000_000).expect("previous day");
    clock.set_now(UtcMicros::new(earlier));
    let (status, first) = ticking(
        &clock,
        s.call(&a, "POST", "/v1/withdrawals", withdrawal("0.05")),
    )
    .await;
    assert_eq!(status, 201, "{first}");
    clock.set_now(UtcMicros::new(day_d));
    let (status, second) = ticking(
        &clock,
        s.call(&b, "POST", "/v1/withdrawals", withdrawal("0.001")),
    )
    .await;
    assert_eq!(status, 201, "{second}");
    let before = requested(&s).await;
    clock.set_now(UtcMicros::new(earlier));
    let mut body = withdrawal("0.0001");
    body["client_id"] = json!(2);
    let (status, answer) = s.call(&a, "POST", "/v1/withdrawals", body).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (503, Some("clock")),
        "{answer}"
    );
    assert_eq!(requested(&s).await, before);
}

#[tokio::test]
async fn withdrawal_rate_limit_is_shared_by_routes_and_isolated_by_account() {
    let (s, _) = funded_withdrawal_fixture_with_rate(
        false,
        false,
        false,
        Arc::new(SystemClock::with_health(HEALTHY)),
        1,
    )
    .await;
    let a = s.withdraw_key(A, &["127.0.0.1/32"]).await;
    let b = s.withdraw_key(B, &["127.0.0.1/32"]).await;
    let (status, first) = s
        .call(&a, "POST", "/v1/withdrawals", withdrawal("0.001"))
        .await;
    assert_eq!(status, 201, "{first}");
    let (status, answer) = s
        .call(&a, "POST", "/v1/withdrawals", withdrawal("0.001"))
        .await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (429, Some("rate")),
        "{answer}"
    );
    let target = format!("/v1/withdrawals/{}", first["id"]);
    let (status, answer) = s.call(&a, "DELETE", &target, Value::Null).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (429, Some("rate")),
        "{answer}"
    );
    let (status, answer) = s
        .call(&b, "POST", "/v1/withdrawals", withdrawal("0.001"))
        .await;
    assert_eq!(status, 201, "{answer}");
}

#[tokio::test]
async fn the_withdrawal_limit_refills_on_the_service_clock() {
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let (s, _) =
        funded_withdrawal_fixture_with_rate(false, false, false, Arc::clone(&clock), 1).await;
    let key = s.withdraw_key(A, &["127.0.0.1/32"]).await;
    let body = |client_id: u64| {
        let mut b = withdrawal("0.01");
        b["client_id"] = json!(client_id);
        b
    };
    let (status, first) = ticking(&clock, s.call(&key, "POST", "/v1/withdrawals", body(1))).await;
    assert_eq!(status, 201, "{first}");
    let before = requested(&s).await;
    let (status, answer) = s.call(&key, "POST", "/v1/withdrawals", body(2)).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (429, Some("rate")),
        "on a still service clock the burst of one is spent: {answer}"
    );
    assert_eq!(requested(&s).await, before);
    clock.advance(fbx_budget::WITHDRAWAL_WINDOW);
    s.app
        .journal_head()
        .await
        .expect("the loop takes a turn on the moved clock and beats");
    let (status, third) = ticking(&clock, s.call(&key, "POST", "/v1/withdrawals", body(3))).await;
    assert_eq!(
        status, 201,
        "a minute on the service clock refills the limit: {third}"
    );
}

#[tokio::test]
async fn withdrawal_paused_asset_preserves_repeat_and_conflict_order() {
    let (s, first, _) = funded_withdrawal_server_with_freeze(false, true).await;
    let key = s.withdraw_key(A, &["127.0.0.1/32"]).await;
    let before = s.app.journal_head().await.expect("head");
    let (status, repeat) = s
        .call(&key, "POST", "/v1/withdrawals", withdrawal("0.001"))
        .await;
    assert_eq!((status, repeat["id"].as_u64()), (200, first), "{repeat}");
    assert_eq!(s.app.journal_head().await.expect("head"), before);
    let (status, conflict) = s
        .call(&key, "POST", "/v1/withdrawals", withdrawal("0.002"))
        .await;
    assert_eq!(
        (status, conflict["code"].as_str()),
        (409, Some("client_id")),
        "{conflict}"
    );
    assert_eq!(s.app.journal_head().await.expect("head"), before);
    let mut body = withdrawal("0.001");
    body["client_id"] = json!(2);
    let (status, answer) = s.call(&key, "POST", "/v1/withdrawals", body).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (503, Some("paused")),
        "{answer}"
    );
    assert_eq!(s.app.journal_head().await.expect("head"), before);
}

#[tokio::test]
async fn withdrawal_request_is_taken_after_reconciled_shortage_clears() {
    let (s, _) = funded_withdrawal_fixture(
        false,
        true,
        true,
        Arc::new(SystemClock::with_health(HEALTHY)),
    )
    .await;
    let key = s.withdraw_key(A, &["127.0.0.1/32"]).await;
    let mut body = withdrawal("0.001");
    body["client_id"] = json!(2);
    let (status, answer) = s.call(&key, "POST", "/v1/withdrawals", body).await;
    assert_eq!(status, 201, "{answer}");
}

#[tokio::test]
async fn withdrawal_paused_precedes_frozen() {
    let (s, _, _) = funded_withdrawal_server_with_freeze(true, true).await;
    let key = s.withdraw_key(A, &["127.0.0.1/32"]).await;
    let before = s.app.journal_head().await.expect("head");
    let mut body = withdrawal("0.001");
    body["client_id"] = json!(2);
    let (status, answer) = s.call(&key, "POST", "/v1/withdrawals", body).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (503, Some("paused")),
        "{answer}"
    );
    assert_eq!(s.app.journal_head().await.expect("head"), before);
}

#[tokio::test]
async fn withdrawal_frozen_account_preserves_repeat_and_conflict_order() {
    let (s, first, _) = funded_withdrawal_server_with_freeze(true, false).await;
    let key = s.withdraw_key(A, &["127.0.0.1/32"]).await;
    let before = s.app.journal_head().await.expect("head");
    let (status, repeat) = s
        .call(&key, "POST", "/v1/withdrawals", withdrawal("0.001"))
        .await;
    assert_eq!((status, repeat["id"].as_u64()), (200, first), "{repeat}");
    assert_eq!(s.app.journal_head().await.expect("head"), before);
    let (status, conflict) = s
        .call(&key, "POST", "/v1/withdrawals", withdrawal("0.002"))
        .await;
    assert_eq!(
        (status, conflict["code"].as_str()),
        (409, Some("client_id")),
        "{conflict}"
    );
    assert_eq!(s.app.journal_head().await.expect("head"), before);
    let mut body = withdrawal("2");
    body["client_id"] = json!(2);
    let (status, answer) = s.call(&key, "POST", "/v1/withdrawals", body).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (403, Some("frozen")),
        "{answer}"
    );
    assert_eq!(s.app.journal_head().await.expect("head"), before);
}

#[tokio::test]
async fn withdrawal_repeat_returns_the_same_id_and_conflict_writes_nothing() {
    let s = funded_withdrawal_server().await;
    let key = s.withdraw_key(A, &["127.0.0.1/32"]).await;
    let read = s.key(A, Scope::Read, &[]).await;
    let (status, first) = s
        .call(&key, "POST", "/v1/withdrawals", withdrawal("0.001"))
        .await;
    assert_eq!(status, 201, "{first}");
    let before = requested(&s).await;
    let (status, repeat) = s
        .call(&key, "POST", "/v1/withdrawals", withdrawal("0.001"))
        .await;
    assert_eq!((status, &repeat["id"]), (200, &first["id"]));
    let (status, conflict) = s
        .call(&key, "POST", "/v1/withdrawals", withdrawal("0.002"))
        .await;
    assert_eq!(
        (status, conflict["code"].as_str()),
        (409, Some("client_id"))
    );
    let mut other_to = withdrawal("0.001");
    other_to["to"] = json!("mipcBbFg9gMiCh81Kj8tqqdgoZub1ZJRfn");
    let (status, conflict) = s.call(&key, "POST", "/v1/withdrawals", other_to).await;
    assert_eq!(
        (status, conflict["code"].as_str()),
        (409, Some("client_id")),
        "{conflict}"
    );
    let mut other_rail = withdrawal("0.001");
    other_rail["asset"] = json!("USDT");
    other_rail["network"] = json!("ethereum-anvil");
    other_rail["to"] = json!("0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC");
    other_rail["amount"] = json!("1");
    let (status, conflict) = s.call(&key, "POST", "/v1/withdrawals", other_rail).await;
    assert_eq!(
        (status, conflict["code"].as_str()),
        (409, Some("client_id")),
        "{conflict}"
    );

    assert_eq!(requested(&s).await, before);
    let (status, balance) = s.call(&read, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 200, "{balance}");
    assert_eq!(balance["btc_held"], "0.001");
}

#[tokio::test]
async fn withdrawal_expect_account_refuses_another_account_and_takes_its_own() {
    let s = funded_withdrawal_server().await;
    let key = s.withdraw_key(A, &["127.0.0.1/32"]).await;
    let read = s.key(A, Scope::Read, &[]).await;
    let before = requested(&s).await;
    let mut body = withdrawal("0.001");
    body["expect_account"] = json!(format!("{:032x}", B.get()));
    let (status, refused) = s.call(&key, "POST", "/v1/withdrawals", body).await;
    assert_eq!(
        (status, refused["code"].as_str()),
        (409, Some("account")),
        "{refused}"
    );
    assert_eq!(requested(&s).await, before);
    let (status, balance) = s.call(&read, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 200, "{balance}");
    assert_eq!(balance["btc_held"], "0");
    let (status, list) = s.call(&read, "GET", "/v1/withdrawals", Value::Null).await;
    assert_eq!(status, 200, "{list}");
    assert_eq!(list["withdrawals"], json!([]));
    for bad in [
        json!("1"),
        json!(1),
        json!("0000000000000000000000000000000A"),
    ] {
        let mut body = withdrawal("0.001");
        body["expect_account"] = bad.clone();
        let (status, refused) = s.call(&key, "POST", "/v1/withdrawals", body).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (400, Some("expect_account")),
            "{bad}: {refused}"
        );
    }
    assert_eq!(requested(&s).await, before);
    let mut body = withdrawal("0.001");
    body["expect_account"] = json!(format!("{:032x}", A.get()));
    let (status, created) = s.call(&key, "POST", "/v1/withdrawals", body).await;
    assert_eq!(status, 201, "{created}");
    let target = format!("/v1/withdrawals/{}", created["id"]);
    let (status, cancelled) = s
        .call(
            &key,
            "DELETE",
            &target,
            json!({"expect_account": format!("{:032x}", A.get())}),
        )
        .await;
    assert_eq!(status, 200, "{cancelled}");
}

#[tokio::test]
async fn withdrawal_cancel_with_another_expect_account_is_refused_and_keeps_it_requested() {
    let s = funded_withdrawal_server().await;
    let key = s.withdraw_key(A, &["127.0.0.1/32"]).await;
    let read = s.key(A, Scope::Read, &[]).await;
    let (status, created) = s
        .call(&key, "POST", "/v1/withdrawals", withdrawal("0.001"))
        .await;
    assert_eq!(status, 201, "{created}");
    let target = format!("/v1/withdrawals/{}", created["id"]);
    let before = requested(&s).await;
    let (status, refused) = s
        .call(
            &key,
            "DELETE",
            &target,
            json!({"expect_account": format!("{:032x}", B.get())}),
        )
        .await;
    assert_eq!(
        (status, refused["code"].as_str()),
        (409, Some("account")),
        "{refused}"
    );
    assert_eq!(requested(&s).await, before);
    let (status, list) = s.call(&read, "GET", "/v1/withdrawals", Value::Null).await;
    assert_eq!(status, 200, "{list}");
    assert_eq!(list["withdrawals"][0]["state"], "requested", "{list}");
    let (status, cancelled) = s.call(&key, "DELETE", &target, Value::Null).await;
    assert_eq!(status, 200, "{cancelled}");
}

#[tokio::test]
async fn withdrawals_history_names_the_account_it_lists() {
    let s = funded_withdrawal_server().await;
    let read = s.key(A, Scope::Read, &[]).await;
    let (status, list) = s.call(&read, "GET", "/v1/withdrawals", Value::Null).await;
    assert_eq!(status, 200, "{list}");
    assert_eq!(
        list["account"],
        json!(format!("{:032x}", A.get())),
        "{list}"
    );
}

#[tokio::test]
async fn withdrawal_answer_waits_until_the_balance_is_archived() {
    let s = funded_withdrawal_server().await;
    let key = s.withdraw_key(A, &["127.0.0.1/32"]).await;
    let db = connect(&s.parts.journal_admin).await;
    wait_for_startup_archive(&s).await;
    s.parts.cut.hold(true);
    let answer = s.call(&key, "POST", "/v1/withdrawals", withdrawal("0.001"));
    tokio::pin!(answer);
    loop {
        #[expect(
            clippy::disallowed_methods,
            reason = "one tick between checks that the withdrawal answer still waits for the archive"
        )]
        let tick = tokio::time::sleep(fbx_budget::TICK);
        tokio::select! {
            result = &mut answer => panic!("answer escaped archive wait: {result:?}"),
            () = tick => {}
        }
        let count: i64 = db
            .query_one(
                "SELECT count(*) FROM journal WHERE kind = 'withdrawal_requested'",
                &[],
            )
            .await
            .expect("count")
            .get(0);
        if count == 1 {
            break;
        }
    }
    s.parts.cut.hold(false);
    let (status, body) = answer.await;
    assert_eq!(status, 201, "{body}");
    let id = body["id"].as_u64().expect("withdrawal id");
    let balance_seq = id.checked_add(1).expect("balance sequence");
    assert_eq!(body["watermark"]["seq"].as_u64(), Some(balance_seq));
    let kind: String = db
        .query_one(
            "SELECT kind FROM journal WHERE seq = $1",
            &[&i64::try_from(balance_seq).expect("sequence")],
        )
        .await
        .expect("balance record")
        .get(0);
    assert_eq!(kind, "balance");
}

#[tokio::test]
async fn withdrawal_cancel_answer_waits_until_the_balance_is_archived() {
    let s = funded_withdrawal_server().await;
    let key = s.withdraw_key(A, &["127.0.0.1/32"]).await;
    let (status, created) = s
        .call(&key, "POST", "/v1/withdrawals", withdrawal("0.001"))
        .await;
    assert_eq!(status, 201, "{created}");
    let target = format!("/v1/withdrawals/{}", created["id"]);
    let db = connect(&s.parts.journal_admin).await;
    wait_for_startup_archive(&s).await;
    s.parts.cut.hold(true);
    let answer = s.call(&key, "DELETE", &target, Value::Null);
    tokio::pin!(answer);
    loop {
        #[expect(
            clippy::disallowed_methods,
            reason = "one tick between checks that the cancel answer still waits for the archive"
        )]
        let tick = tokio::time::sleep(fbx_budget::TICK);
        tokio::select! {
            result = &mut answer => panic!("answer escaped archive wait: {result:?}"),
            () = tick => {}
        }
        let count: i64 = db
            .query_one(
                "SELECT count(*) FROM journal WHERE kind = 'withdrawal_cancelled'",
                &[],
            )
            .await
            .expect("count")
            .get(0);
        if count == 1 {
            break;
        }
    }
    s.parts.cut.hold(false);
    let (status, body) = answer.await;
    assert_eq!(status, 200, "{body}");
    let cancelled: i64 = db
        .query_one(
            "SELECT max(seq) FROM journal WHERE kind = 'withdrawal_cancelled'",
            &[],
        )
        .await
        .expect("cancelled")
        .get(0);
    let balance_seq = u64::try_from(cancelled)
        .expect("sequence")
        .checked_add(1)
        .expect("balance sequence");
    assert_eq!(body["watermark"]["seq"].as_u64(), Some(balance_seq));
    let kind: String = db
        .query_one(
            "SELECT kind FROM journal WHERE seq = $1",
            &[&i64::try_from(balance_seq).expect("sequence")],
        )
        .await
        .expect("balance record")
        .get(0);
    assert_eq!(kind, "balance");
}

#[tokio::test]
async fn concurrent_withdrawals_with_conflicting_terms_create_one_record() {
    let s = funded_withdrawal_server().await;
    let first = s.withdraw_key(A, &["127.0.0.1/32"]).await;
    let second = s.withdraw_key(A, &["127.0.0.1/32"]).await;
    let (a, b) = tokio::join!(
        s.call(&first, "POST", "/v1/withdrawals", withdrawal("0.001")),
        s.call(&second, "POST", "/v1/withdrawals", withdrawal("0.002")),
    );
    let mut statuses = [a.0, b.0];
    statuses.sort_unstable();
    assert_eq!(statuses, [201, 409]);
    let conflict = if a.0 == 409 { a.1 } else { b.1 };
    assert_eq!(conflict["code"], "client_id");
    let count: i64 = connect(&s.parts.journal_admin)
        .await
        .query_one(
            "SELECT count(*) FROM journal WHERE kind = 'withdrawal_requested'",
            &[],
        )
        .await
        .expect("count")
        .get(0);
    assert_eq!(count, 1);
}

#[tokio::test]
async fn withdrawal_cancel_is_private_and_returns_the_hold() {
    let s = funded_withdrawal_server().await;
    s.app.open_account(B).await.expect("account");
    let owner = s.withdraw_key(A, &["127.0.0.1/32"]).await;
    let other = s.withdraw_key(B, &["127.0.0.1/32"]).await;
    let (status, created) = s
        .call(&owner, "POST", "/v1/withdrawals", withdrawal("0.001"))
        .await;
    assert_eq!(status, 201, "{created}");
    let target = format!("/v1/withdrawals/{}", created["id"]);
    let (status, denied) = s.call(&other, "DELETE", &target, Value::Null).await;
    assert_eq!((status, denied["code"].as_str()), (404, Some("withdrawal")));
    let (status, list) = s.call(&owner, "GET", "/v1/withdrawals", Value::Null).await;
    assert_eq!(status, 200, "{list}");
    assert_eq!(list["withdrawals"][0]["state"], "requested");
    let (status, cancelled) = s.call(&owner, "DELETE", &target, Value::Null).await;
    assert_eq!(
        (status, &cancelled["id"], cancelled["state"].as_str()),
        (200, &created["id"], Some("cancelled"))
    );
    let (status, repeat) = s.call(&owner, "DELETE", &target, Value::Null).await;
    assert_eq!(status, 200, "{repeat}");
    let (status, balance) = s.call(&owner, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 200, "{balance}");
    assert_eq!(balance["btc_held"], "0");
    assert_eq!(balance["btc_available"], "100000000");
}

#[tokio::test]
async fn withdrawal_list_pages_in_descending_order() {
    let s = funded_withdrawal_server().await;
    let key = s.withdraw_key(A, &["127.0.0.1/32"]).await;
    let (_, first) = s
        .call(&key, "POST", "/v1/withdrawals", withdrawal("0.001"))
        .await;
    let mut next = withdrawal("0.002");
    next["client_id"] = json!(2);
    let (_, second) = s.call(&key, "POST", "/v1/withdrawals", next).await;
    let (status, page) = s
        .call(&key, "GET", "/v1/withdrawals?limit=1", Value::Null)
        .await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["withdrawals"][0]["id"], second["id"]);
    assert_eq!(page["next"], second["id"]);
    let path = format!("/v1/withdrawals?limit=1&before={}", page["next"]);
    let (_, page) = s.call(&key, "GET", &path, Value::Null).await;
    assert_eq!(page["withdrawals"][0]["id"], first["id"]);
    assert!(page["next"].is_null());
}

#[tokio::test]
async fn custody_routes_apply_session_assurance_and_csrf() {
    let sessions: Sessions = Arc::default();
    for (cookie, level) in [("aal1", "aal1"), ("aal2", "aal2")] {
        sessions.lock().expect("sessions").insert(
            format!("ory_kratos_session={cookie}"),
            kratos_session(cookie, IDENTITY_X, level, true, true),
        );
    }
    let kratos = kratos_whoami(Arc::clone(&sessions)).await;
    let p = parts().await;
    let writer = custody_address_writer(&p).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        session_config(&kratos, None),
        writer,
    ))
    .await;
    for (method, target) in [
        (
            "GET",
            "/v1/deposit-address?asset=BTC&network=bitcoin-regtest",
        ),
        ("GET", "/v1/deposits"),
        ("GET", "/v1/withdrawals"),
        ("POST", "/v1/withdrawals"),
        ("DELETE", "/v1/withdrawals/1"),
    ] {
        let (status, v, _) = s
            .with_cookie("ory_kratos_session=aal1", method, target, &[], &Value::Null)
            .await;
        assert_eq!(
            (status, v["code"].as_str()),
            (403, Some("aal")),
            "{target}: {v}"
        );
        let (status, v, _) = s
            .with_cookie("ory_kratos_session=aal2", method, target, &[], &Value::Null)
            .await;
        if method == "GET" {
            assert_eq!(status, 200, "{target}: {v}");
        } else {
            assert_eq!(
                (status, v["code"].as_str()),
                (403, Some("csrf")),
                "{target}: {v}"
            );
        }
    }
}

#[tokio::test]
async fn withdrawal_cancel_after_preparation_is_refused() {
    let p = parts().await;
    let mut writer = custody_address_writer(&p).await;
    let rail = "BTC/bitcoin-regtest";
    let address = "bcrt1qdepositaddressforaccountaaaaaaaaaa";
    writer.request_address(A, rail).expect("ask");
    writer
        .address(A, rail, address.to_owned(), now_micros())
        .await
        .expect("address");
    writer
        .credit(
            rail,
            fbx_journal::Identity {
                amount: 100_000_000_u128.into(),
                k: 0,
                network: "bitcoin-regtest".to_owned(),
                to: address.to_owned(),
                token: None,
                txid: [1; 32],
            },
            fbx_journal::Block {
                hash: [2; 32],
                height: 1,
            },
            now_micros(),
        )
        .await
        .expect("credit");
    let id = writer
        .request_withdrawal(
            A,
            rail,
            "bcrt1qqypqxpq9qcrsszg2pvxq6rs0zqg3yyc5phstwt".to_owned(),
            100_000,
            1,
            now_micros(),
        )
        .await
        .expect("request")
        .seq();
    writer
        .prepared(
            fbx_journal::CustodyEvent::WithdrawalPrepared {
                id,
                attempt: 1,
                kind: fbx_journal::AttemptKind::Send,
                change: Some(1),
                expiry: None,
                network_fee: 1_410,
                tx: vec![1; 40],
                txid: [1; 32],
            },
            now_micros(),
        )
        .await
        .expect("prepared");
    archive_all(&mut writer).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    let key = s.withdraw_key(A, &["127.0.0.1/32"]).await;
    let (status, answer) = s
        .call(
            &key,
            "DELETE",
            &format!("/v1/withdrawals/{id}"),
            Value::Null,
        )
        .await;
    assert_eq!((status, answer["code"].as_str()), (409, Some("state")));
}

#[tokio::test]
async fn a_fenced_writer_neither_grants_nor_renews() {
    let s = server().await;
    let token = s.app.custody_lease(1).await.expect("grant");
    connect(&s.parts.journal_admin)
        .await
        .execute("UPDATE lease SET epoch = epoch + 1 WHERE id = 1", &[])
        .await
        .expect("fence");
    assert!(matches!(
        s.app.custody_lease(1).await,
        Err(CustodyError::Failed(_))
    ));
    assert!(matches!(
        s.app.custody_lease(2).await,
        Err(CustodyError::Failed(_))
    ));
    let row = connect(&s.parts.journal_admin)
        .await
        .query_one("SELECT token, holder::text FROM custody_lease", &[])
        .await
        .expect("row");
    assert_eq!(row.get::<_, i64>(0), token);
    assert_eq!(
        row.get::<_, String>(1).replace('-', ""),
        format!("{:032x}", 1)
    );
}

#[tokio::test]
async fn a_lease_is_refused_during_a_records_outage() {
    let p = parts().await;
    let writer = custody_address_writer(&p).await;
    p.cut.cut();
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = Box::pin(serve_writer(p, Arc::clone(&clock), config(), writer)).await;
    let (holder, token) = leased_holder(&s).await;
    clock.advance(fbx_budget::CUSTODY_LEASE + Duration::from_micros(1));
    let other = "00000000000000000000000000000002";
    let (status, refused) = post_json(
        fbx_api::internal::custody_api(s.app.service_handle()),
        "/internal/v1/lease",
        json!({"holder": other}),
    )
    .await;
    assert_eq!(
        (status, refused["code"].as_str()),
        (503, Some("unavailable")),
        "{refused}"
    );
    let row = connect(&s.parts.journal_admin)
        .await
        .query_one("SELECT token, holder::text FROM custody_lease", &[])
        .await
        .expect("row");
    assert_eq!(
        row.get::<_, i64>(0),
        token,
        "an outage grants or renews nothing"
    );
    assert_eq!(
        row.get::<_, String>(1).replace('-', ""),
        holder,
        "an outage leaves the holder"
    );
}

#[tokio::test]
async fn a_grant_waits_until_a_checked_write_commits() {
    let p = parts().await;
    let mut writer = custody_address_writer(&p).await;
    writer
        .request_address(A, "BTC/bitcoin-regtest")
        .expect("ask");
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = Box::pin(serve_writer(p, Arc::clone(&clock), config(), writer)).await;
    let token = s.app.custody_lease(1).await.expect("grant");
    let (checked, resume, write) = s
        .app
        .pause_custody_address_for_test(
            1,
            token,
            A,
            "BTC/bitcoin-regtest".to_owned(),
            "bcrt1qdepositaddressforaccountaaaaaaaaaa".to_owned(),
        )
        .await
        .expect("dispatch");
    checked.await.expect("checked");
    clock.advance(fbx_budget::CUSTODY_LEASE);
    let mut grant = s
        .app
        .queue_custody_lease_for_test(2)
        .await
        .expect("queue grant");
    assert!(matches!(
        grant.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
    ));
    resume.send(()).expect("resume");
    let position = write.await.expect("write reply").expect("write");
    assert!(grant.await.expect("task").expect("grant") > token);
    assert!(s.app.journal_head().await.expect("head").seq() >= position.seq());
}

#[tokio::test]
async fn a_write_waits_for_the_head_left_by_its_whole_call() {
    let p = parts().await;
    let mut writer = custody_address_writer(&p).await;
    let rail = "BTC/bitcoin-regtest";
    for account in [B, C] {
        writer
            .handle(Request::OpenAccount(account), now_micros(), None)
            .await
            .expect("account");
        writer.request_address(account, rail).expect("ask");
    }
    writer.request_address(A, rail).expect("ask A");
    archive_all(&mut writer).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    let token = s.app.custody_lease(1).await.expect("grant");
    s.parts.cut.cut();
    let old = requested(&s).await.len();
    let handle = s.app.service_handle();
    let first = tokio::spawn(async move {
        handle
            .custody_address_answer(
                1,
                token,
                A,
                rail.to_owned(),
                "bcrt1qdepositaddressforaccountaaaaaaaaaa".to_owned(),
            )
            .await
    });
    until("address written", || async {
        (requested(&s).await.len() > old).then_some((200, Value::Null))
    })
    .await;
    assert!(!first.is_finished());
    s.parts.cut.mend();
    let first = first.await.expect("task").expect("answer");
    assert!(first.first);
    let second = s
        .app
        .service_handle()
        .custody_address_answer(
            1,
            token,
            B,
            rail.to_owned(),
            "bcrt1qdepositaddressforaccountbbbbbbbbbb".to_owned(),
        )
        .await
        .expect("second");
    assert!(second.first);
    s.parts.cut.cut();
    let third = s
        .app
        .custody_address(
            1,
            token,
            C,
            rail.to_owned(),
            "bcrt1qdepositaddressforaccountcccccccccc".to_owned(),
        )
        .await
        .expect("third");
    assert!(third.seq() > second.head.seq());
    let repeat = tokio::spawn({
        let handle = s.app.service_handle();
        async move {
            handle
                .custody_address_answer(
                    1,
                    token,
                    A,
                    rail.to_owned(),
                    "bcrt1qdepositaddressforaccountaaaaaaaaaa".to_owned(),
                )
                .await
        }
    });
    #[expect(
        clippy::disallowed_methods,
        reason = "gives the repeated write one tick to show it still waits for the head"
    )]
    tokio::time::sleep(fbx_budget::TICK).await;
    assert!(!repeat.is_finished());
    s.parts.cut.mend();
    let repeat = repeat.await.expect("task").expect("repeat");
    assert!(!repeat.first);
    assert_eq!(repeat.position, first.position);
    assert_eq!(repeat.head, third);
    assert_ne!(repeat.position, repeat.head);
}

#[tokio::test]
async fn internal_address_rejects_malformed_and_stale_lease() {
    use axum::body::Body as HttpBody;
    use tower::ServiceExt;
    let s = server().await;
    let router = fbx_api::internal::custody_api(s.app.service_handle());
    let request = |body: &str| {
        axum::http::Request::builder()
            .method("POST")
            .uri("/internal/v1/address")
            .header("content-type", "application/json")
            .body(HttpBody::from(body.to_owned()))
            .expect("request")
    };
    let malformed = router
        .clone()
        .oneshot(request("{}"))
        .await
        .expect("response");
    assert_eq!(malformed.status(), 400);
    let stale = router.oneshot(request(r#"{"holder":"00000000000000000000000000000001","token":1,"account":"00000000000000000000000000000001","rail":"BTC/bitcoin-regtest","address":"bcrt1qdepositaddressforaccountaaaaaaaaaa"}"#)).await.expect("response");
    assert_eq!(stale.status(), 409);
}

#[tokio::test]
async fn internal_lease_reports_the_configured_duration() {
    use axum::body::Body as HttpBody;
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let s = server().await;
    let router = fbx_api::internal::custody_api(s.app.service_handle());
    let request = axum::http::Request::builder()
        .method("POST")
        .uri("/internal/v1/lease")
        .header("content-type", "application/json")
        .body(HttpBody::from(
            r#"{"holder":"00000000000000000000000000000001"}"#,
        ))
        .expect("request");
    let response = router.oneshot(request).await.expect("response");
    assert_eq!(response.status(), 200);
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let body: Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(
        body["lease_ms"],
        json!(fbx_budget::CUSTODY_LEASE.as_millis())
    );
    assert!(body["token"].is_i64());
}

async fn post_json(router: axum::Router, uri: &str, body: Value) -> (u16, Value) {
    use axum::body::Body as HttpBody;
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let request = axum::http::Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json")
        .body(HttpBody::from(body.to_string()))
        .expect("request");
    let response = router.oneshot(request).await.expect("response");
    let status = response.status().as_u16();
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    (status, serde_json::from_slice(&body).expect("json"))
}

#[tokio::test]
async fn writer_refusals_and_unavailable_records_have_distinct_answers() {
    let p = parts().await;
    let mut writer = custody_address_writer(&p).await;
    let rail = "BTC/bitcoin-regtest";
    writer
        .handle(Request::OpenAccount(B), now_micros(), None)
        .await
        .expect("account B");
    writer.request_address(B, rail).expect("ask B");
    archive_all(&mut writer).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let operator = || fbx_api::internal::operator_api(s.app.service_handle());
    let holder = "00000000000000000000000000000001";
    let (status, lease) =
        post_json(custody(), "/internal/v1/lease", json!({"holder": holder})).await;
    assert_eq!(status, 200, "{lease}");
    let token = lease["token"].as_i64().expect("token");
    let refused_head = s.app.journal_head().await.expect("head");
    let written = requested(&s).await;
    let (status, refused) = post_json(
        custody(),
        "/internal/v1/address",
        json!({
            "holder": holder,
            "token": token,
            "account": format!("{:032x}", A.get()),
            "rail": rail,
            "address": "bcrt1qdepositaddressforaccountaaaaaaaaaa",
        }),
    )
    .await;
    assert_eq!(status, 409, "{refused}");
    assert_eq!(refused["code"], "refused", "{refused}");
    assert!(refused["reason"].is_string(), "{refused}");
    assert_eq!(requested(&s).await, written, "a refusal writes nothing");
    let (status, house) = post_json(
        operator(),
        "/operator/v1/house_address",
        json!({"rail": rail, "address": "bcrt1qhouseaddressforoperatoraaaaaaaaaaaa"}),
    )
    .await;
    assert_eq!(status, 200, "{house}");
    assert_eq!(house["first"], true, "{house}");
    assert!(
        house["position"]["seq"].as_u64().expect("seq") > refused_head.seq(),
        "{house}"
    );
    let (status, rejected) = post_json(
        operator(),
        "/operator/v1/house_address",
        json!({
            "holder": holder,
            "token": token,
            "rail": rail,
            "address": "bcrt1qhouseaddressforoperatorbbbbbbbbbbbb",
        }),
    )
    .await;
    assert_eq!(status, 400, "{rejected}");
    assert_eq!(rejected["code"], "malformed", "{rejected}");
    s.parts.cut.cut();
    let (status, unavailable) = post_json(
        custody(),
        "/internal/v1/address",
        json!({
            "holder": holder,
            "token": token,
            "account": format!("{:032x}", B.get()),
            "rail": rail,
            "address": "bcrt1qdepositaddressforaccountbbbbbbbbbb",
        }),
    )
    .await;
    assert_eq!(status, 503, "{unavailable}");
    assert_eq!(unavailable["code"], "unavailable", "{unavailable}");
    s.parts.cut.mend();
}

const BLANK_OPERATOR_SIGNATURE: OperatorSignature = OperatorSignature {
    operator: OperatorKey::from_bytes([0; 32]),
    signature: [0; 64],
};

fn signed_operators(event: &CustodyEvent) -> Value {
    let message = event.signed_message().expect("a signed call");
    let mut operators = operator_keys().map(|key| OperatorSignature {
        operator: OperatorKey::from_bytes(key.verifying_key().to_bytes()),
        signature: key.sign(&message).to_bytes(),
    });
    operators.sort_by_key(|signature| signature.operator);
    Value::Array(
        operators
            .iter()
            .map(|signature| {
                json!({
                    "operator": hex(signature.operator.as_bytes()),
                    "signature": hex(&signature.signature),
                })
            })
            .collect(),
    )
}

fn house_adjust_call(amount: i128, nonce: u128) -> Value {
    let event = CustodyEvent::HouseAdjusted {
        asset: Asset::Btc,
        amount,
        reason: AdjustReason::Loss,
        nonce,
        evidence: "a reversed transfer".to_owned(),
        operators: [BLANK_OPERATOR_SIGNATURE; 2],
    };
    let operators = signed_operators(&event);
    json!({
        "asset": "BTC",
        "amount": amount.to_string(),
        "reason": "loss",
        "evidence": "a reversed transfer",
        "nonce": format!("{nonce:032x}"),
        "operators": operators,
    })
}

fn limits_change_call(nonce: u128) -> Value {
    let event = CustodyEvent::LimitsChanged {
        limits: Box::new(Limits::certification().with_markets(LOWERED)),
        nonce,
        operators: [BLANK_OPERATOR_SIGNATURE; 2],
    };
    let operators = signed_operators(&event);
    json!({
        "limits": {
            "BTC": {"ceiling": "2100000000000000", "day": "5000000", "exchange_day": null, "net": null},
            "ETH": {"ceiling": "1000000000000000000000000000", "day": null, "exchange_day": null, "net": null},
            "TRX": {"ceiling": "1000000000000000000", "day": null, "exchange_day": null, "net": null},
            "USDT": {"ceiling": "1000000000000000000", "day": "5000000000", "exchange_day": null, "net": null},
        },
        "markets": {
            "BTC-USDT": {
                "max_lots": LOWERED.max_lots,
                "max_open": LOWERED.max_open,
                "max_price": LOWERED.max_price,
                "max_value": LOWERED.max_value.to_string(),
                "min_price": LOWERED.min_price,
            },
        },
        "nonce": format!("{nonce:032x}"),
        "operators": operators,
    })
}

fn with_field(mut body: Value, name: &str, value: Value) -> Value {
    body.as_object_mut()
        .expect("an object")
        .insert(name.to_owned(), value);
    body
}

fn without_field(mut body: Value, name: &str) -> Value {
    body.as_object_mut().expect("an object").remove(name);
    body
}

#[tokio::test]
async fn house_address_and_suspense_credit_repeat_their_first_positions() {
    let p = parts().await;
    let mut writer = custody_address_writer(&p).await;
    let rail = "BTC/bitcoin-regtest";
    let unassigned = "bcrt1qunassignedaddressfornobodyaaaaaaaa";
    writer
        .credit(
            rail,
            writer_identity(100_000_000, 21, unassigned, None),
            Block {
                hash: [21; 32],
                height: 21,
            },
            now_micros(),
        )
        .await
        .expect("a suspense disposition");
    archive_all(&mut writer).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    let operator = || fbx_api::internal::operator_api(s.app.service_handle());
    let house = json!({
        "rail": rail,
        "address": "bcrt1qhouseaddressforoperatoraaaaaaaaaaaa",
    });
    let (status, first) = post_json(operator(), "/operator/v1/house_address", house.clone()).await;
    assert_eq!(status, 200, "{first}");
    assert_eq!(first["first"], true, "{first}");
    let head = requested(&s).await;
    let (status, repeat) = post_json(operator(), "/operator/v1/house_address", house).await;
    assert_eq!(status, 200, "{repeat}");
    assert_eq!(repeat["first"], false, "{repeat}");
    assert_eq!(repeat["position"], first["position"], "{repeat}");
    assert_eq!(
        requested(&s).await,
        head,
        "a house_address repeat writes nothing"
    );
    let credit = json!({
        "identity": watch_identity("100000000", 21, unassigned, None),
        "occurrence": 1,
        "account": format!("{:032x}", A.get()),
        "operator": "11".repeat(32),
        "evidence": "the transfer was ours",
    });
    let (status, first) =
        post_json(operator(), "/operator/v1/suspense_credit", credit.clone()).await;
    assert_eq!(status, 200, "{first}");
    assert_eq!(first["first"], true, "{first}");
    let head = requested(&s).await;
    let (status, repeat) = post_json(operator(), "/operator/v1/suspense_credit", credit).await;
    assert_eq!(status, 200, "{repeat}");
    assert_eq!(repeat["first"], false, "{repeat}");
    assert_eq!(repeat["position"], first["position"], "{repeat}");
    assert_eq!(
        requested(&s).await,
        head,
        "a suspense_credit repeat writes nothing"
    );
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one journey through a credit, a credit out of suspense, a request, a completion and a reversal"
)]
async fn limits_usage_answers_the_writers_own_sums() {
    let p = parts().await;
    let rail = "BTC/bitcoin-regtest";
    let address = "bcrt1qdepositaddressforaccountaaaaaaaaaa";
    let keys = operator_keys().map(|k| OperatorKey::from_bytes(k.verifying_key().to_bytes()));
    let terms = Custody::new(
        vec![fbx_journal::Rail {
            id: rail.to_owned(),
            minimum: 10_000,
            token: None,
        }],
        keys,
    )
    .expect("custody terms")
    .with_limits(Limits::certification().with(
        Asset::Btc,
        AssetLimits {
            ceiling: 2_100_000_000_000_000,
            day: Some(5_000_000),
            exchange_day: Some(5_000_000),
            net: Some(1_000_000_000),
        },
    ))
    .expect("the limits");
    let db = JournalDb::connect(&p.journal_url, "http", p.lease)
        .await
        .expect("the lease is free");
    let mut writer = Writer::start_format_2(
        db,
        p.store.clone(),
        G1,
        now_micros(),
        TEST_CLOCK_ERROR_NS,
        terms,
    )
    .await
    .expect("a format-2 launch");
    writer
        .handle(Request::OpenAccount(A), now_micros(), None)
        .await
        .expect("account");
    writer.request_address(A, rail).expect("ask");
    writer
        .address(A, rail, address.to_owned(), now_micros())
        .await
        .expect("address");

    writer
        .credit(
            rail,
            writer_identity(100_000, 1, address, None),
            Block {
                hash: [2; 32],
                height: 1,
            },
            now_micros(),
        )
        .await
        .expect("credit");
    let unassigned = "bcrt1qunassignedaddressfornobodyaaaaaaaa";
    let out = writer_identity(50_000, 2, unassigned, None);
    writer
        .credit(
            rail,
            out.clone(),
            Block {
                hash: [3; 32],
                height: 2,
            },
            now_micros(),
        )
        .await
        .expect("a suspense disposition");
    writer
        .suspense_credited(
            out,
            1,
            A,
            OperatorKey::from_bytes([0x11; 32]),
            "the transfer was ours".to_owned(),
            now_micros(),
        )
        .await
        .expect("credit out of suspense");
    let requested_sat = 100_000;
    let id = writer
        .request_withdrawal(
            A,
            rail,
            "bcrt1qqypqxpq9qcrsszg2pvxq6rs0zqg3yyc5phstwt".to_owned(),
            requested_sat,
            1,
            now_micros(),
        )
        .await
        .expect("request")
        .seq();
    writer
        .prepared(
            CustodyEvent::WithdrawalPrepared {
                id,
                attempt: 1,
                kind: AttemptKind::Send,
                change: Some(1),
                expiry: None,
                network_fee: 1_410,
                tx: vec![0xaa],
                txid: [4; 32],
            },
            now_micros(),
        )
        .await
        .expect("prepared");
    writer
        .sent(id, 1, [4; 32], now_micros())
        .await
        .expect("sent");
    writer
        .completed(
            id,
            Landing {
                attempt: 1,
                txid: [4; 32],
                block: Block {
                    hash: [7; 32],
                    height: 300,
                },
                network_fee: 1_410,
            },
            now_micros(),
        )
        .await
        .expect("completed");
    writer
        .reopened(id, 1, 1, now_micros())
        .await
        .expect("reversal");

    let day = fbx_server::utc_day(now_micros());
    let (left, left_all) = writer.day_left(A, Asset::Btc, day).expect("the terms");
    let expected_daily = 5_000_000 - left;
    let expected_exchange = 5_000_000 - left_all.expect("the exchange's day");
    let headroom = 1_000_000_000 - 150_000;
    writer
        .credit(
            rail,
            writer_identity(headroom + 1, 3, address, None),
            Block {
                hash: [4; 32],
                height: 3,
            },
            now_micros(),
        )
        .await
        .expect("an over-limit suspense");
    writer
        .credit(
            rail,
            writer_identity(headroom, 4, address, None),
            Block {
                hash: [5; 32],
                height: 4,
            },
            now_micros(),
        )
        .await
        .expect("to the cap");
    archive_all(&mut writer).await;

    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    let operator = || fbx_api::internal::operator_api(s.app.service_handle());
    let target = format!(
        "/internal/v1/limits_usage?asset=BTC&account={:032x}",
        A.get()
    );
    let records = requested(&s).await;
    let (status, usage) = get_json(operator(), &target).await;
    assert_eq!(status, 200, "{usage}");
    assert_eq!(usage["asset"], "BTC", "{usage}");
    assert_eq!(usage["account"], format!("{:032x}", A.get()), "{usage}");
    assert_eq!(usage["net"], "1000000000", "{usage}");
    assert_eq!(
        usage["withdrawals"]["account"],
        expected_daily.to_string(),
        "{usage}"
    );
    assert_eq!(
        usage["withdrawals"]["exchange"],
        expected_exchange.to_string(),
        "{usage}"
    );
    assert_eq!(usage["limits"]["day"], "5000000", "{usage}");
    assert_eq!(usage["limits"]["exchange_day"], "5000000", "{usage}");
    assert_eq!(usage["limits"]["net"], "1000000000", "{usage}");
    assert!(usage["day"].as_u64().is_some(), "{usage}");
    assert!(
        usage["position"]["seq"].as_u64().expect("seq") > 0,
        "{usage}"
    );
    assert_eq!(requested(&s).await, records, "the route writes nothing");
    for listener in [
        fbx_api::internal::custody_api(s.app.service_handle()),
        s.app.router(),
    ] {
        assert_eq!(
            get_status(listener, &target).await,
            404,
            "{target} off the operator listener"
        );
    }
}

#[tokio::test]
async fn house_adjust_and_limits_change_refuse_reused_nonces() {
    let p = parts().await;
    let mut writer = custody_address_writer(&p).await;
    archive_all(&mut writer).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    let operator = || fbx_api::internal::operator_api(s.app.service_handle());
    let adjust = house_adjust_call(-1_000_000, 1);
    let (status, first) = post_json(operator(), "/operator/v1/house_adjust", adjust.clone()).await;
    assert_eq!(status, 200, "{first}");
    assert_eq!(first["first"], true, "{first}");
    let head = requested(&s).await;
    let (status, reused) = post_json(operator(), "/operator/v1/house_adjust", adjust).await;
    assert_eq!(status, 409, "{reused}");
    assert_eq!(reused["code"], "refused", "{reused}");
    assert!(
        reused["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("nonce")),
        "{reused}"
    );
    assert_eq!(requested(&s).await, head, "a reused nonce writes nothing");
    let change = limits_change_call(2);
    let (status, first) = post_json(operator(), "/operator/v1/limits_change", change.clone()).await;
    assert_eq!(status, 200, "{first}");
    assert_eq!(first["first"], true, "{first}");
    let head = requested(&s).await;
    let (status, reused) = post_json(operator(), "/operator/v1/limits_change", change).await;
    assert_eq!(status, 409, "{reused}");
    assert_eq!(reused["code"], "refused", "{reused}");
    assert!(
        reused["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("nonce")),
        "{reused}"
    );
    assert_eq!(requested(&s).await, head, "a reused nonce writes nothing");
}

#[tokio::test]
async fn operator_calls_reject_bad_fields_and_do_not_require_a_custody_lease() {
    let p = parts().await;
    let mut writer = custody_address_writer(&p).await;
    let rail = "BTC/bitcoin-regtest";
    let unassigned = "bcrt1qunassignedaddressfornobodyaaaaaaaa";
    writer
        .credit(
            rail,
            writer_identity(100_000_000, 22, unassigned, None),
            Block {
                hash: [22; 32],
                height: 22,
            },
            now_micros(),
        )
        .await
        .expect("a suspense disposition");
    archive_all(&mut writer).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    let operator = || fbx_api::internal::operator_api(s.app.service_handle());
    let holder = "00000000000000000000000000000001";
    let calls = [
        (
            "/operator/v1/house_address",
            json!({
                "rail": rail,
                "address": "bcrt1qhouseaddressforoperatoraaaaaaaaaaaa",
            }),
            "rail",
        ),
        (
            "/operator/v1/suspense_credit",
            json!({
                "identity": watch_identity("100000000", 22, unassigned, None),
                "occurrence": 1,
                "account": format!("{:032x}", A.get()),
                "operator": "11".repeat(32),
                "evidence": "the transfer was ours",
            }),
            "identity",
        ),
        (
            "/operator/v1/house_adjust",
            house_adjust_call(-1_000_000, 3),
            "operators",
        ),
        ("/operator/v1/limits_change", limits_change_call(4), "nonce"),
    ];
    let head = requested(&s).await;
    for (route, body, required) in &calls {
        for field in ["holder", "token", "extra"] {
            let value = if field == "holder" {
                json!(holder)
            } else {
                json!(1)
            };
            let (status, answer) =
                post_json(operator(), route, with_field(body.clone(), field, value)).await;
            assert_eq!(status, 400, "{route} with {field}: {answer}");
            assert_eq!(
                answer["code"], "malformed",
                "{route} with {field}: {answer}"
            );
        }
        let (status, answer) =
            post_json(operator(), route, without_field(body.clone(), required)).await;
        assert_eq!(status, 400, "{route} without {required}: {answer}");
        assert_eq!(
            answer["code"], "malformed",
            "{route} without {required}: {answer}"
        );
    }
    assert_eq!(
        requested(&s).await,
        head,
        "malformed operator calls write nothing"
    );
    for (route, body, _) in calls {
        let (status, answer) = post_json(operator(), route, body).await;
        assert_eq!(status, 200, "{route} without a lease: {answer}");
        assert_eq!(answer["first"], true, "{route}: {answer}");
    }
}

async fn get_json(router: axum::Router, uri: &str) -> (u16, Value) {
    use axum::body::Body as HttpBody;
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let request = axum::http::Request::builder()
        .method("GET")
        .uri(uri)
        .body(HttpBody::empty())
        .expect("request");
    let response = router.oneshot(request).await.expect("response");
    let status = response.status().as_u16();
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    (status, serde_json::from_slice(&body).expect("json"))
}

async fn get_status(router: axum::Router, uri: &str) -> u16 {
    use axum::body::Body as HttpBody;
    use tower::ServiceExt;
    let request = axum::http::Request::builder()
        .method("GET")
        .uri(uri)
        .body(HttpBody::empty())
        .expect("request");
    router
        .oneshot(request)
        .await
        .expect("response")
        .status()
        .as_u16()
}

fn time_text(time: UtcMicros) -> String {
    const FORMAT: &[time::format_description::BorrowedFormatItem<'_>] = time::macros::format_description!(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:6]Z"
    );
    let nanos = i128::from(time.get()).checked_mul(1_000).expect("time");
    time::OffsetDateTime::from_unix_timestamp_nanos(nanos)
        .expect("time")
        .format(FORMAT)
        .expect("time")
}

#[tokio::test]
async fn lease_answers_the_full_length_and_expired_pairs_are_refused() {
    let p = parts().await;
    let writer = custody_address_writer(&p).await;
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let lease = Duration::from_secs(2);
    let s = Box::pin(serve_writer_with_service(
        p,
        Arc::clone(&clock),
        config(),
        writer,
        BackupSource::None,
        ServiceConfig {
            seal_interval: Duration::from_hours(1),
            custody_lease: lease,
        },
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let holder1 = "00000000000000000000000000000001";
    let holder2 = "00000000000000000000000000000002";
    let written = requested(&s).await;
    let (status, first) =
        post_json(custody(), "/internal/v1/lease", json!({"holder": holder1})).await;
    assert_eq!(status, 200, "{first}");
    assert_eq!(first["lease_ms"], json!(2_000), "{first}");
    let token = first["token"].as_i64().expect("token");
    let (status, renewed) =
        post_json(custody(), "/internal/v1/lease", json!({"holder": holder1})).await;
    assert_eq!(status, 200, "{renewed}");
    assert_eq!(renewed["token"], json!(token), "{renewed}");
    assert_eq!(renewed["lease_ms"], json!(2_000), "{renewed}");
    let (status, contested) =
        post_json(custody(), "/internal/v1/lease", json!({"holder": holder2})).await;
    assert_eq!(
        (status, contested["code"].as_str()),
        (409, Some("held")),
        "{contested}"
    );
    assert_eq!(requested(&s).await, written, "a lease writes no record");
    clock.advance(lease);
    let expired_pair = json!({
        "holder": holder1,
        "token": token,
        "account": format!("{:032x}", A.get()),
        "rail": "BTC/bitcoin-regtest",
        "address": "bcrt1qdepositaddressforaccountaaaaaaaaaa",
    });
    let (status, expired) =
        post_json(custody(), "/internal/v1/address", expired_pair.clone()).await;
    assert_eq!(
        (status, expired["code"].as_str()),
        (409, Some("lease")),
        "{expired}"
    );
    assert_eq!(
        requested(&s).await,
        written,
        "an expired pair writes nothing"
    );
    let (status, takeover) =
        post_json(custody(), "/internal/v1/lease", json!({"holder": holder2})).await;
    assert_eq!(status, 200, "{takeover}");
    assert!(
        takeover["token"].as_i64().expect("token") > token,
        "{takeover}"
    );
    assert_eq!(takeover["lease_ms"], json!(2_000), "{takeover}");
    let (status, stale) = post_json(custody(), "/internal/v1/address", expired_pair).await;
    assert_eq!(
        (status, stale["code"].as_str()),
        (409, Some("lease")),
        "{stale}"
    );
    assert_eq!(requested(&s).await, written, "a stale pair writes nothing");
}

#[tokio::test]
async fn lease_takeover_and_restart_are_visible_over_http() {
    let p = parts().await;
    let writer = custody_address_writer(&p).await;
    let clock1 = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s1 = Box::pin(serve_writer(p, Arc::clone(&clock1), config(), writer)).await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    let holder1 = "00000000000000000000000000000001";
    let holder2 = "00000000000000000000000000000002";
    let custody1 = || fbx_api::internal::custody_api(s1.app.service_handle());
    let (status, first) =
        post_json(custody1(), "/internal/v1/lease", json!({"holder": holder1})).await;
    assert_eq!(status, 200, "{first}");
    let token = first["token"].as_i64().expect("token");
    assert_eq!(
        first["lease_ms"],
        json!(fbx_budget::CUSTODY_LEASE.as_millis()),
        "{first}"
    );
    let Server { app, parts, .. } = s1;
    drop(app);
    let clock2 = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = restart_into_a_fresh_writer(parts, Arc::clone(&clock2)).await;
    let head = requested(&s).await;
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let (status, contested) =
        post_json(custody(), "/internal/v1/lease", json!({"holder": holder2})).await;
    assert_eq!(
        (status, contested["code"].as_str()),
        (409, Some("held")),
        "{contested}"
    );
    let (status, earlier) =
        post_json(custody(), "/internal/v1/lease", json!({"holder": holder1})).await;
    assert_eq!(status, 200, "{earlier}");
    assert_eq!(earlier["token"], json!(token), "{earlier}");
    clock2.advance(fbx_budget::CUSTODY_LEASE);
    let (status, takeover) =
        post_json(custody(), "/internal/v1/lease", json!({"holder": holder2})).await;
    assert_eq!(status, 200, "{takeover}");
    let takeover_token = takeover["token"].as_i64().expect("token");
    assert!(takeover_token > token, "{takeover}");
    let (status, stale) = post_json(
        custody(),
        "/internal/v1/address",
        json!({
            "holder": holder1,
            "token": token,
            "account": format!("{:032x}", A.get()),
            "rail": "BTC/bitcoin-regtest",
            "address": "bcrt1qdepositaddressforaccountaaaaaaaaaa",
        }),
    )
    .await;
    assert_eq!(
        (status, stale["code"].as_str()),
        (409, Some("lease")),
        "{stale}"
    );
    assert_eq!(requested(&s).await, head, "lease calls write no record");
    fence_and_keep_the_row(&s, holder1, holder2, takeover_token, &head).await;
}

async fn restart_into_a_fresh_writer(parts: Parts, clock: Arc<ManualClock>) -> Server {
    release_the_writer_lease(&parts).await;
    let db = JournalDb::connect(&parts.journal_url, "http-restart", parts.lease)
        .await
        .expect("the lease is free");
    let writer = Writer::start(
        db,
        parts.store.clone(),
        G1,
        now_micros(),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("restart");
    let s = Box::pin(serve_writer(parts, clock, config(), writer)).await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    s
}

async fn release_the_writer_lease(parts: &Parts) {
    let admin = connect(&parts.journal_admin).await;
    admin
        .execute(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE usename = $1 AND pid <> pg_backend_pid()",
            &[&parts.role],
        )
        .await
        .expect("stop writer");
    for _ in 0..200 {
        let live: i64 = admin
            .query_one(
                "SELECT count(*) FROM pg_stat_activity WHERE usename = $1",
                &[&parts.role],
            )
            .await
            .expect("connections")
            .get(0);
        if live == 0 {
            break;
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "polls every 10 ms until the writer's connections are gone"
        )]
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    admin
        .execute(
            "UPDATE lease SET expires_at = clock_timestamp() - interval '1 second' WHERE id = 1",
            &[],
        )
        .await
        .expect("expire the writer lease");
}

async fn fence_and_keep_the_row(
    s: &Server,
    holder1: &str,
    holder2: &str,
    takeover_token: i64,
    head: &[Record],
) {
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    connect(&s.parts.journal_admin)
        .await
        .execute("UPDATE lease SET epoch = epoch + 1 WHERE id = 1", &[])
        .await
        .expect("fence");
    let (status, fenced) =
        post_json(custody(), "/internal/v1/lease", json!({"holder": holder2})).await;
    assert_eq!(
        (status, fenced["code"].as_str()),
        (503, Some("unavailable")),
        "{fenced}"
    );
    let (status, refused) =
        post_json(custody(), "/internal/v1/lease", json!({"holder": holder1})).await;
    assert_eq!(
        (status, refused["code"].as_str()),
        (503, Some("unavailable")),
        "{refused}"
    );
    let row = connect(&s.parts.journal_admin)
        .await
        .query_one("SELECT token, holder::text FROM custody_lease", &[])
        .await
        .expect("row");
    assert_eq!(row.get::<_, i64>(0), takeover_token);
    assert_eq!(
        row.get::<_, String>(1).replace('-', ""),
        holder2,
        "the fenced writer changed no row"
    );
    assert_eq!(requested(s).await, head, "lease calls write no record");
}

#[tokio::test]
async fn verified_run_fails_closed_when_missing_stale_or_on_another_generation() {
    let p = parts().await;
    let mut writer = custody_address_writer(&p).await;
    writer
        .handle(Request::OpenAccount(A), now_micros(), None)
        .await
        .expect("account");
    writer
        .request_address(A, "BTC/bitcoin-regtest")
        .expect("ask");
    writer
        .address(
            A,
            "BTC/bitcoin-regtest",
            "bcrt1qdepositaddressforaccountaaaaaaaaaa".to_owned(),
            now_micros(),
        )
        .await
        .expect("address");
    let record = writer
        .records()
        .await
        .expect("records")
        .last()
        .expect("record")
        .clone();
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = Box::pin(serve_writer_with(
        p,
        Arc::clone(&clock),
        config(),
        writer,
        BackupSource::Verifier("backup".to_owned()),
    ))
    .await;
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let (status, missing) = get_json(custody(), "/internal/v1/verified_run").await;
    assert_eq!(
        (status, missing["code"].as_str()),
        (503, Some("backup")),
        "{missing}"
    );
    let (status, rejected) = get_json(custody(), "/internal/v1/verified_run?extra=1").await;
    assert_eq!(
        (status, rejected["code"].as_str()),
        (400, Some("malformed")),
        "{rejected}"
    );
    let verified_at = clock.now();
    assert!(
        s.app
            .verified_run(fbx_api::BackupPosition {
                bucket: "backup".to_owned(),
                checkpoint: Checkpoint::new(record.position, record.hash().expect("hash")),
                verified_at,
            })
            .await
            .expect("submission")
    );
    let (status, found) = get_json(custody(), "/internal/v1/verified_run").await;
    assert_eq!(status, 200, "{found}");
    assert_eq!(found["bucket"], "backup", "{found}");
    assert_eq!(found["generation"], s.generation.as_str(), "{found}");
    assert_eq!(found["seq"], json!(record.position.seq()), "{found}");
    assert_eq!(
        found["hash"],
        record.hash().expect("hash").to_string(),
        "{found}"
    );
    assert_eq!(found["verified_at"], time_text(verified_at), "{found}");
    the_bound_and_generation_guard_the_held_run(&s, &clock, verified_at).await;
}

async fn the_bound_and_generation_guard_the_held_run(
    s: &Server,
    clock: &Arc<ManualClock>,
    verified_at: UtcMicros,
) {
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    clock.set_now(UtcMicros::new(
        verified_at.get().checked_sub(1).expect("time"),
    ));
    let (status, future) = get_json(custody(), "/internal/v1/verified_run").await;
    assert_eq!(
        (status, future["code"].as_str()),
        (503, Some("backup")),
        "{future}"
    );
    let age = u64::try_from(fbx_budget::VERIFIED_RUN_MAX_AGE.as_micros())
        .expect("age")
        .checked_add(1)
        .expect("age");
    clock.set_now(UtcMicros::new(
        verified_at.get().checked_add(age).expect("time"),
    ));
    let (status, stale) = get_json(custody(), "/internal/v1/verified_run").await;
    assert_eq!(
        (status, stale["code"].as_str()),
        (503, Some("backup")),
        "{stale}"
    );
    clock.set_now(verified_at);
    let (status, fresh) = get_json(custody(), "/internal/v1/verified_run").await;
    assert_eq!(status, 200, "{fresh}");
    clock.set_health(ClockHealth {
        synced: false,
        ..HEALTHY
    });
    let (status, untrusted) = get_json(custody(), "/internal/v1/verified_run").await;
    assert_eq!(
        (
            status,
            untrusted["code"].as_str(),
            untrusted["outcome"].as_str(),
        ),
        (503, Some("clock"), Some("not_applied")),
        "a clock fault answers its own code, never backup: {untrusted}"
    );
    clock.set_health(HEALTHY);
    let (status, trusted) = get_json(custody(), "/internal/v1/verified_run").await;
    assert_eq!(status, 200, "{trusted}");
    let mut standby_parts = parts().await;
    standby_parts.lease = Duration::from_secs(30);
    let db = JournalDb::connect(&standby_parts.journal_url, "standby", standby_parts.lease)
        .await
        .expect("standby lease");
    let standby = Writer::start(
        db,
        standby_parts.store.clone(),
        Generation::new(0x1111_2222_3333_4444_5555_6666_7777_8888),
        now_micros(),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("standby writer");
    s.app
        .replace_writer_for_test(standby)
        .await
        .expect("replace writer");
    let (status, changed) = get_json(custody(), "/internal/v1/verified_run").await;
    assert_eq!(
        (status, changed["code"].as_str()),
        (503, Some("backup")),
        "{changed}"
    );
    drop(standby_parts);
}

#[tokio::test]
async fn primary_verified_run_tracks_the_acknowledged_checkpoint() {
    let p = parts().await;
    let mut writer = custody_address_writer(&p).await;
    writer
        .handle(Request::OpenAccount(A), now_micros(), None)
        .await
        .expect("account");
    writer
        .request_address(A, "BTC/bitcoin-regtest")
        .expect("ask");
    archive_all(&mut writer).await;
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = Box::pin(serve_writer_with(
        p,
        Arc::clone(&clock),
        config(),
        writer,
        BackupSource::Primary,
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let (status, before) = get_json(custody(), "/internal/v1/verified_run").await;
    assert_eq!(status, 200, "{before}");
    assert_eq!(before["bucket"], s.parts.bucket.as_str(), "{before}");
    assert_eq!(before["generation"], s.generation.as_str(), "{before}");
    assert_eq!(before["verified_at"], time_text(clock.now()), "{before}");
    let token = s.app.custody_lease(1).await.expect("grant");
    let before_write = requested(&s).await.len();
    let write = tokio::spawn({
        let service = s.app.service_handle();
        async move {
            post_json(
                fbx_api::internal::custody_api(service),
                "/internal/v1/address",
                json!({
                    "holder": "00000000000000000000000000000001",
                    "token": token,
                    "account": format!("{:032x}", A.get()),
                    "rail": "BTC/bitcoin-regtest",
                    "address": "bcrt1qdepositaddressforaccountaaaaaaaaaa",
                }),
            )
            .await
        }
    });
    until("the address is written", || async {
        (requested(&s).await.len() > before_write).then_some((200, Value::Null))
    })
    .await;
    clock.advance(fbx_budget::ARCHIVE_EVERY);
    let (status, written) = write.await.expect("task");
    assert_eq!(status, 200, "{written}");
    let seq = written["position"]["seq"].as_u64().expect("seq");
    let (status, after) = get_json(custody(), "/internal/v1/verified_run").await;
    assert_eq!(status, 200, "{after}");
    assert_eq!(after["seq"], json!(seq), "{after}");
    assert!(
        seq > before["seq"].as_u64().expect("seq"),
        "the checkpoint followed the write: {after}"
    );
    let stored: Vec<u8> = connect(&s.parts.journal_admin)
        .await
        .query_one(
            "SELECT hash FROM journal WHERE seq = $1",
            &[&i64::try_from(seq).expect("seq")],
        )
        .await
        .expect("record")
        .get(0);
    let hash = hex(&stored);
    assert_eq!(after["hash"], hash, "{after}");
    assert_eq!(after["bucket"], s.parts.bucket.as_str(), "{after}");
    assert_eq!(after["generation"], s.generation.as_str(), "{after}");
    assert_eq!(after["verified_at"], time_text(clock.now()), "{after}");
    clock.advance(Duration::from_secs(1));
    let (status, later) = get_json(custody(), "/internal/v1/verified_run").await;
    assert_eq!(status, 200, "{later}");
    assert_eq!(later["verified_at"], time_text(clock.now()), "{later}");
    assert_eq!(later["seq"], json!(seq), "{later}");
    clock.set_health(ClockHealth {
        synced: false,
        ..HEALTHY
    });
    let (status, untrusted) = get_json(custody(), "/internal/v1/verified_run").await;
    assert_eq!(
        (
            status,
            untrusted["code"].as_str(),
            untrusted["outcome"].as_str(),
        ),
        (503, Some("clock"), Some("not_applied")),
        "a clock fault answers its own code, never backup: {untrusted}"
    );
    clock.set_health(HEALTHY);
    let (status, trusted) = get_json(custody(), "/internal/v1/verified_run").await;
    assert_eq!(status, 200, "{trusted}");
}

fn verified_run_submission(
    bucket: &str,
    generation: &str,
    record: &Record,
    verified_at: UtcMicros,
) -> Value {
    json!({
        "bucket": bucket,
        "generation": generation,
        "seq": record.position.seq(),
        "hash": record.hash().expect("hash").to_string(),
        "verified_at": time_text(verified_at),
    })
}

async fn post_submission(
    router: axum::Router,
    bucket: &str,
    generation: &str,
    record: &Record,
    verified_at: UtcMicros,
) -> (u16, Value) {
    post_json(
        router,
        "/internal/v1/verified_run",
        verified_run_submission(bucket, generation, record, verified_at),
    )
    .await
}

async fn post_is_refused_checkpoint(router: axum::Router, body: Value) -> Value {
    let (status, answer) = post_json(router, "/internal/v1/verified_run", body).await;
    assert_eq!(
        (status, answer["code"].as_str(), answer["reason"].as_str()),
        (409, Some("refused"), Some("checkpoint")),
        "{answer}"
    );
    answer
}

async fn public_backup_position(s: &Server) -> (u16, Option<String>, Value) {
    let (status, headers, body) = s
        .http
        .send_with_headers(s.addr, "GET", "/v1/backup-position", &[], Vec::new())
        .await;
    let cache = headers
        .get(axum::http::header::CACHE_CONTROL)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    (status, cache, serde_json::from_slice(&body).expect("json"))
}

#[tokio::test]
async fn the_backup_position_answers_one_address_no_more_than_its_requests_a_second() {
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = serve_with(
        parts().await,
        Arc::clone(&clock),
        AppConfig {
            peer_requests_per_second: 2,
            ..config()
        },
    )
    .await;
    let ask = async |from: &str| {
        let extra = [("x-forwarded-for", from.to_owned())];
        let (status, _, body) = s
            .http
            .send_with_headers(s.addr, "GET", "/v1/backup-position", &extra, Vec::new())
            .await;
        let v: Value = serde_json::from_slice(&body).expect("json");
        (status, v["code"].as_str() == Some("rate"))
    };
    for _ in 0..2 {
        assert!(!ask("198.51.100.7").await.1, "under the limit");
    }
    assert_eq!(ask("198.51.100.7").await, (429, true));
    assert!(!ask("198.51.100.8").await.1, "another address is served");
}

fn verifier_router(s: &Server) -> axum::Router {
    fbx_api::internal::verifier_api(s.app.service_handle())
}

fn custody_router(s: &Server) -> axum::Router {
    fbx_api::internal::custody_api(s.app.service_handle())
}

async fn custody_address_records(writer: &mut Writer) -> Vec<Record> {
    writer
        .handle(Request::OpenAccount(A), now_micros(), None)
        .await
        .expect("account");
    writer
        .request_address(A, "BTC/bitcoin-regtest")
        .expect("ask");
    writer
        .address(
            A,
            "BTC/bitcoin-regtest",
            "bcrt1qdepositaddressforaccountaaaaaaaaaa".to_owned(),
            now_micros(),
        )
        .await
        .expect("address");
    archive_all(writer).await;
    writer.records().await.expect("records")
}

async fn off_chain_checkpoints_keep_the_first_holder(
    s: &Server,
    clock: &Arc<ManualClock>,
    first: &Record,
    last: &Record,
) {
    let mut wrong_bucket = verified_run_submission("backup", &s.generation, last, clock.now());
    wrong_bucket["bucket"] = json!("another-bucket");
    post_is_refused_checkpoint(verifier_router(s), wrong_bucket).await;
    let mut wrong_generation = verified_run_submission("backup", &s.generation, last, clock.now());
    wrong_generation["generation"] = json!("11112222333344445555666677778888");
    post_is_refused_checkpoint(verifier_router(s), wrong_generation).await;
    let mut beyond_head = verified_run_submission("backup", &s.generation, last, clock.now());
    beyond_head["seq"] = json!(
        last.position
            .seq()
            .checked_add(1)
            .expect("a sequence after the head")
    );
    post_is_refused_checkpoint(verifier_router(s), beyond_head).await;
    let zero = "00".repeat(32);
    assert_ne!(last.hash().expect("hash").to_string(), zero);
    let mut wrong_hash = verified_run_submission("backup", &s.generation, last, clock.now());
    wrong_hash["hash"] = json!(zero);
    post_is_refused_checkpoint(verifier_router(s), wrong_hash).await;
    let (status, shown) = get_json(custody_router(s), "/internal/v1/verified_run").await;
    assert_eq!(
        (status, shown["seq"].as_u64()),
        (200, Some(first.position.seq())),
        "refused checkpoints leave the holder: {shown}"
    );
}

async fn equal_sequence_repeats_and_future_time_is_refused(
    s: &Server,
    clock: &Arc<ManualClock>,
    last: &Record,
) {
    let (status, answer) = post_submission(
        verifier_router(s),
        "backup",
        &s.generation,
        last,
        clock.now(),
    )
    .await;
    assert_eq!(status, 200, "{answer}");
    let (status, answer) = post_submission(
        verifier_router(s),
        "backup",
        &s.generation,
        last,
        clock.now(),
    )
    .await;
    assert_eq!(
        status, 200,
        "an equal sequence with the held hash repeats: {answer}"
    );
    let mut equal_sequence = verified_run_submission("backup", &s.generation, last, clock.now());
    equal_sequence["hash"] = json!("00".repeat(32));
    post_is_refused_checkpoint(verifier_router(s), equal_sequence).await;
    let future = UtcMicros::new(
        clock
            .now()
            .get()
            .checked_add(1)
            .expect("a time after the reading"),
    );
    let (status, refused) =
        post_submission(verifier_router(s), "backup", &s.generation, last, future).await;
    assert_eq!(
        (status, refused["code"].as_str()),
        (409, Some("refused")),
        "a future verification time is an invalid checkpoint: {refused}"
    );
    let (status, shown) = get_json(custody_router(s), "/internal/v1/verified_run").await;
    assert_eq!(
        (status, shown["seq"].as_u64()),
        (200, Some(last.position.seq())),
        "a future time leaves the holder: {shown}"
    );
}

async fn malformed_submissions_are_refused(
    s: &Server,
    clock: &Arc<ManualClock>,
    last: &Record,
    head: Position,
) {
    let malformed = [
        {
            let mut body = verified_run_submission("backup", &s.generation, last, clock.now());
            body["holder"] = json!("00000000000000000000000000000001");
            body
        },
        {
            let mut body = verified_run_submission("backup", &s.generation, last, clock.now());
            body["seq"] = json!(0);
            body
        },
        {
            let mut body = verified_run_submission("backup", &s.generation, last, clock.now());
            body["hash"] = json!(last.hash().expect("hash").to_string().to_uppercase());
            body
        },
        {
            let mut body = verified_run_submission("backup", &s.generation, last, clock.now());
            body["generation"] = json!("6F1C3E2A9B8D4F7E0A1B2C3D4E5F6071");
            body
        },
        {
            let mut body = verified_run_submission("backup", &s.generation, last, clock.now());
            body["verified_at"] = json!("2026-01-01 00:00:00");
            body
        },
    ];
    for body in malformed {
        let (status, answer) = post_json(
            verifier_router(s),
            "/internal/v1/verified_run",
            body.clone(),
        )
        .await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (400, Some("malformed")),
            "{body}: {answer}"
        );
    }
    assert_eq!(
        s.app.journal_head().await.expect("head"),
        head,
        "malformed and refused submissions write no record"
    );
}

async fn verifier_fails_closed_without_the_journal_or_trusted_time(
    s: &Server,
    clock: &Arc<ManualClock>,
    last: &Record,
    head: Position,
    pg: &Cut,
) {
    let (status, answer) = post_submission(
        verifier_router(s),
        "backup",
        &s.generation,
        last,
        clock.now(),
    )
    .await;
    assert_eq!(status, 200, "{answer}");
    pg.silence();
    let (status, unavailable) = post_submission(
        verifier_router(s),
        "backup",
        &s.generation,
        last,
        clock.now(),
    )
    .await;
    assert_eq!(
        (status, unavailable["code"].as_str()),
        (503, Some("unavailable")),
        "a journal that stops answering makes the active-chain lookup unavailable: {unavailable}"
    );
    assert_eq!(
        s.app.journal_head().await.expect("head"),
        head,
        "an unavailable lookup writes no record"
    );
    clock.set_health(ClockHealth {
        synced: false,
        ..HEALTHY
    });
    let (status, untrusted) = post_submission(
        verifier_router(s),
        "backup",
        &s.generation,
        last,
        clock.now(),
    )
    .await;
    assert_eq!(
        (status, untrusted["code"].as_str()),
        (503, Some("unavailable")),
        "a checkpoint read on an untrusted clock is unavailable: {untrusted}"
    );
    clock.set_health(HEALTHY);
    let (status, shown) = get_json(custody_router(s), "/internal/v1/verified_run").await;
    assert_eq!(status, 200, "{shown}");
    assert_eq!(shown["seq"], json!(last.position.seq()), "{shown}");
}

#[tokio::test]
async fn verifier_accepts_only_checkpoints_of_the_active_chain_and_bucket() {
    let mut p = parts().await;
    let pg = Cut::new(host_port(&p.journal_url)).await;
    p.api_journal_url = through(&p.journal_url, pg.addr);
    let mut writer = custody_address_writer(&p).await;
    let records = custody_address_records(&mut writer).await;
    let first = records.first().expect("first record").clone();
    let last = records.last().expect("last record").clone();
    assert!(
        first.position.seq() < last.position.seq(),
        "the fixture holds two records"
    );
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = Box::pin(serve_writer_with(
        p,
        Arc::clone(&clock),
        AppConfig {
            lookup_bound: fbx_budget::LOOKUP_BOUND,
            ..config()
        },
        writer,
        BackupSource::Verifier("backup".to_owned()),
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    let head = s.app.journal_head().await.expect("head");
    let (status, answer) = post_submission(
        verifier_router(&s),
        "backup",
        &s.generation,
        &first,
        clock.now(),
    )
    .await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(
        answer,
        json!({}),
        "acceptance answers an empty object: {answer}"
    );
    let (status, answer) = post_submission(
        verifier_router(&s),
        "backup",
        &s.generation,
        &first,
        clock.now(),
    )
    .await;
    assert_eq!(status, 200, "the same checkpoint repeats: {answer}");
    assert_eq!(
        s.app.journal_head().await.expect("head"),
        head,
        "a verifier submission writes no record"
    );
    off_chain_checkpoints_keep_the_first_holder(&s, &clock, &first, &last).await;
    equal_sequence_repeats_and_future_time_is_refused(&s, &clock, &last).await;
    let (status, answer) = post_submission(
        verifier_router(&s),
        "backup",
        &s.generation,
        &last,
        clock.now(),
    )
    .await;
    assert_eq!(status, 200, "{answer}");
    malformed_submissions_are_refused(&s, &clock, &last, head).await;
    verifier_fails_closed_without_the_journal_or_trusted_time(&s, &clock, &last, head, &pg).await;
}

#[tokio::test]
async fn a_refused_checkpoint_preserves_the_holder_and_recovery_drops_it() {
    let p = parts().await;
    let mut writer = custody_address_writer(&p).await;
    let records = custody_address_records(&mut writer).await;
    let record = records.last().expect("record").clone();
    let parent = writer.acknowledged().expect("acknowledged");
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = Box::pin(serve_writer_with(
        p,
        Arc::clone(&clock),
        config(),
        writer,
        BackupSource::Verifier("backup".to_owned()),
    ))
    .await;
    let verifier = || verifier_router(&s);
    let custody = || custody_router(&s);
    let (status, answer) =
        post_submission(verifier(), "backup", &s.generation, &record, clock.now()).await;
    assert_eq!(status, 200, "{answer}");
    let mut refused = verified_run_submission("backup", &s.generation, &record, clock.now());
    refused["bucket"] = json!("another-bucket");
    post_is_refused_checkpoint(verifier(), refused).await;
    let (status, held) = get_json(custody(), "/internal/v1/verified_run").await;
    assert_eq!(status, 200, "{held}");
    assert_eq!(held["seq"], json!(record.position.seq()), "{held}");
    assert_eq!(
        held["hash"],
        record.hash().expect("hash").to_string(),
        "{held}"
    );
    let mut standby_parts = parts().await;
    standby_parts.lease = Duration::from_secs(30);
    let standby = custody_address_writer(&standby_parts).await;
    s.app
        .replace_writer_for_test(standby)
        .await
        .expect("release the old writer");
    let (replacement, checkpoint) = recover_waiting_journal(&s, parent, true).await;
    s.app
        .replace_writer_for_test(replacement)
        .await
        .expect("install the recovered writer");
    let (status, dropped) = get_json(custody(), "/internal/v1/verified_run").await;
    assert_eq!(
        (status, dropped["code"].as_str()),
        (503, Some("backup")),
        "recovery drops the old generation at once: {dropped}"
    );
    let (status, old) =
        post_submission(verifier(), "backup", &s.generation, &record, clock.now()).await;
    assert_eq!(
        (status, old["code"].as_str(), old["reason"].as_str()),
        (409, Some("refused"), Some("checkpoint")),
        "an old generation's checkpoint is refused after recovery: {old}"
    );
    let (status, still) = get_json(custody(), "/internal/v1/verified_run").await;
    assert_eq!(
        (status, still["code"].as_str()),
        (503, Some("backup")),
        "a refused old checkpoint publishes nothing: {still}"
    );
    let recovered_generation = format!("{:032x}", checkpoint.position.generation().get());
    let (status, answer) = post_json(
        verifier(),
        "/internal/v1/verified_run",
        json!({
            "bucket": "backup",
            "generation": recovered_generation,
            "seq": checkpoint.position.seq(),
            "hash": checkpoint.hash.to_string(),
            "verified_at": time_text(clock.now()),
        }),
    )
    .await;
    assert_eq!(status, 200, "{answer}");
    let (status, published) = get_json(custody(), "/internal/v1/verified_run").await;
    assert_eq!(status, 200, "{published}");
    assert_eq!(published["generation"], recovered_generation, "{published}");
    assert_eq!(
        published["seq"],
        json!(checkpoint.position.seq()),
        "{published}"
    );
    assert_eq!(
        published["hash"],
        checkpoint.hash.to_string(),
        "{published}"
    );
    drop(standby_parts);
}

#[tokio::test]
async fn a_survivor_checkpoint_naming_the_active_generation_is_accepted_after_recovery() {
    let p = parts().await;
    let mut writer = custody_address_writer(&p).await;
    let records = custody_address_records(&mut writer).await;
    let survivor = records.first().expect("a record").clone();
    let last = records.last().expect("a record").clone();
    assert!(
        survivor.position.seq() < last.position.seq(),
        "the fixture holds two records"
    );
    let parent = writer.acknowledged().expect("acknowledged");
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = Box::pin(serve_writer_with(
        p,
        Arc::clone(&clock),
        config(),
        writer,
        BackupSource::Verifier("backup".to_owned()),
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    let verifier = || verifier_router(&s);
    let (status, cache, missing) = public_backup_position(&s).await;
    assert_eq!(
        (status, cache.as_deref(), missing["code"].as_str()),
        (503, Some("no-store"), Some("backup")),
        "no verified position is no-store and closed: {missing}"
    );
    let mut standby_parts = parts().await;
    standby_parts.lease = Duration::from_secs(30);
    let standby = custody_address_writer(&standby_parts).await;
    s.app
        .replace_writer_for_test(standby)
        .await
        .expect("release the old writer");
    let (replacement, checkpoint) = recover_waiting_journal(&s, parent, true).await;
    assert_ne!(
        checkpoint.position.generation(),
        survivor.position.generation(),
        "the survivor keeps the old generation"
    );
    s.app
        .replace_writer_for_test(replacement)
        .await
        .expect("install the recovered writer");
    let recovered_generation = generation_text(checkpoint.position.generation());
    let survivor_hash = survivor.hash().expect("hash").to_string();
    let (status, answer) = post_json(
        verifier(),
        "/internal/v1/verified_run",
        json!({
            "bucket": "backup",
            "generation": recovered_generation,
            "seq": survivor.position.seq(),
            "hash": survivor_hash,
            "verified_at": time_text(clock.now()),
        }),
    )
    .await;
    assert_eq!(
        status, 200,
        "a survivor's checkpoint names the active generation: {answer}"
    );
    let (status, cache, published) = public_backup_position(&s).await;
    assert_eq!(
        (status, cache.as_deref()),
        (200, Some("no-store")),
        "the published survivor position is served: {published}"
    );
    assert_eq!(published["generation"], recovered_generation, "{published}");
    assert_eq!(
        published["seq"],
        json!(survivor.position.seq()),
        "{published}"
    );
    assert_eq!(published["hash"], survivor_hash, "{published}");
    drop(standby_parts);
}

async fn backup_position_follows_the_freshness_bound(
    s: &Server,
    clock: &Arc<ManualClock>,
    verified_at: UtcMicros,
) {
    let age = u64::try_from(fbx_budget::VERIFIED_RUN_MAX_AGE.as_micros()).expect("age");
    clock.set_now(UtcMicros::new(
        verified_at.get().checked_add(age).expect("time"),
    ));
    let (status, cache, bound) = public_backup_position(s).await;
    assert_eq!(
        (status, cache.as_deref()),
        (200, Some("no-store")),
        "a position exactly at the freshness bound is inside: {bound}"
    );
    clock.set_now(UtcMicros::new(
        verified_at
            .get()
            .checked_add(age)
            .and_then(|time| time.checked_add(1))
            .expect("time"),
    ));
    let (status, cache, stale) = public_backup_position(s).await;
    assert_eq!(
        (status, cache.as_deref(), stale["code"].as_str()),
        (503, Some("no-store"), Some("backup")),
        "a stale position is no-store and closed: {stale}"
    );
    clock.set_now(UtcMicros::new(
        verified_at.get().checked_sub(1).expect("time"),
    ));
    let (status, cache, future) = public_backup_position(s).await;
    assert_eq!(
        (status, cache.as_deref(), future["code"].as_str()),
        (503, Some("no-store"), Some("backup")),
        "a position verified after the reading is no-store and closed: {future}"
    );
}

#[tokio::test]
async fn backup_position_is_no_store_and_fails_closed() {
    let p = parts().await;
    let mut writer = custody_address_writer(&p).await;
    let records = custody_address_records(&mut writer).await;
    let record = records.last().expect("record").clone();
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = Box::pin(serve_writer_with(
        p,
        Arc::clone(&clock),
        config(),
        writer,
        BackupSource::Verifier("backup".to_owned()),
    ))
    .await;
    let verifier = || fbx_api::internal::verifier_api(s.app.service_handle());
    let (status, cache, missing) = public_backup_position(&s).await;
    assert_eq!(
        (status, cache.as_deref(), missing["code"].as_str()),
        (503, Some("no-store"), Some("backup")),
        "no verified position is no-store and closed: {missing}"
    );
    let behind = s.open("/v1/backup-position").await;
    behind.refused("backup", "unknown");
    assert_eq!(
        behind.retry_after,
        Some(fbx_budget::RETRY_AFTER.as_secs()),
        "a backup 503 keeps the short wait: {}",
        behind.body
    );
    let verified_at = clock.now();
    let (status, answer) =
        post_submission(verifier(), "backup", &s.generation, &record, verified_at).await;
    assert_eq!(status, 200, "{answer}");
    let (status, cache, found) = public_backup_position(&s).await;
    assert_eq!(status, 200, "{found}");
    assert_eq!(cache.as_deref(), Some("no-store"), "{found}");
    assert_eq!(
        found.as_object().map_or(0, serde_json::Map::len),
        5,
        "{found}"
    );
    assert_eq!(found["bucket"], "backup", "{found}");
    assert_eq!(found["generation"], s.generation.as_str(), "{found}");
    assert_eq!(found["seq"], json!(record.position.seq()), "{found}");
    assert_eq!(
        found["hash"],
        record.hash().expect("hash").to_string(),
        "{found}"
    );
    assert_eq!(found["verified_at"], time_text(verified_at), "{found}");
    backup_position_follows_the_freshness_bound(&s, &clock, verified_at).await;
    clock.set_now(verified_at);
    clock.set_health(ClockHealth {
        synced: false,
        ..HEALTHY
    });
    let (status, cache, untrusted) = public_backup_position(&s).await;
    assert_eq!(
        (
            status,
            cache.as_deref(),
            untrusted["code"].as_str(),
            untrusted["outcome"].as_str(),
        ),
        (503, Some("no-store"), Some("clock"), Some("not_applied")),
        "an untrusted clock is no-store, closed and answers clock, never backup: {untrusted}"
    );
    let faulted = s.open("/v1/backup-position").await;
    faulted.refused("clock", "not_applied");
    assert_eq!(
        faulted.retry_after,
        Some(
            fbx_api::unavailable::Unavailable::Clock
                .retry_after()
                .as_secs()
        ),
        "a clock 503 asks for the clock answer's own wait: {}",
        faulted.body
    );
    let (status, unavailable) =
        post_submission(verifier(), "backup", &s.generation, &record, verified_at).await;
    assert_eq!(
        (status, unavailable["code"].as_str()),
        (503, Some("unavailable")),
        "a verifier write needs trusted time: {unavailable}"
    );
    clock.set_health(HEALTHY);
    let (status, cache, restored) = public_backup_position(&s).await;
    assert_eq!(
        (status, cache.as_deref()),
        (200, Some("no-store")),
        "{restored}"
    );
    assert_eq!(
        restored["verified_at"],
        time_text(verified_at),
        "{restored}"
    );
}

const SEGMENT_G2: Generation = Generation::new(0xc0ff_ee00_1122_3344_5566_7788_99aa_bbcc);
const SEGMENT_G3: Generation = Generation::new(0x7a2c_4f3b_0c9e_5a8f_1b2c_3d4e_5f60_7182);

fn generation_text(generation: Generation) -> String {
    format!("{:032x}", generation.get())
}

fn checkpoint_of(record: &Record) -> Checkpoint {
    Checkpoint::new(record.position, record.hash().expect("a record hash"))
}

async fn expire_segment_leases(admin: &str) {
    connect(admin)
        .await
        .execute(
            "UPDATE lease SET expires_at = clock_timestamp() - interval '1 second' WHERE id = 1",
            &[],
        )
        .await
        .expect("expire the lease");
}

struct Segmented {
    records: Vec<Record>,
}

impl Segmented {
    fn record(&self, seq: u64) -> &Record {
        let index = usize::try_from(seq.checked_sub(1).expect("a sequence")).expect("in range");
        self.records.get(index).expect("a record")
    }

    fn hash(&self, seq: u64) -> String {
        self.record(seq).hash().expect("a hash").to_string()
    }

    fn generation(&self, seq: u64) -> String {
        generation_text(self.record(seq).position.generation())
    }

    fn checkpoint(&self, seq: u64) -> Checkpoint {
        checkpoint_of(self.record(seq))
    }

    fn head(&self) -> u64 {
        self.records.last().expect("a record").position.seq()
    }
}

async fn segmented_journal(p: &Parts) -> Segmented {
    let mut writer = custody_address_writer(p).await;
    writer.archive().await.expect("the launch segment");
    for account in [B, C] {
        writer
            .handle(Request::OpenAccount(account), now_micros(), None)
            .await
            .expect("an account");
    }
    archive_all(&mut writer).await;
    let first = writer.records().await.expect("records");
    assert_eq!(first.len(), 5, "the first generation's records");
    let parent = checkpoint_of(first.last().expect("a record"));
    drop(writer);
    expire_segment_leases(&p.journal_admin).await;
    let mut db = JournalDb::connect(&p.journal_url, "segment-recovery", p.lease)
        .await
        .expect("the lease is free");
    let recovered = off_the_hour();
    let (_, recovery) = Chain::recover(
        SEGMENT_G2,
        parent,
        RecordFormat::Two,
        Vec::new(),
        recovered,
        None,
    )
    .expect("a recovery record");
    db.append(&[recovery]).await.expect("append the recovery");
    drop(db);
    expire_segment_leases(&p.journal_admin).await;
    let db = JournalDb::connect(&p.journal_url, "segment-g2", p.lease)
        .await
        .expect("the lease is free");
    let mut writer = Writer::start(db, p.store.clone(), G1, recovered, TEST_CLOCK_ERROR_NS)
        .await
        .expect("the recovery replays");
    archive_all(&mut writer).await;
    for id in 4_u128..=6 {
        writer
            .handle(Request::OpenAccount(AccountId::new(id)), recovered, None)
            .await
            .expect("an account");
    }
    archive_all(&mut writer).await;
    let records = writer.records().await.expect("records");
    assert_eq!(records.len(), 9, "both generations' records");
    drop(writer);
    expire_segment_leases(&p.journal_admin).await;
    Segmented { records }
}

async fn segmented_server() -> (Server, Segmented) {
    let p = parts().await;
    let segmented = Box::pin(segmented_journal(&p)).await;
    let recovered = segmented.records[5].time;
    let db = JournalDb::connect(&p.journal_url, "segment-serve", p.lease)
        .await
        .expect("the lease is free");
    let now = UtcMicros::new(
        recovered
            .get()
            .checked_add(1_000_000)
            .expect("a second later"),
    );
    let writer = Writer::start(db, p.store.clone(), G1, now, TEST_CLOCK_ERROR_NS)
        .await
        .expect("the journal replays");
    let clock = Arc::new(ManualClock::new(now, HEALTHY));
    let ticks = Arc::clone(&clock);
    tokio::spawn(async move {
        loop {
            ticks.advance(Duration::from_millis(50));
            #[expect(
                clippy::disallowed_methods,
                reason = "moves the manual clock 50 ms per 50 ms of real time for the server's life"
            )]
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
    let s = Box::pin(serve_writer_with(
        p,
        clock,
        config(),
        writer,
        BackupSource::None,
    ))
    .await;
    (s, segmented)
}

/// One minute past the next whole hour: `serve_writer_with` seals every hour on the hour from a
/// region-loss recovery's time, so a generation recovered here, served on a clock that starts
/// here, seals nothing for 59 minutes, whatever the wall time the test runs at.
fn off_the_hour() -> UtcMicros {
    const HOUR: u64 = 3_600_000_000;
    let next = now_micros()
        .get()
        .checked_div(HOUR)
        .and_then(|h| h.checked_add(1))
        .and_then(|h| h.checked_mul(HOUR))
        .expect("an hour");
    UtcMicros::new(next.checked_add(60_000_000).expect("a minute past"))
}

async fn segment_page(s: &Server, query: &str) -> (u16, Value) {
    get_json(
        verifier_router(s),
        &format!("/internal/v1/segment_definitions{query}"),
    )
    .await
}

async fn advance_segment_head(s: &Server, g2: &str, sample_seq: u64) -> Value {
    let (holder, token) = leased_holder(s).await;
    let written = plain_answer(
        s,
        "/internal/v1/cursor",
        cursor_call(holder, token, "BTC/bitcoin-regtest", &watch_block(2, 1)),
        true,
    )
    .await;
    let advanced_seq = written["position"]["seq"].as_u64().expect("a sequence");
    assert_eq!(
        advanced_seq,
        sample_seq.checked_add(1).expect("a sequence"),
        "the cursor follows the startup sample: {written}"
    );
    let (advanced_generation, advanced_hash) = journal_record_text(s, advanced_seq).await;
    assert_eq!(
        advanced_generation, g2,
        "the new segment is the active generation's"
    );
    json!({"seq": advanced_seq, "hash": advanced_hash})
}

async fn journal_record_text(s: &Server, seq: u64) -> (String, String) {
    let seq = i64::try_from(seq).expect("a sequence");
    let row = connect(&s.parts.journal_admin)
        .await
        .query_one(
            "SELECT generation, hash FROM journal WHERE seq = $1",
            &[&seq],
        )
        .await
        .expect("the record");
    let generation: [u8; 16] = row.get::<_, Vec<u8>>(0).try_into().expect("a generation");
    let hash: [u8; 32] = row.get::<_, Vec<u8>>(1).try_into().expect("a hash");
    (
        format!("{:032x}", u128::from_be_bytes(generation)),
        fbx_journal::RecordHash::from_bytes(hash).to_string(),
    )
}

#[tokio::test]
async fn segment_pages_report_the_latest_defined_head_and_include_inherited_segments() {
    let (s, segmented) = Box::pin(segmented_server()).await;
    wait_for_startup_archive(&s).await;
    let g1 = segmented.generation(1);
    let g2 = segmented.generation(6);
    assert_eq!(g1, generation_text(G1));
    assert_eq!(g2, generation_text(SEGMENT_G2));
    assert_eq!(segmented.head(), 9);
    let sample_seq = segmented.head().checked_add(1).expect("a sequence");
    let (sample_generation, sample_hash) = journal_record_text(&s, sample_seq).await;
    assert_eq!(
        sample_generation, g2,
        "the startup sample is in the active generation"
    );
    let head = json!({"seq": sample_seq, "hash": sample_hash});
    let (status, first) = segment_page(&s, "?limit=2").await;
    assert_eq!(status, 200, "{first}");
    assert_eq!(first["generation"], json!(g2), "{first}");
    assert_eq!(first["head"], head, "{first}");
    assert_eq!(
        first["segments"],
        json!([
            {"generation": g1, "first_seq": 1, "last_seq": 3, "end_hash": segmented.hash(3)},
            {"generation": g1, "first_seq": 4, "last_seq": 5, "end_hash": segmented.hash(5)},
        ]),
        "the first page holds the first generation's segments: {first}"
    );
    assert_eq!(first["next"], json!(5), "{first}");
    let advanced = advance_segment_head(&s, &g2, sample_seq).await;
    let (status, second) =
        segment_page(&s, &format!("?generation={g2}&after=5&through=9&limit=1")).await;
    assert_eq!(status, 200, "{second}");
    assert_eq!(
        second["head"], advanced,
        "a page reports the latest defined segment end: {second}"
    );
    assert_eq!(
        second["segments"],
        json!([{"generation": g2, "first_seq": 6, "last_seq": 6, "end_hash": segmented.hash(6)}]),
        "{second}"
    );
    assert_eq!(second["next"], json!(6), "{second}");
    let (status, third) = segment_page(&s, &format!("?generation={g2}&after=6&through=9")).await;
    assert_eq!(status, 200, "{third}");
    assert_eq!(
        third["head"], advanced,
        "a page reports the latest defined segment end: {third}"
    );
    assert_eq!(
        third["segments"],
        json!([{"generation": g2, "first_seq": 7, "last_seq": 9, "end_hash": segmented.hash(9)}]),
        "{third}"
    );
    assert_eq!(
        third["next"],
        json!(9),
        "the walk continues past the first head's generation: {third}"
    );
    let (status, fourth) = segment_page(
        &s,
        &format!("?generation={g2}&after=9&through={sample_seq}"),
    )
    .await;
    assert_eq!(status, 200, "{fourth}");
    assert_eq!(
        fourth["head"], advanced,
        "a page reports the latest defined segment end: {fourth}"
    );
    assert_eq!(
        fourth["segments"],
        json!([{"generation": sample_generation, "first_seq": sample_seq, "last_seq": sample_seq, "end_hash": sample_hash}]),
        "{fourth}"
    );
    assert_eq!(
        fourth["next"],
        json!(sample_seq),
        "a page pinned at an older through still names its cursor: {fourth}"
    );
    let (status, all) = segment_page(&s, "").await;
    assert_eq!(status, 200, "{all}");
    assert_eq!(
        all["segments"].as_array().map(Vec::len),
        Some(6),
        "the default limit serves every segment: {all}"
    );
    assert_eq!(all["next"], Value::Null, "{all}");
    let (status, after_head) = segment_page(
        &s,
        &format!("?generation={g2}&after={sample_seq}&through={sample_seq}"),
    )
    .await;
    assert_eq!(status, 200, "{after_head}");
    assert_eq!(after_head["head"], advanced, "{after_head}");
    assert_eq!(after_head["segments"], json!([]), "{after_head}");
    assert_eq!(after_head["next"], Value::Null, "{after_head}");
}

#[tokio::test]
async fn segment_walk_rejects_invalid_cursors_bounds_and_limits() {
    let (s, segmented) = Box::pin(segmented_server()).await;
    wait_for_startup_archive(&s).await;
    let g2 = segmented.generation(6);
    let malformed = [
        "?generation=".to_owned(),
        "?generation=zz".to_owned(),
        "?generation=6F1C3E2A9B8D4F7E0A1B2C3D4E5F6071".to_owned(),
        "?generation=6f1c3e2a9b8d4f7e0a1b2c3d4e5f60".to_owned(),
        "?generation=6f1c3e2a9b8d4f7e0a1b2c3d4e5f60710a".to_owned(),
        "?after=".to_owned(),
        "?after=-1".to_owned(),
        "?after=%2B1".to_owned(),
        "?after=01".to_owned(),
        "?after=1.5".to_owned(),
        "?after=abc".to_owned(),
        "?after=4".to_owned(),
        "?after=9223372036854775808".to_owned(),
        "?through=".to_owned(),
        "?through=-1".to_owned(),
        "?through=01".to_owned(),
        "?through=7".to_owned(),
        "?through=8".to_owned(),
        "?through=11".to_owned(),
        "?after=5&through=3".to_owned(),
        "?limit=0".to_owned(),
        "?limit=101".to_owned(),
        "?limit=0100".to_owned(),
        "?limit=-1".to_owned(),
        "?limit=abc".to_owned(),
        "?limit=".to_owned(),
        "?limit=1.5".to_owned(),
        "?limit=9223372036854775808".to_owned(),
        "?unknown=1".to_owned(),
        "?limit=1&limit=2".to_owned(),
        "?after=0&after=0".to_owned(),
        format!("?generation={g2}&generation={g2}"),
    ];
    for query in malformed {
        let (status, answer) = segment_page(&s, &query).await;
        assert_eq!(status, 400, "{query}: {answer}");
        assert_eq!(answer, json!({"code": "malformed"}), "{query}: {answer}");
    }
    let served = [
        "?limit=1".to_owned(),
        "?limit=100".to_owned(),
        "?after=0".to_owned(),
        "?after=3".to_owned(),
        "?through=10".to_owned(),
        format!("?generation={g2}&after=5&through=9"),
        "?after=9&through=9".to_owned(),
    ];
    for query in served {
        let (status, answer) = segment_page(&s, &query).await;
        assert_eq!(status, 200, "{query}: {answer}");
    }
    let (status, one) = segment_page(&s, "?limit=1").await;
    assert_eq!(status, 200, "{one}");
    assert_eq!(one["segments"].as_array().map(Vec::len), Some(1), "{one}");
    assert_eq!(one["next"], json!(3), "{one}");
}

#[tokio::test]
async fn a_generation_change_invalidates_a_segment_walk() {
    let p = parts().await;
    let segmented = Box::pin(segmented_journal(&p)).await;
    let db = JournalDb::connect(&p.journal_url, "segment-walk", p.lease)
        .await
        .expect("the lease is free");
    let writer = Writer::start(db, p.store.clone(), G1, now_micros(), TEST_CLOCK_ERROR_NS)
        .await
        .expect("the journal replays");
    let clock = Arc::new(SystemClock::with_health(HEALTHY));
    let s = Box::pin(serve_writer_with(
        p,
        clock,
        config(),
        writer,
        BackupSource::None,
    ))
    .await;
    wait_for_startup_archive(&s).await;
    let g2 = segmented.generation(6);
    let (status, first) = segment_page(&s, &format!("?generation={g2}&limit=2")).await;
    assert_eq!(status, 200, "{first}");
    assert_eq!(first["next"], json!(5), "{first}");
    let parent = segmented.checkpoint(9);
    let mut standby_parts = parts().await;
    standby_parts.lease = Duration::from_secs(30);
    let standby = custody_address_writer(&standby_parts).await;
    s.app
        .replace_writer_for_test(standby)
        .await
        .expect("release the old writer");
    let (replacement, checkpoint) = recover_waiting_journal(&s, parent, true).await;
    s.app
        .replace_writer_for_test(replacement)
        .await
        .expect("install the recovered writer");
    let (status, changed) = segment_page(&s, &format!("?generation={g2}&after=5&through=9")).await;
    assert_eq!(
        (status, changed["code"].as_str()),
        (409, Some("generation")),
        "the old walk's next page is refused: {changed}"
    );
    let g3 = generation_text(SEGMENT_G3);
    assert_eq!(checkpoint.position.seq(), 10);
    let (status, fresh) = segment_page(&s, "").await;
    assert_eq!(status, 200, "{fresh}");
    assert_eq!(fresh["generation"], json!(g3), "{fresh}");
    assert_eq!(
        fresh["head"],
        json!({"seq": 10, "hash": checkpoint.hash.to_string()}),
        "{fresh}"
    );
    assert_eq!(
        fresh["segments"],
        json!([
            {"generation": segmented.generation(1), "first_seq": 1, "last_seq": 3, "end_hash": segmented.hash(3)},
            {"generation": segmented.generation(1), "first_seq": 4, "last_seq": 5, "end_hash": segmented.hash(5)},
            {"generation": g2, "first_seq": 6, "last_seq": 6, "end_hash": segmented.hash(6)},
            {"generation": g2, "first_seq": 7, "last_seq": 9, "end_hash": segmented.hash(9)},
            {"generation": g3, "first_seq": 10, "last_seq": 10, "end_hash": checkpoint.hash.to_string()},
        ]),
        "the fresh walk keeps every inherited segment's generation: {fresh}"
    );
    assert_eq!(fresh["next"], Value::Null, "{fresh}");
    drop(standby_parts);
}

#[tokio::test]
async fn a_source_error_never_returns_a_partial_page() {
    let mut p = parts().await;
    let segmented = Box::pin(segmented_journal(&p)).await;
    let pg = Cut::new(host_port(&p.journal_url)).await;
    let proxied = through(&p.journal_url, pg.addr);
    p.api_journal_url = proxied.clone();
    let db = JournalDb::connect(&proxied, "segment-proxy", p.lease)
        .await
        .expect("the lease is free");
    let writer = Writer::start(db, p.store.clone(), G1, now_micros(), TEST_CLOCK_ERROR_NS)
        .await
        .expect("the journal replays");
    let clock = Arc::new(SystemClock::with_health(HEALTHY));
    let s = Box::pin(serve_writer_with(
        p,
        clock,
        config(),
        writer,
        BackupSource::None,
    ))
    .await;
    wait_for_startup_archive(&s).await;
    let g2 = segmented.generation(6);
    let (status, first) = segment_page(&s, "?limit=2").await;
    assert_eq!(status, 200, "{first}");
    assert_eq!(first["next"], json!(5), "{first}");
    pg.silence();
    let (status, unavailable) =
        segment_page(&s, &format!("?generation={g2}&after=5&through=9")).await;
    assert_eq!(status, 503, "{unavailable}");
    assert_eq!(
        unavailable,
        json!({"code": "unavailable", "outcome": "unknown"}),
        "a source failure returns no page: {unavailable}"
    );
}

fn transfer_identity(to: &str, amount: u128, txid: u8, token: Option<&str>) -> Value {
    json!({
        "amount": amount.to_string(),
        "k": 0,
        "network": "bitcoin-regtest",
        "to": to,
        "token": token,
        "txid": format!("{txid:02x}").repeat(32),
    })
}

fn block_at(height: u64) -> Value {
    json!({"hash": "0c".repeat(32), "height": height})
}

#[tokio::test]
async fn address_requests_and_address_round_trip_and_repeat() {
    let p = parts().await;
    let mut writer = custody_address_writer(&p).await;
    let rail = "BTC/bitcoin-regtest";
    for account in [B, C] {
        writer
            .handle(Request::OpenAccount(account), now_micros(), None)
            .await
            .expect("account");
        writer.request_address(account, rail).expect("ask");
    }
    archive_all(&mut writer).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let listed = || {
        get_json(
            custody(),
            "/internal/v1/address_requests?rail=BTC/bitcoin-regtest",
        )
    };
    let (status, queued) = listed().await;
    assert_eq!(status, 200, "{queued}");
    assert_eq!(
        queued,
        json!({"accounts": [format!("{:032x}", B.get()), format!("{:032x}", C.get())]}),
        "{queued}"
    );
    let (status, missing) = get_json(custody(), "/internal/v1/address_requests").await;
    assert_eq!(
        (status, missing["code"].as_str()),
        (400, Some("malformed")),
        "{missing}"
    );
    let (status, extra) = get_json(
        custody(),
        "/internal/v1/address_requests?rail=BTC/bitcoin-regtest&extra=1",
    )
    .await;
    assert_eq!(
        (status, extra["code"].as_str()),
        (400, Some("malformed")),
        "{extra}"
    );
    let holder = "00000000000000000000000000000001";
    let (status, lease) =
        post_json(custody(), "/internal/v1/lease", json!({"holder": holder})).await;
    assert_eq!(status, 200, "{lease}");
    let token = lease["token"].as_i64().expect("token");
    let before = s.app.journal_head().await.expect("head");
    let body = json!({
        "holder": holder,
        "token": token,
        "account": format!("{:032x}", B.get()),
        "rail": rail,
        "address": "bcrt1qdepositaddressforaccountbbbbbbbbbb",
    });
    let (status, first) = post_json(custody(), "/internal/v1/address", body.clone()).await;
    assert_eq!(status, 200, "{first}");
    assert_eq!(first["first"], true, "{first}");
    assert!(
        first["position"]["seq"].as_u64().expect("seq") > before.seq(),
        "{first}"
    );
    let (status, remaining) = listed().await;
    assert_eq!(status, 200, "{remaining}");
    assert_eq!(
        remaining,
        json!({"accounts": [format!("{:032x}", C.get())]}),
        "{remaining}"
    );
    let unchanged = requested(&s).await;
    let (status, repeat) = post_json(custody(), "/internal/v1/address", body).await;
    assert_eq!(status, 200, "{repeat}");
    assert_eq!(repeat["first"], false, "{repeat}");
    assert_eq!(repeat["position"], first["position"], "{repeat}");
    assert_eq!(requested(&s).await, unchanged, "a repeat writes nothing");
}

type CreditCase = (
    &'static str,
    &'static str,
    u128,
    u8,
    Option<&'static str>,
    &'static str,
    Option<&'static str>,
);

fn credit_cases() -> [CreditCase; 5] {
    [
        (
            "credited",
            "bcrt1qdepositaddressforaccountaaaaaaaaaa",
            100_000_000,
            1,
            None,
            "credited",
            None,
        ),
        (
            "suspense",
            "bcrt1qunassignedaddressfornobodyaaaaaaaa",
            100_000_000,
            2,
            None,
            "suspense",
            Some("unassigned_address"),
        ),
        (
            "house",
            "bcrt1qhouseaddressforoperatoraaaaaaaaaaaa",
            100_000_000,
            3,
            None,
            "house_funded",
            None,
        ),
        (
            "foreign",
            "bcrt1qdepositaddressforaccountaaaaaaaaaa",
            100_000_000,
            4,
            Some("0x5FbDB2315678afecb367f032d93F642f64180aa3"),
            "foreign",
            None,
        ),
        (
            "quarantined",
            "bcrt1qdepositaddressforaccountaaaaaaaaaa",
            2_100_000_000_000_001,
            5,
            None,
            "quarantined",
            Some("over_ceiling"),
        ),
    ]
}

#[tokio::test]
async fn credit_returns_the_disposition_and_live_occurrence() {
    let p = parts().await;
    let mut writer = custody_address_writer(&p).await;
    let rail = "BTC/bitcoin-regtest";
    let bound = "bcrt1qdepositaddressforaccountaaaaaaaaaa";
    writer.request_address(A, rail).expect("ask");
    writer
        .address(A, rail, bound.to_owned(), now_micros())
        .await
        .expect("address");
    writer
        .house_address(
            rail,
            "bcrt1qhouseaddressforoperatoraaaaaaaaaaaa".to_owned(),
            now_micros(),
        )
        .await
        .expect("house");
    archive_all(&mut writer).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let holder = "00000000000000000000000000000001";
    let (status, lease) =
        post_json(custody(), "/internal/v1/lease", json!({"holder": holder})).await;
    assert_eq!(status, 200, "{lease}");
    let token = lease["token"].as_i64().expect("token");
    let mut answers = Vec::new();
    for (name, to, amount, txid, token_text, kind, reason) in credit_cases() {
        let (status, answer) = post_json(
            custody(),
            "/internal/v1/credit",
            json!({
                "holder": holder,
                "token": token,
                "rail": rail,
                "identity": transfer_identity(to, amount, txid, token_text),
                "block": block_at(100 + u64::from(txid)),
            }),
        )
        .await;
        assert_eq!(status, 200, "{name}: {answer}");
        assert_eq!(answer["first"], true, "{name}: {answer}");
        assert_eq!(answer["kind"], kind, "{name}: {answer}");
        assert_eq!(answer["occurrence"], 1, "{name}: {answer}");
        match reason {
            Some(reason) => assert_eq!(answer["reason"], reason, "{name}: {answer}"),
            None => assert!(answer.get("reason").is_none(), "{name}: {answer}"),
        }
        answers.push((name, answer));
    }
    let credited = &answers[0].1;
    let head = requested(&s).await;
    let (status, repeat) = post_json(
        custody(),
        "/internal/v1/credit",
        json!({
            "holder": holder,
            "token": token,
            "rail": rail,
            "identity": transfer_identity(bound, 100_000_000, 1, None),
            "block": block_at(101),
        }),
    )
    .await;
    assert_eq!(status, 200, "{repeat}");
    assert_eq!(repeat["first"], false, "{repeat}");
    assert_eq!(repeat["position"], credited["position"], "{repeat}");
    assert_eq!(repeat["kind"], "credited", "{repeat}");
    assert_eq!(repeat["occurrence"], 1, "{repeat}");
    assert_eq!(requested(&s).await, head, "a repeat writes nothing");
}

#[tokio::test]
async fn removed_returns_its_first_record_on_repeat() {
    let p = parts().await;
    let mut writer = custody_address_writer(&p).await;
    let rail = "BTC/bitcoin-regtest";
    let bound = "bcrt1qdepositaddressforaccountaaaaaaaaaa";
    writer.request_address(A, rail).expect("ask");
    writer
        .address(A, rail, bound.to_owned(), now_micros())
        .await
        .expect("address");
    archive_all(&mut writer).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let holder = "00000000000000000000000000000001";
    let (status, lease) =
        post_json(custody(), "/internal/v1/lease", json!({"holder": holder})).await;
    assert_eq!(status, 200, "{lease}");
    let token = lease["token"].as_i64().expect("token");
    let identity = transfer_identity(bound, 100_000_000, 7, None);
    let (status, credited) = post_json(
        custody(),
        "/internal/v1/credit",
        json!({
            "holder": holder,
            "token": token,
            "rail": rail,
            "identity": identity.clone(),
            "block": block_at(200),
        }),
    )
    .await;
    assert_eq!(status, 200, "{credited}");
    assert_eq!(credited["kind"], "credited", "{credited}");
    let body = json!({
        "holder": holder,
        "token": token,
        "identity": identity,
        "occurrence": 1,
    });
    let (status, first) = post_json(custody(), "/internal/v1/removed", body.clone()).await;
    assert_eq!(status, 200, "{first}");
    assert_eq!(first["first"], true, "{first}");
    assert!(
        first["position"]["seq"].as_u64().expect("seq")
            > credited["position"]["seq"].as_u64().expect("seq"),
        "{first}"
    );
    let head = requested(&s).await;
    let (status, repeat) = post_json(custody(), "/internal/v1/removed", body).await;
    assert_eq!(status, 200, "{repeat}");
    assert_eq!(repeat["first"], false, "{repeat}");
    assert_eq!(repeat["position"], first["position"], "{repeat}");
    assert_eq!(requested(&s).await, head, "a repeat writes nothing");
}

async fn served_deposit_writer() -> (Server, Arc<ManualClock>) {
    let p = parts().await;
    let mut writer = custody_address_writer(&p).await;
    let rail = "BTC/bitcoin-regtest";
    writer.request_address(A, rail).expect("ask");
    writer
        .address(
            A,
            rail,
            "bcrt1qdepositaddressforaccountaaaaaaaaaa".to_owned(),
            now_micros(),
        )
        .await
        .expect("address");
    archive_all(&mut writer).await;
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = Box::pin(serve_writer_with_service(
        p,
        Arc::clone(&clock),
        config(),
        writer,
        BackupSource::None,
        ServiceConfig {
            seal_interval: Duration::from_hours(1),
            custody_lease: Duration::from_secs(2),
        },
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    (s, clock)
}

async fn unleased_and_malformed_deposit_writes_leave_the_head(
    s: &Server,
    holder: &str,
    token: i64,
    identity: &Value,
    block: &Value,
) {
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let head = requested(s).await;
    let unheld = token.checked_add(1).expect("token");
    let (status, stale) = post_json(
        custody(),
        "/internal/v1/credit",
        json!({
            "holder": holder,
            "token": unheld,
            "rail": "BTC/bitcoin-regtest",
            "identity": identity,
            "block": block,
        }),
    )
    .await;
    assert_eq!(
        (status, stale["code"].as_str()),
        (409, Some("lease")),
        "{stale}"
    );
    assert_eq!(requested(s).await, head, "an unheld lease writes nothing");
    let (status, malformed) = post_json(
        custody(),
        "/internal/v1/credit",
        json!({
            "holder": holder,
            "token": token,
            "rail": "BTC/bitcoin-regtest",
            "identity": identity,
            "block": block,
            "extra": 1,
        }),
    )
    .await;
    assert_eq!(
        (status, malformed["code"].as_str()),
        (400, Some("malformed")),
        "{malformed}"
    );
    assert_eq!(requested(s).await, head);
}

async fn an_expired_lease_and_an_unknown_occurrence_leave_the_head(
    s: &Server,
    holder: &str,
    token: i64,
    identity: &Value,
) {
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let head = requested(s).await;
    let (status, expired) = post_json(
        custody(),
        "/internal/v1/removed",
        json!({
            "holder": holder,
            "token": token,
            "identity": identity,
            "occurrence": 1,
        }),
    )
    .await;
    assert_eq!(
        (status, expired["code"].as_str()),
        (409, Some("lease")),
        "{expired}"
    );
    assert_eq!(requested(s).await, head, "an expired pair writes nothing");
    let (status, renewed) =
        post_json(custody(), "/internal/v1/lease", json!({"holder": holder})).await;
    assert_eq!(status, 200, "{renewed}");
    let renewed_token = renewed["token"].as_i64().expect("token");
    let (status, refused) = post_json(
        custody(),
        "/internal/v1/removed",
        json!({
            "holder": holder,
            "token": renewed_token,
            "identity": identity,
            "occurrence": 2,
        }),
    )
    .await;
    assert_eq!(
        (status, refused["code"].as_str()),
        (409, Some("refused")),
        "{refused}"
    );
    assert_eq!(requested(s).await, head, "a refusal writes nothing");
}

#[tokio::test]
async fn deposit_writes_require_a_live_lease_and_wait_for_archive() {
    let (s, clock) = served_deposit_writer().await;
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let holder = "00000000000000000000000000000001";
    let (status, granted) =
        post_json(custody(), "/internal/v1/lease", json!({"holder": holder})).await;
    assert_eq!(status, 200, "{granted}");
    let token = granted["token"].as_i64().expect("token");
    let identity = transfer_identity(
        "bcrt1qdepositaddressforaccountaaaaaaaaaa",
        100_000_000,
        9,
        None,
    );
    let block = block_at(300);
    unleased_and_malformed_deposit_writes_leave_the_head(&s, holder, token, &identity, &block)
        .await;
    let body = json!({
        "holder": holder,
        "token": token,
        "rail": "BTC/bitcoin-regtest",
        "identity": identity,
        "block": block,
    });
    s.parts.cut.cut();
    let before_write = requested(&s).await.len();
    let write = tokio::spawn({
        let service = s.app.service_handle();
        async move {
            post_json(
                fbx_api::internal::custody_api(service),
                "/internal/v1/credit",
                body,
            )
            .await
        }
    });
    until("the credit is written", || async {
        (requested(&s).await.len() > before_write).then_some((200, Value::Null))
    })
    .await;
    assert!(!write.is_finished(), "the answer waited for the archive");
    s.parts.cut.mend();
    clock.advance(fbx_budget::ARCHIVE_EVERY);
    let (status, credited) = write.await.expect("task");
    assert_eq!(status, 200, "{credited}");
    assert_eq!(credited["first"], true, "{credited}");
    assert_eq!(credited["kind"], "credited", "{credited}");
    clock.advance(Duration::from_secs(2));
    an_expired_lease_and_an_unknown_occurrence_leave_the_head(&s, holder, token, &identity).await;
}

async fn served_pending_writer() -> Server {
    let p = parts().await;
    let mut writer = custody_address_writer(&p).await;
    let rail = "BTC/bitcoin-regtest";
    writer.request_address(A, rail).expect("ask");
    writer
        .address(
            A,
            rail,
            "bcrt1qdepositaddressforaccountaaaaaaaaaa".to_owned(),
            now_micros(),
        )
        .await
        .expect("address");
    archive_all(&mut writer).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    s
}

async fn leased_holder(s: &Server) -> (&'static str, i64) {
    let holder = "00000000000000000000000000000001";
    let (status, lease) = post_json(
        fbx_api::internal::custody_api(s.app.service_handle()),
        "/internal/v1/lease",
        json!({"holder": holder}),
    )
    .await;
    assert_eq!(status, 200, "{lease}");
    (holder, lease["token"].as_i64().expect("token"))
}

async fn report_pending(
    s: &Server,
    holder: &str,
    token: i64,
    rail: &str,
    deposits: Value,
    attempts: Value,
) -> (u16, Value) {
    post_json(
        fbx_api::internal::custody_api(s.app.service_handle()),
        "/internal/v1/pending",
        json!({
            "holder": holder,
            "token": token,
            "rail": rail,
            "deposits": deposits,
            "attempts": attempts,
        }),
    )
    .await
}

async fn pending_page(s: &Server, key: &Key, query: &str) -> (u16, Value) {
    let target = format!("/v1/deposits{query}");
    s.call(key, "GET", &target, Value::Null).await
}

async fn credit_at(
    s: &Server,
    holder: &str,
    token: i64,
    rail: &str,
    identity: &Value,
    block: &Value,
) -> (u16, Value) {
    post_json(
        fbx_api::internal::custody_api(s.app.service_handle()),
        "/internal/v1/credit",
        json!({"holder": holder, "token": token, "rail": rail, "identity": identity, "block": block}),
    )
    .await
}

async fn removed_at(
    s: &Server,
    holder: &str,
    token: i64,
    identity: &Value,
    occurrence: u64,
) -> (u16, Value) {
    post_json(
        fbx_api::internal::custody_api(s.app.service_handle()),
        "/internal/v1/removed",
        json!({"holder": holder, "token": token, "identity": identity, "occurrence": occurrence}),
    )
    .await
}

#[tokio::test]
async fn pending_replaces_a_report_without_writing_or_changing_balances() {
    let s = served_pending_writer().await;
    let key = s.key(A, Scope::Read, &[]).await;
    let (holder, token) = leased_holder(&s).await;
    let rail = "BTC/bitcoin-regtest";
    let bound = "bcrt1qdepositaddressforaccountaaaaaaaaaa";
    let txid = |n: u8| format!("{n:02x}").repeat(32);
    let head = requested(&s).await;
    let (status, balance) = s.call(&key, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 200, "{balance}");
    let unheld = token.checked_add(1).expect("token");
    let (status, stale) = report_pending(&s, holder, unheld, rail, json!([]), json!([])).await;
    assert_eq!(
        (status, stale["code"].as_str()),
        (409, Some("lease")),
        "{stale}"
    );
    let mut tie_one = transfer_identity(bound, 20_000_000, 113, None);
    tie_one["k"] = json!(1);
    let first = json!([
        {"identity": transfer_identity(bound, 100_000_000, 111, None), "confirmations": 3},
        {"identity": transfer_identity(bound, 50_000_000, 112, None), "confirmations": 1},
        {"identity": transfer_identity(bound, 20_000_000, 113, None), "confirmations": 2},
        {"identity": tie_one, "confirmations": 2},
    ]);
    let expected = json!([
        {"asset": "BTC", "network": "bitcoin-regtest", "txid": txid(112), "k": 0, "amount": "0.5", "confirmations": 1},
        {"asset": "BTC", "network": "bitcoin-regtest", "txid": txid(113), "k": 0, "amount": "0.2", "confirmations": 2},
        {"asset": "BTC", "network": "bitcoin-regtest", "txid": txid(113), "k": 1, "amount": "0.2", "confirmations": 2},
        {"asset": "BTC", "network": "bitcoin-regtest", "txid": txid(111), "k": 0, "amount": "1", "confirmations": 3},
    ]);
    let (status, answer) = report_pending(
        &s,
        holder,
        token,
        rail,
        first,
        json!([{"id": 1, "attempt": 1, "confirmations": 0}]),
    )
    .await;
    assert_eq!((status, &answer), (200, &json!({})), "{answer}");
    assert_eq!(requested(&s).await, head, "a report journals nothing");
    let (status, after) = s.call(&key, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 200, "{after}");
    assert_eq!(
        amounts(&after),
        amounts(&balance),
        "a report changes no balance"
    );
    let (status, page) = pending_page(&s, &key, "").await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["pending"], expected, "{page}");
    assert!(page.get("pending_more").is_none(), "{page}");
    assert_eq!(page["deposits"], json!([]), "{page}");
    let (status, withdrawals) = s.call(&key, "GET", "/v1/withdrawals", Value::Null).await;
    assert_eq!(status, 200, "{withdrawals}");
    assert_eq!(withdrawals["withdrawals"], json!([]), "{withdrawals}");
    assert_eq!(withdrawals["next"], Value::Null, "{withdrawals}");
    let replacement = json!([
        {"identity": transfer_identity(bound, 90_000_000, 115, None), "confirmations": 0},
    ]);
    let (status, stale) = report_pending(&s, holder, unheld, rail, replacement, json!([])).await;
    assert_eq!(
        (status, stale["code"].as_str()),
        (409, Some("lease")),
        "{stale}"
    );
    let (status, page) = pending_page(&s, &key, "").await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["pending"], expected, "a stale report replaces nothing");
    let many: Vec<Value> = (0..=100u8)
        .map(|n| {
            json!({"identity": transfer_identity(bound, 10_000_000, n, None), "confirmations": 0})
        })
        .collect();
    let (status, answer) =
        report_pending(&s, holder, token, rail, Value::Array(many), json!([])).await;
    assert_eq!((status, &answer), (200, &json!({})), "{answer}");
    let (status, page) = pending_page(&s, &key, "").await;
    assert_eq!(status, 200, "{page}");
    let pending = page["pending"].as_array().expect("pending");
    assert_eq!(pending.len(), 100, "{page}");
    assert_eq!(page["pending_more"], json!(true), "{page}");
    assert_eq!(pending[0]["txid"], json!(txid(0)), "{page}");
    assert_eq!(pending[99]["txid"], json!(txid(99)), "{page}");
    assert!(
        !pending
            .iter()
            .any(|entry| entry["txid"] == json!(txid(111))),
        "the first report is replaced: {page}"
    );
    assert_eq!(requested(&s).await, head, "a replacement journals nothing");
    let cursor = hex(&serde_json::to_vec(&(0u64, "")).expect("cursor"));
    let (status, later) = pending_page(&s, &key, &format!("?before={cursor}")).await;
    assert_eq!(status, 200, "{later}");
    assert!(later.get("pending").is_none(), "{later}");
    assert!(later.get("pending_more").is_none(), "{later}");
}

#[tokio::test]
async fn deposit_address_answers_name_the_account_they_are_for() {
    let p = parts().await;
    let mut writer = custody_address_writer(&p).await;
    writer
        .request_address(A, "BTC/bitcoin-regtest")
        .expect("ask");
    writer
        .address(
            A,
            "BTC/bitcoin-regtest",
            "bcrt1qdepositaddressforaccountaaaaaaaaaa".to_owned(),
            now_micros(),
        )
        .await
        .expect("address");
    let address = writer
        .records()
        .await
        .expect("records")
        .last()
        .expect("record")
        .clone();
    archive_all(&mut writer).await;
    let clock = Arc::new(SystemClock::with_health(HEALTHY));
    let s = Box::pin(serve_writer(p, Arc::clone(&clock), config(), writer)).await;
    let target = "/v1/deposit-address?asset=BTC&network=bitcoin-regtest";
    let named = |account: AccountId| json!(format!("{:032x}", account.get()));
    let key = s.key(A, Scope::Read, &[]).await;
    let (status, answer) = s.call(&key, "GET", target, Value::Null).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(
        (answer["state"].as_str(), &answer["account"]),
        (Some("pending"), &named(A)),
        "{answer}"
    );
    s.app
        .configure_backup("backup".to_owned())
        .await
        .expect("configuration");
    assert!(
        s.app
            .verified_run(fbx_api::BackupPosition {
                bucket: "backup".to_owned(),
                checkpoint: Checkpoint::new(address.position, address.hash().expect("hash")),
                verified_at: clock.now(),
            })
            .await
            .expect("submission")
    );
    let (status, answer) = s.call(&key, "GET", target, Value::Null).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(
        (answer["state"].as_str(), &answer["account"]),
        (Some("ready"), &named(A)),
        "{answer}"
    );
}

#[tokio::test]
async fn deposits_history_names_the_account_on_the_first_and_older_pages() {
    let (s, _clock) = served_deposit_writer().await;
    let cursor = hex(&serde_json::to_vec(&(0u64, "")).expect("cursor"));
    for account in [A, B] {
        let key = s.key(account, Scope::Read, &[]).await;
        for query in [String::new(), format!("?before={cursor}")] {
            let (status, page) = pending_page(&s, &key, &query).await;
            assert_eq!(status, 200, "{page}");
            assert_eq!(
                page["account"],
                json!(format!("{:032x}", account.get())),
                "{query}: {page}"
            );
        }
    }
}

#[tokio::test]
async fn pending_expires_and_does_not_survive_restart() {
    let (s, clock) = served_deposit_writer().await;
    let key = s.key(A, Scope::Read, &[]).await;
    let (holder, token) = leased_holder(&s).await;
    let rail = "BTC/bitcoin-regtest";
    let bound = "bcrt1qdepositaddressforaccountaaaaaaaaaa";
    let deposit =
        json!({"identity": transfer_identity(bound, 10_000_000, 31, None), "confirmations": 2});
    let (status, answer) =
        report_pending(&s, holder, token, rail, json!([deposit.clone()]), json!([])).await;
    assert_eq!((status, &answer), (200, &json!({})), "{answer}");
    let (status, page) = pending_page(&s, &key, "").await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["pending"].as_array().map(Vec::len), Some(1), "{page}");
    clock.advance(
        fbx_budget::PENDING_REPORT_MAX_AGE
            .checked_sub(Duration::from_micros(1))
            .expect("an age above one microsecond"),
    );
    tokio::time::timeout(GIVE_UP, s.app.beat_at_for_test(clock.monotonic()))
        .await
        .expect("the loop beats on the advanced clock");
    let (status, page) = pending_page(&s, &key, "").await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(
        page["pending"].as_array().map(Vec::len),
        Some(1),
        "shown just short of five minutes: {page}"
    );
    clock.advance(Duration::from_micros(1));
    let (status, page) = pending_page(&s, &key, "").await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["pending"], json!([]), "gone at five minutes: {page}");
    let (status, renewed) = post_json(
        fbx_api::internal::custody_api(s.app.service_handle()),
        "/internal/v1/lease",
        json!({"holder": holder}),
    )
    .await;
    assert_eq!(status, 200, "{renewed}");
    let renewed_token = renewed["token"].as_i64().expect("token");
    let (status, answer) =
        report_pending(&s, holder, renewed_token, rail, json!([deposit]), json!([])).await;
    assert_eq!((status, &answer), (200, &json!({})), "{answer}");
    let (_, page) = pending_page(&s, &key, "").await;
    assert_eq!(
        page["pending"].as_array().map(Vec::len),
        Some(1),
        "a new report shows again: {page}"
    );
    let Server { app, parts, .. } = s;
    drop(app);
    let s =
        restart_into_a_fresh_writer(parts, Arc::new(ManualClock::new(now_micros(), HEALTHY))).await;
    let key = s.key(A, Scope::Read, &[]).await;
    let (status, page) = pending_page(&s, &key, "").await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(
        page["pending"],
        json!([]),
        "a report does not survive a restart: {page}"
    );
    assert_eq!(page["deposits"], json!([]), "{page}");
    assert_eq!(page["next"], Value::Null, "{page}");
}

#[tokio::test]
async fn pending_rejects_more_than_one_thousand_entries_per_array() {
    let s = served_pending_writer().await;
    let (holder, token) = leased_holder(&s).await;
    let rail = "BTC/bitcoin-regtest";
    let bound = "bcrt1qdepositaddressforaccountaaaaaaaaaa";
    let head = requested(&s).await;
    let one = json!({"identity": transfer_identity(bound, 10_000, 1, None), "confirmations": 0});
    let attempt = json!({"id": 1, "attempt": 1, "confirmations": 0});
    let (status, answer) = report_pending(
        &s,
        holder,
        token,
        rail,
        Value::Array(vec![one.clone(); 1_001]),
        json!([]),
    )
    .await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (400, Some("malformed")),
        "{answer}"
    );
    let (status, answer) = report_pending(
        &s,
        holder,
        token,
        rail,
        json!([]),
        Value::Array(vec![attempt.clone(); 1_001]),
    )
    .await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (400, Some("malformed")),
        "{answer}"
    );
    assert_eq!(requested(&s).await, head, "a refused report writes nothing");
    let key = s.key(A, Scope::Read, &[]).await;
    let (status, page) = pending_page(&s, &key, "").await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(
        page["pending"],
        json!([]),
        "a refused report is not shown: {page}"
    );
    let (status, answer) = report_pending(
        &s,
        holder,
        token,
        rail,
        Value::Array(vec![one; 1_000]),
        Value::Array(vec![attempt; 1_000]),
    )
    .await;
    assert_eq!((status, &answer), (200, &json!({})), "{answer}");
    assert_eq!(
        requested(&s).await,
        head,
        "an accepted report writes nothing"
    );
    let (status, page) = pending_page(&s, &key, "").await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(
        page["pending"].as_array().map(Vec::len),
        Some(100),
        "{page}"
    );
    assert_eq!(page["pending_more"], json!(true), "{page}");
}

#[tokio::test]
async fn pending_display_excludes_live_dispositions_and_includes_removed_again() {
    let s = served_pending_writer().await;
    let key = s.key(A, Scope::Read, &[]).await;
    let (holder, token) = leased_holder(&s).await;
    let rail = "BTC/bitcoin-regtest";
    let bound = "bcrt1qdepositaddressforaccountaaaaaaaaaa";
    let seen = transfer_identity(bound, 30_000_000, 41, None);
    let other = transfer_identity(bound, 20_000_000, 42, None);
    let wrong_token = transfer_identity(
        bound,
        10_000_000,
        43,
        Some("0x5FbDB2315678afecb367f032d93F642f64180aa3"),
    );
    let elsewhere = transfer_identity(
        "bcrt1qunassignedaddressfornobodyaaaaaaaa",
        10_000_000,
        44,
        None,
    );
    let mut wrong_network = transfer_identity(bound, 10_000_000, 45, None);
    wrong_network["network"] = json!("bitcoin-testnet4");
    let (status, credited) = credit_at(&s, holder, token, rail, &seen, &block_at(400)).await;
    assert_eq!(status, 200, "{credited}");
    assert_eq!(credited["kind"], "credited", "{credited}");
    assert_eq!(credited["occurrence"], 1, "{credited}");
    let report = json!([
        {"identity": seen, "confirmations": 0},
        {"identity": other, "confirmations": 0},
        {"identity": wrong_token, "confirmations": 0},
        {"identity": elsewhere, "confirmations": 0},
        {"identity": wrong_network, "confirmations": 0},
    ]);
    let (status, answer) = report_pending(&s, holder, token, rail, report, json!([])).await;
    assert_eq!((status, &answer), (200, &json!({})), "{answer}");
    let txid = |n: u8| format!("{n:02x}").repeat(32);
    let other_entry = json!({"asset": "BTC", "network": "bitcoin-regtest", "txid": txid(42), "k": 0, "amount": "0.2", "confirmations": 0});
    let seen_entry = json!({"asset": "BTC", "network": "bitcoin-regtest", "txid": txid(41), "k": 0, "amount": "0.3", "confirmations": 0});
    let (status, page) = pending_page(&s, &key, "").await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(
        page["pending"],
        json!([other_entry.clone()]),
        "a live disposition is not pending: {page}"
    );
    assert_eq!(page["deposits"].as_array().map(Vec::len), Some(1), "{page}");
    assert_eq!(page["deposits"][0]["txid"], json!(txid(41)), "{page}");
    assert_eq!(page["deposits"][0]["state"], "credited", "{page}");
    let (status, removed) = removed_at(&s, holder, token, &seen, 1).await;
    assert_eq!(status, 200, "{removed}");
    assert_eq!(removed["first"], true, "{removed}");
    let (status, page) = pending_page(&s, &key, "").await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(
        page["pending"],
        json!([other_entry.clone(), seen_entry.clone()]),
        "a removed transfer is pending again: {page}"
    );
    assert_eq!(page["deposits"][0]["state"], "removed", "{page}");
    let (status, again) = credit_at(&s, holder, token, rail, &seen, &block_at(401)).await;
    assert_eq!(status, 200, "{again}");
    assert_eq!(again["kind"], "credited", "{again}");
    assert_eq!(again["occurrence"], 2, "{again}");
    let (status, page) = pending_page(&s, &key, "").await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(
        page["pending"],
        json!([other_entry]),
        "an included again transfer is not pending: {page}"
    );
    assert_eq!(page["deposits"][0]["state"], "credited", "{page}");
    assert_eq!(page["deposits"][0]["block"]["height"], 401, "{page}");
}

async fn served_extra_rail_pending_writer() -> Server {
    let p = parts().await;
    let mut writer = custody_writer_with_extra_rails(&p, true).await;
    writer
        .request_address(A, "USDT/ethereum-anvil")
        .expect("ask");
    writer
        .address(
            A,
            "USDT/ethereum-anvil",
            "0xdepositaddressforaccountaaaaaaaaaaaaaaaa".to_owned(),
            now_micros(),
        )
        .await
        .expect("address");
    archive_all(&mut writer).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    s
}

#[tokio::test]
async fn pending_binds_the_address_on_the_rails_network_and_excludes_any_live_disposition() {
    let s = served_extra_rail_pending_writer().await;
    let key = s.key(A, Scope::Read, &[]).await;
    let (holder, token) = leased_holder(&s).await;
    let report_rail = "ETH/ethereum-anvil";
    let spent_rail = "USDT/ethereum-anvil";
    let bound = "0xdepositaddressforaccountaaaaaaaaaaaaaaaa";
    let mut identity = transfer_identity(bound, 1_000_000_000_000_000_000, 81, None);
    identity["network"] = json!("ethereum-anvil");
    let entry = json!({
        "asset": "ETH",
        "network": "ethereum-anvil",
        "txid": format!("{:02x}", 81).repeat(32),
        "k": 0,
        "amount": "1",
        "confirmations": 0,
    });
    let report = json!([{"identity": identity.clone(), "confirmations": 0}]);
    let (status, answer) = report_pending(&s, holder, token, report_rail, report, json!([])).await;
    assert_eq!((status, &answer), (200, &json!({})), "{answer}");
    let (status, page) = pending_page(&s, &key, "").await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(
        page["pending"],
        json!([entry]),
        "an address bound on the report rail's network is pending: {page}"
    );
    let (status, credited) =
        credit_at(&s, holder, token, spent_rail, &identity, &block_at(500)).await;
    assert_eq!(status, 200, "{credited}");
    assert_eq!(credited["kind"], "suspense", "{credited}");
    let (status, page) = pending_page(&s, &key, "").await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(
        page["pending"],
        json!([]),
        "a live disposition on another rail excludes the identity: {page}"
    );
}

async fn served_custody_writer_with_lease(lease: Duration) -> Server {
    let mut p = parts().await;
    p.lease = lease;
    let writer = custody_address_writer(&p).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    s
}

async fn fence_the_writer(s: &Server) {
    connect(&s.parts.journal_admin)
        .await
        .execute("UPDATE lease SET epoch = epoch + 1 WHERE id = 1", &[])
        .await
        .expect("the writer is fenced");
}

fn holder_hex(holder: u128) -> String {
    format!("{holder:032x}")
}

#[tokio::test]
async fn pending_and_cut_refuse_a_row_that_names_another_holder() {
    let s = served_pending_writer().await;
    let key = s.key(A, Scope::Read, &[]).await;
    let (holder, token) = leased_holder(&s).await;
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let rail = "BTC/bitcoin-regtest";
    let bound = "bcrt1qdepositaddressforaccountaaaaaaaaaa";
    let txid = |n: u8| format!("{n:02x}").repeat(32);
    let first = json!([
        {"identity": transfer_identity(bound, 10_000_000, 51, None), "confirmations": 0},
    ]);
    let (status, answer) = report_pending(&s, holder, token, rail, first, json!([])).await;
    assert_eq!((status, &answer), (200, &json!({})), "{answer}");
    let (status, pair) = post_json(
        custody(),
        "/internal/v1/cut",
        cut_call(holder, token, "BTC"),
    )
    .await;
    assert_eq!(status, 200, "{pair}");
    let owed = owed_of(&pair);
    let (status, cursor) = post_json(
        custody(),
        "/internal/v1/cursor",
        cursor_call(holder, token, rail, &watch_block(2, 1)),
    )
    .await;
    assert_eq!(status, 200, "{cursor}");
    let head = journal_head(&s).await;
    connect(&s.parts.journal_admin)
        .await
        .execute(
            "UPDATE custody_lease SET holder = '00000000000000000000000000000002'::uuid",
            &[],
        )
        .await
        .expect("the row names another holder");
    let replacement = json!([
        {"identity": transfer_identity(bound, 20_000_000, 52, None), "confirmations": 1},
    ]);
    let (status, refused) = report_pending(&s, holder, token, rail, replacement, json!([])).await;
    assert_eq!(
        (status, refused["code"].as_str()),
        (409, Some("lease")),
        "{refused}"
    );
    let (status, page) = pending_page(&s, &key, "").await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(
        page["pending"],
        json!([{"asset": "BTC", "network": "bitcoin-regtest", "txid": txid(51), "k": 0, "amount": "0.1", "confirmations": 0}]),
        "a refused report replaces nothing: {page}"
    );
    let (status, refused) = post_json(
        custody(),
        "/internal/v1/cut",
        cut_call(holder, token, "BTC"),
    )
    .await;
    assert_eq!(
        (status, refused["code"].as_str()),
        (409, Some("lease")),
        "{refused}"
    );
    assert_head(&s, head, "refusals write nothing").await;
    connect(&s.parts.journal_admin)
        .await
        .execute(
            &format!(
                "UPDATE custody_lease SET holder = '{}'::uuid",
                holder_hex(1)
            ),
            &[],
        )
        .await
        .expect("the row names the holder again");
    let (status, done) = post_json(
        custody(),
        "/internal/v1/reconcile",
        reconcile_call(
            holder,
            token,
            "BTC",
            s.generation.as_str(),
            cut_seq(&pair),
            &owed.to_string(),
        ),
    )
    .await;
    assert_eq!(
        status, 200,
        "a refused cut replaces no pair, so the first still reconciles: {done}"
    );
    assert_eq!(done["difference"], "0", "{done}");
}

#[tokio::test]
async fn pending_refuses_a_fenced_writer() {
    let s = served_custody_writer_with_lease(Duration::from_mins(1)).await;
    let (holder, token) = leased_holder(&s).await;
    fence_the_writer(&s).await;
    let (status, refused) = report_pending(
        &s,
        holder,
        token,
        "BTC/bitcoin-regtest",
        json!([]),
        json!([]),
    )
    .await;
    assert_eq!(
        (status, refused["code"].as_str()),
        (503, Some("unavailable")),
        "{refused}"
    );
}

#[tokio::test]
async fn cut_refuses_a_fenced_writer() {
    let s = served_custody_writer_with_lease(Duration::from_mins(1)).await;
    let (holder, token) = leased_holder(&s).await;
    fence_the_writer(&s).await;
    let (status, refused) = post_json(
        fbx_api::internal::custody_api(s.app.service_handle()),
        "/internal/v1/cut",
        cut_call(holder, token, "BTC"),
    )
    .await;
    assert_eq!(
        (status, refused["code"].as_str()),
        (503, Some("unavailable")),
        "{refused}"
    );
}

#[tokio::test]
async fn a_fenced_credit_and_a_later_address_requests_answer_503() {
    let s = served_custody_writer_with_lease(Duration::from_mins(1)).await;
    let (holder, token) = leased_holder(&s).await;
    fence_the_writer(&s).await;
    let identity = transfer_identity("bcrt1qdepositaddressforaccountaaaaaaaaaa", 10_000, 71, None);
    let (status, refused) = credit_at(
        &s,
        holder,
        token,
        "BTC/bitcoin-regtest",
        &identity,
        &block_at(1),
    )
    .await;
    assert_eq!(
        (status, refused["code"].as_str()),
        (503, Some("unavailable")),
        "{refused}"
    );
    let (status, answer) = get_json(
        fbx_api::internal::custody_api(s.app.service_handle()),
        "/internal/v1/address_requests?rail=BTC/bitcoin-regtest",
    )
    .await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (503, Some("unavailable")),
        "a stopped writer's queue is not served: {answer}"
    );
}

#[tokio::test]
async fn address_requests_is_unavailable_once_the_lease_lapses_within_its_turn() {
    let mut p = parts().await;
    p.lease = LEASE;
    let writer = custody_address_writer(&p).await;
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = Box::pin(serve_writer(p, clock, config(), writer)).await;
    let (held, resume, answer) = s
        .app
        .pause_address_requests_for_test("BTC/bitcoin-regtest".to_owned())
        .await
        .expect("dispatch");
    held.await.expect("the read holds its turn");
    #[expect(
        clippy::disallowed_methods,
        reason = "holds the read's turn past the 5 s lease, so the lease lapses within it (#166)"
    )]
    tokio::time::sleep(LEASE + fbx_budget::TICK * 10).await;
    resume.send(()).expect("the read resumes");
    let answer = answer.await.expect("the read answers");
    assert!(
        matches!(&answer, Err(CustodyError::Failed(why)) if why == "records unavailable"),
        "a lapsed lease's queue is not served: {answer:?}"
    );
}

#[tokio::test]
async fn a_format_2_rail_the_journal_lacks_is_malformed_on_every_route_that_takes_a_rail() {
    let s = served_pending_writer().await;
    let (holder, token) = leased_holder(&s).await;
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let operator = || fbx_api::internal::operator_api(s.app.service_handle());
    let absent = "BTC/bitcoin-testnet4";
    let bound = "bcrt1qdepositaddressforaccountaaaaaaaaaa";
    let head = journal_head(&s).await;
    let mut identity = transfer_identity(bound, 10_000_000, 81, None);
    identity["network"] = json!("bitcoin-testnet4");
    let mut reconcile =
        reconcile_call(holder, token, "BTC", s.generation.as_str(), head.seq(), "0");
    reconcile["heights"][0]["rail"] = json!(absent);
    for (path, call) in [
        (
            "/internal/v1/address",
            json!({"holder":holder,"token":token,"account":format!("{:032x}", A.get()),"rail":absent,"address":bound}),
        ),
        (
            "/internal/v1/credit",
            json!({"holder":holder,"token":token,"rail":absent,"identity":identity.clone(),"block":block_at(1)}),
        ),
        (
            "/internal/v1/cursor",
            cursor_call(holder, token, absent, &block_at(1)),
        ),
        (
            "/internal/v1/pending",
            json!({"holder":holder,"token":token,"rail":absent,"deposits":[{"identity":identity,"confirmations":0}],"attempts":[]}),
        ),
        ("/internal/v1/reconcile", reconcile),
    ] {
        let (status, answer) = post_json(custody(), path, call).await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (400, Some("malformed")),
            "{path}: {answer}"
        );
    }
    let (status, answer) = post_json(
        operator(),
        "/operator/v1/house_address",
        json!({"rail": absent, "address": "bcrt1qhouseaddressforoperatoraaaaaaaaaaaa"}),
    )
    .await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (400, Some("malformed")),
        "/operator/v1/house_address: {answer}"
    );
    for path in [
        "/internal/v1/address_requests",
        "/internal/v1/cursors",
        "/internal/v1/watch",
        "/internal/v1/withdrawals",
    ] {
        let (status, answer) = get_json(custody(), &format!("{path}?rail={absent}")).await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (400, Some("malformed")),
            "{path}: {answer}"
        );
    }
    assert_head(&s, head, "a rail outside the journal writes nothing").await;
    let (status, listed) = get_json(
        custody(),
        "/internal/v1/address_requests?rail=BTC/bitcoin-regtest",
    )
    .await;
    assert_eq!(status, 200, "the journal's own rail is served: {listed}");
}

#[tokio::test]
async fn mainnet_suspense_reasons_are_served_under_their_spec_names() {
    const MAINNET_NOW: u64 = 1_795_300_000_000_000;
    let doc: Value = serde_json::from_str(include_str!(
        "../../fbx-journal/tests/record_lines_mainnet.json"
    ))
    .expect("the mainnet fixture");
    let lines: Vec<&str> = doc["journals"][0]["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .take(48)
        .map(|line| line["line"].as_str().expect("line"))
        .collect();
    let records: Vec<Record> = lines
        .iter()
        .map(|line| Record::parse_line(line).expect("a record"))
        .collect();
    let suspense: Vec<(String, Value, Value)> = lines
        .iter()
        .map(|line| serde_json::from_str::<Value>(line).expect("json"))
        .filter(|record| record["kind"] == "deposit_suspense")
        .map(|record| {
            (
                record["body"]["reason"]
                    .as_str()
                    .expect("reason")
                    .to_owned(),
                record["body"]["identity"].clone(),
                record["body"]["block"].clone(),
            )
        })
        .filter(|(reason, _, _)| reason == "unknown_origin" || reason == "rail_stopped")
        .collect();
    assert_eq!(
        suspense
            .iter()
            .map(|(reason, _, _)| reason.as_str())
            .collect::<Vec<_>>(),
        ["unknown_origin", "rail_stopped"],
        "the fixture holds one live entry of each mainnet reason"
    );
    let p = parts().await;
    let mut db = JournalDb::connect(&p.journal_url, "fixture", p.lease)
        .await
        .expect("the lease is free");
    db.append(&records).await.expect("the mainnet journal");
    db.release()
        .await
        .expect("the fixture gives its lease back");
    let db = JournalDb::connect(&p.journal_url, "http", p.lease)
        .await
        .expect("the lease is free");
    let writer = Writer::start_from_launch(
        db,
        p.store.clone(),
        records[0].position.generation(),
        UtcMicros::new(MAINNET_NOW),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a replay from the launch");
    let clock = Arc::new(ManualClock::new(UtcMicros::new(MAINNET_NOW), HEALTHY));
    let s = Box::pin(serve_writer(p, clock, config(), writer)).await;
    let (holder, token) = leased_holder(&s).await;
    for (reason, identity, block) in &suspense {
        let (status, answer) = credit_at(&s, holder, token, "USDT/ethereum", identity, block).await;
        assert_eq!(
            (
                status,
                answer["kind"].as_str(),
                answer["reason"].as_str(),
                answer["first"].as_bool()
            ),
            (200, Some("suspense"), Some(reason.as_str()), Some(false)),
            "a repeated credit answers the live {reason} entry: {answer}"
        );
    }
    let key = s.key(AccountId::new(0xa001), Scope::Read, &[]).await;
    let (status, page) = s.signed(&key, 1, "GET", "/v1/deposits", &Value::Null).await;
    assert_eq!(status, 200, "{page}");
    for (reason, identity, _) in &suspense {
        let shown = page["deposits"]
            .as_array()
            .expect("deposits")
            .iter()
            .find(|deposit| deposit["txid"] == identity["txid"] && deposit["k"] == identity["k"])
            .unwrap_or_else(|| panic!("the {reason} deposit is listed: {page}"));
        assert_eq!(
            (shown["state"].as_str(), shown["reason"].as_str()),
            (Some("suspense"), Some(reason.as_str())),
            "{shown}"
        );
    }
}

#[tokio::test]
async fn record_numbers_above_two_to_the_fifty_three_minus_one_are_malformed() {
    let s = served_pending_writer().await;
    let (holder, token) = leased_holder(&s).await;
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let rail = "BTC/bitcoin-regtest";
    let bound = "bcrt1qdepositaddressforaccountaaaaaaaaaa";
    let head = journal_head(&s).await;
    let above = 9_007_199_254_740_992u64;
    let mut high_k = transfer_identity(bound, 10_000_000, 61, None);
    high_k["k"] = json!(above);
    let mut high_block = block_at(1);
    high_block["height"] = json!(above);
    for (label, path, call) in [
        (
            "credit identity k",
            "/internal/v1/credit",
            json!({"holder":holder,"token":token,"rail":rail,"identity":high_k.clone(),"block":block_at(1)}),
        ),
        (
            "credit block height",
            "/internal/v1/credit",
            json!({"holder":holder,"token":token,"rail":rail,"identity":transfer_identity(bound,10_000_000,62,None),"block":high_block}),
        ),
        (
            "removed occurrence",
            "/internal/v1/removed",
            json!({"holder":holder,"token":token,"identity":transfer_identity(bound,10_000_000,63,None),"occurrence":above}),
        ),
        (
            "pending identity k",
            "/internal/v1/pending",
            json!({"holder":holder,"token":token,"rail":rail,"deposits":[{"identity":high_k,"confirmations":0}],"attempts":[]}),
        ),
        (
            "pending attempt id",
            "/internal/v1/pending",
            json!({"holder":holder,"token":token,"rail":rail,"deposits":[],"attempts":[{"id":above,"attempt":1,"confirmations":0}]}),
        ),
        (
            "pending attempt",
            "/internal/v1/pending",
            json!({"holder":holder,"token":token,"rail":rail,"deposits":[],"attempts":[{"id":1,"attempt":above,"confirmations":0}]}),
        ),
        (
            "prepared change",
            "/internal/v1/prepared",
            json!({"holder":holder,"token":token,"id":1,"attempt":1,"kind":"send","tx":"00","txid":"0d".repeat(32),"network_fee":"1","change":above,"expiry":null}),
        ),
    ] {
        let (status, answer) = post_json(custody(), path, call).await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (400, Some("malformed")),
            "{label}: {answer}"
        );
    }
    assert_head(&s, head, "out-of-grammar numbers write nothing").await;
    let max = 9_007_199_254_740_991u64;
    let mut max_k = transfer_identity(bound, 10_000_000, 64, None);
    max_k["k"] = json!(max);
    let mut max_block = block_at(2);
    max_block["height"] = json!(max);
    let (status, credited) = credit_at(&s, holder, token, rail, &max_k, &max_block).await;
    assert_eq!(
        status, 200,
        "the bounds themselves are in the grammar: {credited}"
    );
}

#[tokio::test]
async fn a_broadcast_reason_must_match_its_result() {
    let p = parts().await;
    let (writer, id) = withdrawal_writer(&p).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let (holder, token) = leased_holder(&s).await;
    let (status, prepared) = post_json(
        custody(),
        "/internal/v1/prepared",
        prepared_call(holder, token, id),
    )
    .await;
    assert_eq!(status, 200, "{prepared}");
    let head = journal_head(&s).await;
    for (label, call) in [
        (
            "a reason with a broadcast result",
            broadcast_call(holder, token, id, 1, "broadcast", &json!("mempool full")),
        ),
        (
            "a reason with an unknown result",
            broadcast_call(holder, token, id, 1, "unknown", &json!("mempool full")),
        ),
    ] {
        let (status, answer) = post_json(custody(), "/internal/v1/broadcast", call).await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (400, Some("malformed")),
            "{label}: {answer}"
        );
    }
    assert_head(&s, head, "out-of-grammar broadcasts write nothing").await;
}

#[tokio::test]
async fn withdrawals_show_the_confirmations_of_the_rails_last_report() {
    let p = parts().await;
    let (writer, id) = withdrawal_writer(&p).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    let key = s.key(A, Scope::Read, &[]).await;
    let (holder, token) = leased_holder(&s).await;
    let (status, prepared) = post_json(
        fbx_api::internal::custody_api(s.app.service_handle()),
        "/internal/v1/prepared",
        prepared_call(holder, token, id),
    )
    .await;
    assert_eq!(status, 200, "{prepared}");
    let rail = "BTC/bitcoin-regtest";
    let confirmations =
        |list: &Value| list["withdrawals"][0]["attempts"][0]["confirmations"].clone();
    let (status, list) = s.call(&key, "GET", "/v1/withdrawals", Value::Null).await;
    assert_eq!(status, 200, "{list}");
    assert_eq!(confirmations(&list), Value::Null, "no report yet: {list}");
    let (status, answer) = report_pending(
        &s,
        holder,
        token,
        rail,
        json!([]),
        json!([{"id": id, "attempt": 1, "confirmations": 4}]),
    )
    .await;
    assert_eq!((status, &answer), (200, &json!({})), "{answer}");
    let (status, list) = s.call(&key, "GET", "/v1/withdrawals", Value::Null).await;
    assert_eq!(status, 200, "{list}");
    assert_eq!(
        confirmations(&list),
        json!(4),
        "the report's confirmations: {list}"
    );
    let (status, answer) = report_pending(&s, holder, token, rail, json!([]), json!([])).await;
    assert_eq!((status, &answer), (200, &json!({})), "{answer}");
    let (status, list) = s.call(&key, "GET", "/v1/withdrawals", Value::Null).await;
    assert_eq!(status, 200, "{list}");
    assert_eq!(
        confirmations(&list),
        Value::Null,
        "a report without the attempt replaces it: {list}"
    );
}

#[tokio::test]
async fn reconcile_arrays_must_be_in_canonical_order() {
    let p = parts().await;
    let writer = custody_address_writer(&p).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let (holder, token) = leased_holder(&s).await;
    let (status, cut) = post_json(
        custody(),
        "/internal/v1/cut",
        cut_call(holder, token, "BTC"),
    )
    .await;
    assert_eq!(status, 200, "{cut}");
    let owed = owed_of(&cut).to_string();
    let pair = reconcile_call(
        holder,
        token,
        "BTC",
        s.generation.as_str(),
        cut_seq(&cut),
        &owed,
    );
    let address = "bcrt1qdepositaddressforaccountaaaaaaaaaa";
    let low = json!({"amount":"1","k":0,"network":"bitcoin-regtest","to":address,"token":null,"txid":hex32(1)});
    let high = json!({"amount":"2","k":0,"network":"bitcoin-regtest","to":address,"token":null,"txid":hex32(2)});
    let head = journal_head(&s).await;
    let with = |key: &str, value: Value| {
        let mut call = pair.clone();
        call.as_object_mut()
            .expect("object")
            .insert(key.to_owned(), value);
        call
    };
    for (label, call) in [
        (
            "heights by rail",
            with(
                "heights",
                json!([
                    {"block": block_at(2), "rail": "USDT/tron-nile"},
                    {"block": block_at(1), "rail": "BTC/bitcoin-regtest"},
                ]),
            ),
        ),
        (
            "final_unjournaled_in",
            with("final_unjournaled_in", json!([high.clone(), low.clone()])),
        ),
        (
            "final_unjournaled_out",
            with(
                "final_unjournaled_out",
                json!([{"amount":"1","attempt":1,"id":2},{"amount":"1","attempt":1,"id":1}]),
            ),
        ),
        ("foreign", with("foreign", json!([high, low]))),
    ] {
        let (status, answer) = post_json(custody(), "/internal/v1/reconcile", call).await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (400, Some("malformed")),
            "{label}: {answer}"
        );
    }
    assert_head(&s, head, "out-of-order reconciliations write nothing").await;
}

fn hex32(byte: u8) -> String {
    format!("{byte:02x}").repeat(32)
}

fn writer_identity(amount: u128, txid: u8, to: &str, token: Option<&str>) -> Identity {
    Identity {
        amount: amount.into(),
        k: 0,
        network: "bitcoin-regtest".to_owned(),
        to: to.to_owned(),
        token: token.map(str::to_owned),
        txid: [txid; 32],
    }
}

fn watch_identity(amount: &str, txid: u8, to: &str, token: Option<&str>) -> Value {
    json!({
        "amount": amount,
        "k": 0,
        "network": "bitcoin-regtest",
        "to": to,
        "token": token,
        "txid": hex32(txid),
    })
}

fn watch_block(hash: u8, height: u64) -> Value {
    json!({"hash": hex32(hash), "height": height})
}

async fn withdrawal_writer(p: &Parts) -> (Writer, u64) {
    let mut writer = custody_address_writer(p).await;
    let rail = "BTC/bitcoin-regtest";
    let address = "bcrt1qdepositaddressforaccountaaaaaaaaaa";
    writer.request_address(A, rail).expect("ask");
    writer
        .address(A, rail, address.to_owned(), now_micros())
        .await
        .expect("address");
    writer
        .credit(
            rail,
            writer_identity(100_000_000, 1, address, None),
            Block {
                hash: [2; 32],
                height: 1,
            },
            now_micros(),
        )
        .await
        .expect("credit");
    let id = writer
        .request_withdrawal(
            A,
            rail,
            "bcrt1qqypqxpq9qcrsszg2pvxq6rs0zqg3yyc5phstwt".to_owned(),
            100_000,
            1,
            now_micros(),
        )
        .await
        .expect("request")
        .seq();
    archive_all(&mut writer).await;
    (writer, id)
}

fn prepared_call(holder: &str, token: i64, id: u64) -> Value {
    json!({
        "holder": holder,
        "token": token,
        "id": id,
        "attempt": 1,
        "kind": "send",
        "tx": "aa",
        "txid": hex32(4),
        "network_fee": "1410",
        "change": 1,
        "expiry": time_text(now_micros()),
    })
}

fn broadcast_call(
    holder: &str,
    token: i64,
    id: u64,
    attempt: u64,
    result: &str,
    reason: &Value,
) -> Value {
    json!({
        "holder": holder,
        "token": token,
        "id": id,
        "attempt": attempt,
        "result": result,
        "reason": reason,
    })
}

fn sent_call(holder: &str, token: i64, id: u64) -> Value {
    json!({
        "holder": holder,
        "token": token,
        "id": id,
        "attempt": 1,
        "txid": hex32(4),
    })
}

async fn watch_fixture_deposits(writer: &mut Writer, bound: &str) {
    let rail = "BTC/bitcoin-regtest";
    writer.request_address(A, rail).expect("ask");
    writer
        .address(A, rail, bound.to_owned(), now_micros())
        .await
        .expect("address");
    writer
        .credit(
            rail,
            writer_identity(100_000_000, 1, bound, None),
            Block {
                hash: [2; 32],
                height: 1,
            },
            now_micros(),
        )
        .await
        .expect("credit");
    let disputed = writer_identity(10_000, 2, bound, None);
    writer
        .credit(
            rail,
            disputed.clone(),
            Block {
                hash: [3; 32],
                height: 2,
            },
            now_micros(),
        )
        .await
        .expect("credit disputed");
    writer
        .removed(disputed, 1, now_micros())
        .await
        .expect("removed");
    writer
        .credit(
            rail,
            writer_identity(70_000, 6, "bcrt1qunassignedaddressfornobodyaaaaaaaa", None),
            Block {
                hash: [4; 32],
                height: 2,
            },
            now_micros(),
        )
        .await
        .expect("suspense");
}

async fn watch_fixture_other_deposits(writer: &mut Writer, bound: &str, house: &str) {
    let rail = "BTC/bitcoin-regtest";
    writer
        .house_address(rail, house.to_owned(), now_micros())
        .await
        .expect("house address");
    writer
        .credit(
            rail,
            writer_identity(2_000_000, 7, house, None),
            Block {
                hash: [5; 32],
                height: 2,
            },
            now_micros(),
        )
        .await
        .expect("house funded");
    writer
        .credit(
            rail,
            writer_identity(2_100_000_000_000_001, 8, bound, None),
            Block {
                hash: [6; 32],
                height: 3,
            },
            now_micros(),
        )
        .await
        .expect("quarantined");
    writer
        .credit(
            rail,
            writer_identity(
                5_000_000,
                9,
                bound,
                Some("0x5FbDB2315678afecb367f032d93F642f64180aa3"),
            ),
            Block {
                hash: [7; 32],
                height: 3,
            },
            now_micros(),
        )
        .await
        .expect("foreign");
}

async fn watch_fixture_withdrawals(writer: &mut Writer, to: &str) -> (u64, u64, UtcMicros) {
    let rail = "BTC/bitcoin-regtest";
    let expiry = now_micros();
    let id = writer
        .request_withdrawal(A, rail, to.to_owned(), 50_000, 1, now_micros())
        .await
        .expect("withdrawal")
        .seq();
    writer
        .prepared(
            CustodyEvent::WithdrawalPrepared {
                id,
                attempt: 1,
                kind: AttemptKind::Send,
                change: Some(1),
                expiry: Some(expiry),
                network_fee: 1_410,
                tx: vec![0xaa],
                txid: [4; 32],
            },
            now_micros(),
        )
        .await
        .expect("prepared");
    writer
        .broadcast(id, 1, BroadcastResult::Broadcast, None, now_micros())
        .await
        .expect("broadcast");
    writer
        .sent(id, 1, [4; 32], now_micros())
        .await
        .expect("sent");
    let cancelled = writer
        .request_withdrawal(A, rail, to.to_owned(), 10_000, 2, now_micros())
        .await
        .expect("second withdrawal")
        .seq();
    writer
        .cancel_withdrawal(A, cancelled, now_micros())
        .await
        .expect("cancel");
    archive_all(writer).await;
    (id, cancelled, expiry)
}

fn watch_attempt(expiry: UtcMicros) -> Value {
    json!({
        "attempt": 1,
        "kind": "send",
        "tx": "aa",
        "txid": hex32(4),
        "network_fee": "1410",
        "change": 1,
        "expiry": time_text(expiry),
        "sent": true,
        "broadcasts": [{"result": "broadcast", "reason": null}],
    })
}

fn expected_disposition(identity: &Value, kind: &str, block: &Value, live: bool) -> Value {
    json!({
        "identity": identity,
        "occurrence": 1,
        "kind": kind,
        "block": block,
        "live": live,
        "credited_to": null,
    })
}

fn expected_dispositions(bound: &str, house: &str) -> Value {
    json!([
        expected_disposition(
            &watch_identity("100000000", 1, bound, None),
            "credited",
            &watch_block(2, 1),
            true,
        ),
        expected_disposition(
            &watch_identity("10000", 2, bound, None),
            "credited",
            &watch_block(3, 2),
            false,
        ),
        expected_disposition(
            &watch_identity("70000", 6, "bcrt1qunassignedaddressfornobodyaaaaaaaa", None),
            "suspense",
            &watch_block(4, 2),
            true,
        ),
        expected_disposition(
            &watch_identity("2000000", 7, house, None),
            "house_funded",
            &watch_block(5, 2),
            true,
        ),
        expected_disposition(
            &watch_identity("2100000000000001", 8, bound, None),
            "quarantined",
            &watch_block(6, 3),
            true,
        ),
        expected_disposition(
            &watch_identity(
                "5000000",
                9,
                bound,
                Some("0x5FbDB2315678afecb367f032d93F642f64180aa3")
            ),
            "foreign",
            &watch_block(7, 3),
            true,
        ),
    ])
}

fn expected_watch_body(
    bound: &str,
    house: &str,
    id: u64,
    cancelled: u64,
    attempt: &Value,
) -> Value {
    json!({
        "dispositions": expected_dispositions(bound, house),
        "withdrawals": [
            {"id": id, "state": "in_flight", "attempts": [attempt.clone()], "outcomes": [], "failures": []},
            {"id": cancelled, "state": "cancelled", "attempts": [], "outcomes": [], "failures": []},
        ],
    })
}

fn expected_listed_body(to: &str, id: u64, attempt: &Value) -> Value {
    json!({
        "withdrawals": [{
            "id": id,
            "account": format!("{:032x}", A.get()),
            "to": to,
            "amount": "50000",
            "fee": "0",
            "state": "in_flight",
            "may_prepare": true,
            "attempts": [attempt],
            "outcomes": [],
            "failures": [],
        }],
    })
}

async fn assert_first_write(s: &Server, answer: &Value) {
    assert_eq!(answer["first"], true, "{answer}");
    assert_eq!(
        answer["position"]["generation"].as_str(),
        Some(s.generation.as_str()),
        "{answer}"
    );
    assert_eq!(
        answer["position"]["seq"],
        json!(last_requested(s).await.seq()),
        "{answer}"
    );
    assert_eq!(
        answer.as_object().map(serde_json::Map::len),
        Some(2),
        "the write answer is position and first alone: {answer}"
    );
    assert_eq!(
        answer["position"].as_object().map(serde_json::Map::len),
        Some(2),
        "{answer}"
    );
}

async fn recorded_broadcasts(db: &Client, id: u64) -> Vec<(String, Option<String>)> {
    let rows = db
        .query(
            "SELECT (line::jsonb -> 'body' ->> 'result')::text, \
             (line::jsonb -> 'body' ->> 'reason')::text FROM journal \
             WHERE kind = 'withdrawal_broadcast' \
             AND ((line::jsonb -> 'body' ->> 'id'))::bigint = $1 ORDER BY seq",
            &[&i64::try_from(id).expect("id")],
        )
        .await
        .expect("broadcast records");
    rows.iter().map(|row| (row.get(0), row.get(1))).collect()
}

async fn broadcast_count(db: &Client, id: u64) -> i64 {
    db.query_one(
        "SELECT count(*) FROM journal WHERE kind = 'withdrawal_broadcast' \
         AND ((line::jsonb -> 'body' ->> 'id'))::bigint = $1",
        &[&i64::try_from(id).expect("id")],
    )
    .await
    .expect("count")
    .get(0)
}

#[tokio::test]
async fn withdrawals_and_watch_expose_the_writer_views() {
    let p = parts().await;
    let mut writer = custody_address_writer(&p).await;
    let bound = "bcrt1qdepositaddressforaccountaaaaaaaaaa";
    let house = "bcrt1qhouseaddressforoperatoraaaaaaaaaaaa";
    watch_fixture_deposits(&mut writer, bound).await;
    watch_fixture_other_deposits(&mut writer, bound, house).await;
    let to = "bcrt1qqypqxpq9qcrsszg2pvxq6rs0zqg3yyc5phstwt";
    let (id, cancelled, expiry) = watch_fixture_withdrawals(&mut writer, to).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let attempt = watch_attempt(expiry);
    let watch_body = expected_watch_body(bound, house, id, cancelled, &attempt);
    let listed_body = expected_listed_body(to, id, &attempt);
    let head = requested(&s).await;
    let (status, watch) = get_json(custody(), "/internal/v1/watch?rail=BTC/bitcoin-regtest").await;
    assert_eq!(status, 200, "{watch}");
    assert_eq!(watch, watch_body);
    let (status, listed) = get_json(
        custody(),
        "/internal/v1/withdrawals?rail=BTC/bitcoin-regtest",
    )
    .await;
    assert_eq!(status, 200, "{listed}");
    assert_eq!(listed, listed_body);
    for (target, label) in [
        ("/internal/v1/watch", "a watch without its rail"),
        (
            "/internal/v1/watch?rail=BTC/bitcoin-regtest&extra=1",
            "a watch with another field",
        ),
        (
            "/internal/v1/withdrawals?rail=DOGE/mainnet",
            "a withdrawals read off the format's rails",
        ),
    ] {
        let (status, answer) = get_json(custody(), target).await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (400, Some("malformed")),
            "{label}: {answer}"
        );
    }
    assert_eq!(requested(&s).await, head, "reads write nothing");
}

#[tokio::test]
async fn prepared_and_sent_repeat_their_first_positions() {
    let p = parts().await;
    let (writer, id) = withdrawal_writer(&p).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let (holder, token) = leased_holder(&s).await;
    let prepared = prepared_call(holder, token, id);
    let (status, first) = post_json(custody(), "/internal/v1/prepared", prepared.clone()).await;
    assert_eq!(status, 200, "{first}");
    assert_first_write(&s, &first).await;
    let written = requested(&s).await;
    let (status, repeat) = post_json(custody(), "/internal/v1/prepared", prepared).await;
    assert_eq!(status, 200, "{repeat}");
    assert_eq!(
        repeat,
        json!({"position": first["position"].clone(), "first": false}),
        "{repeat}"
    );
    assert_eq!(
        requested(&s).await,
        written,
        "a prepared repeat writes nothing"
    );
    let sent = sent_call(holder, token, id);
    let (status, first_sent) = post_json(custody(), "/internal/v1/sent", sent.clone()).await;
    assert_eq!(status, 200, "{first_sent}");
    assert_first_write(&s, &first_sent).await;
    let written = requested(&s).await;
    let (status, repeat) = post_json(custody(), "/internal/v1/sent", sent.clone()).await;
    assert_eq!(status, 200, "{repeat}");
    assert_eq!(
        repeat,
        json!({"position": first_sent["position"].clone(), "first": false}),
        "{repeat}"
    );
    assert_eq!(requested(&s).await, written, "a sent repeat writes nothing");
    let mut extra = prepared_call(holder, token, id);
    extra["tx"] = json!("bb");
    extra["txid"] = json!(hex32(5));
    extra["extra"] = json!(1);
    let (status, malformed) = post_json(custody(), "/internal/v1/prepared", extra).await;
    assert_eq!(
        (status, malformed["code"].as_str()),
        (400, Some("malformed")),
        "{malformed}"
    );
    let mut missing = sent;
    missing.as_object_mut().expect("object").remove("txid");
    let (status, malformed) = post_json(custody(), "/internal/v1/sent", missing).await;
    assert_eq!(
        (status, malformed["code"].as_str()),
        (400, Some("malformed")),
        "{malformed}"
    );
    assert_eq!(
        requested(&s).await,
        written,
        "malformed calls write nothing"
    );
}

#[tokio::test]
async fn each_broadcast_writes_a_record_and_reports_first() {
    let p = parts().await;
    let (writer, id) = withdrawal_writer(&p).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let (holder, token) = leased_holder(&s).await;
    let (status, prepared) = post_json(
        custody(),
        "/internal/v1/prepared",
        prepared_call(holder, token, id),
    )
    .await;
    assert_eq!(status, 200, "{prepared}");
    let db = connect(&s.parts.journal_admin).await;
    let mut head = last_requested(&s).await;
    for (result, reason) in [
        ("broadcast", Value::Null),
        ("broadcast", Value::Null),
        ("unknown", Value::Null),
        ("refused", json!("mempool full")),
    ] {
        let (status, answer) = post_json(
            custody(),
            "/internal/v1/broadcast",
            broadcast_call(holder, token, id, 1, result, &reason),
        )
        .await;
        assert_eq!(status, 200, "{result}: {answer}");
        assert_eq!(
            answer["first"], true,
            "every broadcast is a first: {answer}"
        );
        let seq = answer["position"]["seq"].as_u64().expect("seq");
        assert!(seq > head.seq(), "each broadcast writes a record: {answer}");
        let after = last_requested(&s).await;
        assert_eq!(seq, after.seq(), "the answer is the head it left: {answer}");
        head = after;
    }
    assert_eq!(
        recorded_broadcasts(&db, id).await,
        vec![
            ("broadcast".to_owned(), None),
            ("broadcast".to_owned(), None),
            ("unknown".to_owned(), None),
            ("refused".to_owned(), Some("mempool full".to_owned())),
        ],
        "one record per broadcast, in order"
    );
    assert_eq!(broadcast_count(&db, id).await, 4);
    let (status, refused) = post_json(
        custody(),
        "/internal/v1/broadcast",
        broadcast_call(holder, token, id, 2, "broadcast", &Value::Null),
    )
    .await;
    assert_eq!(
        (status, refused["code"].as_str()),
        (409, Some("refused")),
        "{refused}"
    );
    assert_head(&s, head, "a refused broadcast writes nothing").await;
    let mut extra = broadcast_call(holder, token, id, 1, "broadcast", &Value::Null);
    extra["extra"] = json!(1);
    let (status, malformed) = post_json(custody(), "/internal/v1/broadcast", extra).await;
    assert_eq!(
        (status, malformed["code"].as_str()),
        (400, Some("malformed")),
        "{malformed}"
    );
    assert_head(&s, head, "a malformed broadcast writes nothing").await;
}

#[tokio::test]
async fn withdrawal_writes_are_fenced_and_archive_gated() {
    let p = parts().await;
    let (writer, id) = withdrawal_writer(&p).await;
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = Box::pin(serve_writer_with_service(
        p,
        Arc::clone(&clock),
        config(),
        writer,
        BackupSource::None,
        ServiceConfig {
            seal_interval: Duration::from_hours(1),
            custody_lease: Duration::from_secs(2),
        },
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let holder = "00000000000000000000000000000001";
    let (status, granted) =
        post_json(custody(), "/internal/v1/lease", json!({"holder": holder})).await;
    assert_eq!(status, 200, "{granted}");
    let token = granted["token"].as_i64().expect("token");
    let prepared = prepared_call(holder, token, id);
    let broadcast = broadcast_call(holder, token, id, 1, "broadcast", &Value::Null);
    let sent = sent_call(holder, token, id);
    let unheld = token.checked_add(1).expect("token");
    let head = requested(&s).await;
    for (route, body) in [
        ("prepared", &prepared),
        ("broadcast", &broadcast),
        ("sent", &sent),
    ] {
        let mut stale = body.clone();
        stale["token"] = json!(unheld);
        let (status, answer) = post_json(custody(), &format!("/internal/v1/{route}"), stale).await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (409, Some("lease")),
            "{route} without the lease: {answer}"
        );
    }
    assert_eq!(requested(&s).await, head, "an unheld lease writes nothing");
    let mut extra = prepared.clone();
    extra["extra"] = json!(1);
    let (status, malformed) = post_json(custody(), "/internal/v1/prepared", extra).await;
    assert_eq!(
        (status, malformed["code"].as_str()),
        (400, Some("malformed")),
        "{malformed}"
    );
    assert_eq!(requested(&s).await, head);
    s.parts.cut.cut();
    let before_write = requested(&s).await.len();
    let write = tokio::spawn({
        let service = s.app.service_handle();
        let body = prepared.clone();
        async move {
            post_json(
                fbx_api::internal::custody_api(service),
                "/internal/v1/prepared",
                body,
            )
            .await
        }
    });
    until("the prepared attempt is written", || async {
        (requested(&s).await.len() > before_write).then_some((200, Value::Null))
    })
    .await;
    assert!(!write.is_finished(), "the answer waited for the archive");
    s.parts.cut.mend();
    clock.advance(fbx_budget::ARCHIVE_EVERY);
    let (status, first) = write.await.expect("task");
    assert_eq!(status, 200, "{first}");
    assert_first_write(&s, &first).await;
    clock.advance(Duration::from_secs(2));
    let head = requested(&s).await;
    let (status, expired) = post_json(custody(), "/internal/v1/sent", sent).await;
    assert_eq!(
        (status, expired["code"].as_str()),
        (409, Some("lease")),
        "{expired}"
    );
    assert_eq!(requested(&s).await, head, "an expired pair writes nothing");
}

fn completed_call(
    holder: &str,
    token: i64,
    id: u64,
    attempt: u64,
    txid: u8,
    height: u64,
    hash: u8,
) -> Value {
    json!({
        "holder": holder,
        "token": token,
        "id": id,
        "attempt": attempt,
        "txid": hex32(txid),
        "block": {"hash": hex32(hash), "height": height},
        "network_fee": "1410",
    })
}

fn paid_twice_call(
    holder: &str,
    token: i64,
    id: u64,
    attempt: u64,
    txid: u8,
    height: u64,
    hash: u8,
) -> Value {
    json!({
        "holder": holder,
        "token": token,
        "id": id,
        "attempt": attempt,
        "txid": hex32(txid),
        "block": {"hash": hex32(hash), "height": height},
        "amount": "100000",
        "network_fee": "1410",
    })
}

fn reopened_call(holder: &str, token: i64, id: u64, attempt: u64, occurrence: u64) -> Value {
    json!({
        "holder": holder,
        "token": token,
        "id": id,
        "attempt": attempt,
        "occurrence": occurrence,
    })
}

fn paid_twice_reversed_call(
    holder: &str,
    token: i64,
    id: u64,
    attempt: u64,
    occurrence: u64,
) -> Value {
    json!({
        "holder": holder,
        "token": token,
        "id": id,
        "attempt": attempt,
        "occurrence": occurrence,
    })
}

fn attempt_call(holder: &str, token: i64, id: u64, attempt: u64, txid: u8) -> Value {
    json!({
        "holder": holder,
        "token": token,
        "id": id,
        "attempt": attempt,
        "kind": "bump",
        "tx": "bb",
        "txid": hex32(txid),
        "network_fee": "1410",
        "change": 1,
        "expiry": time_text(now_micros()),
    })
}

async fn recorded_outcomes(db: &Client, kind: &str, id: u64) -> Vec<(u64, i64)> {
    let rows = db
        .query(
            "SELECT seq, ((line::jsonb -> 'body' ->> 'occurrence'))::bigint FROM journal \
             WHERE kind = $1 AND ((line::jsonb -> 'body' ->> 'id'))::bigint = $2 ORDER BY seq",
            &[&kind, &i64::try_from(id).expect("id")],
        )
        .await
        .expect("outcome records");
    rows.iter()
        .map(|row| {
            (
                u64::try_from(row.get::<_, i64>(0)).expect("seq"),
                row.get(1),
            )
        })
        .collect()
}

async fn withdrawal_kinds_between(db: &Client, after: u64, through: u64) -> Vec<String> {
    let rows = db
        .query(
            "SELECT kind FROM journal WHERE seq > $1 AND seq <= $2 \
             AND kind LIKE 'withdrawal_%' ORDER BY seq",
            &[
                &i64::try_from(after).expect("seq"),
                &i64::try_from(through).expect("seq"),
            ],
        )
        .await
        .expect("records");
    rows.iter().map(|row| row.get(0)).collect()
}

fn answered_seq(answer: &Value) -> u64 {
    answer["position"]["seq"].as_u64().expect("a position seq")
}

async fn outcome_server() -> (Server, u64, &'static str, i64) {
    let p = parts().await;
    let (writer, id) = withdrawal_writer(&p).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    let (holder, token) = leased_holder(&s).await;
    (s, id, holder, token)
}

async fn two_attempts(s: &Server, holder: &str, token: i64, id: u64) {
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let (status, prepared) = post_json(
        custody(),
        "/internal/v1/prepared",
        prepared_call(holder, token, id),
    )
    .await;
    assert_eq!(status, 200, "{prepared}");
    let (status, sent) =
        post_json(custody(), "/internal/v1/sent", sent_call(holder, token, id)).await;
    assert_eq!(status, 200, "{sent}");
    let (status, prepared) = post_json(
        custody(),
        "/internal/v1/prepared",
        attempt_call(holder, token, id, 2, 5),
    )
    .await;
    assert_eq!(status, 200, "{prepared}");
    let (status, sent) = post_json(
        custody(),
        "/internal/v1/sent",
        json!({
            "holder": holder,
            "token": token,
            "id": id,
            "attempt": 2,
            "txid": hex32(5),
        }),
    )
    .await;
    assert_eq!(status, 200, "{sent}");
}

async fn answered_call(s: &Server, path: &str, request: Value) -> Value {
    let custody = fbx_api::internal::custody_api(s.app.service_handle());
    let (status, answer) = post_json(custody, path, request).await;
    assert_eq!(status, 200, "{answer}");
    answer
}

async fn write_answer(
    s: &Server,
    path: &str,
    request: Value,
    first: bool,
    extra: (&str, u64),
) -> Value {
    let answer = answered_call(s, path, request).await;
    assert_eq!(answer["first"], first, "{answer}");
    assert_eq!(answer[extra.0], json!(extra.1), "{answer}");
    assert_eq!(
        answer.as_object().map(serde_json::Map::len),
        Some(3),
        "{answer}"
    );
    assert_eq!(
        answer["position"].as_object().map(serde_json::Map::len),
        Some(2),
        "{answer}"
    );
    answer
}

async fn plain_answer(s: &Server, path: &str, request: Value, first: bool) -> Value {
    let answer = answered_call(s, path, request).await;
    assert_eq!(answer["first"], first, "{answer}");
    assert_eq!(
        answer.as_object().map(serde_json::Map::len),
        Some(2),
        "{answer}"
    );
    assert_eq!(
        answer["position"].as_object().map(serde_json::Map::len),
        Some(2),
        "{answer}"
    );
    answer
}

async fn journal_head(s: &Server) -> fbx_journal::Position {
    s.app.journal_head().await.expect("head")
}

/// The records written on request after `head`; the service's own schedule writes the rest.
async fn requested_after(s: &Server, head: fbx_journal::Position) -> Vec<Record> {
    requested(s)
        .await
        .into_iter()
        .filter(|r| r.position.seq() > head.seq())
        .collect()
}

/// The position of the last record written on request.
async fn last_requested(s: &Server) -> fbx_journal::Position {
    requested(s)
        .await
        .last()
        .expect("a requested record")
        .position
}

async fn assert_head(s: &Server, head: fbx_journal::Position, what: &str) {
    assert_eq!(requested_after(s, head).await, Vec::new(), "{what}");
}

#[tokio::test]
async fn completion_answers_the_live_occurrence() {
    let p = parts().await;
    let (writer, id) = withdrawal_writer(&p).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let (holder, token) = leased_holder(&s).await;
    let (status, prepared) = post_json(
        custody(),
        "/internal/v1/prepared",
        prepared_call(holder, token, id),
    )
    .await;
    assert_eq!(status, 200, "{prepared}");
    let (status, sent) =
        post_json(custody(), "/internal/v1/sent", sent_call(holder, token, id)).await;
    assert_eq!(status, 200, "{sent}");
    let db = connect(&s.parts.journal_admin).await;
    let completion = completed_call(holder, token, id, 1, 4, 300, 7);
    let (status, first) = post_json(custody(), "/internal/v1/completed", completion.clone()).await;
    assert_eq!(status, 200, "{first}");
    assert_eq!(
        first,
        json!({
            "position": first["position"].clone(),
            "first": true,
            "occurrence": 1,
        }),
        "{first}"
    );
    assert_eq!(
        first["position"].as_object().map(serde_json::Map::len),
        Some(2),
        "{first}"
    );
    let records = recorded_outcomes(&db, "withdrawal_completed", id).await;
    assert_eq!(records.len(), 1, "one completion");
    assert_eq!(answered_seq(&first), records[0].0, "{first}");
    assert_eq!(records[0].1, 1, "{first}");
    let head = requested(&s).await;
    let (status, repeat) = post_json(custody(), "/internal/v1/completed", completion.clone()).await;
    assert_eq!(status, 200, "{repeat}");
    assert_eq!(
        repeat,
        json!({
            "position": first["position"].clone(),
            "first": false,
            "occurrence": 1,
        }),
        "{repeat}"
    );
    assert_eq!(
        requested(&s).await,
        head,
        "a completion repeat writes nothing"
    );
    let (status, reopened) = post_json(
        custody(),
        "/internal/v1/reopened",
        reopened_call(holder, token, id, 1, 1),
    )
    .await;
    assert_eq!(status, 200, "{reopened}");
    assert_eq!(reopened["first"], true, "{reopened}");
    assert_eq!(reopened["records"], 1, "{reopened}");
    let (status, second) = post_json(custody(), "/internal/v1/completed", completion.clone()).await;
    assert_eq!(status, 200, "{second}");
    assert_eq!(second["first"], true, "{second}");
    assert_eq!(second["occurrence"], 2, "{second}");
    let records = recorded_outcomes(&db, "withdrawal_completed", id).await;
    assert_eq!(
        records,
        vec![(records[0].0, 1), (answered_seq(&second), 2)],
        "a new occurrence after the reopening, the live one"
    );
    let head = requested(&s).await;
    let (status, repeat) = post_json(custody(), "/internal/v1/completed", completion).await;
    assert_eq!(status, 200, "{repeat}");
    assert_eq!(
        repeat,
        json!({
            "position": second["position"].clone(),
            "first": false,
            "occurrence": 2,
        }),
        "{repeat}"
    );
    assert_eq!(
        requested(&s).await,
        head,
        "a repeat of the live completion writes nothing"
    );
}

#[tokio::test]
async fn reopening_reports_one_or_three_records_and_repeats_its_record() {
    let (s, id, holder, token) = outcome_server().await;
    two_attempts(&s, holder, token, id).await;
    let completed = answered_call(
        &s,
        "/internal/v1/completed",
        completed_call(holder, token, id, 1, 4, 300, 7),
    )
    .await;
    assert_eq!(completed["occurrence"], 1, "{completed}");
    let db = connect(&s.parts.journal_admin).await;
    let before = journal_head(&s).await;
    let plain = reopened_call(holder, token, id, 1, 1);
    let reopening = write_answer(
        &s,
        "/internal/v1/reopened",
        plain.clone(),
        true,
        ("records", 1),
    )
    .await;
    let after = journal_head(&s).await;
    assert_eq!(
        withdrawal_kinds_between(&db, before.seq(), after.seq()).await,
        vec!["withdrawal_reopened"],
        "the plain reopening writes one record"
    );
    let records = recorded_outcomes(&db, "withdrawal_reopened", id).await;
    assert_eq!(records.len(), 1, "one reopening");
    assert_eq!(answered_seq(&reopening), records[0].0, "{reopening}");
    assert_eq!(records[0].1, 1, "{reopening}");
    let head = journal_head(&s).await;
    let repeat = write_answer(&s, "/internal/v1/reopened", plain, false, ("records", 1)).await;
    assert_eq!(repeat["position"], reopening["position"], "{repeat}");
    assert_head(&s, head, "a reopening repeat writes nothing").await;
    let completed = answered_call(
        &s,
        "/internal/v1/completed",
        completed_call(holder, token, id, 1, 4, 300, 7),
    )
    .await;
    assert_eq!(completed["occurrence"], 2, "{completed}");
    let paid = answered_call(
        &s,
        "/internal/v1/paid_twice",
        paid_twice_call(holder, token, id, 2, 5, 301, 8),
    )
    .await;
    assert_eq!(paid["occurrence"], 1, "{paid}");
    let before = journal_head(&s).await;
    let three = reopened_call(holder, token, id, 1, 2);
    let reopening = write_answer(
        &s,
        "/internal/v1/reopened",
        three.clone(),
        true,
        ("records", 3),
    )
    .await;
    let after = journal_head(&s).await;
    assert_eq!(
        withdrawal_kinds_between(&db, before.seq(), after.seq()).await,
        vec![
            "withdrawal_reopened",
            "withdrawal_paid_twice_reversed",
            "withdrawal_completed",
        ],
        "the three-record reopening writes three records"
    );
    let records = recorded_outcomes(&db, "withdrawal_reopened", id).await;
    assert_eq!(records.len(), 2, "two reopenings");
    assert_eq!(answered_seq(&reopening), records[1].0, "{reopening}");
    assert_eq!(records[1].1, 2, "{reopening}");
    let head = journal_head(&s).await;
    let repeat = write_answer(&s, "/internal/v1/reopened", three, false, ("records", 3)).await;
    assert_eq!(repeat["position"], reopening["position"], "{repeat}");
    assert_head(&s, head, "a three-record reopening repeat writes nothing").await;
}

#[tokio::test]
async fn paid_twice_answers_the_live_occurrence() {
    let (s, id, holder, token) = outcome_server().await;
    two_attempts(&s, holder, token, id).await;
    let completed = answered_call(
        &s,
        "/internal/v1/completed",
        completed_call(holder, token, id, 1, 4, 300, 7),
    )
    .await;
    assert_eq!(completed["occurrence"], 1, "{completed}");
    let db = connect(&s.parts.journal_admin).await;
    let paid_twice = paid_twice_call(holder, token, id, 2, 5, 301, 8);
    let first = write_answer(
        &s,
        "/internal/v1/paid_twice",
        paid_twice.clone(),
        true,
        ("occurrence", 1),
    )
    .await;
    let records = recorded_outcomes(&db, "withdrawal_paid_twice", id).await;
    assert_eq!(records.len(), 1, "one paid-twice record");
    assert_eq!(answered_seq(&first), records[0].0, "{first}");
    assert_eq!(records[0].1, 1, "{first}");
    let head = journal_head(&s).await;
    let repeat = write_answer(
        &s,
        "/internal/v1/paid_twice",
        paid_twice.clone(),
        false,
        ("occurrence", 1),
    )
    .await;
    assert_eq!(repeat["position"], first["position"], "{repeat}");
    assert_head(&s, head, "a paid-twice repeat writes nothing").await;
    plain_answer(
        &s,
        "/internal/v1/paid_twice_reversed",
        paid_twice_reversed_call(holder, token, id, 2, 1),
        true,
    )
    .await;
    let second = write_answer(
        &s,
        "/internal/v1/paid_twice",
        paid_twice.clone(),
        true,
        ("occurrence", 2),
    )
    .await;
    let records = recorded_outcomes(&db, "withdrawal_paid_twice", id).await;
    assert_eq!(
        records,
        vec![(records[0].0, 1), (answered_seq(&second), 2)],
        "a new occurrence after the reversal, the live one"
    );
    let head = journal_head(&s).await;
    let repeat = write_answer(
        &s,
        "/internal/v1/paid_twice",
        paid_twice,
        false,
        ("occurrence", 2),
    )
    .await;
    assert_eq!(repeat["position"], second["position"], "{repeat}");
    assert_head(
        &s,
        head,
        "a repeat of the live paid-twice record writes nothing",
    )
    .await;
}

#[tokio::test]
async fn paid_twice_reversal_repeats_its_first_record() {
    let (s, id, holder, token) = outcome_server().await;
    two_attempts(&s, holder, token, id).await;
    answered_call(
        &s,
        "/internal/v1/completed",
        completed_call(holder, token, id, 1, 4, 300, 7),
    )
    .await;
    answered_call(
        &s,
        "/internal/v1/paid_twice",
        paid_twice_call(holder, token, id, 2, 5, 301, 8),
    )
    .await;
    let db = connect(&s.parts.journal_admin).await;
    let reversal = paid_twice_reversed_call(holder, token, id, 2, 1);
    let first = plain_answer(
        &s,
        "/internal/v1/paid_twice_reversed",
        reversal.clone(),
        true,
    )
    .await;
    let records = recorded_outcomes(&db, "withdrawal_paid_twice_reversed", id).await;
    assert_eq!(records.len(), 1, "one reversal record");
    assert_eq!(answered_seq(&first), records[0].0, "{first}");
    assert_eq!(records[0].1, 1, "{first}");
    let head = journal_head(&s).await;
    let repeat = plain_answer(&s, "/internal/v1/paid_twice_reversed", reversal, false).await;
    assert_eq!(repeat["position"], first["position"], "{repeat}");
    assert_head(&s, head, "a reversal repeat writes nothing").await;
    assert_eq!(
        recorded_outcomes(&db, "withdrawal_paid_twice_reversed", id)
            .await
            .len(),
        1,
        "a reversal repeat writes no second record"
    );
    let (status, refused) = post_json(
        fbx_api::internal::custody_api(s.app.service_handle()),
        "/internal/v1/paid_twice_reversed",
        paid_twice_reversed_call(holder, token, id, 2, 2),
    )
    .await;
    assert_eq!(
        (status, refused["code"].as_str()),
        (409, Some("refused")),
        "{refused}"
    );
    assert_head(&s, head, "a refusal writes nothing").await;
}

fn failed_call(holder: &str, token: i64, id: u64, proof: &Value, network_fee: &str) -> Value {
    json!({
        "holder": holder,
        "token": token,
        "id": id,
        "proof": proof,
        "network_fee": network_fee,
    })
}

fn failure_reversed_call(holder: &str, token: i64, id: u64, occurrence: u64) -> Value {
    json!({
        "holder": holder,
        "token": token,
        "id": id,
        "occurrence": occurrence,
    })
}

fn one_attempt_proof(hash: u8) -> Value {
    json!([{
        "attempt": 1,
        "spenders": [{"block": {"hash": hex32(hash), "height": 1}, "txid": hex32(4)}],
    }])
}

fn cursor_call(holder: &str, token: i64, rail: &str, position: &Value) -> Value {
    json!({
        "holder": holder,
        "token": token,
        "rail": rail,
        "feed": "deposits",
        "position": position,
    })
}

fn cut_call(holder: &str, token: i64, asset: &str) -> Value {
    json!({"holder": holder, "token": token, "asset": asset})
}

fn reconcile_call(
    holder: &str,
    token: i64,
    asset: &str,
    generation: &str,
    seq: u64,
    holdings: &str,
) -> Value {
    json!({
        "holder": holder,
        "token": token,
        "asset": asset,
        "cut": {"gen": generation, "seq": seq},
        "heights": [{
            "block": {"hash": hex32(4), "height": 2},
            "rail": "BTC/bitcoin-regtest",
        }],
        "holdings": holdings,
        "final_unjournaled_in": [],
        "final_unjournaled_out": [],
        "foreign": [],
    })
}

fn cut_seq(answer: &Value) -> u64 {
    answer["cut"]["seq"].as_u64().expect("a cut seq")
}

fn owed_of(answer: &Value) -> i128 {
    answer["owed"]
        .as_str()
        .expect("owed as a signed decimal string")
        .parse()
        .expect("a signed decimal")
}

async fn recorded_cursors(db: &Client, rail: &str) -> Vec<(u64, String, String, i64)> {
    let rows = db
        .query(
            "SELECT seq, (line::jsonb -> 'body' ->> 'feed'), \
             (line::jsonb -> 'body' -> 'position' ->> 'hash'), \
             ((line::jsonb -> 'body' -> 'position' ->> 'height'))::bigint \
             FROM journal WHERE kind = 'custody_cursor' \
             AND (line::jsonb -> 'body' ->> 'rail') = $1 ORDER BY seq",
            &[&rail],
        )
        .await
        .expect("cursor records");
    rows.iter()
        .map(|row| {
            (
                u64::try_from(row.get::<_, i64>(0)).expect("seq"),
                row.get(1),
                row.get(2),
                row.get(3),
            )
        })
        .collect()
}

async fn recorded_reconciliations(db: &Client) -> Vec<(u64, String, String, String, i64)> {
    let rows = db
        .query(
            "SELECT seq, (line::jsonb -> 'body' ->> 'difference'), \
             (line::jsonb -> 'body' ->> 'owed'), \
             (line::jsonb -> 'body' -> 'cut' ->> 'gen'), \
             ((line::jsonb -> 'body' -> 'cut' ->> 'seq'))::bigint \
             FROM journal WHERE kind = 'reconciliation' ORDER BY seq",
            &[],
        )
        .await
        .expect("reconciliation records");
    rows.iter()
        .map(|row| {
            (
                u64::try_from(row.get::<_, i64>(0)).expect("seq"),
                row.get(1),
                row.get(2),
                row.get(3),
                row.get(4),
            )
        })
        .collect()
}

async fn failure_answers_its_live_occurrence(
    s: &Server,
    db: &Client,
    holder: &str,
    token: i64,
    id: u64,
    failed: &Value,
) {
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let first = write_answer(
        s,
        "/internal/v1/failed",
        failed.clone(),
        true,
        ("occurrence", 1),
    )
    .await;
    let records = recorded_outcomes(db, "withdrawal_failed", id).await;
    assert_eq!(records.len(), 1, "one failure record");
    assert_eq!(answered_seq(&first), records[0].0, "{first}");
    assert_eq!(records[0].1, 1, "{first}");
    let head = journal_head(s).await;
    let repeat = write_answer(
        s,
        "/internal/v1/failed",
        failed.clone(),
        false,
        ("occurrence", 1),
    )
    .await;
    assert_eq!(repeat["position"], first["position"], "{repeat}");
    assert_head(s, head, "a failed repeat writes nothing").await;
    for (label, other) in [
        (
            "a failure with another fee while one is live",
            failed_call(holder, token, id, &one_attempt_proof(2), "1411"),
        ),
        (
            "a failure with another proof while one is live",
            failed_call(holder, token, id, &one_attempt_proof(3), "1410"),
        ),
    ] {
        let (status, refused) = post_json(custody(), "/internal/v1/failed", other).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (409, Some("refused")),
            "{label}: {refused}"
        );
        assert_head(s, head, "a refused failure writes nothing").await;
    }
    let unheld = token.checked_add(1).expect("token");
    let (status, stale) = post_json(
        custody(),
        "/internal/v1/failed",
        failed_call(holder, unheld, id, &one_attempt_proof(2), "1410"),
    )
    .await;
    assert_eq!(
        (status, stale["code"].as_str()),
        (409, Some("lease")),
        "{stale}"
    );
    assert_head(s, head, "a failure without the lease writes nothing").await;
}

async fn reversal_repeats_and_the_failure_returns(
    s: &Server,
    db: &Client,
    holder: &str,
    token: i64,
    id: u64,
    failed: &Value,
) {
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let reversal = failure_reversed_call(holder, token, id, 1);
    let first_reversal =
        plain_answer(s, "/internal/v1/failure_reversed", reversal.clone(), true).await;
    let records = recorded_outcomes(db, "withdrawal_failure_reversed", id).await;
    assert_eq!(records.len(), 1, "one reversal record");
    assert_eq!(
        answered_seq(&first_reversal),
        records[0].0,
        "{first_reversal}"
    );
    let head = journal_head(s).await;
    let repeat = plain_answer(s, "/internal/v1/failure_reversed", reversal.clone(), false).await;
    assert_eq!(repeat["position"], first_reversal["position"], "{repeat}");
    assert_head(s, head, "a failure_reversed repeat writes nothing").await;
    let second = write_answer(
        s,
        "/internal/v1/failed",
        failed.clone(),
        true,
        ("occurrence", 2),
    )
    .await;
    let records = recorded_outcomes(db, "withdrawal_failed", id).await;
    assert_eq!(
        records,
        vec![(records[0].0, 1), (answered_seq(&second), 2)],
        "a new occurrence after the reversal, the live one"
    );
    let head = journal_head(s).await;
    let repeat = write_answer(
        s,
        "/internal/v1/failed",
        failed.clone(),
        false,
        ("occurrence", 2),
    )
    .await;
    assert_eq!(repeat["position"], second["position"], "{repeat}");
    assert_head(s, head, "a repeat of the live failure writes nothing").await;
    let again = plain_answer(s, "/internal/v1/failure_reversed", reversal, false).await;
    assert_eq!(
        again["position"], first_reversal["position"],
        "a reversal of a reversed failure answers its first record"
    );
    assert_head(s, head, "a reversal repeat writes nothing").await;
    let second_reversal = plain_answer(
        s,
        "/internal/v1/failure_reversed",
        failure_reversed_call(holder, token, id, 2),
        true,
    )
    .await;
    let records = recorded_outcomes(db, "withdrawal_failure_reversed", id).await;
    assert_eq!(records.len(), 2, "two reversal records");
    assert_eq!(
        answered_seq(&second_reversal),
        records[1].0,
        "{second_reversal}"
    );
    let head = journal_head(s).await;
    plain_answer(
        s,
        "/internal/v1/failure_reversed",
        failure_reversed_call(holder, token, id, 2),
        false,
    )
    .await;
    assert_head(s, head, "the second reversal repeat writes nothing").await;
    let mut extra = failed_call(holder, token, id, &one_attempt_proof(2), "1410");
    extra["extra"] = json!(1);
    let (status, malformed) = post_json(custody(), "/internal/v1/failed", extra).await;
    assert_eq!(
        (status, malformed["code"].as_str()),
        (400, Some("malformed")),
        "{malformed}"
    );
    assert_head(s, head, "a malformed failure writes nothing").await;
}

#[tokio::test]
async fn failure_and_reversal_follow_their_repeat_rules() {
    let (s, id, holder, token) = outcome_server().await;
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let (status, prepared) = post_json(
        custody(),
        "/internal/v1/prepared",
        prepared_call(holder, token, id),
    )
    .await;
    assert_eq!(status, 200, "{prepared}");
    let (status, sent) =
        post_json(custody(), "/internal/v1/sent", sent_call(holder, token, id)).await;
    assert_eq!(status, 200, "{sent}");
    let db = connect(&s.parts.journal_admin).await;
    let failed = failed_call(holder, token, id, &one_attempt_proof(2), "1410");
    failure_answers_its_live_occurrence(&s, &db, holder, token, id, &failed).await;
    reversal_repeats_and_the_failure_returns(&s, &db, holder, token, id, &failed).await;
}

async fn cursor_advances_once(s: &Server, db: &Client, holder: &str, token: i64) {
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let btc = "BTC/bitcoin-regtest";
    let first = plain_answer(
        s,
        "/internal/v1/cursor",
        cursor_call(holder, token, btc, &watch_block(2, 10)),
        true,
    )
    .await;
    let records = recorded_cursors(db, btc).await;
    assert_eq!(
        records,
        vec![(answered_seq(&first), "deposits".to_owned(), hex32(2), 10)],
        "the cursor is journaled at its block"
    );
    let head = journal_head(s).await;
    let repeat = plain_answer(
        s,
        "/internal/v1/cursor",
        cursor_call(holder, token, btc, &watch_block(2, 10)),
        false,
    )
    .await;
    assert_eq!(repeat["position"], first["position"], "{repeat}");
    assert_head(s, head, "a cursor repeat writes nothing").await;
    for (label, position) in [
        ("a cursor below the rail's last", watch_block(3, 9)),
        (
            "the rail's last height with another hash",
            watch_block(3, 10),
        ),
    ] {
        let (status, refused) = post_json(
            custody(),
            "/internal/v1/cursor",
            cursor_call(holder, token, btc, &position),
        )
        .await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (409, Some("refused")),
            "{label}: {refused}"
        );
    }
    assert_head(s, head, "refused cursors write nothing").await;
    let second = plain_answer(
        s,
        "/internal/v1/cursor",
        cursor_call(holder, token, btc, &watch_block(3, 11)),
        true,
    )
    .await;
    let records = recorded_cursors(db, btc).await;
    assert_eq!(
        records,
        vec![
            (answered_seq(&first), "deposits".to_owned(), hex32(2), 10),
            (answered_seq(&second), "deposits".to_owned(), hex32(3), 11),
        ],
        "each advance writes its block"
    );
}

async fn cursors_answers_rail_by_rail(s: &Server, db: &Client, holder: &str, token: i64) {
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let btc = "BTC/bitcoin-regtest";
    let head = journal_head(s).await;
    let (status, latest) = get_json(custody(), &format!("/internal/v1/cursors?rail={btc}")).await;
    assert_eq!(status, 200, "{latest}");
    assert_eq!(
        latest,
        json!({"cursors":[{"feed":"deposits","position":{"hash":hex32(3),"height":11}}]}),
        "{latest}"
    );
    assert_head(s, head, "a cursors read writes nothing").await;
    let eth = "ETH/ethereum-anvil";
    let eth_cursor = plain_answer(
        s,
        "/internal/v1/cursor",
        cursor_call(holder, token, eth, &watch_block(5, 7)),
        true,
    )
    .await;
    let head = journal_head(s).await;
    let (status, btc_page) = get_json(custody(), &format!("/internal/v1/cursors?rail={btc}")).await;
    assert_eq!(status, 200, "{btc_page}");
    assert_eq!(
        btc_page,
        json!({"cursors":[{"feed":"deposits","position":{"hash":hex32(3),"height":11}}]}),
        "one rail's cursor does not move another's: {btc_page}"
    );
    let (status, eth_page) = get_json(custody(), &format!("/internal/v1/cursors?rail={eth}")).await;
    assert_eq!(status, 200, "{eth_page}");
    assert_eq!(
        eth_page,
        json!({"cursors":[{"feed":"deposits","position":{"hash":hex32(5),"height":7}}]}),
        "{eth_page}"
    );
    assert_head(s, head, "cursors reads write nothing").await;
    let records = recorded_cursors(db, eth).await;
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].0, answered_seq(&eth_cursor), "{records:?}");
    for target in [
        "/internal/v1/cursors".to_owned(),
        "/internal/v1/cursors?rail=DOGE/mainnet".to_owned(),
        format!("/internal/v1/cursors?rail={btc}&extra=1"),
    ] {
        let (status, answer) = get_json(custody(), &target).await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (400, Some("malformed")),
            "{target}: {answer}"
        );
    }
}

#[tokio::test]
async fn cursor_round_trips_and_cursors_returns_latest_per_feed() {
    let p = parts().await;
    let writer = custody_writer_with_extra_rails(&p, true).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    let (holder, token) = leased_holder(&s).await;
    let db = connect(&s.parts.journal_admin).await;
    cursor_advances_once(&s, &db, holder, token).await;
    cursors_answers_rail_by_rail(&s, &db, holder, token).await;
}

async fn a_cut_answers_its_pair(s: &Server, holder: &str, token: i64) -> (Value, i128) {
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let head = journal_head(s).await;
    let (status, first) = post_json(
        custody(),
        "/internal/v1/cut",
        cut_call(holder, token, "BTC"),
    )
    .await;
    assert_eq!(status, 200, "{first}");
    assert_eq!(
        first.as_object().map(serde_json::Map::len),
        Some(2),
        "the cut answer is its pair and owed alone: {first}"
    );
    assert_eq!(
        first["cut"],
        json!({"generation": s.generation.as_str(), "seq": head.seq()}),
        "{first}"
    );
    let owed = owed_of(&first);
    assert_head(s, head, "a cut writes no record").await;
    let unheld = token.checked_add(1).expect("token");
    let (status, stale) = post_json(
        custody(),
        "/internal/v1/cut",
        cut_call(holder, unheld, "BTC"),
    )
    .await;
    assert_eq!(
        (status, stale["code"].as_str()),
        (409, Some("lease")),
        "{stale}"
    );
    assert_head(s, head, "a cut without the lease writes nothing").await;
    (first, owed)
}

async fn a_second_cut_replaces_the_first(
    s: &Server,
    holder: &str,
    token: i64,
    first: &Value,
    owed: i128,
) {
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    plain_answer(
        s,
        "/internal/v1/cursor",
        cursor_call(holder, token, "BTC/bitcoin-regtest", &watch_block(2, 1)),
        true,
    )
    .await;
    let head = journal_head(s).await;
    let (status, second) = post_json(
        custody(),
        "/internal/v1/cut",
        cut_call(holder, token, "BTC"),
    )
    .await;
    assert_eq!(status, 200, "{second}");
    assert_eq!(
        second["cut"],
        json!({"generation": s.generation.as_str(), "seq": head.seq()}),
        "{second}"
    );
    assert_ne!(
        second["cut"], first["cut"],
        "the second pair replaces the first: {second}"
    );
    assert_eq!(owed_of(&second), owed, "no money moved between the cuts");
    assert_head(s, head, "a second cut writes no record").await;
    let stale_pair = reconcile_call(
        holder,
        token,
        "BTC",
        s.generation.as_str(),
        cut_seq(first),
        &owed.to_string(),
    );
    let (status, refused) = post_json(custody(), "/internal/v1/reconcile", stale_pair).await;
    assert_eq!(
        (status, refused["code"].as_str()),
        (409, Some("refused")),
        "{refused}"
    );
    assert_eq!(
        refused["reason"], "a cut other than the asset's outstanding one",
        "{refused}"
    );
    assert_head(
        s,
        head,
        "a reconciliation of the replaced pair writes nothing",
    )
    .await;
    let current = reconcile_call(
        holder,
        token,
        "BTC",
        s.generation.as_str(),
        cut_seq(&second),
        &owed.to_string(),
    );
    let done = answered_call(s, "/internal/v1/reconcile", current).await;
    assert_eq!(done["first"], true, "{done}");
    assert_eq!(done["difference"], "0", "{done}");
    assert_eq!(
        done["position"]["seq"],
        json!(last_requested(s).await.seq()),
        "{done}"
    );
}

#[tokio::test]
async fn a_second_cut_replaces_the_first_without_journaling() {
    let p = parts().await;
    let writer = custody_address_writer(&p).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    let (holder, token) = leased_holder(&s).await;
    let (first, owed) = a_cut_answers_its_pair(&s, holder, token).await;
    a_second_cut_replaces_the_first(&s, holder, token, &first, owed).await;
}

async fn reconciliation_consumes_its_cut(
    s: &Server,
    db: &Client,
    holder: &str,
    token: i64,
) -> i128 {
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let head = journal_head(s).await;
    let missing = reconcile_call(holder, token, "BTC", s.generation.as_str(), head.seq(), "0");
    let (status, refused) = post_json(custody(), "/internal/v1/reconcile", missing).await;
    assert_eq!(status, 409, "{refused}");
    assert_eq!(refused["code"], "refused", "{refused}");
    assert!(
        refused["reason"]
            .as_str()
            .is_some_and(|reason| reason.starts_with("no_cut")),
        "a reconciliation without a pair is no_cut: {refused}"
    );
    assert_head(s, head, "a reconciliation without a cut writes nothing").await;
    let (status, cut) = post_json(
        custody(),
        "/internal/v1/cut",
        cut_call(holder, token, "BTC"),
    )
    .await;
    assert_eq!(status, 200, "{cut}");
    let owed = owed_of(&cut);
    let holdings = owed.checked_add(7).expect("holdings").to_string();
    let request = reconcile_call(
        holder,
        token,
        "BTC",
        s.generation.as_str(),
        cut_seq(&cut),
        &holdings,
    );
    let first = answered_call(s, "/internal/v1/reconcile", request.clone()).await;
    assert_eq!(first["first"], true, "{first}");
    assert_eq!(first["difference"], "7", "{first}");
    assert_eq!(
        first.as_object().map(serde_json::Map::len),
        Some(4),
        "{first}"
    );
    assert_eq!(
        first["position"].as_object().map(serde_json::Map::len),
        Some(2),
        "{first}"
    );
    let records = recorded_reconciliations(db).await;
    assert_eq!(records.len(), 1, "one reconciliation record");
    assert_eq!(records[0].0, answered_seq(&first), "{first}");
    assert_eq!(records[0].1, "7", "{first}");
    assert_eq!(records[0].2, owed.to_string(), "{first}");
    assert_eq!(records[0].3, s.generation, "{first}");
    assert_eq!(
        records[0].4,
        i64::try_from(cut_seq(&cut)).expect("seq"),
        "{first}"
    );
    let head = journal_head(s).await;
    let (status, consumed) = post_json(custody(), "/internal/v1/reconcile", request).await;
    assert_eq!(status, 409, "{consumed}");
    assert_eq!(consumed["code"], "refused", "{consumed}");
    assert!(
        consumed["reason"]
            .as_str()
            .is_some_and(|reason| reason.starts_with("no_cut")),
        "a consumed cut is missing: {consumed}"
    );
    assert_head(s, head, "a repeated reconciliation writes nothing").await;
    owed
}

async fn a_stale_pair_is_refused(s: &Server, db: &Client, holder: &str, token: i64, owed: i128) {
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let (status, second) = post_json(
        custody(),
        "/internal/v1/cut",
        cut_call(holder, token, "BTC"),
    )
    .await;
    assert_eq!(status, 200, "{second}");
    plain_answer(
        s,
        "/internal/v1/cursor",
        cursor_call(holder, token, "BTC/bitcoin-regtest", &watch_block(2, 1)),
        true,
    )
    .await;
    let (status, third) = post_json(
        custody(),
        "/internal/v1/cut",
        cut_call(holder, token, "BTC"),
    )
    .await;
    assert_eq!(status, 200, "{third}");
    let head = journal_head(s).await;
    let stale = reconcile_call(
        holder,
        token,
        "BTC",
        s.generation.as_str(),
        cut_seq(&second),
        &owed.to_string(),
    );
    let (status, refused) = post_json(custody(), "/internal/v1/reconcile", stale).await;
    assert_eq!(status, 409, "{refused}");
    assert_eq!(refused["code"], "refused", "{refused}");
    assert_eq!(
        refused["reason"], "a cut other than the asset's outstanding one",
        "{refused}"
    );
    assert_head(s, head, "a stale cut writes nothing").await;
    let fresh = reconcile_call(
        holder,
        token,
        "BTC",
        s.generation.as_str(),
        cut_seq(&third),
        &owed_of(&third).to_string(),
    );
    let done = answered_call(s, "/internal/v1/reconcile", fresh).await;
    assert_eq!(done["first"], true, "{done}");
    assert_eq!(done["difference"], "0", "{done}");
    assert_eq!(
        recorded_reconciliations(db).await.len(),
        2,
        "the newest pair reconciles"
    );
}

#[tokio::test]
async fn reconciliation_consumes_its_cut_and_cannot_be_repeated() {
    let p = parts().await;
    let writer = custody_address_writer(&p).await;
    let hour = micros_of(fbx_budget::SNAPSHOT_EVERY);
    let boundary = (now_micros().get() / hour + 1) * hour;
    let clock = Arc::new(ManualClock::new(
        UtcMicros::new(boundary + micros_of(fbx_budget::TICK)),
        HEALTHY,
    ));
    let s = Box::pin(serve_writer(p, Arc::clone(&clock), config(), writer)).await;
    let (holder, token) = leased_holder(&s).await;
    let db = connect(&s.parts.journal_admin).await;
    let owed = ticking(
        &clock,
        reconciliation_consumes_its_cut(&s, &db, holder, token),
    )
    .await;
    ticking(
        &clock,
        a_stale_pair_is_refused(&s, &db, holder, token, owed),
    )
    .await;
}

#[tokio::test]
async fn a_reconciliation_answer_carries_its_record_time() {
    let p = parts().await;
    let writer = custody_address_writer(&p).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    let (holder, token) = leased_holder(&s).await;
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let (status, cut) = post_json(
        custody(),
        "/internal/v1/cut",
        cut_call(holder, token, "BTC"),
    )
    .await;
    assert_eq!(status, 200, "{cut}");
    let request = reconcile_call(
        holder,
        token,
        "BTC",
        s.generation.as_str(),
        cut_seq(&cut),
        &owed_of(&cut).to_string(),
    );
    let answer = answered_call(&s, "/internal/v1/reconcile", request).await;
    assert_eq!(answer["first"], true, "{answer}");
    let written = journal_line(&s, i64::try_from(answered_seq(&answer)).expect("seq")).await;
    assert_eq!(
        written["kind"], "reconciliation",
        "the answered record: {written}"
    );
    assert!(written["time"].is_string(), "{written}");
    assert_eq!(
        answer["time"], written["time"],
        "the answer carries the reconciliation record's time: {answer}"
    );
}

enum Listener {
    Custody,
    Operator,
}

struct FirstRecord {
    label: &'static str,
    listener: Listener,
    path: &'static str,
    body: Value,
    position: Position,
}

fn position_json(position: Position) -> Value {
    json!({
        "generation": format!("{:032x}", position.generation().get()),
        "seq": position.seq(),
    })
}

async fn journal_holds(writer: &Writer, positions: &[(&str, Position)]) {
    let records = writer.records().await.expect("the journal's records");
    for (label, position) in positions {
        assert!(
            records.iter().any(|record| record.position == *position),
            "{label}: {position} is an actual journal record"
        );
    }
}

async fn restore_from_encoding_4_snapshot(p: &Parts, mut writer: Writer) -> Writer {
    archive_all(&mut writer).await;
    let covers = writer.snapshot(now_micros()).await.expect("a snapshot");
    let record = writer
        .records()
        .await
        .expect("records")
        .last()
        .cloned()
        .expect("the snapshot record");
    match record.body {
        Body::Snapshot {
            covers: at, format, ..
        } => {
            assert_eq!(
                at, covers,
                "the snapshot record covers the head it snapshots"
            );
            assert_eq!(format, SNAPSHOT_FORMAT_2, "an encoding-4 snapshot");
        }
        other => panic!("the last record is not a snapshot: {other:?}"),
    }
    archive_all(&mut writer).await;
    let head = writer.head();
    drop(writer);
    wait_for_lease(&p.journal_admin).await;
    let db = JournalDb::connect(&p.journal_url, "restored", p.lease)
        .await
        .expect("the lease is free");
    let restored = Writer::start(db, p.store.clone(), G1, now_micros(), TEST_CLOCK_ERROR_NS)
        .await
        .expect("the restore");
    assert_eq!(
        restored.restored_from(),
        Some(covers),
        "the restore started from the encoding-4 snapshot"
    );
    assert_eq!(restored.head(), head, "a restore writes no record");
    restored
}

async fn repeats_answer_their_first_records_after_restore(s: &Server, cases: &[FirstRecord]) {
    let head = journal_head(s).await;
    for case in cases {
        let router = match case.listener {
            Listener::Custody => fbx_api::internal::custody_api(s.app.service_handle()),
            Listener::Operator => fbx_api::internal::operator_api(s.app.service_handle()),
        };
        let (status, answer) = post_json(router, case.path, case.body.clone()).await;
        assert_eq!(status, 200, "{}: {answer}", case.label);
        assert_eq!(answer["first"], false, "{}: {answer}", case.label);
        assert_eq!(
            answer["position"],
            position_json(case.position),
            "{}: a repeat answers its first record: {answer}",
            case.label
        );
        assert_eq!(
            requested_after(s, head).await,
            Vec::new(),
            "{}: a repeat writes nothing",
            case.label
        );
    }
}

#[tokio::test]
async fn deposit_first_record_repeats_keep_positions_after_restore() {
    let p = short_lease_parts().await;
    let mut writer = custody_address_writer(&p).await;
    let rail = "BTC/bitcoin-regtest";
    let address = "bcrt1qdepositaddressforaccountaaaaaaaaaa";
    writer.request_address(A, rail).expect("ask");
    let address_position = writer
        .address(A, rail, address.to_owned(), now_micros())
        .await
        .expect("address");
    let identity = writer_identity(100_000_000, 7, address, None);
    writer
        .credit(
            rail,
            identity.clone(),
            Block {
                hash: [7; 32],
                height: 7,
            },
            now_micros(),
        )
        .await
        .expect("credit");
    let removed_position = writer
        .removed(identity, 1, now_micros())
        .await
        .expect("removed");
    journal_holds(
        &writer,
        &[("address", address_position), ("removed", removed_position)],
    )
    .await;
    let writer = Box::pin(restore_from_encoding_4_snapshot(&p, writer)).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    let (holder, token) = leased_holder(&s).await;
    let cases = [
        FirstRecord {
            label: "address",
            listener: Listener::Custody,
            path: "/internal/v1/address",
            body: json!({
                "holder": holder,
                "token": token,
                "account": format!("{:032x}", A.get()),
                "rail": rail,
                "address": address,
            }),
            position: address_position,
        },
        FirstRecord {
            label: "removed",
            listener: Listener::Custody,
            path: "/internal/v1/removed",
            body: json!({
                "holder": holder,
                "token": token,
                "identity": transfer_identity(address, 100_000_000, 7, None),
                "occurrence": 1,
            }),
            position: removed_position,
        },
    ];
    repeats_answer_their_first_records_after_restore(&s, &cases).await;
}

async fn two_withdrawals_for_repeats(writer: &mut Writer) -> (u64, u64) {
    let rail = "BTC/bitcoin-regtest";
    let to = "bcrt1qqypqxpq9qcrsszg2pvxq6rs0zqg3yyc5phstwt";
    let address = "bcrt1qdepositaddressforaccountaaaaaaaaaa";
    writer.request_address(A, rail).expect("ask");
    writer
        .address(A, rail, address.to_owned(), now_micros())
        .await
        .expect("address");
    writer
        .credit(
            rail,
            writer_identity(100_000_000, 1, address, None),
            Block {
                hash: [2; 32],
                height: 1,
            },
            now_micros(),
        )
        .await
        .expect("credit");
    let failure_id = writer
        .request_withdrawal(A, rail, to.to_owned(), 100_000, 1, now_micros())
        .await
        .expect("the failing withdrawal")
        .seq();
    let paid_twice_id = writer
        .request_withdrawal(A, rail, to.to_owned(), 100_000, 2, now_micros())
        .await
        .expect("the paid-twice withdrawal")
        .seq();
    (failure_id, paid_twice_id)
}

async fn prepared_and_sent(writer: &mut Writer, id: u64) -> (Position, Position) {
    let prepared = writer
        .prepared(
            CustodyEvent::WithdrawalPrepared {
                id,
                attempt: 1,
                kind: AttemptKind::Send,
                change: Some(1),
                expiry: None,
                network_fee: 1_410,
                tx: vec![0xaa],
                txid: [4; 32],
            },
            now_micros(),
        )
        .await
        .expect("prepared");
    let sent = writer
        .sent(id, 1, [4; 32], now_micros())
        .await
        .expect("sent");
    (prepared, sent)
}

async fn paid_twice_then_reversed(writer: &mut Writer, id: u64) -> Position {
    for (attempt, kind, tx, txid) in [
        (1, AttemptKind::Send, vec![0xaa], [4; 32]),
        (2, AttemptKind::Bump, vec![0xbb], [5; 32]),
    ] {
        writer
            .prepared(
                CustodyEvent::WithdrawalPrepared {
                    id,
                    attempt,
                    kind,
                    change: Some(1),
                    expiry: None,
                    network_fee: 1_410,
                    tx,
                    txid,
                },
                now_micros(),
            )
            .await
            .expect("prepared");
        writer
            .sent(id, attempt, txid, now_micros())
            .await
            .expect("sent");
    }
    writer
        .completed(
            id,
            Landing {
                attempt: 1,
                txid: [4; 32],
                block: Block {
                    hash: [7; 32],
                    height: 300,
                },
                network_fee: 1_410,
            },
            now_micros(),
        )
        .await
        .expect("completed");
    writer
        .paid_twice(
            id,
            Landing {
                attempt: 2,
                txid: [5; 32],
                block: Block {
                    hash: [8; 32],
                    height: 301,
                },
                network_fee: 1_410,
            },
            100_000,
            now_micros(),
        )
        .await
        .expect("paid twice");
    writer
        .paid_twice_reversed(id, 2, 1, now_micros())
        .await
        .expect("paid twice reversed")
}

async fn failed_then_reversed(writer: &mut Writer, id: u64) -> Position {
    writer
        .failed(
            id,
            vec![ProofAttempt {
                attempt: 1,
                spenders: vec![Spender {
                    block: Block {
                        hash: [2; 32],
                        height: 1,
                    },
                    txid: [4; 32],
                }],
            }],
            1_410,
            now_micros(),
        )
        .await
        .expect("failed");
    writer
        .failure_reversed(id, 1, now_micros())
        .await
        .expect("failure reversed")
}

#[tokio::test]
async fn withdrawal_first_record_repeats_keep_positions_after_restore() {
    let p = short_lease_parts().await;
    let mut writer = custody_address_writer(&p).await;
    let (failure_id, paid_twice_id) = two_withdrawals_for_repeats(&mut writer).await;
    let (prepared_position, sent_position) = prepared_and_sent(&mut writer, failure_id).await;
    let paid_twice_reversed_position = paid_twice_then_reversed(&mut writer, paid_twice_id).await;
    let failure_reversed_position = failed_then_reversed(&mut writer, failure_id).await;
    journal_holds(
        &writer,
        &[
            ("prepared", prepared_position),
            ("sent", sent_position),
            ("paid_twice_reversed", paid_twice_reversed_position),
            ("failure_reversed", failure_reversed_position),
        ],
    )
    .await;
    let writer = Box::pin(restore_from_encoding_4_snapshot(&p, writer)).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    let (holder, token) = leased_holder(&s).await;
    let cases = [
        FirstRecord {
            label: "prepared",
            listener: Listener::Custody,
            path: "/internal/v1/prepared",
            body: prepared_call(holder, token, failure_id),
            position: prepared_position,
        },
        FirstRecord {
            label: "sent",
            listener: Listener::Custody,
            path: "/internal/v1/sent",
            body: sent_call(holder, token, failure_id),
            position: sent_position,
        },
        FirstRecord {
            label: "paid_twice_reversed",
            listener: Listener::Custody,
            path: "/internal/v1/paid_twice_reversed",
            body: paid_twice_reversed_call(holder, token, paid_twice_id, 2, 1),
            position: paid_twice_reversed_position,
        },
        FirstRecord {
            label: "failure_reversed",
            listener: Listener::Custody,
            path: "/internal/v1/failure_reversed",
            body: failure_reversed_call(holder, token, failure_id, 1),
            position: failure_reversed_position,
        },
    ];
    repeats_answer_their_first_records_after_restore(&s, &cases).await;
}

#[tokio::test]
async fn cursor_repeat_keeps_its_position_after_restore() {
    let p = short_lease_parts().await;
    let mut writer = custody_writer_with_extra_rails(&p, true).await;
    let rail = "BTC/bitcoin-regtest";
    let cursor_position = writer
        .cursor(
            rail,
            Feed::Deposits,
            Block {
                hash: [3; 32],
                height: 10,
            },
            now_micros(),
        )
        .await
        .expect("cursor");
    journal_holds(&writer, &[("cursor", cursor_position)]).await;
    let writer = Box::pin(restore_from_encoding_4_snapshot(&p, writer)).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    let (holder, token) = leased_holder(&s).await;
    let cases = [FirstRecord {
        label: "cursor",
        listener: Listener::Custody,
        path: "/internal/v1/cursor",
        body: cursor_call(holder, token, rail, &watch_block(3, 10)),
        position: cursor_position,
    }];
    repeats_answer_their_first_records_after_restore(&s, &cases).await;
}

#[tokio::test]
async fn operator_first_record_repeats_keep_positions_after_restore() {
    let p = short_lease_parts().await;
    let mut writer = custody_address_writer(&p).await;
    let rail = "BTC/bitcoin-regtest";
    let house = "bcrt1qhouseaddressforoperatoraaaaaaaaaaaa";
    let house_position = writer
        .house_address(rail, house.to_owned(), now_micros())
        .await
        .expect("house_address");
    let unassigned = "bcrt1qunassignedaddressfornobodyaaaaaaaa";
    let identity = writer_identity(100_000_000, 21, unassigned, None);
    writer
        .credit(
            rail,
            identity.clone(),
            Block {
                hash: [21; 32],
                height: 21,
            },
            now_micros(),
        )
        .await
        .expect("a suspense disposition");
    let suspense_position = writer
        .suspense_credited(
            identity,
            1,
            A,
            OperatorKey::from_bytes([0x11; 32]),
            "the transfer was ours".to_owned(),
            now_micros(),
        )
        .await
        .expect("suspense_credit");
    journal_holds(
        &writer,
        &[
            ("house_address", house_position),
            ("suspense_credit", suspense_position),
        ],
    )
    .await;
    let writer = Box::pin(restore_from_encoding_4_snapshot(&p, writer)).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    let cases = [
        FirstRecord {
            label: "house_address",
            listener: Listener::Operator,
            path: "/operator/v1/house_address",
            body: json!({"rail": rail, "address": house}),
            position: house_position,
        },
        FirstRecord {
            label: "suspense_credit",
            listener: Listener::Operator,
            path: "/operator/v1/suspense_credit",
            body: json!({
                "identity": watch_identity("100000000", 21, unassigned, None),
                "occurrence": 1,
                "account": format!("{:032x}", A.get()),
                "operator": "11".repeat(32),
                "evidence": "the transfer was ours",
            }),
            position: suspense_position,
        },
    ];
    repeats_answer_their_first_records_after_restore(&s, &cases).await;
}

const PILOT_NOW: u64 = 1_795_300_000_000_000;

fn pilot_records() -> Vec<Record> {
    let doc: Value = serde_json::from_str(include_str!(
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

fn record_json(record: &Record) -> Value {
    serde_json::from_str(&record.to_line().expect("a line")).expect("json")
}

async fn pilot_writer(p: &Parts, lines: usize) -> (Writer, Vec<Record>) {
    let records = pilot_records();
    let mut db = JournalDb::connect(&p.journal_url, "fixture", p.lease)
        .await
        .expect("the lease is free");
    db.append(&records[..lines])
        .await
        .expect("the mainnet journal");
    db.release()
        .await
        .expect("the fixture gives its lease back");
    until_the_writer_lease_is_free(p).await;
    let db = JournalDb::connect(&p.journal_url, "http", p.lease)
        .await
        .expect("the lease is free");
    let writer = Writer::start_from_launch(
        db,
        p.store.clone(),
        records[0].position.generation(),
        UtcMicros::new(PILOT_NOW),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a replay from the launch");
    (writer, records)
}

async fn until_the_writer_lease_is_free(p: &Parts) {
    let admin = connect(&p.journal_admin).await;
    for _ in 0..200 {
        let free: bool = admin
            .query_one(
                "SELECT expires_at <= clock_timestamp() FROM lease WHERE id = 1",
                &[],
            )
            .await
            .expect("the writer lease row")
            .get(0);
        if free {
            return;
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "polls every 10 ms until the writer lease row is free"
        )]
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the fixture's writer lease was still held after 200 reads");
}

async fn pilot_server(p: Parts, writer: Writer) -> (Server, Arc<ManualClock>) {
    Box::pin(pilot_server_at(p, writer, UtcMicros::new(PILOT_NOW))).await
}

async fn pilot_server_at(p: Parts, writer: Writer, now: UtcMicros) -> (Server, Arc<ManualClock>) {
    let clock = Arc::new(ManualClock::new(now, HEALTHY));
    let s = Box::pin(serve_writer(p, Arc::clone(&clock), config(), writer)).await;
    archived_to_the_head(&s, &clock).await;
    (s, clock)
}

const PILOT_A001: AccountId = AccountId::new(0xa001);
const PILOT_A003: AccountId = AccountId::new(0xa003);
const PILOT_OWNER_WALLET: &str = "0x2dab38adbaa3000ba2e16914e86cb6b30445cb6b";

async fn next_request_served(s: &Server, clock: &Arc<ManualClock>, key: &Key) {
    let (status, balance) = ticking(clock, s.call(key, "GET", "/v1/balance", Value::Null)).await;
    assert_eq!(status, 200, "the next request is served: {balance}");
}

#[tokio::test]
async fn a_mainnet_modify_is_answered_mainnet_unavailable_and_a_cancel_is_served() {
    let p = parts().await;
    let (writer, _) = pilot_writer(&p, pilot_records().len()).await;
    let (s, clock) = pilot_server(p, writer).await;
    let key = s.key(PILOT_A001, Scope::Trade, &[]).await;
    let head = journal_head(&s).await;
    let (status, answer) = ticking(
        &clock,
        s.call(
            &key,
            "PATCH",
            "/v1/orders/56",
            json!({"price": 10_300_000, "lots": 1, "expected": 1}),
        ),
    )
    .await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (409, Some("mainnet_unavailable")),
        "{answer}"
    );
    assert_head(&s, head, "a refused modify writes nothing").await;
    let (status, answer) =
        ticking(&clock, s.call(&key, "DELETE", "/v1/orders/56", Value::Null)).await;
    assert_eq!(status, 200, "a mainnet cancel is served: {answer}");
    assert_eq!(answer["reply"], "cancelled", "{answer}");
    next_request_served(&s, &clock, &key).await;
}

#[tokio::test]
async fn a_mainnet_withdrawal_by_an_account_not_enrolled_is_answered_not_enrolled() {
    let p = parts().await;
    let (writer, _) = pilot_writer(&p, pilot_records().len()).await;
    let (s, clock) = pilot_server(p, writer).await;
    let key = s.withdraw_key(PILOT_A003, &["127.0.0.1/32"]).await;
    let head = journal_head(&s).await;
    let body = json!({
        "client_id": 1,
        "asset": "USDT",
        "network": "ethereum",
        "to": PILOT_OWNER_WALLET,
        "amount": "1",
    });
    let (status, answer) = ticking(&clock, s.call(&key, "POST", "/v1/withdrawals", body)).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (409, Some("not_enrolled")),
        "{answer}"
    );
    assert_head(&s, head, "a refused withdrawal writes nothing").await;
    next_request_served(&s, &clock, &key).await;
}

#[tokio::test]
async fn a_mainnet_order_while_a_rail_is_closing_is_answered_rail_closing() {
    let p = parts().await;
    let (writer, _) = pilot_writer(&p, pilot_records().len()).await;
    let now = UtcMicros::new(PILOT_NOW);
    let clock = Arc::new(ManualClock::new(now, HEALTHY));
    let feed = Arc::new(FixedFeed::new(Some(quote_at(10_200_000, now))));
    let s = Box::pin(serve_writer_with_feed(
        p,
        Arc::clone(&clock),
        config(),
        writer,
        BackupSource::Verifier("backup".to_owned()),
        ServiceConfig {
            seal_interval: Duration::from_hours(1),
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
        feed,
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    ticking(&clock, tokio::time::sleep(fbx_budget::TICK * 2)).await;
    let key = s.key(PILOT_A001, Scope::Trade, &[]).await;
    let head = journal_head(&s).await;
    let (status, answer) = ticking(
        &clock,
        s.call(&key, "POST", "/v1/orders", order(2, "buy", 10_100_000, 1)),
    )
    .await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (409, Some("rail_closing")),
        "{answer}"
    );
    assert_head(&s, head, "a refused order writes nothing").await;
    next_request_served(&s, &clock, &key).await;
}

async fn pilot_snapshot_restore(p: &Parts, mut writer: Writer, now: UtcMicros) -> Writer {
    archive_all(&mut writer).await;
    let covers = writer
        .snapshot(now)
        .await
        .expect("a mainnet encoding-4 snapshot");
    archive_all(&mut writer).await;
    let head = writer.head();
    drop(writer);
    release_the_writer_lease(p).await;
    let db = JournalDb::connect(&p.journal_url, "restored", p.lease)
        .await
        .expect("the lease is free");
    let restored = Writer::start(db, p.store.clone(), G1, now, TEST_CLOCK_ERROR_NS)
        .await
        .expect("the restore");
    assert_eq!(
        restored.restored_from(),
        Some(covers),
        "the restore started from the encoding-4 snapshot"
    );
    assert_eq!(restored.head(), head, "a restore writes no record");
    restored
}

async fn stop_serving(s: Server) -> Parts {
    let Server { app, parts, .. } = s;
    drop(app);
    release_the_writer_lease(&parts).await;
    parts
}

async fn pilot_writer_after_serving(parts: &Parts, now: UtcMicros) -> Writer {
    let db = JournalDb::connect(&parts.journal_url, "replayed", parts.lease)
        .await
        .expect("the lease is free");
    Writer::start(db, parts.store.clone(), G1, now, TEST_CLOCK_ERROR_NS)
        .await
        .expect("a replay of the served journal")
}

async fn internal_call(
    router: axum::Router,
    method: &str,
    uri: &str,
    body: Option<&Value>,
) -> (u16, Value) {
    use axum::body::Body as HttpBody;
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let builder = axum::http::Request::builder().method(method).uri(uri);
    let request = match body {
        Some(body) => builder
            .header("content-type", "application/json")
            .body(HttpBody::from(body.to_string())),
        None => builder.body(HttpBody::empty()),
    }
    .expect("request");
    let response = router.oneshot(request).await.expect("response");
    let status = response.status().as_u16();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    if bytes.is_empty() {
        return (status, Value::Null);
    }
    (status, serde_json::from_slice(&bytes).expect("json"))
}

async fn custody_get(s: &Server, uri: &str) -> (u16, Value) {
    internal_call(
        fbx_api::internal::custody_api(s.app.service_handle()),
        "GET",
        uri,
        None,
    )
    .await
}

async fn custody_get_body(s: &Server, uri: &str) -> (u16, String) {
    use axum::body::Body as HttpBody;
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let request = axum::http::Request::builder()
        .method("GET")
        .uri(uri)
        .body(HttpBody::empty())
        .expect("request");
    let response = fbx_api::internal::custody_api(s.app.service_handle())
        .oneshot(request)
        .await
        .expect("response");
    let status = response.status().as_u16();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    (status, String::from_utf8(bytes.to_vec()).expect("utf-8"))
}

async fn custody_post(s: &Server, uri: &str, body: &Value) -> (u16, Value) {
    internal_call(
        fbx_api::internal::custody_api(s.app.service_handle()),
        "POST",
        uri,
        Some(body),
    )
    .await
}

async fn journal_line(s: &Server, seq: i64) -> Value {
    let line: String = connect(&s.parts.journal_admin)
        .await
        .query_one("SELECT line FROM journal WHERE seq = $1", &[&seq])
        .await
        .expect("a journal line")
        .get(0);
    serde_json::from_str(&line).expect("json")
}

async fn journal_lines_of(s: &Server, kind: &str, after: u64) -> Vec<Value> {
    connect(&s.parts.journal_admin)
        .await
        .query(
            "SELECT line FROM journal WHERE kind = $1 AND seq > $2 ORDER BY seq",
            &[&kind, &i64::try_from(after).expect("seq")],
        )
        .await
        .expect("journal lines")
        .iter()
        .map(|row| serde_json::from_str(&row.get::<_, String>(0)).expect("json"))
        .collect()
}

fn launch_rails(launch: &Record) -> Value {
    let line = record_json(launch);
    let rails = line["body"]["rails"].clone();
    assert!(rails.is_array(), "the launch lists its rails: {line}");
    rails
}

async fn journal_answer_is(s: &Server, launch: &Record, mainnet: bool, rails: &Value) {
    let head = journal_head(s).await;
    let (status, answer) = custody_get(s, "/internal/v1/journal").await;
    let body = &record_json(launch)["body"];
    assert_eq!(
        (status, answer),
        (
            200,
            json!({
                "launch": launch.hash().expect("a hash").to_string(),
                "limits": body["limits"],
                "mainnet": mainnet,
                "markets": body["markets"],
                "rails": rails,
            })
        ),
        "the journal names its launch, kind, rails and the limits it launched with"
    );
    assert_head(s, head, "a journal read writes nothing").await;
}

#[tokio::test]
async fn journal_returns_launch_hash_mainnet_and_rails() {
    let p = short_lease_parts().await;
    let writer = custody_writer_with_extra_rails(&p, true).await;
    let launch = writer.records().await.expect("records")[0].clone();
    let rails = launch_rails(&launch);
    assert_eq!(
        rails.as_array().map(Vec::len),
        Some(4),
        "four test rails: {rails}"
    );
    let writer = Box::pin(restore_from_encoding_4_snapshot(&p, writer)).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    journal_answer_is(&s, &launch, false, &rails).await;
    let second = journal_line(&s, 2).await;
    assert_eq!(
        second["prev"],
        json!(launch.hash().expect("a hash").to_string()),
        "the launch hash is what the second record names"
    );
    for query in ["?rail=BTC/bitcoin-regtest", "?extra=1"] {
        let (status, answer) = custody_get(&s, &format!("/internal/v1/journal{query}")).await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (400, Some("malformed")),
            "{query}: {answer}"
        );
    }

    let p = parts().await;
    let (writer, records) = pilot_writer(&p, 48).await;
    let (s, _clock) = pilot_server(p, writer).await;
    let rails = launch_rails(&records[0]);
    assert_eq!(
        rails.as_array().map(Vec::len),
        Some(3),
        "three mainnet rails: {rails}"
    );
    journal_answer_is(&s, &records[0], true, &rails).await;

    let s = server().await;
    let launch =
        Record::parse_line(&journal_line(&s, 1).await.to_string()).expect("the format-1 launch");
    journal_answer_is(&s, &launch, false, &json!([])).await;
}

async fn price_server() -> (Server, Arc<ManualClock>, Arc<FixedFeed>) {
    let p = parts().await;
    let writer = custody_address_writer(&p).await;
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let feed = Arc::new(FixedFeed::new(None));
    let s = Box::pin(serve_writer_with_feed(
        p,
        Arc::clone(&clock),
        config(),
        writer,
        BackupSource::None,
        ServiceConfig {
            seal_interval: Duration::from_hours(1),
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
        Arc::clone(&feed),
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    ticking(&clock, tokio::time::sleep(fbx_budget::TICK * 2)).await;
    (s, clock, feed)
}

const fn quote_at(mid: u64, time: UtcMicros) -> Quote {
    Quote {
        mid: Price::new(mid),
        time,
    }
}

fn micros_of(by: Duration) -> u64 {
    u64::try_from(by.as_micros()).expect("a short span")
}

async fn reference_price(s: &Server, asset: &str) -> (u16, Value) {
    custody_get(s, &format!("/internal/v1/reference_price?asset={asset}")).await
}

#[tokio::test]
async fn reference_price_is_in_dollars_per_whole_asset() {
    let (s, clock, feed) = price_server().await;
    for (ticks, price) in [
        (6_543_210, "65432.10"),
        (7, "0.07"),
        (100, "1.00"),
        (9_007_199_254_740_991, "90071992547409.91"),
    ] {
        feed.set(Some(quote_at(ticks, clock.now_utc())));
        let (status, answer) = reference_price(&s, "BTC").await;
        assert_eq!(
            (status, answer),
            (200, json!({"price": price, "age_ms": 0})),
            "a mid of {ticks} ticks of 0.01 USDT per BTC"
        );
    }
    let now = clock.now_utc().get();
    let ten_seconds = now
        .checked_sub(micros_of(fbx_budget::QUOTE_AGE))
        .expect("a time");
    feed.set(Some(quote_at(6_543_210, UtcMicros::new(ten_seconds))));
    assert_eq!(
        reference_price(&s, "BTC").await,
        (200, json!({"price": "65432.10", "age_ms": 10_000})),
        "a quote 10 seconds old still counts, with its age"
    );
    let just_under = now
        .checked_sub(micros_of(fbx_budget::CUSTODY_PRICE_AGE))
        .and_then(|t| t.checked_add(1))
        .expect("a time");
    feed.set(Some(quote_at(6_543_210, UtcMicros::new(just_under))));
    assert_eq!(
        reference_price(&s, "BTC").await,
        (200, json!({"price": "65432.10", "age_ms": 300_000})),
        "an age a microsecond under 5 minutes is reported rounded up"
    );
}

#[tokio::test]
async fn reference_price_fails_when_no_usable_price_exists() {
    let (s, clock, feed) = price_server().await;
    let no_price = (503, json!({"code": "price", "outcome": "unknown"}));
    feed.set(None);
    assert_eq!(reference_price(&s, "BTC").await, no_price, "no quote");
    let now = clock.now_utc().get();
    let old = now
        .checked_sub(micros_of(fbx_budget::CUSTODY_PRICE_AGE))
        .and_then(|t| t.checked_sub(1))
        .expect("a time");
    feed.set(Some(quote_at(6_543_210, UtcMicros::new(old))));
    assert_eq!(
        reference_price(&s, "BTC").await,
        no_price,
        "a quote a microsecond past the 5-minute bound"
    );
    let ahead = now
        .checked_add(micros_of(fbx_budget::QUOTE_AHEAD))
        .and_then(|t| t.checked_add(1))
        .expect("a time");
    feed.set(Some(quote_at(6_543_210, UtcMicros::new(ahead))));
    assert_eq!(
        reference_price(&s, "BTC").await,
        no_price,
        "a quote past the bound ahead"
    );
    feed.set(Some(quote_at(6_543_210, clock.now_utc())));
    for asset in ["ETH", "TRX", "USDT"] {
        assert_eq!(
            reference_price(&s, asset).await,
            no_price,
            "{asset} has no market"
        );
    }
    assert_eq!(
        reference_price(&s, "BTC").await,
        (200, json!({"price": "65432.10", "age_ms": 0})),
        "a fresh quote serves again"
    );
    for query in [
        "?asset=btc",
        "?asset=DOGE",
        "",
        "?asset=BTC&rail=BTC/bitcoin-regtest",
    ] {
        let (status, answer) =
            custody_get(&s, &format!("/internal/v1/reference_price{query}")).await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (400, Some("malformed")),
            "{query}: {answer}"
        );
    }
}

async fn lease_token(s: &Server) -> Option<i64> {
    connect(&s.parts.journal_admin)
        .await
        .query_one("SELECT token FROM custody_lease", &[])
        .await
        .expect("the custody lease row")
        .get(0)
}

async fn reads_answer(s: &Server, what: &str) {
    let head = journal_head(s).await;
    let token = lease_token(s).await;
    let (status, journal) = custody_get(s, "/internal/v1/journal").await;
    assert_eq!(status, 200, "{what}: {journal}");
    assert_eq!(journal["mainnet"], false, "{what}: {journal}");
    let (status, price) = reference_price(s, "BTC").await;
    assert_eq!(
        (status, price),
        (200, json!({"price": "65432.10", "age_ms": 0})),
        "{what}"
    );
    assert_head(s, head, what).await;
    assert_eq!(
        lease_token(s).await,
        token,
        "{what}: the lease is untouched"
    );
}

#[tokio::test]
async fn journal_and_price_reads_need_no_custody_lease() {
    let (s, clock, feed) = price_server().await;
    feed.set(Some(quote_at(6_543_210, clock.now_utc())));
    reads_answer(&s, "with no lease granted").await;
    let other = "00000000000000000000000000000002";
    let (status, lease) = post_json(
        fbx_api::internal::custody_api(s.app.service_handle()),
        "/internal/v1/lease",
        json!({"holder": other}),
    )
    .await;
    assert_eq!(status, 200, "{lease}");
    reads_answer(&s, "while another holder's lease is live").await;
    assert_eq!(
        lease_token(&s).await,
        lease["token"].as_i64(),
        "the other holder keeps its token"
    );
}

fn rail_state_json(paused: &[(&str, Position)], closing: bool, funding_stop: bool) -> Value {
    json!({
        "paused": paused
            .iter()
            .map(|(cause, at)| json!({"cause": cause, "position": position_json(*at)}))
            .collect::<Vec<_>>(),
        "closing": closing,
        "funding_stop": funding_stop,
    })
}

fn with_house_and_wallets(mut state: Value, house: Value, wallets: &[(&str, &str)]) -> Value {
    state["house"] = house;
    state["wallets"] = Value::Array(
        wallets
            .iter()
            .map(|(address, state)| json!({"address": address, "state": state}))
            .collect(),
    );
    state
}

fn pilot_house(records: &[Record], rail: &str) -> Value {
    let found = records
        .iter()
        .find(|record| {
            let line = record_json(record);
            line["kind"] == "house_address" && line["body"]["rail"] == rail
        })
        .expect("the rail's house address");
    json!({
        "address": record_json(found)["body"]["address"],
        "position": position_json(found.position),
    })
}

async fn rail_state_is(s: &Server, rail: &str, expected: &Value, what: &str) {
    let (status, state) = custody_get(s, &format!("/internal/v1/rail_state?rail={rail}")).await;
    assert_eq!((status, &state), (200, expected), "{what}: {rail}");
}

async fn btc_surplus(s: &Server, holder: &str, token: i64) -> Position {
    let (status, cut) = custody_post(s, "/internal/v1/cut", &cut_call(holder, token, "BTC")).await;
    assert_eq!(status, 200, "{cut}");
    let owed = owed_of(&cut);
    let holdings = owed.checked_add(7).expect("holdings").max(0).to_string();
    let request = json!({
        "holder": holder,
        "token": token,
        "asset": "BTC",
        "cut": {"gen": cut["cut"]["generation"], "seq": cut_seq(&cut)},
        "heights": [{"block": {"hash": hex32(4), "height": 2}, "rail": "BTC/bitcoin"}],
        "holdings": holdings,
        "final_unjournaled_in": [],
        "final_unjournaled_out": [],
        "foreign": [],
    });
    let (status, reconciled) = custody_post(s, "/internal/v1/reconcile", &request).await;
    assert_eq!(status, 200, "{reconciled}");
    assert_ne!(reconciled["difference"], "0", "{reconciled}");
    let seq = answered_seq(&reconciled);
    let generation = reconciled["position"]["generation"]
        .as_str()
        .expect("a generation");
    Position::new(
        Generation::new(u128::from_str_radix(generation, 16).expect("hex")),
        seq,
    )
}

async fn rail_state_through_the_recovery_after_a_restore() {
    let p = parts().await;
    let (writer, records) = pilot_writer(&p, 59).await;
    let recovery = records[58].position;
    let (s, clock) = pilot_server(p, writer).await;
    let (holder, token) = leased_holder(&s).await;
    let reconciliation = ticking(&clock, btc_surplus(&s, holder, token)).await;
    let btc = with_house_and_wallets(
        rail_state_json(
            &[
                ("region_loss", recovery),
                ("reconciliation", reconciliation),
            ],
            false,
            false,
        ),
        pilot_house(&records, "BTC/bitcoin"),
        &[
            (
                "bc1pxh6r2k282lvg2fcxtmtf0na0tuedcv63y9uxs6qfujxrq5xgt9gs8zw48j",
                "removed",
            ),
            ("bc1qjs22q3axflnc3p46jayf92vp7ejtr4mr0yyxme", "active"),
        ],
    );
    let usdt = with_house_and_wallets(
        rail_state_json(&[("region_loss", recovery)], false, false),
        pilot_house(&records, "USDT/ethereum"),
        &[
            ("0x2dab38adbaa3000ba2e16914e86cb6b30445cb6b", "active"),
            ("0xdccca9b9bdd7bfe47e827c8354d18752bf7018de", "suspended"),
        ],
    );
    let eth = with_house_and_wallets(
        rail_state_json(&[("region_loss", recovery)], false, false),
        pilot_house(&records, "ETH/ethereum"),
        &[],
    );
    let expected = [
        ("BTC/bitcoin", btc),
        ("USDT/ethereum", usdt),
        ("ETH/ethereum", eth),
    ];
    for (rail, state) in &expected {
        rail_state_is(&s, rail, state, "after the recovery, replayed").await;
    }
    let now = clock.now_utc();
    let parts = stop_serving(s).await;
    let writer = pilot_writer_after_serving(&parts, now).await;
    let writer = Box::pin(pilot_snapshot_restore(&parts, writer, now)).await;
    let (s, _clock) = pilot_server_at(parts, writer, now).await;
    for (rail, state) in &expected {
        rail_state_is(&s, rail, state, "after the recovery, restored").await;
    }
}

async fn rail_state_after_the_closing_replayed() {
    let p = parts().await;
    let (writer, records) = pilot_writer(&p, 64).await;
    let (s, _clock) = pilot_server(p, writer).await;
    let btc = with_house_and_wallets(
        rail_state_json(&[], true, false),
        pilot_house(&records, "BTC/bitcoin"),
        &[
            (
                "bc1pxh6r2k282lvg2fcxtmtf0na0tuedcv63y9uxs6qfujxrq5xgt9gs8zw48j",
                "removed",
            ),
            ("bc1qjs22q3axflnc3p46jayf92vp7ejtr4mr0yyxme", "active"),
        ],
    );
    let usdt = with_house_and_wallets(
        rail_state_json(&[], false, false),
        pilot_house(&records, "USDT/ethereum"),
        &[
            ("0x2dab38adbaa3000ba2e16914e86cb6b30445cb6b", "active"),
            ("0xdccca9b9bdd7bfe47e827c8354d18752bf7018de", "pending"),
        ],
    );
    rail_state_is(&s, "BTC/bitcoin", &btc, "after the closing, replayed").await;
    rail_state_is(&s, "USDT/ethereum", &usdt, "after the closing, replayed").await;
}

async fn rail_state_on_a_test_journal() {
    let p = parts().await;
    let mut writer = custody_writer_with_extra_rails(&p, true).await;
    let rail = "BTC/bitcoin-regtest";
    let first = "bcrt1qhouseaddressforoperatoraaaaaaaaaaaa";
    let first_at = writer
        .house_address(rail, first.to_owned(), now_micros())
        .await
        .expect("a house address");
    writer
        .house_address(
            rail,
            "bcrt1qhouseaddressforoperatorbbbbbbbbbbbb".to_owned(),
            now_micros(),
        )
        .await
        .expect("a second house address");
    archive_all(&mut writer).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    let housed = with_house_and_wallets(
        rail_state_json(&[], false, false),
        json!({"address": first, "position": position_json(first_at)}),
        &[],
    );
    rail_state_is(&s, rail, &housed, "a test journal").await;
    let unhoused = with_house_and_wallets(rail_state_json(&[], false, false), Value::Null, &[]);
    rail_state_is(&s, "ETH/ethereum-anvil", &unhoused, "a test journal").await;
    for query in [
        "?rail=BTC/bitcoin",
        "?rail=DOGE/mainnet",
        "",
        "?rail=BTC/bitcoin-regtest&x=1",
    ] {
        let (status, answer) = custody_get(&s, &format!("/internal/v1/rail_state{query}")).await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (400, Some("malformed")),
            "{query}: {answer}"
        );
    }
}

#[tokio::test]
async fn rail_state_returns_current_causes_house_position_and_wallets() {
    Box::pin(rail_state_through_the_recovery_after_a_restore()).await;
    Box::pin(rail_state_after_the_closing_replayed()).await;
    Box::pin(rail_state_on_a_test_journal()).await;
}

fn pause_call(holder: &str, token: i64, rail: &str, cause: &str) -> Value {
    json!({"holder": holder, "token": token, "rail": rail, "cause": cause})
}

fn answered_position(answer: &Value) -> Position {
    let generation = answer["position"]["generation"]
        .as_str()
        .expect("a generation");
    Position::new(
        Generation::new(u128::from_str_radix(generation, 16).expect("hex")),
        answered_seq(answer),
    )
}

fn assert_plain_answer(answer: &Value, first: bool, what: &str) {
    assert_eq!(answer["first"], first, "{what}: {answer}");
    assert_eq!(
        answer.as_object().map(serde_json::Map::len),
        Some(2),
        "{what}: the answer is its position and first: {answer}"
    );
}

async fn nothing_written_on_a_test_journal(path: &str, body: impl Fn(&str, i64) -> Value) {
    let s = served_pending_writer().await;
    let (holder, token) = leased_holder(&s).await;
    let head = journal_head(&s).await;
    let (status, answer) = custody_post(&s, path, &body(holder, token)).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (409, Some("refused")),
        "{path} on a test journal: {answer}"
    );
    assert_head(&s, head, "a test journal takes no pilot record").await;
}

async fn rail_pause_refusals(s: &Server, holder: &str, token: i64, head: Position) {
    let rail = "USDT/ethereum";
    let unheld = token.checked_add(1).expect("token");
    for (what, body, code) in [
        (
            "a stale token",
            pause_call(holder, unheld, rail, "provider"),
            (409, "lease"),
        ),
        (
            "an operator pause",
            pause_call(holder, token, rail, "operator"),
            (400, "malformed"),
        ),
        (
            "a reconciliation pause",
            pause_call(holder, token, rail, "reconciliation"),
            (400, "malformed"),
        ),
        (
            "a rail the journal lacks",
            pause_call(holder, token, "BTC/bitcoin-regtest", "provider"),
            (400, "malformed"),
        ),
        (
            "no token",
            json!({"holder": holder, "rail": rail, "cause": "provider"}),
            (400, "malformed"),
        ),
    ] {
        let (status, answer) = custody_post(s, "/internal/v1/rail_pause", &body).await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (code.0, Some(code.1)),
            "{what}: {answer}"
        );
        assert_head(s, head, what).await;
    }
}

#[tokio::test]
async fn rail_pause_atomically_repeats_a_live_cause() {
    let p = parts().await;
    let (writer, records) = pilot_writer(&p, 48).await;
    let live = records[42].position;
    let writer = Box::pin(pilot_snapshot_restore(
        &p,
        writer,
        UtcMicros::new(PILOT_NOW),
    ))
    .await;
    let (s, clock) = pilot_server(p, writer).await;
    let (holder, token) = leased_holder(&s).await;
    let rail = "USDT/ethereum";
    let head = journal_head(&s).await;
    let (status, repeated) = ticking(
        &clock,
        custody_post(
            &s,
            "/internal/v1/rail_pause",
            &pause_call(holder, token, rail, "uncertain_send"),
        ),
    )
    .await;
    assert_eq!(status, 200, "{repeated}");
    assert_plain_answer(&repeated, false, "a live cause");
    assert_eq!(
        repeated["position"],
        position_json(live),
        "a live cause answers its record after a restore"
    );
    assert_head(&s, head, "a live cause writes nothing").await;
    let call = pause_call(holder, token, rail, "node");
    let (one, two) = ticking(&clock, async {
        tokio::join!(
            custody_post(&s, "/internal/v1/rail_pause", &call),
            custody_post(&s, "/internal/v1/rail_pause", &call)
        )
    })
    .await;
    assert_eq!((one.0, two.0), (200, 200), "{} {}", one.1, two.1);
    assert_eq!(
        one.1["position"], two.1["position"],
        "both calls answer one record"
    );
    assert_eq!(
        [one.1["first"].as_bool(), two.1["first"].as_bool()]
            .iter()
            .filter(|first| **first == Some(true))
            .count(),
        1,
        "exactly one call wrote it: {} {}",
        one.1,
        two.1
    );
    let node = answered_position(&one.1);
    let written = journal_lines_of(&s, "rail_paused", records[47].position.seq()).await;
    assert_eq!(written.len(), 1, "one rail_paused record: {written:?}");
    assert_eq!(
        (
            written[0]["seq"].as_u64(),
            written[0]["body"]["cause"].as_str(),
            written[0]["body"]["rail"].as_str(),
            written[0]["body"]["operators"].clone(),
        ),
        (Some(node.seq()), Some("node"), Some(rail), json!([])),
        "{written:?}"
    );
    let head = journal_head(&s).await;
    let (status, again) = ticking(&clock, custody_post(&s, "/internal/v1/rail_pause", &call)).await;
    assert_eq!(status, 200, "{again}");
    assert_plain_answer(&again, false, "the new cause, again");
    assert_eq!(again["position"], position_json(node), "{again}");
    assert_head(&s, head, "a live cause writes nothing").await;
    let (status, state) = custody_get(&s, &format!("/internal/v1/rail_state?rail={rail}")).await;
    assert_eq!(status, 200, "{state}");
    assert_eq!(
        state["paused"],
        json!([
            {"cause": "uncertain_send", "position": position_json(live)},
            {"cause": "node", "position": position_json(node)},
        ]),
        "{state}"
    );
    rail_pause_refusals(&s, holder, token, head).await;
    Box::pin(nothing_written_on_a_test_journal(
        "/internal/v1/rail_pause",
        |holder, token| pause_call(holder, token, "BTC/bitcoin-regtest", "node"),
    ))
    .await;
}

#[tokio::test]
async fn a_cause_after_resume_creates_a_new_pause() {
    let p = parts().await;
    let (writer, records) = pilot_writer(&p, 49).await;
    let earlier = record_json(&records[42]);
    assert_eq!(
        (earlier["kind"].as_str(), records[48].position.seq()),
        (Some("rail_paused"), 49),
        "the fixture pauses at 43 and resumes at 49"
    );
    let (s, clock) = pilot_server(p, writer).await;
    let (holder, token) = leased_holder(&s).await;
    let rail = "USDT/ethereum";
    let resumed = with_house_and_wallets(
        rail_state_json(&[], false, false),
        pilot_house(&records, rail),
        &[("0x2dab38adbaa3000ba2e16914e86cb6b30445cb6b", "active")],
    );
    rail_state_is(&s, rail, &resumed, "after the resume").await;
    let call = pause_call(holder, token, rail, "uncertain_send");
    let head = journal_head(&s).await;
    let (status, paused) =
        ticking(&clock, custody_post(&s, "/internal/v1/rail_pause", &call)).await;
    assert_eq!(status, 200, "{paused}");
    assert_plain_answer(&paused, true, "a cause after its resume");
    let at = answered_position(&paused);
    assert_eq!(
        at.seq(),
        head.seq().checked_add(1).expect("seq"),
        "a new record at the head: {paused}"
    );
    let written = journal_line(&s, i64::try_from(at.seq()).expect("seq")).await;
    assert_eq!(written["kind"], "rail_paused", "{written}");
    assert_eq!(
        written["body"],
        json!({
            "cause": "uncertain_send",
            "nonce": written["body"]["nonce"],
            "operators": [],
            "rail": rail,
        }),
        "{written}"
    );
    let nonce = written["body"]["nonce"].as_str().expect("a nonce");
    assert!(
        nonce.len() == 32
            && nonce
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "a nonce of 32 lower-case hex digits: {nonce}"
    );
    assert_ne!(
        written["body"]["nonce"], earlier["body"]["nonce"],
        "a nonce of its own"
    );
    let state = with_house_and_wallets(
        rail_state_json(&[("uncertain_send", at)], false, false),
        pilot_house(&records, rail),
        &[("0x2dab38adbaa3000ba2e16914e86cb6b30445cb6b", "active")],
    );
    rail_state_is(&s, rail, &state, "paused again").await;
    let head = journal_head(&s).await;
    let (status, again) = ticking(&clock, custody_post(&s, "/internal/v1/rail_pause", &call)).await;
    assert_eq!(status, 200, "{again}");
    assert_plain_answer(&again, false, "its repeat");
    assert_eq!(again["position"], position_json(at), "{again}");
    assert_head(&s, head, "the repeat writes nothing").await;
}

fn funding_call(holder: &str, token: i64, rail: &str, on: &Value) -> Value {
    json!({"holder": holder, "token": token, "rail": rail, "on": on})
}

async fn funding_stop_is(s: &Server, rail: &str, on: bool) {
    let (status, state) = custody_get(s, &format!("/internal/v1/rail_state?rail={rail}")).await;
    assert_eq!(status, 200, "{state}");
    assert_eq!(state["funding_stop"], on, "{state}");
}

#[tokio::test]
async fn funding_stop_changes_once_and_refuses_a_repeat() {
    let p = parts().await;
    let (writer, records) = pilot_writer(&p, 48).await;
    let (s, clock) = pilot_server(p, writer).await;
    let (holder, token) = leased_holder(&s).await;
    let rail = "USDT/ethereum";
    funding_stop_is(&s, rail, false).await;
    let after = records[47].position.seq();
    for (on, count) in [(true, 1), (false, 2)] {
        let call = funding_call(holder, token, rail, &json!(on));
        let (status, set) =
            ticking(&clock, custody_post(&s, "/internal/v1/funding_stop", &call)).await;
        assert_eq!(status, 200, "{set}");
        assert_plain_answer(&set, true, "a change of the flag");
        let written = journal_lines_of(&s, "funding_stop", after).await;
        assert_eq!(written.len(), count, "{written:?}");
        let last = written.last().expect("a record");
        assert_eq!(
            (last["seq"].as_u64(), last["body"].clone()),
            (Some(answered_seq(&set)), json!({"on": on, "rail": rail})),
            "{last}"
        );
        funding_stop_is(&s, rail, on).await;
        let head = journal_head(&s).await;
        let (status, refused) = custody_post(&s, "/internal/v1/funding_stop", &call).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (409, Some("refused")),
            "a repeat of on {on}: {refused}"
        );
        assert_head(&s, head, "a refused repeat writes nothing").await;
    }
    let head = journal_head(&s).await;
    let unheld = token.checked_add(1).expect("token");
    for (what, body, code) in [
        (
            "a stale token",
            funding_call(holder, unheld, rail, &json!(true)),
            (409, "lease"),
        ),
        (
            "on as text",
            funding_call(holder, token, rail, &json!("true")),
            (400, "malformed"),
        ),
        (
            "no on",
            json!({"holder": holder, "token": token, "rail": rail}),
            (400, "malformed"),
        ),
        (
            "a rail the journal lacks",
            funding_call(holder, token, "BTC/bitcoin-regtest", &json!(true)),
            (400, "malformed"),
        ),
    ] {
        let (status, answer) = custody_post(&s, "/internal/v1/funding_stop", &body).await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (code.0, Some(code.1)),
            "{what}: {answer}"
        );
        assert_head(&s, head, what).await;
    }
    funding_stop_is(&s, rail, false).await;
    Box::pin(nothing_written_on_a_test_journal(
        "/internal/v1/funding_stop",
        |holder, token| funding_call(holder, token, "BTC/bitcoin-regtest", &json!(true)),
    ))
    .await;
}

#[tokio::test]
async fn reference_price_is_unavailable_while_the_clock_is_in_a_fault() {
    let (s, clock, feed) = price_server().await;
    feed.set(Some(quote_at(6_543_210, clock.now_utc())));
    assert_eq!(
        reference_price(&s, "BTC").await,
        (200, json!({"price": "65432.10", "age_ms": 0})),
        "a fresh quote on a trusted clock"
    );
    clock.set_health(ClockHealth {
        synced: false,
        ..HEALTHY
    });
    feed.set(Some(quote_at(6_543_210, clock.now_utc())));
    assert_eq!(
        reference_price(&s, "BTC").await,
        (503, json!({"code": "price", "outcome": "unknown"})),
        "no price while the clock is in a fault"
    );
    clock.set_health(HEALTHY);
    feed.set(Some(quote_at(6_543_210, clock.now_utc())));
    assert_eq!(
        reference_price(&s, "BTC").await,
        (200, json!({"price": "65432.10", "age_ms": 0})),
        "the fresh price once the fault clears"
    );
}

const AUTHORIZE: &str = "/internal/v1/authorize";
const SECOND_HOLDER: &str = "00000000000000000000000000000002";

fn authorization_terms(records: &[Record], seq: usize) -> Value {
    let mut body = record_json(&records[seq.checked_sub(1).expect("a seq")])["body"].clone();
    assert!(
        body.as_object_mut()
            .expect("an authorization body")
            .remove("fence")
            .is_some(),
        "record {seq} is an authorization with a fence"
    );
    body
}

fn fenced_call(holder: &str, token: i64, terms: &Value) -> Value {
    let mut call = terms.clone();
    call["holder"] = json!(holder);
    call["token"] = json!(token);
    call
}

fn with_fence(terms: &Value, fence: i64) -> Value {
    let mut body = terms.clone();
    body["fence"] = json!(fence);
    body
}

async fn lease_for(s: &Server, holder: &str) -> i64 {
    let (status, lease) = custody_post(s, "/internal/v1/lease", &json!({"holder": holder})).await;
    assert_eq!(status, 200, "{lease}");
    lease["token"].as_i64().expect("token")
}

async fn second_holder_takes_over(s: &Server, clock: &Arc<ManualClock>, first: i64) -> i64 {
    clock.advance(fbx_budget::CUSTODY_LEASE);
    let token = lease_for(s, SECOND_HOLDER).await;
    assert!(
        token > first,
        "the second holder's token {token} rises above {first}"
    );
    token
}

fn assert_authorized(answer: &Value, first: bool, fence: i64, what: &str) {
    assert_eq!(
        (answer["first"].as_bool(), answer["fence"].as_i64()),
        (Some(first), Some(fence)),
        "{what}: {answer}"
    );
    assert_eq!(
        answer.as_object().map(serde_json::Map::len),
        Some(3),
        "{what}: the answer is its position, first and fence: {answer}"
    );
}

async fn authorized(
    s: &Server,
    clock: &Arc<ManualClock>,
    holder: &str,
    token: i64,
    terms: &Value,
) -> (u16, Value) {
    ticking(
        clock,
        custody_post(s, AUTHORIZE, &fenced_call(holder, token, terms)),
    )
    .await
}

async fn authorization_written_once(
    s: &Server,
    clock: &Arc<ManualClock>,
    holder: &str,
    token: i64,
    terms: &Value,
) -> Position {
    let head = journal_head(s).await;
    let call = fenced_call(holder, token, terms);
    let (one, two) = ticking(clock, async {
        tokio::join!(
            custody_post(s, AUTHORIZE, &call),
            custody_post(s, AUTHORIZE, &call)
        )
    })
    .await;
    assert_eq!((one.0, two.0), (200, 200), "{} {}", one.1, two.1);
    assert_eq!(
        one.1["position"], two.1["position"],
        "both calls answer one record"
    );
    let firsts = [&one.1, &two.1]
        .iter()
        .filter(|answer| answer["first"] == true)
        .count();
    assert_eq!(firsts, 1, "exactly one call wrote it: {} {}", one.1, two.1);
    for answer in [&one.1, &two.1] {
        assert_authorized(
            answer,
            answer["first"] == true,
            token,
            "a new authorization",
        );
    }
    let at = answered_position(&one.1);
    let written = journal_lines_of(s, "attempt_authorized", head.seq()).await;
    assert_eq!(written.len(), 1, "one attempt_authorized: {written:?}");
    assert_eq!(
        (written[0]["seq"].as_u64(), written[0]["body"].clone()),
        (Some(at.seq()), with_fence(terms, token)),
        "the record holds the six terms and the call's token as fence"
    );
    at
}

async fn authorization_repeat_answers(
    s: &Server,
    clock: &Arc<ManualClock>,
    (holder, token): (&str, i64),
    terms: &Value,
    (at, fence): (Position, i64),
    what: &str,
) {
    let head = journal_head(s).await;
    let (status, repeated) = authorized(s, clock, holder, token, terms).await;
    assert_eq!(status, 200, "{what}: {repeated}");
    assert_authorized(&repeated, false, fence, what);
    assert_eq!(repeated["position"], position_json(at), "{what}");
    assert_head(s, head, what).await;
}

#[tokio::test]
async fn authorization_repeats_original_terms_and_fence_after_takeover() {
    let p = parts().await;
    let (writer, records) = pilot_writer(&p, 28).await;
    let (s, clock) = pilot_server(p, writer).await;
    let (holder, token) = leased_holder(&s).await;
    let terms = authorization_terms(&records, 29);
    let at = authorization_written_once(&s, &clock, holder, token, &terms).await;
    let second = second_holder_takes_over(&s, &clock, token).await;
    authorization_repeat_answers(
        &s,
        &clock,
        (SECOND_HOLDER, second),
        &terms,
        (at, token),
        "the new holder's repeat answers the first record and its fence",
    )
    .await;
    let head = journal_head(&s).await;
    let (status, stale) = authorized(&s, &clock, holder, token, &terms).await;
    assert_eq!(
        (status, stale["code"].as_str()),
        (409, Some("lease")),
        "the old holder's call: {stale}"
    );
    assert_head(&s, head, "the old holder writes nothing").await;
    let now = clock.now_utc();
    let parts = stop_serving(s).await;
    let writer = pilot_writer_after_serving(&parts, now).await;
    let (s, clock) = pilot_server_at(parts, writer, now).await;
    assert_eq!(
        lease_for(&s, SECOND_HOLDER).await,
        second,
        "the holder renews after the restart"
    );
    authorization_repeat_answers(
        &s,
        &clock,
        (SECOND_HOLDER, second),
        &terms,
        (at, token),
        "after a replay the repeat answers the first record and its fence",
    )
    .await;
}

fn tapped(value: &Value, field: &str, to: Value) -> Value {
    let mut value = value.clone();
    value[field] = to;
    value
}

fn without(value: &Value, field: &str) -> Value {
    let mut value = value.clone();
    value.as_object_mut().expect("an object").remove(field);
    value
}

async fn changed_terms_are_refused(
    s: &Server,
    clock: &Arc<ManualClock>,
    (holder, token): (&str, i64),
    terms: &Value,
) {
    let outpoint = terms["inputs_or_nonce"][0]["txid"].clone();
    for (what, changed) in [
        ("another kind", tapped(terms, "kind", json!("bump"))),
        (
            "another destination",
            tapped(
                terms,
                "destination",
                json!("bc1pxh6r2k282lvg2fcxtmtf0na0tuedcv63y9uxs6qfujxrq5xgt9gs8zw48j"),
            ),
        ),
        ("another amount", tapped(terms, "amount", json!("20001"))),
        (
            "other outpoints",
            tapped(
                terms,
                "inputs_or_nonce",
                json!([{"txid": outpoint, "vout": 1}]),
            ),
        ),
        (
            "a nonce for outpoints",
            tapped(terms, "inputs_or_nonce", json!(0)),
        ),
    ] {
        let head = journal_head(s).await;
        let (status, answer) = authorized(s, clock, holder, token, &changed).await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (409, Some("refused")),
            "{what}: {answer}"
        );
        assert_head(s, head, what).await;
    }
}

async fn malformed_authorizations_write_nothing(
    s: &Server,
    (holder, token): (&str, i64),
    terms: &Value,
) {
    let call = fenced_call(holder, token, terms);
    let point = |txid: u8, vout: u32| json!({"txid": hex32(txid), "vout": vout});
    let head = journal_head(s).await;
    for (what, body, code) in [
        (
            "a stale token",
            fenced_call(holder, token.checked_add(1).expect("token"), terms),
            (409, "lease"),
        ),
        (
            "an unknown field",
            tapped(&call, "extra", json!(1)),
            (400, "malformed"),
        ),
        (
            "no destination",
            without(&call, "destination"),
            (400, "malformed"),
        ),
        ("no token", without(&call, "token"), (400, "malformed")),
        (
            "an amount with a leading zero",
            tapped(&call, "amount", json!("020000")),
            (400, "malformed"),
        ),
        (
            "an amount as a number",
            tapped(&call, "amount", json!(20_000)),
            (400, "malformed"),
        ),
        (
            "an unknown kind",
            tapped(&call, "kind", json!("spend")),
            (400, "malformed"),
        ),
        (
            "no outpoints",
            tapped(&call, "inputs_or_nonce", json!([])),
            (400, "malformed"),
        ),
        (
            "unsorted outpoints",
            tapped(&call, "inputs_or_nonce", json!([point(2, 0), point(1, 0)])),
            (400, "malformed"),
        ),
        (
            "a repeated outpoint",
            tapped(&call, "inputs_or_nonce", json!([point(1, 0), point(1, 0)])),
            (400, "malformed"),
        ),
        (
            "a nonce past 2^53 - 1",
            tapped(&call, "inputs_or_nonce", json!(9_007_199_254_740_992_u64)),
            (400, "malformed"),
        ),
    ] {
        let (status, answer) = custody_post(s, AUTHORIZE, &body).await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (code.0, Some(code.1)),
            "{what}: {answer}"
        );
        assert_head(s, head, what).await;
    }
}

async fn a_test_journal_refuses_an_authorization() {
    let (s, id, holder, token) = outcome_server().await;
    let head = journal_head(&s).await;
    let terms = json!({
        "id": id,
        "attempt": 1,
        "kind": "send",
        "destination": "bcrt1qqypqxpq9qcrsszg2pvxq6rs0zqg3yyc5phstwt",
        "amount": "100000",
        "inputs_or_nonce": [{"txid": hex32(5), "vout": 0}],
    });
    let (status, answer) = custody_post(&s, AUTHORIZE, &fenced_call(holder, token, &terms)).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (409, Some("refused")),
        "a test journal: {answer}"
    );
    assert_head(&s, head, "a test journal takes no authorization").await;
}

#[tokio::test]
async fn authorization_refuses_changed_terms_without_writing() {
    let p = parts().await;
    let (writer, records) = pilot_writer(&p, 28).await;
    let (s, clock) = pilot_server(p, writer).await;
    let (holder, token) = leased_holder(&s).await;
    let terms = authorization_terms(&records, 29);
    let (status, first) = authorized(&s, &clock, holder, token, &terms).await;
    assert_eq!(status, 200, "{first}");
    assert_authorized(&first, true, token, "the first authorization");
    changed_terms_are_refused(&s, &clock, (holder, token), &terms).await;
    malformed_authorizations_write_nothing(&s, (holder, token), &terms).await;
    assert_eq!(
        journal_lines_of(&s, "attempt_authorized", records[27].position.seq())
            .await
            .len(),
        1,
        "only the first authorization is journaled"
    );
    Box::pin(a_test_journal_refuses_an_authorization()).await;
}

const PILOT_DEPOSIT: &str = "bc1qgrpwwpudufy6ed46ysxcgcy6njtc4jukq3s3ca";
const PILOT_OWNER: &str = "bc1qjs22q3axflnc3p46jayf92vp7ejtr4mr0yyxme";
const PILOT_BTC_HOUSE: &str = "bc1q7qjvwcn0ae943qldvawkmhaatfvtgxes7mym2g";

fn pilot_btc_identity(amount: &str, to: &str, txid: u8) -> Value {
    json!({"amount": amount, "k": 0, "network": "bitcoin", "to": to, "token": null, "txid": hex32(txid)})
}

fn origin_credit(holder: &str, token: i64, rail: &str, identity: &Value, origin: &Value) -> Value {
    json!({
        "holder": holder,
        "token": token,
        "rail": rail,
        "identity": identity,
        "block": {"hash": hex32(0x42), "height": 870_010},
        "origin": origin,
    })
}

async fn credited_with_origin(
    s: &Server,
    clock: &Arc<ManualClock>,
    body: &Value,
    kind: &str,
    expected: (&str, Option<&str>, Option<&Value>),
) {
    let (status, answer) = ticking(clock, custody_post(s, "/internal/v1/credit", body)).await;
    assert_eq!(status, 200, "{kind}: {answer}");
    assert_eq!(
        (
            answer["first"].as_bool(),
            answer["kind"].as_str(),
            answer["reason"].as_str()
        ),
        (Some(true), Some(expected.0), expected.1),
        "{kind}: {answer}"
    );
    let written = journal_line(s, i64::try_from(answered_seq(&answer)).expect("seq")).await;
    assert_eq!(written["kind"], kind, "{written}");
    assert_eq!(
        written["body"].get("origin"),
        expected.2,
        "{kind} and its origin: {written}"
    );
}

async fn mainnet_credits_record_their_origin(
    s: &Server,
    clock: &Arc<ManualClock>,
    (holder, token): (&str, i64),
) {
    let owner = json!([PILOT_OWNER]);
    let credit = origin_credit(
        holder,
        token,
        "BTC/bitcoin",
        &pilot_btc_identity("10000", PILOT_DEPOSIT, 0x41),
        &owner,
    );
    credited_with_origin(
        s,
        clock,
        &credit,
        "deposit_credited",
        ("credited", None, Some(&owner)),
    )
    .await;
    let unknown = json!([null, PILOT_OWNER]);
    let suspense = origin_credit(
        holder,
        token,
        "BTC/bitcoin",
        &pilot_btc_identity("10000", PILOT_DEPOSIT, 0x43),
        &unknown,
    );
    credited_with_origin(
        s,
        clock,
        &suspense,
        "deposit_suspense",
        ("suspense", Some("unknown_origin"), Some(&unknown)),
    )
    .await;
    let house = origin_credit(
        holder,
        token,
        "BTC/bitcoin",
        &pilot_btc_identity("5000", PILOT_BTC_HOUSE, 0x44),
        &owner,
    );
    credited_with_origin(
        s,
        clock,
        &house,
        "house_funded",
        ("house_funded", None, None),
    )
    .await;
    let head = journal_head(s).await;
    let bare = without(
        &origin_credit(
            holder,
            token,
            "BTC/bitcoin",
            &pilot_btc_identity("10000", PILOT_DEPOSIT, 0x45),
            &owner,
        ),
        "origin",
    );
    let (status, answer) = ticking(clock, custody_post(s, "/internal/v1/credit", &bare)).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (409, Some("refused")),
        "a new mainnet credit without its origin: {answer}"
    );
    assert_head(s, head, "a credit without its origin writes nothing").await;
}

async fn malformed_origins_write_nothing(s: &Server, (holder, token): (&str, i64)) {
    let btc = pilot_btc_identity("10000", PILOT_DEPOSIT, 0x46);
    let usdt = json!({
        "amount": "1000000",
        "k": 0,
        "network": "ethereum",
        "to": "0x9a58d281102771885551eaa6647100d934e3f8d7",
        "token": "0xdac17f958d2ee523a2206206994597c13d831ec7",
        "txid": hex32(0x47),
    });
    let high = "bc1qzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz";
    let head = journal_head(s).await;
    for (what, rail, identity, origin) in [
        (
            "null twice",
            "BTC/bitcoin",
            &btc,
            json!([null, null, PILOT_OWNER]),
        ),
        (
            "null not first",
            "BTC/bitcoin",
            &btc,
            json!([PILOT_OWNER, null]),
        ),
        ("unsorted", "BTC/bitcoin", &btc, json!([high, PILOT_OWNER])),
        (
            "repeated",
            "BTC/bitcoin",
            &btc,
            json!([PILOT_OWNER, PILOT_OWNER]),
        ),
        ("empty", "BTC/bitcoin", &btc, json!([])),
        ("not an array", "BTC/bitcoin", &btc, json!(PILOT_OWNER)),
        ("null", "BTC/bitcoin", &btc, json!(null)),
        ("not an address", "BTC/bitcoin", &btc, json!(["bc1q"])),
        (
            "two entries on Ethereum",
            "USDT/ethereum",
            &usdt,
            json!([
                "0x2dab38adbaa3000ba2e16914e86cb6b30445cb6b",
                "0xdccca9b9bdd7bfe47e827c8354d18752bf7018de"
            ]),
        ),
        ("null on Ethereum", "USDT/ethereum", &usdt, json!([null])),
    ] {
        let body = origin_credit(holder, token, rail, identity, &origin);
        let (status, answer) = custody_post(s, "/internal/v1/credit", &body).await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (400, Some("malformed")),
            "an origin {what}: {answer}"
        );
        assert_head(s, head, what).await;
    }
}

async fn prepared_records_the_current_token(
    s: &Server,
    clock: &Arc<ManualClock>,
    records: &[Record],
    (holder, token): (&str, i64),
) {
    let terms = authorization_terms(records, 29);
    let (status, authorization) = authorized(s, clock, holder, token, &terms).await;
    assert_eq!(status, 200, "{authorization}");
    let second = second_holder_takes_over(s, clock, token).await;
    let mut prepared = record_json(&records[29])["body"].clone();
    assert_eq!(
        prepared.as_object_mut().expect("a body").remove("fence"),
        Some(json!(2)),
        "record 30 is the fixture's preparation"
    );
    let call = fenced_call(SECOND_HOLDER, second, &prepared);
    let (status, answer) = ticking(clock, custody_post(s, "/internal/v1/prepared", &call)).await;
    assert_eq!(status, 200, "{answer}");
    assert_plain_answer(&answer, true, "a preparation after a takeover");
    let written = journal_line(s, i64::try_from(answered_seq(&answer)).expect("seq")).await;
    assert_eq!(
        (written["kind"].as_str(), written["body"].clone()),
        (Some("withdrawal_prepared"), with_fence(&prepared, second)),
        "the preparation's fence is the call's token, not the authorization's {token}"
    );
    let head = journal_head(s).await;
    let (status, again) = ticking(clock, custody_post(s, "/internal/v1/prepared", &call)).await;
    assert_eq!(status, 200, "{again}");
    assert_plain_answer(&again, false, "the preparation again");
    assert_eq!(again["position"], answer["position"], "{again}");
    let stale = fenced_call(holder, token, &prepared);
    let (status, refused) = custody_post(s, "/internal/v1/prepared", &stale).await;
    assert_eq!(
        (status, refused["code"].as_str()),
        (409, Some("lease")),
        "the old holder's preparation: {refused}"
    );
    assert_head(s, head, "a repeat and a stale preparation write nothing").await;
}

async fn a_test_journal_credit_has_no_origin() {
    let s = served_pending_writer().await;
    let (holder, token) = leased_holder(&s).await;
    let identity = json!({
        "amount": "100000",
        "k": 0,
        "network": "bitcoin-regtest",
        "to": "bcrt1qdepositaddressforaccountaaaaaaaaaa",
        "token": null,
        "txid": hex32(0x48),
    });
    let head = journal_head(&s).await;
    for (what, token) in [
        ("with the lease", token),
        ("before the lease", token.checked_add(1).expect("token")),
    ] {
        let body = origin_credit(
            holder,
            token,
            "BTC/bitcoin-regtest",
            &identity,
            &json!(["bcrt1qqypqxpq9qcrsszg2pvxq6rs0zqg3yyc5phstwt"]),
        );
        let (status, answer) = custody_post(&s, "/internal/v1/credit", &body).await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (400, Some("malformed")),
            "a test-journal credit with an origin, {what}: {answer}"
        );
        assert_head(&s, head, what).await;
    }
}

#[tokio::test]
async fn mainnet_credit_records_origin_and_prepared_records_current_fence() {
    let p = parts().await;
    let (writer, records) = pilot_writer(&p, 28).await;
    let (s, clock) = pilot_server(p, writer).await;
    let (holder, token) = leased_holder(&s).await;
    mainnet_credits_record_their_origin(&s, &clock, (holder, token)).await;
    malformed_origins_write_nothing(&s, (holder, token)).await;
    prepared_records_the_current_token(&s, &clock, &records, (holder, token)).await;
    Box::pin(a_test_journal_credit_has_no_origin()).await;
}

fn watched_withdrawal(watch: &Value, id: u64) -> Value {
    watch["withdrawals"]
        .as_array()
        .expect("withdrawals")
        .iter()
        .find(|w| w["id"] == id)
        .cloned()
        .unwrap_or_else(|| panic!("withdrawal {id} in {watch}"))
}

fn authorization_view(
    terms: &Value,
    fence: i64,
    at: Position,
    live: bool,
    (time, time_high): (&Value, &Value),
) -> Value {
    json!({
        "attempt": terms["attempt"],
        "kind": terms["kind"],
        "destination": terms["destination"],
        "amount": terms["amount"],
        "inputs_or_nonce": terms["inputs_or_nonce"],
        "fence": fence,
        "position": position_json(at),
        "live": live,
        "time": time,
        "time_high": time_high,
    })
}

async fn journal_time(s: &Server, at: Position) -> Value {
    journal_line(s, i64::try_from(at.seq()).expect("seq")).await["time"].clone()
}

/// `watch` with the high-water time of withdrawal `id`'s authorizations set to `time_high`.
fn with_time_high(watch: &Value, id: u64, time_high: &Value) -> Value {
    let mut watch = watch.clone();
    for withdrawal in watch["withdrawals"].as_array_mut().expect("withdrawals") {
        if withdrawal["id"] == id {
            for authorization in withdrawal["authorizations"]
                .as_array_mut()
                .expect("authorizations")
            {
                authorization["time_high"] = time_high.clone();
            }
        }
    }
    watch
}

/// Asserts a watch's high-water time is the time of a journal record from `before` through
/// `after`, the heads read just before and just after the watch. A scheduled record may land
/// between the two reads; with none, the two heads are one record and the time must be its time.
async fn assert_high_water_between(
    s: &Server,
    time_high: &Value,
    (before, after): (Position, Position),
    what: &str,
) {
    let times: Vec<Value> = journal_records(&connect(&s.parts.journal_admin).await)
        .await
        .iter()
        .filter(|r| (before.seq()..=after.seq()).contains(&r.position.seq()))
        .map(|r| record_json(r)["time"].clone())
        .collect();
    assert!(
        times.contains(time_high),
        "{what}: the high-water time {time_high} is the time of a record from {} through {}: {times:?}",
        before.seq(),
        after.seq()
    );
}

/// A scheduled record lands after the authorization at a later clock value; the watch then
/// answers the authorization's own time unchanged and a high-water time past it, at a record
/// from the head before the watch through the head after it.
async fn a_scheduled_record_moves_the_high_water_time(
    s: &Server,
    clock: &Arc<ManualClock>,
    at: Position,
    written: &Value,
) {
    let authorized = journal_records(&connect(&s.parts.journal_admin).await)
        .await
        .iter()
        .find(|r| r.position.seq() == at.seq())
        .expect("the authorization's record")
        .time;
    clock.advance(fbx_budget::SAMPLE_EVERY);
    ticking(
        clock,
        until("a scheduled record after the authorization", || async {
            journal_records(&connect(&s.parts.journal_admin).await)
                .await
                .iter()
                .any(|r| r.position.seq() > at.seq() && scheduled(r) && r.time > authorized)
                .then_some((200, Value::Null))
        }),
    )
    .await;
    archived_to_the_head(s, clock).await;
    let head = journal_head(s).await;
    let usdt = watched(s, "USDT/ethereum").await;
    let after = journal_head(s).await;
    let moved = &watched_withdrawal(&usdt, 37)["authorizations"][0];
    assert_eq!(
        moved["time"], written["time"],
        "a later record leaves the authorization's time at its record's: {usdt}"
    );
    assert_ne!(
        moved["time_high"], moved["time"],
        "a scheduled record at a later clock value moves the high-water time past the authorization's: {usdt}"
    );
    assert_high_water_between(
        s,
        &moved["time_high"],
        (head, after),
        "an unprepared send's high-water time after a scheduled record",
    )
    .await;
}

async fn watched(s: &Server, rail: &str) -> Value {
    let (status, watch) = custody_get(s, &format!("/internal/v1/watch?rail={rail}")).await;
    assert_eq!(status, 200, "{rail}: {watch}");
    watch
}

async fn watch_shows_both_authorizations(
    s: &Server,
    records: &[Record],
    (usdt_terms, fence, at): (&Value, i64, Position),
) -> (Value, Value) {
    let btc = watched(s, "BTC/bitcoin").await;
    let completed = watched_withdrawal(&btc, 27);
    assert_eq!(completed["state"], "completed", "{completed}");
    assert_eq!(
        completed["authorizations"],
        json!([authorization_view(
            &authorization_terms(records, 29),
            2,
            records[28].position,
            false,
            (
                &record_json(&records[28])["time"],
                &record_json(&records[29])["time"]
            )
        )]),
        "a prepared and completed attempt's authorization: {completed}"
    );
    let head = journal_head(s).await;
    let usdt = watched(s, "USDT/ethereum").await;
    let after = journal_head(s).await;
    let time = journal_time(s, at).await;
    let unprepared = watched_withdrawal(&usdt, 37);
    assert_eq!(
        (&unprepared["state"], &unprepared["attempts"]),
        (&json!("requested"), &json!([])),
        "{unprepared}"
    );
    let time_high = unprepared["authorizations"][0]["time_high"].clone();
    assert_high_water_between(
        s,
        &time_high,
        (head, after),
        "an authorization never prepared",
    )
    .await;
    assert_eq!(
        unprepared["authorizations"],
        json!([authorization_view(
            usdt_terms,
            fence,
            at,
            true,
            (&time, &time_high)
        )]),
        "an authorization never prepared: {unprepared}"
    );
    (btc, usdt)
}

#[tokio::test]
async fn watch_includes_unprepared_authorizations_and_survives_restore() {
    let p = parts().await;
    let (writer, records) = pilot_writer(&p, 38).await;
    let (s, clock) = pilot_server(p, writer).await;
    let (_, first) = leased_holder(&s).await;
    let second = second_holder_takes_over(&s, &clock, first).await;
    let terms = authorization_terms(&records, 39);
    let (status, answer) = authorized(&s, &clock, SECOND_HOLDER, second, &terms).await;
    assert_eq!(status, 200, "{answer}");
    assert_authorized(
        &answer,
        true,
        second,
        "an authorization of a USDT withdrawal",
    );
    let at = answered_position(&answer);
    let (btc, usdt) = watch_shows_both_authorizations(&s, &records, (&terms, second, at)).await;
    let now = clock.now_utc();
    let parts = stop_serving(s).await;
    let writer = pilot_writer_after_serving(&parts, now).await;
    let writer = Box::pin(pilot_snapshot_restore(&parts, writer, now)).await;
    let (s, clock) = pilot_server_at(parts, writer, now).await;
    let head = journal_head(&s).await;
    let restored = (
        watched(&s, "BTC/bitcoin").await,
        watched(&s, "USDT/ethereum").await,
    );
    let after = journal_head(&s).await;
    let time_high = watched_withdrawal(&restored.1, 37)["authorizations"][0]["time_high"].clone();
    assert_high_water_between(
        &s,
        &time_high,
        (head, after),
        "the unprepared authorization after a snapshot restore",
    )
    .await;
    assert_eq!(
        restored,
        (btc, with_time_high(&usdt, 37, &time_high)),
        "watch answers the same after a snapshot restore, the unprepared authorization's high-water time at the restored journal's newest record"
    );
    assert_eq!(lease_for(&s, SECOND_HOLDER).await, second);
    authorization_repeat_answers(
        &s,
        &clock,
        (SECOND_HOLDER, second),
        &terms,
        (at, second),
        "after a restore the repeat answers its record and fence",
    )
    .await;
}

#[tokio::test]
async fn watch_authorizations_carry_their_time() {
    let p = parts().await;
    let (writer, records) = pilot_writer(&p, 38).await;
    let (s, clock) = pilot_server(p, writer).await;
    let (_, first) = leased_holder(&s).await;
    let second = second_holder_takes_over(&s, &clock, first).await;
    let terms = authorization_terms(&records, 39);
    let (status, answer) = authorized(&s, &clock, SECOND_HOLDER, second, &terms).await;
    assert_eq!(status, 200, "{answer}");
    let at = answered_position(&answer);
    let written = journal_line(&s, i64::try_from(at.seq()).expect("seq")).await;
    assert_eq!(
        written["kind"], "attempt_authorized",
        "the answered record: {written}"
    );
    let head = journal_head(&s).await;
    let usdt = watched(&s, "USDT/ethereum").await;
    let after = journal_head(&s).await;
    assert_head(&s, head, "a watch writes nothing").await;
    let unprepared = &watched_withdrawal(&usdt, 37)["authorizations"][0];
    assert_eq!(
        unprepared["time"], written["time"],
        "the authorization's time is its attempt_authorized record's time: {usdt}"
    );
    assert_high_water_between(
        &s,
        &unprepared["time_high"],
        (head, after),
        "an unprepared send's high-water time is the journal's newest record time",
    )
    .await;
    a_scheduled_record_moves_the_high_water_time(&s, &clock, at, &written).await;
    let btc = watched(&s, "BTC/bitcoin").await;
    let prepared = &watched_withdrawal(&btc, 27)["authorizations"][0];
    assert_eq!(
        (&prepared["time"], &prepared["time_high"]),
        (
            &record_json(&records[28])["time"],
            &record_json(&records[29])["time"]
        ),
        "a prepared send's times are its authorization's and its preparation's: {btc}"
    );
}

const W27_SENT_AT: usize = 32;
const W27_ID: u64 = 27;
const STRANGER_SPEND: [u8; 32] = [0x99; 32];

/// Withdrawal 27's live send, killed by `spender`: a proof no journaled attempt of the writer
/// relates to.
fn w27_failure_proof(spender: [u8; 32]) -> Vec<ProofAttempt> {
    vec![ProofAttempt {
        attempt: 1,
        spenders: vec![Spender {
            block: Block {
                hash: [0x88; 32],
                height: 870_008,
            },
            txid: spender,
        }],
    }]
}

/// Both operators' `attempt_resolved` of withdrawal 27's attempt 1, signed for the fixture's
/// launch.
fn w27_resolution_event(
    launch: RecordHash,
    generation: Generation,
    outcome: &str,
    occurrence: u64,
    nonce: &str,
) -> CustodyEvent {
    let kind = |operators: Vec<PilotSignature>| PilotKind::AttemptResolved {
        attempt: 1,
        block: PilotBlock {
            hash: "ab".repeat(32),
            height: 870_009,
        },
        evidence: "both operators read the chain".to_owned(),
        id: W27_ID,
        nonce: nonce.to_owned(),
        occurrence,
        operators,
        outcome: outcome.to_owned(),
    };
    let message = CustodyEvent::Pilot(Box::new(PilotEvent::Kind(kind(Vec::new()))))
        .mainnet_signed_message(launch, generation)
        .expect("a signed mainnet kind");
    let mut signatures: Vec<PilotSignature> = [0, 1]
        .map(|n| {
            let key = pilot_operator(n);
            PilotSignature {
                operator: OperatorKey::from_bytes(key.verifying_key().to_bytes()).to_string(),
                signature: hex(&key.sign(&message).to_bytes()),
            }
        })
        .into_iter()
        .collect();
    signatures.sort_by(|a, b| a.operator.cmp(&b.operator));
    CustodyEvent::Pilot(Box::new(PilotEvent::Kind(kind(signatures))))
}

/// A pilot-rules journal replayed to withdrawal 27's send, then a contradictory failure, then,
/// when given, both operators' resolution. Replays it through a fresh writer, serves the custody
/// listener and gives the watch answer and the resolution record's position.
async fn watch_with_resolution(
    p: Parts,
    resolution: Option<(&str, u64, &str)>,
) -> (Value, Option<Position>) {
    let (mut writer, records) = pilot_writer(&p, W27_SENT_AT).await;
    let now = UtcMicros::new(PILOT_NOW);
    writer
        .failed(W27_ID, w27_failure_proof(STRANGER_SPEND), 0, now)
        .await
        .expect("the contradictory failure is journaled");
    let position = match resolution {
        Some((outcome, occurrence, nonce)) => {
            let launch = writer.launch_hash().await.expect("the launch hash");
            let event = w27_resolution_event(
                launch,
                records[0].position.generation(),
                outcome,
                occurrence,
                nonce,
            );
            Some(
                writer
                    .pilot_inventory(event, now)
                    .await
                    .expect("both operators' resolution is journaled"),
            )
        }
        None => None,
    };
    writer.release().await.expect("a clean stop");
    let writer = pilot_writer_after_serving(&p, now).await;
    let (s, _clock) = pilot_server(p, writer).await;
    (watched(&s, "BTC/bitcoin").await, position)
}

fn resolution_position(position: Position) -> Value {
    json!({
        "generation": format!("{:032x}", position.generation().get()),
        "seq": position.seq(),
    })
}

/// Withdrawal 27's cancel, spending its send's coin and paying the BTC house.
const W27_CANCEL_TX: &str = "02000000000101d38a066f8ff5b1062cbc06ab83e3587ff6bf9597cf84a521ca6bad8978f66a270000000000fdffffff01606d000000000000160014f024c7626fee4b5883ed675d6ddfbd5a58b41b30024730440220333a7ab6cfffd4271ec066fabdd8a7c84845db37cc165f6d9e6ceb51bfb3706c02203a97cc10983de926b7630c21b84faf76ffa011ad9317c3ef197762dfc0e69dd601210295736ee7021548ebf327f90115500e4b7c58919daf4de779213ee60bf3bdaebd00000000";
const W27_CANCEL_TXID: &str = "d6c0254988b9868a66516e9ed77b189d7dc7e3c39036b0c6c5e82d3d3bcd7770";

/// Plan 1zzc, where the reversed `watch_exposes_a_not_paid_two_key_resolution_that_older_clients_
/// parse` moves: an ambiguous withdrawal's hold returns by our own cancel, authorized and prepared
/// from `ambiguous`, and a failure naming it; the watch shows the withdrawal failed with both
/// failures, the ambiguous one ended, in the form older clients parse.
#[tokio::test]
async fn a_watch_after_the_cancel_ends_an_ambiguous_withdrawal_is_one_older_clients_parse() {
    let p = parts().await;
    let (mut writer, _) = pilot_writer(&p, W27_SENT_AT).await;
    let now = UtcMicros::new(PILOT_NOW);
    writer
        .failed(W27_ID, w27_failure_proof(STRANGER_SPEND), 0, now)
        .await
        .expect("the contradictory failure is journaled");
    writer
        .authorize(
            PilotKind::AttemptAuthorized {
                amount: "0".to_owned(),
                attempt: 2,
                destination: "bc1q7qjvwcn0ae943qldvawkmhaatfvtgxes7mym2g".to_owned(),
                fence: 2,
                id: W27_ID,
                inputs_or_nonce: fbx_journal::InputsOrNonce::Outpoints(vec![
                    fbx_journal::Outpoint {
                        txid: "276af67889ad6bca21a584cf9795bff67f58e383ab06bc2c06b1f58f6f068ad3"
                            .to_owned(),
                        vout: 0,
                    },
                ]),
                kind: "cancel".to_owned(),
            },
            now,
        )
        .await
        .expect("the cancel of an ambiguous withdrawal is authorized");
    writer
        .prepared(
            CustodyEvent::Pilot(Box::new(PilotEvent::Prepared {
                base: Box::new(CustodyEvent::WithdrawalPrepared {
                    id: W27_ID,
                    attempt: 2,
                    kind: AttemptKind::Cancel,
                    change: None,
                    expiry: None,
                    network_fee: 2_000,
                    tx: unhex::<191>(W27_CANCEL_TX).to_vec(),
                    txid: unhex::<32>(W27_CANCEL_TXID),
                }),
                fence: 2,
            })),
            now,
        )
        .await
        .expect("the cancel's signed bytes");
    writer
        .failed(
            W27_ID,
            w27_failure_proof(unhex::<32>(W27_CANCEL_TXID)),
            2_000,
            now,
        )
        .await
        .expect("the failure naming our own final cancel relates");
    writer.release().await.expect("a clean stop");
    let writer = pilot_writer_after_serving(&p, now).await;
    let (s, _clock) = pilot_server(p, writer).await;
    let watch = watched(&s, "BTC/bitcoin").await;
    let w27 = watched_withdrawal(&watch, W27_ID);
    assert_eq!(w27["state"], "failed", "{w27}");
    let old: OldWatch = serde_json::from_value(watch.clone()).expect("an older client parses it");
    let parsed = old
        .withdrawals
        .iter()
        .find(|w| w.id == W27_ID)
        .expect("withdrawal 27");
    assert_eq!(parsed.state, "failed");
    assert_eq!(parsed.attempts.len(), 2, "the send and the cancel");
    assert_eq!(
        parsed.failures.len(),
        2,
        "the ambiguous failure and the one that relates"
    );
}

/// A custody client's view of a withdrawal before `resolutions` existed.
#[derive(Debug, serde::Deserialize)]
struct OldWatched {
    id: u64,
    state: String,
    attempts: Vec<Value>,
    outcomes: Vec<Value>,
    failures: Vec<Value>,
}

#[derive(Debug, serde::Deserialize)]
struct OldWatch {
    dispositions: Vec<Value>,
    withdrawals: Vec<OldWatched>,
}

/// Plan 1zzc section 6 (the reversal of `watch_exposes_a_not_paid_two_key_resolution_that_older_
/// clients_parse`): both operators' `not_paid` of an ambiguous withdrawal is refused on the
/// operator route with 409 and its reason, writes nothing, and the watch still shows the
/// withdrawal `ambiguous` with no resolution, in the form older clients parse.
#[tokio::test]
async fn an_operator_route_refuses_a_not_paid_of_an_ambiguous_withdrawal_and_the_watch_stays_ambiguous()
 {
    let p = parts().await;
    let (mut writer, _) = pilot_writer(&p, W27_SENT_AT).await;
    writer
        .failed(
            W27_ID,
            w27_failure_proof(STRANGER_SPEND),
            0,
            UtcMicros::new(PILOT_NOW),
        )
        .await
        .expect("the contradictory failure is journaled");
    let (s, clock) = pilot_server(p, writer).await;
    let (_, identity) = ticking(&clock, operator_identity(&s)).await;
    let pin = fbx_operator::Pin::parse(&identity.to_string()).expect("a pin");
    let resolution = tool_record(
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
        0x5301,
        &[0, 1],
    );
    let head = journal_head(&s).await;
    let (status, answer) = ticking(
        &clock,
        post_json(
            fbx_api::internal::operator_api(s.app.service_handle()),
            "/operator/v1/pilot/attempt_resolved",
            resolution.body,
        ),
    )
    .await;
    assert_eq!(status, 409, "{answer}");
    assert_eq!(
        answer,
        json!({
            "code": "refused",
            "reason": "an ambiguous withdrawal is refunded only by a failure that relates: cancel its live attempts",
        })
    );
    assert_head(&s, head, "a refused not_paid writes nothing").await;
    let watch = watched(&s, "BTC/bitcoin").await;
    let w27 = watched_withdrawal(&watch, W27_ID);
    assert_eq!(w27["state"], "ambiguous", "{w27}");
    assert_eq!(w27.get("resolutions"), None, "{w27}");
    let old: OldWatch = serde_json::from_value(watch.clone()).expect("an older client parses it");
    let parsed = old
        .withdrawals
        .iter()
        .find(|w| w.id == W27_ID)
        .expect("withdrawal 27");
    assert_eq!(parsed.state, "ambiguous");
    assert_eq!(
        parsed.attempts.len(),
        w27["attempts"].as_array().expect("attempts").len()
    );
    assert_eq!(
        parsed.outcomes.len(),
        w27["outcomes"].as_array().expect("outcomes").len()
    );
    assert_eq!(
        parsed.failures.len(),
        w27["failures"].as_array().expect("failures").len()
    );
    assert_eq!(
        old.dispositions.len(),
        watch["dispositions"]
            .as_array()
            .expect("dispositions")
            .len()
    );
}

/// A coin of the house beside withdrawal 27's, which only its bump spends.
const W27_OTHER_COIN: &str = "5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a";

/// Withdrawal 27's own coin, which its send spends.
const W27_COIN: &str = "276af67889ad6bca21a584cf9795bff67f58e383ab06bc2c06b1f58f6f068ad3";

/// The house wallet's witness shape (plan 1zs section 2.5), consensus-encoded: a strict-DER
/// low-S `SIGHASH_ALL` signature and a 33-byte compressed key, as the fbx-server writer tests carry
/// it. It does not verify; the exchange checks only the shape (issue #503).
const W27_HOUSE_WITNESS: &str = "024730440220333a7ab6cfffd4271ec066fabdd8a7c84845db37cc165f6d9e6ceb51bfb3706c02203a97cc10983de926b7630c21b84faf76ffa011ad9317c3ef197762dfc0e69dd601210295736ee7021548ebf327f90115500e4b7c58919daf4de779213ee60bf3bdaebd";

/// Withdrawal 27's bump, as custody signs it, in the house wallet's shape (issue #503): it spends
/// both coins and pays the owner wallet 20,000 sat with 8,000 sat of change to the house, with a
/// block-height lock time of 0. Its bytes and txid.
fn w27_bump_tx() -> (Vec<u8>, [u8; 32]) {
    let witness =
        bitcoin::consensus::encode::deserialize_hex::<bitcoin::Witness>(W27_HOUSE_WITNESS)
            .expect("a witness");
    let tx = bitcoin::Transaction {
        version: bitcoin::transaction::Version::TWO,
        lock_time: bitcoin::absolute::LockTime::ZERO,
        input: [W27_COIN, W27_OTHER_COIN]
            .iter()
            .map(|txid| bitcoin::TxIn {
                previous_output: bitcoin::OutPoint {
                    txid: txid.parse().expect("a txid"),
                    vout: 0,
                },
                script_sig: bitcoin::ScriptBuf::new(),
                sequence: bitcoin::Sequence::ENABLE_RBF_NO_LOCKTIME,
                witness: witness.clone(),
            })
            .collect(),
        output: [(PILOT_OWNER, 20_000), (PILOT_BTC_HOUSE, 8_000)]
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
    let txid: [u8; 32] = unhex(&tx.compute_txid().to_string());
    (bitcoin::consensus::encode::serialize(&tx), txid)
}

/// A pilot-rules journal replayed to withdrawal 27's send, then a bump of it on a wider outpoint
/// set authorized and never prepared, then a failure naming both, spent by a stranger, which
/// makes it ambiguous.
async fn w27_ambiguous_with_unprepared_bump(p: &Parts) -> Writer {
    let (mut writer, _) = pilot_writer(p, W27_SENT_AT).await;
    let now = UtcMicros::new(PILOT_NOW);
    writer
        .authorize(
            PilotKind::AttemptAuthorized {
                amount: "20000".to_owned(),
                attempt: 2,
                destination: PILOT_OWNER.to_owned(),
                fence: 2,
                id: W27_ID,
                inputs_or_nonce: fbx_journal::InputsOrNonce::Outpoints(
                    [W27_COIN, W27_OTHER_COIN]
                        .iter()
                        .map(|coin| fbx_journal::Outpoint {
                            txid: (*coin).to_owned(),
                            vout: 0,
                        })
                        .collect(),
                ),
                kind: "bump".to_owned(),
            },
            now,
        )
        .await
        .expect("a bump of the send on a wider outpoint set");
    let stranger = |attempt| ProofAttempt {
        attempt,
        spenders: vec![Spender {
            block: Block {
                hash: [0x88; 32],
                height: 870_008,
            },
            txid: STRANGER_SPEND,
        }],
    };
    writer
        .failed(W27_ID, vec![stranger(1), stranger(2)], 0, now)
        .await
        .expect("the contradictory failure is journaled");
    writer
}

/// The fields of a `recovered` call of withdrawal 27's bump, final at height 870,013, with no
/// gas.
fn w27_recovered(holder: &str, token: i64) -> Value {
    let (tx, txid) = w27_bump_tx();
    fenced_call(
        holder,
        token,
        &json!({
            "id": W27_ID, "attempt": 2, "kind": "bump", "tx": hex(&tx), "txid": hex(&txid),
            "network_fee": "2000", "change": 1, "expiry": null,
            "landing": {"txid": hex(&txid), "block": {"hash": "33".repeat(32), "height": 870_013}, "network_fee": "2000"},
            "gas": null,
        }),
    )
}

/// Sends `body` to `path` on the custody listener after renewing its holder's lease, which a
/// ticking clock may otherwise outrun.
async fn renewed_post(
    s: &Server,
    clock: &Arc<ManualClock>,
    path: &str,
    body: &Value,
) -> (u16, Value) {
    lease_for(s, body["holder"].as_str().expect("a holder")).await;
    ticking(clock, custody_post(s, path, body)).await
}

/// The BTC house's ledger account.
const BTC_HOUSE_ACCOUNT: &str = "ff010000000000000000000000425443";

/// The BTC house's newest journaled `available`; a house no balance record names yet holds 0.
async fn btc_house_available(s: &Server) -> i128 {
    let row = connect(&s.parts.journal_admin)
        .await
        .query_opt(
            "SELECT line FROM journal WHERE kind = 'balance' AND line LIKE $1 ORDER BY seq DESC LIMIT 1",
            &[&format!("%\"account\":\"{BTC_HOUSE_ACCOUNT}\"%\"asset\":\"BTC\"%")],
        )
        .await
        .expect("the BTC house's balances");
    row.map_or(0, |row| {
        let line: Value = serde_json::from_str(row.get(0)).expect("json");
        line["body"]["available"]
            .as_str()
            .expect("available")
            .parse()
            .expect("a number")
    })
}

fn as_written(record: &Record) -> Value {
    let line = record_json(record);
    json!({"kind": line["kind"], "account": line["account"], "body": line["body"]})
}

/// Plan 1zzc section 15, E6 (issue #489, the Bitcoin sequence): withdrawal 27's send is
/// prepared, a bump of it is authorized and signed but never prepared, a stranger's failure makes
/// it ambiguous, and the bump's signature is mined and final. Form (a) through `recovered`
/// journals what `Writer::recovery_prepared` journals and books the payment once, the hold
/// leaving once; gas, and form (b), are refused on Bitcoin; a repeat answers its record, after a
/// replay too.
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "the route's journey, the writer's own on another journal, then a replay"
)]
async fn a_recovered_bitcoin_bump_journals_what_the_writer_journals_and_takes_no_gas() {
    let p = parts().await;
    let writer = w27_ambiguous_with_unprepared_bump(&p).await;
    let (s, clock) = pilot_server(p, writer).await;
    let (_, first) = leased_holder(&s).await;
    let token = second_holder_takes_over(&s, &clock, first).await;
    let body = w27_recovered(SECOND_HOLDER, token);
    let refused_with = |answer: &Value, reason: &str| {
        answer["code"] == json!("refused")
            && answer["reason"]
                .as_str()
                .is_some_and(|r| r.contains(reason))
    };
    let head = journal_head(&s).await;
    let mut with_gas = body.clone();
    with_gas["gas"] = json!({"effective_price": "1", "used": "21000"});
    let (status, answer) = renewed_post(&s, &clock, "/internal/v1/recovered", &with_gas).await;
    assert!(
        status == 409 && refused_with(&answer, "receipt gas only on an Ethereum rail"),
        "gas on Bitcoin: {answer}"
    );
    let mut executed = body.clone();
    executed["gas"] = json!({"effective_price": "1", "used": "21000"});
    executed["landing"]
        .as_object_mut()
        .expect("a landing")
        .remove("network_fee");
    let (status, answer) =
        renewed_post(&s, &clock, "/internal/v1/recovered_executed", &executed).await;
    assert!(
        status == 409 && refused_with(&answer, "only on an Ethereum rail"),
        "a failed execution on Bitcoin: {answer}"
    );
    assert_head(&s, head, "the refusals write nothing").await;
    let btc_house_before = btc_house_available(&s).await;
    let (status, answer) = renewed_post(&s, &clock, "/internal/v1/recovered", &body).await;
    assert_eq!(
        (status, answer["first"].as_bool()),
        (200, Some(true)),
        "{answer}"
    );
    let at = answered_position(&answer);
    let requested = requested_after(&s, head).await;
    let written: Vec<Value> = requested.iter().map(as_written).collect();
    assert_eq!(
        written
            .iter()
            .map(|r| r["kind"].clone())
            .collect::<Vec<_>>(),
        [
            "withdrawal_prepared",
            "withdrawal_completed",
            "balance",
            "balance"
        ],
        "the preparation, its final completion, the account's and the house's balances"
    );
    assert_eq!(
        (
            &written[2]["account"],
            &written[2]["body"]["asset"],
            &written[2]["body"]["available"],
            &written[2]["body"]["held"]
        ),
        (
            &json!(format!("{:032x}", PILOT_A001.get())),
            &json!("BTC"),
            &json!("10000"),
            &json!("0")
        ),
        "the hold of 20,000 sat leaves as paid, once, and the available 10,000 stays: {}",
        written[2]
    );
    assert_eq!(
        (&written[3]["account"], &written[3]["body"]["available"]),
        (
            &json!(BTC_HOUSE_ACCOUNT),
            &json!((btc_house_before - 2_000).to_string())
        ),
        "the BTC house pays the bump's 2,000 sat fee, once: {}",
        written[3]
    );
    assert_eq!(
        Some(at),
        requested.first().map(|r| r.position),
        "the answer names the preparation"
    );
    assert_eq!(
        answer["occurrence"], written[1]["body"]["occurrence"],
        "the answer names the live completion: {answer}"
    );
    let direct = parts().await;
    let mut writer = w27_ambiguous_with_unprepared_bump(&direct).await;
    let before = writer.head();
    let (tx, txid) = w27_bump_tx();
    writer
        .recovery_prepared(
            CustodyEvent::Pilot(Box::new(PilotEvent::Prepared {
                base: Box::new(CustodyEvent::WithdrawalPrepared {
                    id: W27_ID,
                    attempt: 2,
                    kind: AttemptKind::Bump,
                    change: Some(1),
                    expiry: None,
                    network_fee: 2_000,
                    tx,
                    txid,
                }),
                fence: u64::try_from(token).expect("a fence"),
            })),
            Landing {
                attempt: 2,
                txid,
                block: Block {
                    hash: [0x33; 32],
                    height: 870_013,
                },
                network_fee: 2_000,
            },
            UtcMicros::new(PILOT_NOW),
        )
        .await
        .expect("the writer's own recovery");
    let own: Vec<Value> = writer
        .records()
        .await
        .expect("records")
        .iter()
        .filter(|r| r.position.seq() > before.seq() && !scheduled(r))
        .map(as_written)
        .collect();
    assert_eq!(
        written, own,
        "the route journals what the writer's own function journals"
    );
    let watch = watched(&s, "BTC/bitcoin").await;
    assert_eq!(
        watched_withdrawal(&watch, W27_ID)["state"],
        "completed",
        "{watch}"
    );
    let head = journal_head(&s).await;
    let (status, again) = renewed_post(&s, &clock, "/internal/v1/recovered", &body).await;
    assert_eq!(
        (status, again["first"].as_bool(), answered_position(&again)),
        (200, Some(false), at),
        "a repeat answers the preparation: {again}"
    );
    assert_head(&s, head, "a repeat writes nothing").await;
    let now = clock.now_utc();
    let parts = stop_serving(s).await;
    let writer = pilot_writer_after_serving(&parts, now).await;
    let (s, clock) = pilot_server_at(parts, writer, now).await;
    assert_eq!(
        watched(&s, "BTC/bitcoin").await,
        watch,
        "a replay gives the same watch"
    );
    let token = lease_for(&s, SECOND_HOLDER).await;
    let head = journal_head(&s).await;
    let (status, again) = renewed_post(
        &s,
        &clock,
        "/internal/v1/recovered",
        &w27_recovered(SECOND_HOLDER, token),
    )
    .await;
    assert_eq!(
        (status, again["first"].as_bool(), answered_position(&again)),
        (200, Some(false), at),
        "after a replay the repeat answers the preparation: {again}"
    );
    assert_head(&s, head, "a repeat after a replay writes nothing").await;
    let now = clock.now_utc();
    let parts = stop_serving(s).await;
    let writer = pilot_writer_after_serving(&parts, now).await;
    let writer = Box::pin(pilot_snapshot_restore(&parts, writer, now)).await;
    let (s, clock) = pilot_server_at(parts, writer, now).await;
    assert_eq!(
        watched(&s, "BTC/bitcoin").await,
        watch,
        "a snapshot restore gives the same watch, the completion's null receipt gas included"
    );
    let token = lease_for(&s, SECOND_HOLDER).await;
    let head = journal_head(&s).await;
    let (status, again) = renewed_post(
        &s,
        &clock,
        "/internal/v1/recovered",
        &w27_recovered(SECOND_HOLDER, token),
    )
    .await;
    assert_eq!(
        (status, again["first"].as_bool(), answered_position(&again)),
        (200, Some(false), at),
        "after a restore the repeat answers the preparation: {again}"
    );
    assert_head(&s, head, "a repeat after a restore writes nothing").await;
}

#[tokio::test]
async fn watch_exposes_a_paid_two_key_resolution() {
    let p = parts().await;
    let (watch, position) = watch_with_resolution(p, Some(("paid", 1, &"3".repeat(32)))).await;
    let position = position.expect("the resolution's journal position");
    let w27 = watched_withdrawal(&watch, W27_ID);
    assert_eq!(w27["state"], "completed", "{w27}");
    assert_eq!(
        w27["resolutions"],
        json!([{
            "attempt": 1,
            "occurrence": 1,
            "decision": "paid",
            "position": resolution_position(position),
            "two_key": true,
            "live": true,
        }]),
        "{w27}"
    );
    assert_eq!(
        w27["outcomes"].as_array().map(Vec::len),
        Some(1),
        "the paid resolution books one completion: {w27}"
    );
}

#[tokio::test]
async fn watch_has_no_resolution_until_both_operators_decide() {
    let p = parts().await;
    let (watch, position) = watch_with_resolution(p, None).await;
    assert!(position.is_none());
    let w27 = watched_withdrawal(&watch, W27_ID);
    assert_eq!(w27["state"], "ambiguous", "{w27}");
    assert_eq!(w27.get("resolutions"), None, "{w27}");
    let mut keys: Vec<&str> = w27
        .as_object()
        .expect("a withdrawal")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "attempts",
            "authorizations",
            "failures",
            "id",
            "outcomes",
            "state"
        ],
        "an unresolved withdrawal keeps the old field set: {w27}"
    );
}

/// Whether a record is an operator's `attempt_resolved`, in record format 2's form or plan
/// 1zr's (the mainnet vectors' Ethereum resolution carries its gas).
fn is_resolution(record: &Record) -> bool {
    match &record.body {
        Body::Custody(CustodyEvent::Pilot(event)) => match &**event {
            PilotEvent::Kind(PilotKind::AttemptResolved { .. }) => true,
            PilotEvent::Zr(zr) => zr.kind() == "attempt_resolved",
            _ => false,
        },
        _ => false,
    }
}

#[tokio::test]
async fn watch_answer_for_a_journal_without_resolutions_is_byte_for_byte_unchanged() {
    let p = parts().await;
    let records = pilot_records();
    let cut = records
        .iter()
        .position(is_resolution)
        .expect("the mainnet fixture resolves an attempt");
    let (writer, _) = pilot_writer(&p, cut).await;
    let (s, _clock) = pilot_server(p, writer).await;
    for (rail, expected) in [
        (
            "BTC/bitcoin",
            include_str!("fixtures/watch_without_resolutions_btc.json"),
        ),
        (
            "USDT/ethereum",
            include_str!("fixtures/watch_without_resolutions_usdt.json"),
        ),
    ] {
        let (status, body) = custody_get_body(&s, &format!("/internal/v1/watch?rail={rail}")).await;
        assert_eq!(status, 200, "{rail}: {body}");
        assert_eq!(
            body,
            expected.trim_end_matches('\n'),
            "a journal without resolutions keeps its pre-change answer, {rail}"
        );
    }
}

async fn start_with_backup(p: &Parts, writer: Writer, backup: BackupSource) -> Result<App, String> {
    let generation = writer.head().generation().get();
    App::start(
        writer,
        Arc::new(ManualClock::new(UtcMicros::new(PILOT_NOW), HEALTHY)),
        Arc::new(FixedFeed::new(None)),
        ServiceConfig {
            seal_interval: fbx_budget::MAX_SEAL_INTERVAL,
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
        Startup {
            keys: fenced_keys(p, generation).await,
            journal: connect(&p.api_journal_url).await,
            config: config(),
            backup,
        },
    )
    .await
}

async fn journal_tail(p: &Parts) -> i64 {
    connect(&p.journal_admin)
        .await
        .query_one("SELECT max(seq) FROM journal", &[])
        .await
        .expect("the journal's last seq")
        .get(0)
}

#[tokio::test]
async fn mainnet_refuses_primary_backup_position_at_start() {
    let p = parts().await;
    let (writer, _) = pilot_writer(&p, 28).await;
    assert!(
        writer.mainnet(),
        "the fixture is spec 1c section 7's mainnet journal"
    );
    let head = i64::try_from(writer.head().seq()).expect("a seq");
    let Err(refused) = Box::pin(start_with_backup(&p, writer, BackupSource::Primary)).await else {
        panic!("a mainnet journal started under backup_position primary");
    };
    assert!(
        refused.contains("FBX_BACKUP_POSITION") && refused.contains("mainnet"),
        "the refusal names the setting and the journal: {refused}"
    );
    assert_eq!(
        journal_tail(&p).await,
        head,
        "a refused start writes nothing"
    );
    release_the_writer_lease(&p).await;
    let writer = pilot_writer_after_serving(&p, UtcMicros::new(PILOT_NOW)).await;
    let Err(refused) = Box::pin(start_with_backup(&p, writer, BackupSource::None)).await else {
        panic!("a mainnet journal started with no backup position source");
    };
    assert!(
        refused.contains("FBX_BACKUP_POSITION") && refused.contains("mainnet"),
        "only verifier starts a mainnet journal: {refused}"
    );
    release_the_writer_lease(&p).await;
    let writer = pilot_writer_after_serving(&p, UtcMicros::new(PILOT_NOW)).await;
    let started = Box::pin(start_with_backup(
        &p,
        writer,
        BackupSource::Verifier("backup".to_owned()),
    ))
    .await;
    assert!(
        started.is_ok(),
        "the same journal starts under verifier: {:?}",
        started.err()
    );
    let test = parts().await;
    let writer = custody_address_writer(&test).await;
    assert!(!writer.mainnet(), "the control is a test journal");
    let started = Box::pin(start_with_backup(&test, writer, BackupSource::Primary)).await;
    assert!(
        started.is_ok(),
        "a test journal starts under primary: {:?}",
        started.err()
    );
}

const MATRIX_RAIL: &str = "BTC/bitcoin-regtest";
const MATRIX_OWNER: &str = "bcrt1qdepositaddressforaccountaaaaaaaaaa";
const MATRIX_BOUND: &str = "bcrt1qdepositaddressforaccountbbbbbbbbbb";
const MATRIX_UNASSIGNED: &str = "bcrt1qunassignedaddressfornobodyaaaaaaaa";
const MATRIX_TO: &str = "bcrt1qqypqxpq9qcrsszg2pvxq6rs0zqg3yyc5phstwt";
const MATRIX_HOLDER: &str = "00000000000000000000000000000001";

struct MatrixIds {
    w1: u64,
    w2: u64,
    w3: u64,
    generation: String,
}

/// Three withdrawals of account A: the first requested, the second with two attempts sent and
/// the first completed, the third with an attempt sent.
async fn matrix_withdrawals(writer: &mut Writer) -> (u64, u64, u64) {
    let mut ids = Vec::new();
    for client in 1..=3 {
        ids.push(
            writer
                .request_withdrawal(
                    A,
                    MATRIX_RAIL,
                    MATRIX_TO.to_owned(),
                    100_000,
                    client,
                    now_micros(),
                )
                .await
                .expect("a withdrawal")
                .seq(),
        );
    }
    for (id, attempt, kind, txid) in [
        (ids[1], 1, AttemptKind::Send, 6),
        (ids[1], 2, AttemptKind::Bump, 7),
        (ids[2], 1, AttemptKind::Send, 9),
    ] {
        writer
            .prepared(
                CustodyEvent::WithdrawalPrepared {
                    id,
                    attempt,
                    kind,
                    change: Some(1),
                    expiry: None,
                    network_fee: 1_410,
                    tx: vec![txid],
                    txid: [txid; 32],
                },
                now_micros(),
            )
            .await
            .expect("prepared");
        writer
            .sent(id, attempt, [txid; 32], now_micros())
            .await
            .expect("sent");
    }
    writer
        .completed(
            ids[1],
            Landing {
                attempt: 1,
                txid: [6; 32],
                block: Block {
                    hash: [7; 32],
                    height: 300,
                },
                network_fee: 1_410,
            },
            now_micros(),
        )
        .await
        .expect("completed");
    (ids[0], ids[1], ids[2])
}

/// A test journal where each journaled call of the list can be taken once, in the list's order:
/// an address asked for, a funded account with three withdrawals (one requested, one with two
/// attempts sent and the first completed, one with an attempt sent) and a suspense entry. Its
/// custody lease is `custody_lease`: the test's short lease where a takeover and an expiry must
/// fit before the writer's next clock sample, the server's own where answers wait on the archive.
async fn matrix_test_journal(custody_lease: Duration) -> (Server, Arc<ManualClock>, MatrixIds) {
    let p = parts().await;
    let mut writer = custody_writer_with_extra_rails(&p, true).await;
    writer
        .handle(Request::OpenAccount(B), now_micros(), None)
        .await
        .expect("account B");
    writer.request_address(B, MATRIX_RAIL).expect("B asks");
    writer.request_address(A, MATRIX_RAIL).expect("A asks");
    writer
        .address(A, MATRIX_RAIL, MATRIX_OWNER.to_owned(), now_micros())
        .await
        .expect("A's address");
    for (to, txid, height) in [(MATRIX_OWNER, 1, 1), (MATRIX_UNASSIGNED, 21, 21)] {
        writer
            .credit(
                MATRIX_RAIL,
                writer_identity(100_000_000, txid, to, None),
                Block {
                    hash: [txid; 32],
                    height,
                },
                now_micros(),
            )
            .await
            .expect("a deposit");
    }
    let (w1, w2, w3) = matrix_withdrawals(&mut writer).await;
    archive_all(&mut writer).await;
    let generation = format!("{:032x}", writer.head().generation().get());
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = Box::pin(serve_writer_with_service(
        p,
        Arc::clone(&clock),
        config(),
        writer,
        BackupSource::None,
        ServiceConfig {
            seal_interval: fbx_budget::MAX_SEAL_INTERVAL,
            custody_lease,
        },
    ))
    .await;
    archived_to_the_head(&s, &clock).await;
    (
        s,
        clock,
        MatrixIds {
            w1,
            w2,
            w3,
            generation,
        },
    )
}

#[expect(
    clippy::too_many_lines,
    reason = "one body per call of the matrix's test journal, listed in one match"
)]
fn matrix_body(
    path: &str,
    ids: &MatrixIds,
    (holder, token): (&str, i64),
    cut: Option<&Value>,
) -> Value {
    let bound = transfer_identity(MATRIX_BOUND, 100_000_000, 31, None);
    match path {
        "/internal/v1/address" => json!({
            "holder": holder,
            "token": token,
            "account": format!("{:032x}", B.get()),
            "rail": MATRIX_RAIL,
            "address": MATRIX_BOUND,
        }),
        "/internal/v1/credit" => json!({
            "holder": holder,
            "token": token,
            "rail": MATRIX_RAIL,
            "identity": bound,
            "block": block_at(310),
        }),
        "/internal/v1/removed" => json!({
            "holder": holder,
            "token": token,
            "identity": bound,
            "occurrence": 1,
        }),
        "/internal/v1/pending" => json!({
            "holder": holder,
            "token": token,
            "rail": MATRIX_RAIL,
            "deposits": [],
            "attempts": [],
        }),
        "/internal/v1/authorize" => json!({
            "holder": holder,
            "token": token,
            "id": ids.w1,
            "attempt": 1,
            "kind": "send",
            "destination": MATRIX_TO,
            "amount": "100000",
            "inputs_or_nonce": [{"txid": hex32(4), "vout": 0}],
        }),
        "/internal/v1/prepared" => prepared_call(holder, token, ids.w1),
        "/internal/v1/broadcast" => {
            broadcast_call(holder, token, ids.w1, 1, "broadcast", &Value::Null)
        }
        "/internal/v1/sent" => sent_call(holder, token, ids.w1),
        "/internal/v1/completed" => completed_call(holder, token, ids.w1, 1, 4, 300, 7),
        "/internal/v1/reopened" => reopened_call(holder, token, ids.w1, 1, 1),
        "/internal/v1/paid_twice" => paid_twice_call(holder, token, ids.w2, 2, 7, 301, 8),
        "/internal/v1/paid_twice_reversed" => paid_twice_reversed_call(holder, token, ids.w2, 2, 1),
        "/internal/v1/failed" => failed_call(
            holder,
            token,
            ids.w3,
            &json!([{"attempt": 1, "spenders": [{"block": watch_block(2, 1), "txid": hex32(9)}]}]),
            "1410",
        ),
        "/internal/v1/failure_reversed" => failure_reversed_call(holder, token, ids.w3, 1),
        "/internal/v1/cursor" => cursor_call(holder, token, MATRIX_RAIL, &watch_block(2, 1)),
        "/internal/v1/sweep" => json!({
            "holder": holder,
            "token": token,
            "rail": "USDT/ethereum-anvil",
            "source": "0x00000000000000000000000000000000000b0b01",
            "amount": "1",
            "client_id": 1,
        }),
        "/internal/v1/top_up" => json!({
            "holder": holder,
            "token": token,
            "rail": "ETH/ethereum-anvil",
            "destination": "0x00000000000000000000000000000000000b0b01",
            "amount": "1",
            "client_id": 2,
            "sweep": ids.w1,
        }),
        "/internal/v1/recovered" => json!({
            "holder": holder,
            "token": token,
            "id": ids.w1,
            "attempt": 2,
            "kind": "bump",
            "tx": "00",
            "txid": hex32(5),
            "network_fee": "300",
            "change": null,
            "expiry": null,
            "landing": {"txid": hex32(5), "block": watch_block(2, 1), "network_fee": "300"},
            "gas": null,
        }),
        "/internal/v1/recovered_executed" => json!({
            "holder": holder,
            "token": token,
            "id": ids.w1,
            "attempt": 2,
            "kind": "bump",
            "tx": "00",
            "txid": hex32(5),
            "network_fee": "300",
            "change": null,
            "expiry": null,
            "landing": {"txid": hex32(5), "block": watch_block(2, 1)},
            "gas": {"effective_price": "1", "used": "21000"},
        }),
        "/internal/v1/execution_failed" => json!({
            "holder": holder,
            "token": token,
            "id": ids.w1,
            "attempt": 1,
            "txid": hex32(4),
            "block": watch_block(2, 1),
            "gas": {"effective_price": "1", "used": "21000"},
        }),
        "/internal/v1/cut" => cut_call(holder, token, "BTC"),
        "/internal/v1/reconcile" => {
            let (seq, owed) = cut.map_or((1, 0), |cut| (cut_seq(cut), owed_of(cut)));
            reconcile_call(
                holder,
                token,
                "BTC",
                &ids.generation,
                seq,
                &owed.to_string(),
            )
        }
        "/internal/v1/rail_pause" => pause_call(holder, token, MATRIX_RAIL, "node"),
        "/internal/v1/funding_stop" => funding_call(holder, token, MATRIX_RAIL, &json!(true)),
        "/operator/v1/house_address" => json!({
            "rail": MATRIX_RAIL,
            "address": "bcrt1qhouseaddressforoperatoraaaaaaaaaaaa",
        }),
        "/operator/v1/suspense_credit" => json!({
            "identity": watch_identity("100000000", 21, MATRIX_UNASSIGNED, None),
            "occurrence": 1,
            "account": format!("{:032x}", A.get()),
            "operator": "11".repeat(32),
            "evidence": "the transfer was ours",
        }),
        "/operator/v1/house_adjust" => house_adjust_call(-1_000_000, 1),
        "/operator/v1/limits_change" => limits_change_call(2),
        other => panic!("{other}: the matrix has no test-journal body for this call"),
    }
}

fn mainnet_matrix_body(path: &str, records: &[Record], (holder, token): (&str, i64)) -> Value {
    let body_of = |seq: usize| {
        let mut body = record_json(&records[seq.checked_sub(1).expect("a seq")])["body"].clone();
        body.as_object_mut().expect("a record body").remove("fence");
        fenced_call(holder, token, &body)
    };
    match path {
        "/internal/v1/authorize" => body_of(29),
        "/internal/v1/prepared" => body_of(30),
        "/internal/v1/broadcast" => body_of(31),
        "/internal/v1/rail_pause" => pause_call(holder, token, "USDT/ethereum", "node"),
        "/internal/v1/funding_stop" => funding_call(holder, token, "USDT/ethereum", &json!(true)),
        operator => matrix_operator_body(operator, records),
    }
}

/// The tool-signed body of an operator call for the matrix's mainnet journal (plan 1zq).
fn matrix_operator_body(path: &str, records: &[Record]) -> Value {
    let mut operators =
        [0, 1].map(|n| OperatorKey::from_bytes(pilot_operator(n).verifying_key().to_bytes()));
    operators.sort();
    let pin = fbx_operator::Pin {
        launch_hash: records[0].hash().expect("the launch hash"),
        generation: records[0].position.generation(),
        mainnet: true,
        operators,
    };
    let kind = path
        .strip_prefix("/operator/v1/pilot/")
        .unwrap_or_else(|| panic!("{path}: the matrix has no mainnet body for this call"));
    operator_records_taken(&pin)
        .into_iter()
        .find(|r| r.kind == kind)
        .unwrap_or_else(|| panic!("{path}: no tool record of this kind"))
        .body
}

fn router_on(s: &Server, listener: internal_calls::Listener) -> axum::Router {
    match listener {
        internal_calls::Listener::Custody => fbx_api::internal::custody_api(s.app.service_handle()),
        internal_calls::Listener::Operator => {
            fbx_api::internal::operator_api(s.app.service_handle())
        }
        internal_calls::Listener::Verifier => {
            fbx_api::internal::verifier_api(s.app.service_handle())
        }
    }
}

async fn custody_lease_row(s: &Server) -> (i64, Option<String>) {
    connect(&s.parts.journal_admin)
        .await
        .query_one("SELECT token, holder::text FROM custody_lease", &[])
        .await
        .map(|row| (row.get(0), row.get(1)))
        .expect("the custody lease row")
}

/// Section 4's custody writes, each fenced by its "Fencing" rule.
const SECTION_4_FENCED: [&str; 24] = [
    "address",
    "credit",
    "removed",
    "prepared",
    "broadcast",
    "sent",
    "completed",
    "reopened",
    "paid_twice",
    "paid_twice_reversed",
    "failed",
    "failure_reversed",
    "cursor",
    "cut",
    "reconcile",
    "pending",
    "rail_pause",
    "funding_stop",
    "authorize",
    "sweep",
    "top_up",
    "execution_failed",
    "recovered",
    "recovered_executed",
];

async fn every_fenced_call_is_refused_for_its_lease(
    s: &Server,
    ids: &MatrixIds,
    pair: (&str, i64),
    what: &str,
) {
    let mut fenced = std::collections::BTreeSet::new();
    for &(listener, method, path, lease, _, _) in &internal_calls::CALLS {
        if lease != internal_calls::Lease::Fenced {
            continue;
        }
        assert_eq!(
            listener,
            internal_calls::Listener::Custody,
            "{path}: only custody writes are fenced"
        );
        let head = journal_head(s).await;
        let row = custody_lease_row(s).await;
        let body = matrix_body(path, ids, pair, None);
        let (status, answer) =
            internal_call(router_on(s, listener), method, path, Some(&body)).await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (409, Some("lease")),
            "{path}, {what}: {answer}"
        );
        assert_head(s, head, &format!("{path}, {what}: nothing is written")).await;
        assert_eq!(
            custody_lease_row(s).await,
            row,
            "{path}, {what}: the lease row is unchanged"
        );
        fenced.insert((method, path.to_owned()));
    }
    assert_eq!(
        fenced,
        SECTION_4_FENCED
            .iter()
            .map(|name| ("POST", format!("/internal/v1/{name}")))
            .collect::<std::collections::BTreeSet<_>>(),
        "{what}: the list fences exactly section 4's custody writes"
    );
}

#[tokio::test]
async fn every_fenced_call_rejects_a_missing_stale_or_expired_lease() {
    internal_calls::the_list_is_the_routers();
    let (s, clock, ids) = matrix_test_journal(LEASE).await;
    every_fenced_call_is_refused_for_its_lease(&s, &ids, (MATRIX_HOLDER, 1), "no lease granted")
        .await;
    let first = lease_for(&s, MATRIX_HOLDER).await;
    clock.advance(LEASE);
    let second = lease_for(&s, SECOND_HOLDER).await;
    assert!(second > first, "the second holder's token rises");
    every_fenced_call_is_refused_for_its_lease(
        &s,
        &ids,
        (MATRIX_HOLDER, first),
        "the first holder's pair after a takeover",
    )
    .await;
    clock.advance(LEASE + fbx_budget::TICK);
    every_fenced_call_is_refused_for_its_lease(
        &s,
        &ids,
        (SECOND_HOLDER, second),
        "the second holder's pair after its lease expired",
    )
    .await;
}

async fn public_watermark(s: &Server) -> Option<u64> {
    let (status, body) = s
        .http
        .send(s.addr, "GET", "/v1/markets", &[], Vec::new())
        .await;
    let markets: Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(status, 200, "{markets}");
    markets["watermark"]["seq"].as_u64()
}

async fn archived_to_the_head(s: &Server, clock: &Arc<ManualClock>) {
    ticking(
        clock,
        until("the archive acknowledges the head", || async {
            let head = journal_head(s).await.seq();
            (public_watermark(s).await >= Some(head)).then_some((200, Value::Null))
        }),
    )
    .await;
    s.app.beat_at_for_test(clock.monotonic()).await;
}

async fn poll_once<F: std::future::Future + Unpin>(future: &mut F) -> Option<F::Output> {
    std::future::poll_fn(|cx| {
        std::task::Poll::Ready(
            match std::future::Future::poll(std::pin::Pin::new(&mut *future), cx) {
                std::task::Poll::Ready(output) => Some(output),
                std::task::Poll::Pending => None,
            },
        )
    })
    .await
}

async fn kind_at(s: &Server, at: Position) -> String {
    let row = connect(&s.parts.journal_admin)
        .await
        .query_one(
            "SELECT kind, encode(generation, 'hex') FROM journal WHERE seq = $1",
            &[&i64::try_from(at.seq()).expect("a seq")],
        )
        .await
        .expect("the answered record");
    assert_eq!(
        row.get::<_, String>(1),
        format!("{:032x}", at.generation().get()),
        "the answered record is on this generation"
    );
    row.get(0)
}

/// Sends the call with the archive cut: its answer is held after its record is committed and
/// released once the archive is back and acknowledges the head the call left. Answers the
/// answer, the head before the call and the position of the last record it wrote.
async fn held_until_archived(
    s: &Server,
    clock: &Arc<ManualClock>,
    router: axum::Router,
    path: &str,
    body: &Value,
) -> ((u16, Value), Position, Position) {
    archived_to_the_head(s, clock).await;
    let before = journal_head(s).await;
    let written = requested(s).await.len();
    s.parts.cut.cut();
    let committing = format!("{path} commits its record");
    let mut call = std::pin::pin!(internal_call(router, "POST", path, Some(body)));
    tokio::select! {
        biased;
        answer = &mut call => panic!("{path}: answered before its record was archived: {answer:?}"),
        _ = until(&committing, || async {
            (requested(s).await.len() > written).then_some((200, Value::Null))
        }) => {}
    }
    let left = last_requested(s).await;
    assert!(
        poll_once(&mut call).await.is_none(),
        "{path}: answered while the archive was cut"
    );
    s.parts.cut.mend();
    let answer = ticking(clock, call).await;
    (answer, before, left)
}

async fn journaled_call_keeps_its_rule(
    (s, clock): (&Server, &Arc<ManualClock>),
    (listener, path, kind, repeat): (internal_calls::Listener, &str, &str, internal_calls::Repeat),
    body: &Value,
    mainnet: bool,
) {
    let ((status, answer), before, left) =
        held_until_archived(s, clock, router_on(s, listener), path, body).await;
    assert_eq!(status, 200, "{path}: {answer}");
    assert_eq!(
        answer["first"], true,
        "{path}: the call wrote its record: {answer}"
    );
    let at = answered_position(&answer);
    assert!(
        at.seq() > before.seq() && at.seq() <= left.seq(),
        "{path}: the answer names a record the call wrote: {answer}"
    );
    assert_eq!(kind_at(s, at).await, kind, "{path}: the answered record");
    assert!(
        public_watermark(s).await >= Some(left.seq()),
        "{path}: the answer came once the archive acknowledged the head the call left"
    );
    let head = journal_head(s).await;
    let (status, again) = ticking(
        clock,
        internal_call(router_on(s, listener), "POST", path, Some(body)),
    )
    .await;
    match (repeat, mainnet) {
        (internal_calls::Repeat::Answers, _) | (internal_calls::Repeat::Broadcast, true) => {
            assert_eq!(status, 200, "{path}, again: {again}");
            assert_eq!(again["first"], false, "{path}, again: {again}");
            assert_eq!(answered_position(&again), at, "{path}, again: {again}");
            assert_head(s, head, &format!("{path}: a repeat writes nothing")).await;
        }
        (internal_calls::Repeat::Broadcast, false) => {
            assert_eq!(status, 200, "{path}, again: {again}");
            assert_eq!(again["first"], true, "{path}, again: {again}");
            let another = answered_position(&again);
            assert!(another.seq() > head.seq(), "{path}, again: {again}");
            assert_eq!(kind_at(s, another).await, kind, "{path}: another record");
        }
        (internal_calls::Repeat::Refused, _) => {
            assert_eq!(
                (status, again["code"].as_str()),
                (409, Some("refused")),
                "{path}, again: {again}"
            );
            assert_head(s, head, &format!("{path}: a refused repeat writes nothing")).await;
        }
        (other, _) => panic!("{path}: {other:?} is not the repeat rule of a journaled call"),
    }
}

/// Sends `pending` twice, each a report of one deposit to account A's address: each answers
/// 200 `{}` and leaves the head where it was, and `GET /v1/deposits` shows the second report
/// alone.
async fn a_second_report_replaces_the_first(
    s: &Server,
    listener: internal_calls::Listener,
    path: &str,
    ids: &MatrixIds,
    token: i64,
) {
    let key = s.key(A, Scope::Read, &[]).await;
    let mut shown = Vec::new();
    for txid in [41, 42] {
        let identity = transfer_identity(MATRIX_OWNER, 50_000_000, txid, None);
        let mut body = matrix_body(path, ids, (MATRIX_HOLDER, token), None);
        body["deposits"] = json!([{"identity": identity, "confirmations": 1}]);
        let head = journal_head(s).await;
        let (status, answer) =
            internal_call(router_on(s, listener), "POST", path, Some(&body)).await;
        assert_eq!((status, &answer), (200, &json!({})), "{path}: {answer}");
        assert_head(s, head, &format!("{path} journals nothing")).await;
        let (status, page) = pending_page(s, &key, "").await;
        assert_eq!(status, 200, "{page}");
        shown.push(
            page["pending"]
                .as_array()
                .expect("pending")
                .iter()
                .map(|entry| entry["txid"].clone())
                .collect::<Vec<_>>(),
        );
    }
    assert_eq!(
        shown,
        [vec![json!(hex32(41))], vec![json!(hex32(42))]],
        "{path}: each report shows alone, the second replacing the first"
    );
}

/// Sends `cut` twice, with a `cursor` journaled between them: each answers a pair and `owed`
/// with no `first` and leaves the head where it was, the second pair is new, and a `reconcile`
/// naming the first pair is then 409 `refused` and writes nothing. Answers the second cut.
async fn a_second_cut_allocates_a_new_pair(
    (s, clock): (&Server, &Arc<ManualClock>),
    listener: internal_calls::Listener,
    path: &str,
    ids: &MatrixIds,
    token: i64,
) -> Value {
    let body = matrix_body(path, ids, (MATRIX_HOLDER, token), None);
    let mut answers = Vec::new();
    for cursor in [None, Some(watch_block(3, 2))] {
        if let Some(position) = cursor {
            let call = cursor_call(MATRIX_HOLDER, token, MATRIX_RAIL, &position);
            let head = journal_head(s).await;
            let (status, moved) = ticking(
                clock,
                internal_call(
                    router_on(s, listener),
                    "POST",
                    "/internal/v1/cursor",
                    Some(&call),
                ),
            )
            .await;
            assert_eq!((status, &moved["first"]), (200, &json!(true)), "{moved}");
            assert!(
                !requested_after(s, head).await.is_empty(),
                "the cursor journals"
            );
        }
        let head = journal_head(s).await;
        let (status, answer) =
            internal_call(router_on(s, listener), "POST", path, Some(&body)).await;
        assert_eq!(status, 200, "{path}: {answer}");
        assert!(answer.get("first").is_none(), "{path}: no first: {answer}");
        assert_eq!(
            answer["cut"],
            json!({"generation": ids.generation.as_str(), "seq": head.seq()}),
            "{path}: the pair is the head: {answer}"
        );
        assert_head(s, head, &format!("{path} journals nothing")).await;
        answers.push(answer);
    }
    let (first, second) = (&answers[0], &answers[1]);
    assert_ne!(
        first["cut"], second["cut"],
        "{path}: a second cut allocates a new pair"
    );
    let head = journal_head(s).await;
    let stale = matrix_body(
        "/internal/v1/reconcile",
        ids,
        (MATRIX_HOLDER, token),
        Some(first),
    );
    let (status, refused) = internal_call(
        router_on(s, listener),
        "POST",
        "/internal/v1/reconcile",
        Some(&stale),
    )
    .await;
    assert_eq!(
        (status, refused["code"].as_str()),
        (409, Some("refused")),
        "a reconcile naming the first pair: {refused}"
    );
    assert_head(s, head, "a reconcile naming the first pair writes nothing").await;
    second.clone()
}

async fn every_test_journal_write_keeps_its_rule() -> Vec<&'static str> {
    let (s, clock, ids) = matrix_test_journal(fbx_budget::CUSTODY_LEASE).await;
    let token = lease_for(&s, MATRIX_HOLDER).await;
    let mut cut = None;
    let mut ran = Vec::new();
    for &(listener, _, path, _, record, repeat) in &internal_calls::CALLS {
        match (record, repeat) {
            (Some((kind, internal_calls::Journal::Test | internal_calls::Journal::Both)), _) => {
                assert_eq!(
                    lease_for(&s, MATRIX_HOLDER).await,
                    token,
                    "a renewal keeps the token"
                );
                let body = matrix_body(path, &ids, (MATRIX_HOLDER, token), cut.as_ref());
                journaled_call_keeps_its_rule(
                    (&s, &clock),
                    (listener, path, kind, repeat),
                    &body,
                    false,
                )
                .await;
                ran.push(path);
            }
            (None, internal_calls::Repeat::Replaces) => {
                a_second_report_replaces_the_first(&s, listener, path, &ids, token).await;
                ran.push(path);
            }
            (None, internal_calls::Repeat::Allocates) => {
                cut = Some(
                    a_second_cut_allocates_a_new_pair((&s, &clock), listener, path, &ids, token)
                        .await,
                );
                ran.push(path);
            }
            _ => {}
        }
    }
    ran
}

async fn startup_audit_done(s: &Server, clock: &Arc<ManualClock>) {
    let (report, mut lines) = walk_lines();
    let walk = tokio::spawn(s.app.archive_walk(
        s.parts.journal_url.clone(),
        s.parts.store.clone(),
        Arc::clone(clock),
        report,
    ));
    assert!(ticking(clock, next_walk(&mut lines)).await > 0);
    walk.abort();
}

async fn every_mainnet_write_keeps_its_rule() -> Vec<&'static str> {
    let p = parts().await;
    let (mut writer, records) = pilot_writer(&p, 28).await;
    archive_all(&mut writer).await;
    let (s, clock) = pilot_server(p, writer).await;
    startup_audit_done(&s, &clock).await;
    let token = lease_for(&s, MATRIX_HOLDER).await;
    let mut ran = Vec::new();
    for &(listener, _, path, _, record, repeat) in &internal_calls::CALLS {
        if let Some((kind, internal_calls::Journal::Mainnet | internal_calls::Journal::Both)) =
            record
        {
            assert_eq!(
                lease_for(&s, MATRIX_HOLDER).await,
                token,
                "a renewal keeps the token"
            );
            let body = mainnet_matrix_body(path, &records, (MATRIX_HOLDER, token));
            journaled_call_keeps_its_rule(
                (&s, &clock),
                (listener, path, kind, repeat),
                &body,
                true,
            )
            .await;
            ran.push(path);
        }
    }
    ran
}

#[tokio::test]
async fn every_journaled_call_returns_its_record_and_waits_for_its_watermark() {
    internal_calls::the_list_is_the_routers();
    let on_test = Box::pin(every_test_journal_write_keeps_its_rule()).await;
    let on_mainnet = Box::pin(every_mainnet_write_keeps_its_rule()).await;
    for &(_, _, path, _, record, repeat) in &internal_calls::CALLS {
        if let Some((_, journal)) = record {
            assert_eq!(
                (on_test.contains(&path), on_mainnet.contains(&path)),
                match journal {
                    internal_calls::Journal::Test => (true, false),
                    internal_calls::Journal::Mainnet => (false, true),
                    internal_calls::Journal::Both => (true, true),
                    internal_calls::Journal::Elsewhere | internal_calls::Journal::PilotRules => {
                        (false, false)
                    }
                },
                "{path} ran on the journals the list names"
            );
        } else if matches!(
            repeat,
            internal_calls::Repeat::Replaces | internal_calls::Repeat::Allocates
        ) {
            assert!(
                on_test.contains(&path),
                "{path} was sent twice on the test journal"
            );
        }
    }
}

/// How long a test of the service loop waits for an event before it fails: a guard against a
/// build that never sends the event, not a bound any check passes by.
const GIVE_UP: Duration = Duration::from_mins(1);
const HOLD: u32 = 0x5f13;

/// A server on `clock` whose writer runs on patient bounds and the longest lease, sealing every
/// `MIN_SEAL_INTERVAL`, with a queue of `queue` commands and an answer wait no test reaches;
/// it answers once the loop has taken its first step (spec 1s section 3, "Done when").
async fn loop_server<C: Clock + Send + Sync + 'static>(clock: Arc<C>, queue: usize) -> Server {
    leased_loop_server(clock, queue, fbx_budget::MAX_LEASE).await
}

async fn leased_loop_server<C: Clock + Send + Sync + 'static>(
    clock: Arc<C>,
    queue: usize,
    lease: Duration,
) -> Server {
    let mut p = parts().await;
    p.lease = lease;
    let db = JournalDb::connect_with(&p.journal_url, "loop", p.lease, JournalBounds::patient())
        .await
        .expect("the lease is free");
    let writer = Writer::start(db, p.store.clone(), G1, now_micros(), TEST_CLOCK_ERROR_NS)
        .await
        .expect("start");
    let s = Box::pin(serve_writer_with_service(
        p,
        clock,
        AppConfig {
            request_queue: queue,
            ..config()
        },
        writer,
        BackupSource::None,
        ServiceConfig {
            seal_interval: fbx_budget::MIN_SEAL_INTERVAL,
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
    ))
    .await;
    s.app.set_answer_wait_for_test(fbx_budget::MAX_LEASE);
    s.app.journal_head().await.expect("the loop answers");
    s
}

async fn until_yielding(what: &str, mut ready: impl FnMut() -> bool) {
    tokio::time::timeout(GIVE_UP, async {
        while !ready() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_e| panic!("never: {what}"));
}

/// Makes every insert into the journal wait for the advisory lock `HOLD`, as the database owner.
async fn hold_journal_inserts(admin: &Client) {
    admin
        .batch_execute(&format!(
            "CREATE FUNCTION public.fbx_test_hold() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN PERFORM pg_advisory_xact_lock({HOLD}); RETURN NULL; END $$; \
             CREATE TRIGGER fbx_test_hold BEFORE INSERT ON public.journal \
             FOR EACH STATEMENT EXECUTE FUNCTION public.fbx_test_hold();"
        ))
        .await
        .expect("a trigger that holds each journal insert on a lock");
}

/// Holds `HOLD` in a transaction of its own session; committing it lets the loop go.
async fn hold(admin_url: &str) -> Client {
    let holder = connect(admin_url).await;
    holder
        .batch_execute(&format!("BEGIN; SELECT pg_advisory_xact_lock({HOLD})"))
        .await
        .expect("the lock that holds every journal insert");
    holder
}

async fn let_go(holder: &Client) {
    holder.batch_execute("COMMIT").await.expect("the hold ends");
}

async fn until_held(watch: &Client) {
    tokio::time::timeout(GIVE_UP, async {
        loop {
            let waiting: i64 = watch
                .query_one(
                    "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND objid = $1 \
                     AND NOT granted AND database = \
                     (SELECT oid FROM pg_database WHERE datname = current_database())",
                    &[&HOLD],
                )
                .await
                .expect("a count")
                .get(0);
            if waiting > 0 {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the loop's journal insert waits on the hold");
}

async fn journal_records(admin: &Client) -> Vec<Record> {
    admin
        .query("SELECT line FROM public.journal ORDER BY seq", &[])
        .await
        .expect("the journal")
        .iter()
        .map(|row| Record::parse_line(row.get(0)).expect("a record"))
        .collect()
}

/// A balance answer's amounts: everything but the watermark, which moves as the schedule's
/// records are archived.
fn amounts(balance: &Value) -> Value {
    let mut amounts = balance.clone();
    if let Some(fields) = amounts.as_object_mut() {
        fields.remove("watermark");
    }
    amounts
}

fn scheduled(record: &Record) -> bool {
    matches!(
        record.body,
        Body::ClockSample { .. }
            | Body::Seal { .. }
            | Body::SealSkipped { .. }
            | Body::Outcome { .. }
            | Body::Snapshot { .. }
            | Body::SegmentConfirmed { .. }
    )
}

/// The journal's records but those the service's own schedule writes (clock samples, seals,
/// skipped seals, outcomes, snapshots and segment confirmations), which land at any step.
async fn requested(s: &Server) -> Vec<Record> {
    journal_records(&connect(&s.parts.journal_admin).await)
        .await
        .into_iter()
        .filter(|r| !scheduled(r))
        .collect()
}

fn opened(records: &[Record], account: AccountId) -> Option<u64> {
    records
        .iter()
        .find(|r| matches!(r.body, Body::AccountOpened) && r.account == Some(account))
        .map(|r| r.position.seq())
}

fn scheduled_between(records: &[Record], after: UtcMicros, through: UtcMicros) -> Vec<u64> {
    records
        .iter()
        .filter(|r| match r.body {
            Body::Seal { scheduled, .. } | Body::SealSkipped { scheduled, .. } => {
                scheduled > after && scheduled <= through
            }
            _ => false,
        })
        .map(|r| r.position.seq())
        .collect()
}

fn open_in_task(s: &Server, account: AccountId) -> tokio::task::JoinHandle<Result<(), Refusal>> {
    let app = s.app.clone();
    tokio::spawn(async move { app.open_account(account).await })
}

fn stopped() -> Result<(), Refusal> {
    Err(Refusal::Failed("the writer has stopped".to_owned()))
}

#[tokio::test]
async fn missed_times_are_journaled_before_any_queued_request_after_a_stall() {
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = loop_server(Arc::clone(&clock), 8).await;
    let admin = connect(&s.parts.journal_admin).await;
    hold_journal_inserts(&admin).await;
    for round in 0..20_u128 {
        let holder = hold(&s.parts.journal_admin).await;
        let held = open_in_task(&s, AccountId::new(1_000 + round));
        until_held(&admin).await;
        let accounts: Vec<AccountId> = (0..8)
            .map(|i| AccountId::new(2_000 + round * 8 + i))
            .collect();
        let queued: Vec<_> = accounts.iter().map(|a| open_in_task(&s, *a)).collect();
        until_yielding("eight queued writes", || s.app.queued_for_test() == 8).await;
        let before = clock.now_utc();
        clock.advance(fbx_budget::MIN_SEAL_INTERVAL.saturating_mul(2));
        let after = clock.now_utc();
        let_go(&holder).await;
        tokio::time::timeout(GIVE_UP, async {
            loop {
                let records = journal_records(&admin).await;
                if accounts
                    .iter()
                    .zip(&queued)
                    .all(|(a, task)| task.is_finished() || opened(&records, *a).is_some())
                {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("every queued write is journaled or answered");
        clock.advance(fbx_budget::ARCHIVE_EVERY);
        for task in queued {
            assert_eq!(
                task.await.expect("the write's task"),
                Ok(()),
                "round {round}: every queued write is accepted, none is answered resuming"
            );
        }
        assert_eq!(held.await.expect("the held write's task"), Ok(()));
        let records = journal_records(&admin).await;
        let missed = scheduled_between(&records, before, after);
        assert_eq!(
            missed.len(),
            2,
            "round {round}: two times passed while held"
        );
        let first_queued = accounts
            .iter()
            .map(|a| opened(&records, *a).expect("journaled"))
            .min()
            .expect("eight writes");
        assert!(
            missed.iter().all(|seq| *seq < first_queued),
            "round {round}: the missed times {missed:?} come before every queued write, the first at {first_queued}"
        );
    }
}

struct EveryReadTicks {
    inner: ManualClock,
}

impl Clock for EveryReadTicks {
    fn now(&self) -> UtcMicros {
        self.inner.now()
    }

    fn monotonic(&self) -> Duration {
        self.inner.advance(fbx_budget::TICK);
        self.inner.monotonic()
    }

    fn health(&self) -> ClockHealth {
        self.inner.health()
    }

    fn wake_at(&self, at: Duration) -> impl Future<Output = ()> + Send {
        self.inner.wake_at(at)
    }
}

#[tokio::test]
async fn a_wake_due_at_every_turn_still_takes_one_queued_request_each_turn() {
    let clock = Arc::new(EveryReadTicks {
        inner: ManualClock::new(now_micros(), HEALTHY),
    });
    let s = loop_server(Arc::clone(&clock), fbx_budget::REQUEST_QUEUE).await;
    let admin = connect(&s.parts.journal_admin).await;
    hold_journal_inserts(&admin).await;
    let taken = s.app.request_turns_for_test().len();
    let holder = hold(&s.parts.journal_admin).await;
    let held = open_in_task(&s, AccountId::new(1_000));
    until_held(&admin).await;
    let queued: Vec<_> = (0..8)
        .map(|i| open_in_task(&s, AccountId::new(2_000 + i)))
        .collect();
    until_yielding("eight queued requests", || s.app.queued_for_test() >= 8).await;
    let_go(&holder).await;
    until_yielding("nine requests taken", || {
        s.app.request_turns_for_test().len() >= taken + 9
    })
    .await;
    let turns = s.app.request_turns_for_test();
    let last: Vec<(u64, u64)> = turns.iter().skip(taken + 1).copied().collect();
    assert_eq!(last.len(), 8, "{turns:?}");
    for pair in last.windows(2) {
        let [(turn, steps), (next_turn, next_steps)] = pair else {
            unreachable!("windows of two")
        };
        assert_eq!(
            (*next_turn, *next_steps),
            (turn + 1, steps + 1),
            "each turn steps once and takes one request: {last:?}"
        );
    }
    drop((held, queued));
}

struct WakeTargets {
    inner: ManualClock,
    targets: Mutex<std::collections::BTreeSet<Duration>>,
}

impl WakeTargets {
    fn count(&self) -> usize {
        self.targets.lock().expect("the targets").len()
    }
}

impl Clock for WakeTargets {
    fn now(&self) -> UtcMicros {
        self.inner.now()
    }

    fn monotonic(&self) -> Duration {
        self.inner.advance(Duration::from_micros(1));
        self.inner.monotonic()
    }

    fn health(&self) -> ClockHealth {
        self.inner.health()
    }

    fn wake_at(&self, at: Duration) -> impl Future<Output = ()> + Send {
        self.targets.lock().expect("the targets").insert(at);
        self.inner.wake_at(at)
    }
}

#[tokio::test]
async fn the_loop_steps_once_per_clock_wake() {
    let clock = Arc::new(WakeTargets {
        inner: ManualClock::new(now_micros(), HEALTHY),
        targets: Mutex::default(),
    });
    let s = loop_server(Arc::clone(&clock), fbx_budget::REQUEST_QUEUE).await;
    let admin = connect(&s.parts.journal_admin).await;
    until_yielding("the loop waits for its first wake", || clock.count() >= 1).await;
    let began = clock.count();
    let mut writes = Vec::new();
    for i in 0..50_u128 {
        clock.inner.advance(fbx_budget::TICK);
        let rises = usize::try_from(i + 1).expect("a count");
        until_yielding("the loop steps and waits for its next wake", || {
            clock.count() >= began + rises
        })
        .await;
        let account = AccountId::new(3_000 + i);
        writes.push(open_in_task(&s, account));
        tokio::time::timeout(GIVE_UP, async {
            while opened(&journal_records(&admin).await, account).is_none() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the write is journaled");
    }
    s.app.journal_head().await.expect("a later turn answers");
    assert_eq!(
        clock.count(),
        began + 50,
        "one step for each clock wake, none for a write"
    );
    clock.inner.advance(fbx_budget::ARCHIVE_EVERY);
    for write in writes {
        assert_eq!(write.await.expect("the write's task"), Ok(()));
    }
}

#[tokio::test]
async fn a_stop_signal_with_a_full_queue_ends_the_loop_before_any_queued_request() {
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = loop_server(Arc::clone(&clock), 8).await;
    let admin = connect(&s.parts.journal_admin).await;
    hold_journal_inserts(&admin).await;
    let holder = hold(&s.parts.journal_admin).await;
    let held = open_in_task(&s, AccountId::new(1_000));
    until_held(&admin).await;
    let accounts: Vec<AccountId> = (0..8).map(|i| AccountId::new(2_000 + i)).collect();
    let queued: Vec<_> = accounts.iter().map(|a| open_in_task(&s, *a)).collect();
    until_yielding("eight queued writes", || s.app.queued_for_test() == 8).await;
    let mut ending = std::pin::pin!(s.app.shutdown());
    assert!(
        poll_once(&mut ending).await.is_none(),
        "the loop is held, so the shutdown waits"
    );
    let_go(&holder).await;
    assert_eq!(ending.await, Ok(()), "the lease is released");
    for task in queued {
        assert_eq!(task.await.expect("the write's task"), stopped());
    }
    drop(held);
    let records = journal_records(&admin).await;
    for a in &accounts {
        assert_eq!(opened(&records, *a), None, "no queued write is journaled");
    }
    JournalDb::connect_with(
        &s.parts.journal_url,
        "next",
        fbx_budget::MAX_LEASE,
        JournalBounds::patient(),
    )
    .await
    .expect("the next writer takes the released lease at once");
}

#[tokio::test]
async fn a_request_queue_of_zero_is_refused_at_start() {
    let p = parts().await;
    let db = JournalDb::connect(&p.journal_url, "http", p.lease)
        .await
        .expect("the lease is free");
    let writer = Writer::start(db, p.store.clone(), G1, now_micros(), TEST_CLOCK_ERROR_NS)
        .await
        .expect("start");
    let generation = writer.head().generation().get();
    let refused = App::start(
        writer,
        Arc::new(SystemClock::with_health(HEALTHY)),
        Arc::new(FixedFeed::new(None)),
        ServiceConfig {
            seal_interval: Duration::from_hours(1),
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
        Startup {
            keys: fenced_keys(&p, generation).await,
            journal: connect(&p.api_journal_url).await,
            config: AppConfig {
                request_queue: 0,
                ..config()
            },
            backup: BackupSource::None,
        },
    )
    .await
    .expect_err("a queue of zero is refused");
    assert!(refused.contains("request_queue"), "{refused}");
}

struct WakePolls {
    inner: ManualClock,
    polls: AtomicUsize,
}

impl WakePolls {
    fn polls(&self) -> usize {
        self.polls.load(Ordering::SeqCst)
    }
}

impl Clock for WakePolls {
    fn now(&self) -> UtcMicros {
        self.inner.now()
    }

    fn monotonic(&self) -> Duration {
        self.inner.monotonic()
    }

    fn health(&self) -> ClockHealth {
        self.inner.health()
    }

    fn wake_at(&self, at: Duration) -> impl Future<Output = ()> + Send {
        let inner = self.inner.wake_at(at);
        async move {
            let mut inner = std::pin::pin!(inner);
            std::future::poll_fn(|cx| {
                self.polls.fetch_add(1, Ordering::SeqCst);
                inner.as_mut().poll(cx)
            })
            .await;
        }
    }
}

#[tokio::test]
async fn a_stopped_loop_never_polls_the_clocks_wake_and_stays_alive() {
    let clock = Arc::new(WakePolls {
        inner: ManualClock::new(now_micros(), HEALTHY),
        polls: AtomicUsize::new(0),
    });
    let s = loop_server(Arc::clone(&clock), fbx_budget::REQUEST_QUEUE).await;
    connect(&s.parts.journal_admin)
        .await
        .batch_execute(
            "CREATE FUNCTION public.fbx_test_refuse() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN RAISE EXCEPTION 'refused by the test'; END $$; \
             CREATE TRIGGER fbx_test_refuse BEFORE INSERT ON public.journal \
             FOR EACH STATEMENT EXECUTE FUNCTION public.fbx_test_refuse();",
        )
        .await
        .expect("a trigger that fails every commit");
    s.app
        .open_account(AccountId::new(5_000))
        .await
        .expect_err("the commit fails");
    tokio::time::timeout(GIVE_UP, s.app.stopped())
        .await
        .expect("the writer stops");
    let polls = clock.polls();
    for i in 0..3 {
        assert_eq!(
            s.app.open_account(AccountId::new(5_001 + i)).await,
            stopped()
        );
    }
    assert_eq!(
        clock.polls(),
        polls,
        "a stopped loop waits on its requests and its stop alone"
    );
    assert!(
        !s.app.loop_ended_for_test(),
        "the stopped loop still answers"
    );
}

#[tokio::test]
async fn a_stop_during_a_scheduled_step_takes_no_queued_request() {
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = loop_server(Arc::clone(&clock), 8).await;
    let admin = connect(&s.parts.journal_admin).await;
    let lease = connect(&s.parts.journal_admin).await;
    lease
        .batch_execute("BEGIN; SELECT * FROM public.lease WHERE id = 1 FOR UPDATE")
        .await
        .expect("the lease row is locked");
    let before = clock.now_utc();
    clock.advance(fbx_budget::MIN_SEAL_INTERVAL);
    let after = clock.now_utc();
    tokio::time::timeout(GIVE_UP, async {
        loop {
            let waiting: i64 = admin
                .query_one(
                    "SELECT count(*) FROM pg_stat_activity WHERE usename = $1 \
                     AND wait_event_type = 'Lock'",
                    &[&s.parts.role],
                )
                .await
                .expect("a count")
                .get(0);
            if waiting > 0 {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the step's append waits on the lease row");
    let account = AccountId::new(6_000);
    let order = open_in_task(&s, account);
    until_yielding("one queued write", || s.app.queued_for_test() == 1).await;
    let mut ending = std::pin::pin!(s.app.shutdown());
    assert!(
        poll_once(&mut ending).await.is_none(),
        "the step is held, so the shutdown waits"
    );
    lease.batch_execute("COMMIT").await.expect("the lock ends");
    assert_eq!(ending.await, Ok(()));
    assert_eq!(order.await.expect("the write's task"), stopped());
    let records = journal_records(&admin).await;
    assert_eq!(
        scheduled_between(&records, before, after).len(),
        1,
        "the step's seal is journaled"
    );
    assert_eq!(opened(&records, account), None, "the queued write is not");
}

#[tokio::test]
async fn a_shutdown_after_the_writer_stopped_fails_with_the_stop_and_a_second_call_gives_the_same()
{
    let s = loop_server(
        Arc::new(ManualClock::new(now_micros(), HEALTHY)),
        fbx_budget::REQUEST_QUEUE,
    )
    .await;
    connect(&s.parts.journal_admin)
        .await
        .batch_execute(
            "CREATE FUNCTION public.fbx_test_refuse() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN RAISE EXCEPTION 'refused by the test'; END $$; \
             CREATE TRIGGER fbx_test_refuse BEFORE INSERT ON public.journal \
             FOR EACH STATEMENT EXECUTE FUNCTION public.fbx_test_refuse();",
        )
        .await
        .expect("a trigger that fails every commit");
    s.app
        .open_account(AccountId::new(7_000))
        .await
        .expect_err("the commit fails");
    tokio::time::timeout(GIVE_UP, s.app.stopped())
        .await
        .expect("the writer stops");
    let first = s.app.shutdown().await;
    assert!(
        first
            .as_ref()
            .is_err_and(|e| e.starts_with("the writer stopped: ")),
        "{first:?}"
    );
    assert_eq!(
        s.app.shutdown().await,
        first,
        "a second call gives the same"
    );
}

#[tokio::test]
async fn a_stop_set_while_the_loop_yields_takes_no_further_request() {
    let queued = 256;
    let s = loop_server(Arc::new(ManualClock::new(now_micros(), HEALTHY)), queued).await;
    let app = s.app.clone();
    let first = tokio::spawn(async move {
        app.journal_head()
            .await
            .expect("the first read is answered");
        let left = app.queued_for_test();
        let taken = app.request_turns_for_test().len();
        let ended = app.shutdown().await;
        (left, taken, ended, app.request_turns_for_test().len())
    });
    let rest: Vec<_> = (1..queued)
        .map(|_| {
            let app = s.app.clone();
            tokio::spawn(async move { app.journal_head().await })
        })
        .collect();
    let (left, taken, ended, after) = first.await.expect("the first read's task");
    for read in rest {
        let _ = read.await.expect("a read's task");
    }
    assert!(left > 0, "the loop yielded with reads still queued");
    assert_eq!(ended, Ok(()));
    assert_eq!(
        after, taken,
        "a stop set while the loop yields is read before its next request"
    );
}

#[tokio::test]
async fn a_shutdown_after_the_lease_lapsed_under_a_running_writer_fails_with_the_stop_and_writes_no_release()
 {
    let s = leased_loop_server(
        Arc::new(ManualClock::new(now_micros(), HEALTHY)),
        fbx_budget::REQUEST_QUEUE,
        LEASE,
    )
    .await;
    #[expect(
        clippy::disallowed_methods,
        reason = "lets the 5 s lease lapse in real time under the running writer (#166)"
    )]
    tokio::time::sleep(LEASE).await;
    s.app.journal_head().await.expect("the loop answers");
    tokio::time::timeout(GIVE_UP, s.app.stopped())
        .await
        .expect("the gate stops once the lease lapses");
    let ended = s.app.shutdown().await;
    assert!(
        ended
            .as_ref()
            .is_err_and(|e| e.starts_with("the writer stopped: ")),
        "{ended:?}"
    );
    let released: bool = connect(&s.parts.journal_admin)
        .await
        .query_one(
            "SELECT expires_at = '-infinity' FROM public.lease WHERE id = 1",
            &[],
        )
        .await
        .expect("the lease row")
        .get(0);
    assert!(!released, "a lapsed lease is not released");
}

/// A whole answer: its status, its `Retry-After` in whole seconds if it has one, and its body.
struct Told {
    status: u16,
    retry_after: Option<u64>,
    body: Value,
}

fn told(status: u16, headers: &axum::http::HeaderMap, bytes: &[u8]) -> Told {
    Told {
        status,
        retry_after: headers
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse().ok()),
        body: if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(bytes).expect("a JSON answer")
        },
    }
}

impl Told {
    /// A 503 with `code`, its `outcome` and a `Retry-After` of at least a second (plan 1zg 5.4).
    fn refused(&self, code: &str, outcome: &str) {
        assert_eq!(
            (
                self.status,
                self.body["code"].as_str(),
                self.body["outcome"].as_str()
            ),
            (503, Some(code), Some(outcome)),
            "{}",
            self.body
        );
        assert!(
            self.retry_after.is_some_and(|s| s >= 1),
            "a 503 {code} carries Retry-After in whole seconds: {:?}",
            self.retry_after
        );
    }
}

impl Server {
    async fn told(&self, key: &Key, method: &str, target: &str, body: &Value) -> Told {
        let n = self.nonce.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let bytes = if body.is_null() {
            Vec::new()
        } else {
            serde_json::to_vec(body).expect("json")
        };
        let ts = now_millis();
        let sig = sign(&key.secret, &self.generation, ts, n, method, target, &bytes);
        let headers = vec![
            ("fbx-key", hex(&key.id)),
            ("fbx-generation", self.generation.clone()),
            ("fbx-timestamp", ts.to_string()),
            ("fbx-nonce", n.to_string()),
            ("fbx-signature", sig),
            ("content-type", "application/json".to_owned()),
        ];
        let (status, headers, bytes) = self
            .http
            .send_with_headers(self.addr, method, target, &headers, bytes)
            .await;
        told(status, &headers, &bytes)
    }

    async fn open(&self, target: &str) -> Told {
        let (status, headers, bytes) = self
            .http
            .send_with_headers(self.addr, "GET", target, &[], Vec::new())
            .await;
        told(status, &headers, &bytes)
    }

    /// `GET /v1/status` and `GET /v1/live` until status says `state`; live must be 200 with the
    /// same state, as it is in every state (plan 1zg C6 and C6b).
    async fn until_state(&self, state: &str) -> Told {
        for _ in 0..200 {
            let status = self.open("/v1/status").await;
            if status.body["state"] == state {
                let live = self.open("/v1/live").await;
                assert_eq!(
                    (live.status, live.body.clone()),
                    (200, json!({"state": state})),
                    "live answers 200 with the state in every state"
                );
                return status;
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "the 100 ms poll of `until_state`; 200 polls are the failure bound"
            )]
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("status never said {state}");
    }

    async fn stop_writer(&self) {
        connect(&env("FBX_TEST_DATABASE_URL"))
            .await
            .execute(
                "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE usename = $1",
                &[&self.parts.role],
            )
            .await
            .expect("the writer's sessions end");
        let _refused = self.app.open_account(C).await;
        until("markets answers stopped", || async {
            let (status, bytes) = self
                .http
                .send(self.addr, "GET", "/v1/markets", &[], Vec::new())
                .await;
            let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            (status == 503 && v["code"] == "stopped").then_some((status, v))
        })
        .await;
    }
}

const UNSYNCED: ClockHealth = ClockHealth {
    offset_ns: 0,
    error_ns: 10_000_000,
    synced: false,
};

#[tokio::test]
async fn status_answers_the_true_state_serving_and_live_answers_serving() {
    let s = server().await;
    let status = s.until_state("serving").await;
    assert_eq!(status.status, 200, "{}", status.body);
    assert_eq!(
        status.body["generation"],
        json!(s.generation),
        "{}",
        status.body
    );
    assert_eq!(status.retry_after, None, "only a 503 asks for a wait");
}

#[tokio::test]
async fn status_answers_the_true_state_resuming_and_a_write_refused_resuming_is_not_applied() {
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let p = parts().await;
    let db = JournalDb::connect(&p.journal_url, "http", p.lease)
        .await
        .expect("the lease is free");
    let writer = Writer::start(db, p.store.clone(), G1, now_micros(), TEST_CLOCK_ERROR_NS)
        .await
        .expect("start");
    let s = Box::pin(serve_writer_with_service(
        p,
        Arc::clone(&clock),
        config(),
        writer,
        BackupSource::None,
        ServiceConfig {
            seal_interval: fbx_budget::MIN_SEAL_INTERVAL,
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
    ))
    .await;
    let a = ticking(&clock, trader(&s, A)).await;
    ticking(&clock, s.until_state("serving")).await;
    let missed = fbx_budget::MIN_SEAL_INTERVAL
        .checked_mul(u32::try_from(fbx_budget::SKIPS_PER_STEP * 2).expect("small"))
        .expect("in range");
    clock.advance(missed);
    let status = s.until_state("resuming").await;
    status.refused("resuming", "not_applied");
    let before = journal_head(&s).await;
    let place = s
        .told(&a, "POST", "/v1/orders", &order(1, "buy", 9_900_000, 1))
        .await;
    place.refused("resuming", "not_applied");
    assert!(
        requested_after(&s, before).await.is_empty(),
        "a write refused resuming left no record of its own"
    );
    ticking(&clock, s.until_state("serving")).await;
}

#[tokio::test]
async fn status_answers_the_true_state_paused_in_a_records_outage_and_each_records_code_is_classed()
{
    let s = server().await;
    let a = trader(&s, A).await;
    s.parts.cut.cut();
    let pending = s
        .told(&a, "POST", "/v1/orders", &order(1, "buy", 9_900_000, 1))
        .await;
    pending.refused("records_unavailable_pending", "unknown");
    let status = s.until_state("paused").await;
    status.refused("records_unavailable", "not_applied");
    let before = journal_head(&s).await;
    let place = s
        .told(&a, "POST", "/v1/orders", &order(2, "buy", 9_900_000, 1))
        .await;
    place.refused("records_unavailable", "not_applied");
    let read = s.told(&a, "GET", "/v1/balance", &Value::Null).await;
    read.refused("records_unavailable", "not_applied");
    assert!(
        requested_after(&s, before).await.is_empty(),
        "a write refused records_unavailable left no record of its own"
    );
    s.parts.cut.mend();
    s.until_state("serving").await;
}

#[tokio::test]
async fn status_answers_the_true_state_stopped_and_every_route_answers_stopped_as_unknown() {
    let s = server().await;
    let a = trader(&s, A).await;
    s.stop_writer().await;
    let status = s.until_state("stopped").await;
    status.refused("stopped", "unknown");
    s.told(&a, "POST", "/v1/orders", &order(1, "buy", 9_900_000, 1))
        .await
        .refused("stopped", "unknown");
    s.told(&a, "GET", "/v1/balance", &Value::Null)
        .await
        .refused("stopped", "unknown");
    s.open("/v1/markets").await.refused("stopped", "unknown");
    s.open("/v1/backup-position")
        .await
        .refused("stopped", "unknown");
}

#[tokio::test]
async fn a_write_refused_clock_is_not_applied_and_carries_retry_after() {
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = serve_on(parts().await, Arc::clone(&clock)).await;
    let a = ticking(&clock, trader(&s, A)).await;
    clock.set_health(UNSYNCED);
    let before = journal_head(&s).await;
    let place = ticking(
        &clock,
        s.told(&a, "POST", "/v1/orders", &order(1, "buy", 9_900_000, 1)),
    )
    .await;
    place.refused("clock", "not_applied");
    assert!(
        requested_after(&s, before).await.is_empty(),
        "a write refused clock left no record of its own"
    );
}

#[tokio::test]
async fn a_withdrawal_refused_paused_is_not_applied_and_carries_retry_after() {
    let (s, _, _) = funded_withdrawal_server_with_freeze(true, true).await;
    let key = s.withdraw_key(A, &["127.0.0.1/32"]).await;
    let before = journal_head(&s).await;
    let mut body = withdrawal("0.001");
    body["client_id"] = json!(2);
    let answer = s.told(&key, "POST", "/v1/withdrawals", &body).await;
    answer.refused("paused", "not_applied");
    assert!(
        requested_after(&s, before).await.is_empty(),
        "a withdrawal refused paused left no record of its own"
    );
}

async fn internal_told(router: axum::Router, path: &str) -> Told {
    use axum::body::Body as HttpBody;
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let response = router
        .oneshot(
            axum::http::Request::builder()
                .method("GET")
                .uri(path)
                .body(HttpBody::empty())
                .expect("request"),
        )
        .await
        .expect("response");
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("a body")
        .to_bytes();
    told(status, &headers, &bytes)
}

#[tokio::test]
async fn status_and_live_answer_on_the_custody_operator_and_verifier_listeners() {
    let s = server().await;
    let routers = || {
        [
            (
                "custody",
                fbx_api::internal::custody_api(s.app.service_handle()),
            ),
            (
                "operator",
                fbx_api::internal::operator_api(s.app.service_handle()),
            ),
            (
                "verifier",
                fbx_api::internal::verifier_api(s.app.service_handle()),
            ),
        ]
    };
    for (name, router) in routers() {
        let status = internal_told(router.clone(), "/v1/status").await;
        assert_eq!(
            (status.status, status.body["state"].as_str()),
            (200, Some("serving")),
            "{name}: {}",
            status.body
        );
        let live = internal_told(router, "/v1/live").await;
        assert_eq!(
            (live.status, live.body.clone()),
            (200, json!({"state": "serving"})),
            "{name}"
        );
    }
    s.stop_writer().await;
    s.until_state("stopped").await;
    for (name, router) in routers() {
        internal_told(router.clone(), "/v1/status")
            .await
            .refused("stopped", "unknown");
        let live = internal_told(router, "/v1/live").await;
        assert_eq!(
            (live.status, live.body.clone()),
            (200, json!({"state": "stopped"})),
            "{name}"
        );
    }
}

#[tokio::test]
async fn the_auth_proxy_carries_retry_after_and_answers_stopped_once_the_lease_is_lost() {
    let s = server().await;
    let dead = fbx_test_db::own_loopback();
    let proxy = fbx_api::auth::Proxy::new(
        fbx_api::auth::Kratos {
            public: format!("http://{dead}").parse().expect("a URL"),
            admin: format!("http://{dead}").parse().expect("a URL"),
        },
        Arc::new(s.app.clone()),
    )
    .expect("the proxy builds");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let front = listener.local_addr().expect("an address");
    let router = proxy
        .router()
        .into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, router).await.expect("serves") });
    let whoami = || async {
        let (status, headers, bytes) = s
            .http
            .send_with_headers(front, "GET", "/auth/sessions/whoami", &[], Vec::new())
            .await;
        told(status, &headers, &bytes)
    };
    whoami().await.refused("unavailable", "unknown");
    s.stop_writer().await;
    whoami().await.refused("stopped", "unknown");
}

#[test]
fn every_503_is_built_by_the_unavailable_module() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found = Vec::new();
    for entry in std::fs::read_dir(&src).expect("src") {
        let path = entry.expect("an entry").path();
        if path.file_name().is_some_and(|n| n == "unavailable.rs")
            || path.extension().is_none_or(|e| e != "rs")
        {
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("a source file");
        for (n, line) in text.lines().enumerate() {
            if line.contains("SERVICE_UNAVAILABLE")
                || line.contains("(503,")
                || line.contains("from_u16(503")
            {
                found.push(format!("{}:{}: {}", path.display(), n + 1, line.trim()));
            }
        }
    }
    assert!(
        found.is_empty(),
        "a 503 made outside fbx_api::unavailable may lack its code, Retry-After or outcome: {found:#?}"
    );
}

#[test]
fn the_internal_503s_carry_their_code_and_outcome() {
    for (error, code) in [
        (CustodyError::Backup, "backup"),
        (
            CustodyError::Failed("the journal".to_owned()),
            "unavailable",
        ),
    ] {
        let (status, body) = fbx_api::internal_protocol::error_answer(&error);
        assert_eq!(
            (status, body["code"].as_str(), body["outcome"].as_str()),
            (503, Some(code), Some("unknown")),
            "{body}"
        );
    }
}

#[tokio::test]
async fn a_backup_position_not_yet_known_carries_retry_after_and_its_outcome() {
    let p = parts().await;
    let db = JournalDb::connect(&p.journal_url, "http", p.lease)
        .await
        .expect("the lease is free");
    let writer = Writer::start(db, p.store.clone(), G1, now_micros(), TEST_CLOCK_ERROR_NS)
        .await
        .expect("start");
    let s = Box::pin(serve_writer_with(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
        BackupSource::Verifier("backup".to_owned()),
    ))
    .await;
    s.until_state("serving").await;
    s.open("/v1/backup-position")
        .await
        .refused("backup", "unknown");
}

async fn seeded(p: &Parts, segments: u32) -> Writer {
    let db = JournalDb::connect(&p.journal_url, "http", p.lease)
        .await
        .expect("the lease is free");
    let mut writer = Writer::start(db, p.store.clone(), G1, now_micros(), TEST_CLOCK_ERROR_NS)
        .await
        .expect("start");
    writer
        .handle(Request::OpenAccount(A), now_micros(), None)
        .await
        .expect("open");
    archive_all(&mut writer).await;
    for day in 1..segments {
        writer
            .handle(Request::Faucet(A, day), now_micros(), None)
            .await
            .expect("faucet");
        archive_all(&mut writer).await;
    }
    writer
}

async fn nth_segment(p: &Parts, nth: i64) -> SegmentKey {
    let row = connect(&p.journal_admin)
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

fn walk_lines() -> (
    impl Fn(&str) + Send + Sync + 'static,
    tokio::sync::mpsc::UnboundedReceiver<String>,
) {
    let (lines, rx) = tokio::sync::mpsc::unbounded_channel();
    (
        move |line: &str| {
            let _ = lines.send(line.to_owned());
        },
        rx,
    )
}

async fn next_walk(rx: &mut tokio::sync::mpsc::UnboundedReceiver<String>) -> u64 {
    let line = tokio::time::timeout(Duration::from_secs(20), rx.recv())
        .await
        .expect("a walk within 20 s")
        .expect("a line");
    let checked = line
        .strip_prefix("archive walk: ")
        .and_then(|rest| rest.split_once(" checked, "))
        .map(|(n, _)| n.parse::<u64>().expect("a count"));
    checked.unwrap_or_else(|| panic!("not a walk line: {line}"))
}

#[tokio::test]
async fn startup_archive_walk_controls_operator_rail_resume() {
    Box::pin(operator_resume_after_walk(false)).await;
}

#[tokio::test]
async fn startup_archive_walk_breach_keeps_operator_rail_resume_refused() {
    Box::pin(operator_resume_after_walk(true)).await;
}

async fn operator_resume_after_walk(corrupt: bool) {
    let p = parts().await;
    let (cut, _) = pilot_records()
        .into_iter()
        .enumerate()
        .skip_while(|(_, record)| !matches!(record.body, Body::RegionLossRecovery { .. }))
        .find(|(_, record)| {
            matches!(&record.body, Body::Custody(CustodyEvent::Pilot(event))
                if matches!(event.as_ref(), PilotEvent::Kind(PilotKind::RailResumed { .. })))
        })
        .expect("the first two-key resume after recovery");
    let (mut writer, records) = pilot_writer(&p, cut).await;
    let record = record_json(&records[cut]);
    let resume = &record["body"];
    archive_all(&mut writer).await;
    let head = writer.head();
    let key = nth_segment(&p, 0).await;
    if corrupt {
        s3_at(&env("FBX_TEST_S3_ENDPOINT"))
            .delete_object()
            .bucket(&p.bucket)
            .key(key.to_string())
            .send()
            .await
            .expect("hide the first archived segment");
    }
    let (s, clock) = Box::pin(pilot_server(p, writer)).await;
    let post = || {
        internal_call(
            fbx_api::internal::operator_api(s.app.service_handle()),
            "POST",
            "/operator/v1/pilot/rail_resumed",
            Some(resume),
        )
    };
    let (status, answer) = ticking(&clock, post()).await;
    assert_eq!(
        status, 409,
        "resume while the startup audit is pending: {answer}"
    );
    assert_eq!(
        answer["reason"],
        "the rail stays paused until this exchange finishes checking the archive from the beginning"
    );

    let (report, mut lines) = walk_lines();
    let walk = tokio::spawn(s.app.archive_walk(
        s.parts.journal_url.clone(),
        s.parts.store.clone(),
        Arc::clone(&clock),
        report,
    ));
    if corrupt {
        let ended = tokio::time::timeout(Duration::from_secs(20), walk)
            .await
            .expect("the walk ends on the breach")
            .expect("the walk task");
        assert!(
            ended.contains("integrity breach") && ended.contains(&key.to_string()),
            "{ended}"
        );
        let (status, answer) = ticking(&clock, post()).await;
        assert_eq!(
            status, 503,
            "the stopped exchange refuses the same resume: {answer}"
        );
        let reader = ArchiveReader::connect(&s.parts.journal_url)
            .await
            .expect("a reader");
        assert_eq!(
            reader
                .walk_mark()
                .await
                .expect("the mark")
                .breach
                .map(|b| b.key),
            Some(key)
        );
    } else {
        assert!(ticking(&clock, next_walk(&mut lines)).await > 0);
        let (status, answer) = ticking(&clock, post()).await;
        assert_eq!(
            status, 200,
            "a clean startup audit opens the gate: {answer}"
        );
        assert!(
            answer["position"]["seq"]
                .as_u64()
                .is_some_and(|seq| seq > head.seq())
        );
        assert_eq!(answer["first"], true);
        walk.abort();
        s.app.shutdown().await.expect("release the writer lease");
    }
}

#[tokio::test]
async fn the_operator_listener_serves_no_test_only_rail_resume_route() {
    let p = parts().await;
    let (writer, _) = pilot_writer(&p, pilot_records().len()).await;
    let (s, clock) = pilot_server(p, writer).await;
    for body in [json!({}), json!({"rail": "BTC/bitcoin"})] {
        let (status, _) = ticking(
            &clock,
            internal_call(
                fbx_api::internal::operator_api(s.app.service_handle()),
                "POST",
                "/operator/v1/rail_resume",
                Some(&body),
            ),
        )
        .await;
        assert_eq!(status, 404, "{body}: the probe route is not served");
    }
    assert!(
        !fbx_api::internal::operator_calls()
            .iter()
            .any(|(_, path)| *path == "/operator/v1/rail_resume"),
        "the route list names no probe route"
    );
}

async fn guarded_live(
    clock: &Arc<ManualClock>,
    public: &axum::Router,
) -> (u16, Value, Option<String>) {
    guarded_get(clock, public, "/v1/live").await
}

async fn guarded_get(
    clock: &Arc<ManualClock>,
    public: &axum::Router,
    path: &str,
) -> (u16, Value, Option<String>) {
    use axum::body::Body as HttpBody;
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let request = axum::http::Request::builder()
        .method("GET")
        .uri(path)
        .body(HttpBody::empty())
        .expect("request");
    let response = ticking(clock, public.clone().oneshot(request))
        .await
        .expect("response");
    let status = response.status().as_u16();
    let wait = response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let body = response
        .into_body()
        .collect()
        .await
        .expect("a body")
        .to_bytes();
    (
        status,
        serde_json::from_slice(&body).unwrap_or(Value::Null),
        wait,
    )
}

#[tokio::test]
async fn a_restored_exchange_answers_recovering_until_every_rail_is_paused_and_then_removes_its_marker()
 {
    let p = parts().await;
    let (writer, _) = pilot_writer(&p, pilot_records().len()).await;
    let rails: Vec<String> = writer.custody_rails().into_iter().map(|r| r.id).collect();
    assert!(
        rails.len() >= 3,
        "the vector journal has several rails: {rails:?}"
    );
    let (s, clock) = pilot_server(p, writer).await;
    let (_, identity) = ticking(&clock, operator_identity(&s)).await;
    let pin = fbx_operator::Pin::parse(&identity.to_string()).expect("a pin");
    let dir = tempfile::tempdir().expect("a directory");
    fbx_api::recovery::mark(dir.path()).expect("the marker");
    let public = fbx_api::recovery::guard(
        s.app.router(),
        dir.path(),
        true,
        rails.clone(),
        true,
        s.app.service_handle(),
    )
    .expect("a guarded router");
    let marker = dir.path().join("recovery-pending");
    for (nonce, rail) in (0x4000_u128..).zip(&rails) {
        let (status, body, _) = guarded_live(&clock, &public).await;
        assert_eq!(
            (status, body["state"].as_str()),
            (200, Some("recovering")),
            "before {rail} is paused, live says the process answers and is recovering: {body}"
        );
        let (status, body, wait) = guarded_get(&clock, &public, "/v1/status").await;
        assert_eq!(
            (status, body["code"].as_str(), body["outcome"].as_str()),
            (503, Some("recovering"), Some("not_applied")),
            "before {rail} is paused: {body}"
        );
        assert!(wait.is_some(), "the refusal carries Retry-After");
        assert_eq!(
            body["state"], "recovering",
            "the status words the page reads: {body}"
        );
        assert!(marker.exists(), "the marker stays while {rail} runs");
        let request = tool_record(&pin, "rail_paused", &[("rail", rail)], nonce, &[1]);
        let (status, answer) = ticking(
            &clock,
            post_json(
                fbx_api::internal::operator_api(s.app.service_handle()),
                "/operator/v1/pilot/rail_paused",
                request.body.clone(),
            ),
        )
        .await;
        assert_eq!(status, 200, "{rail}: one key pauses it: {answer}");
    }
    let (status, body, _) = guarded_get(&clock, &public, "/v1/status").await;
    assert_eq!(status, 200, "every rail is paused: {body}");
    assert!(
        !marker.exists(),
        "the marker goes when the last rail is paused"
    );
}

async fn guarded_call(
    clock: &Arc<ManualClock>,
    router: &axum::Router,
    method: &str,
    path: &str,
) -> (u16, Value) {
    ticking(clock, internal_call(router.clone(), method, path, None)).await
}

async fn closed_while_recovering(
    clock: &Arc<ManualClock>,
    name: &str,
    router: &axum::Router,
    calls: &[(&'static str, &'static str)],
    open: &[(&str, &str)],
) {
    assert!(!calls.is_empty(), "{name} lists its calls");
    for (method, path) in calls.iter().copied().chain([("GET", "/v1/status")]) {
        if open.contains(&(method, path)) {
            continue;
        }
        let (status, body) = guarded_call(clock, router, method, path).await;
        assert_eq!(
            (
                status,
                body["code"].as_str(),
                body["state"].as_str(),
                body["outcome"].as_str()
            ),
            (
                503,
                Some("recovering"),
                Some("recovering"),
                Some("not_applied")
            ),
            "{name} {method} {path} answers recovering while a rail runs: {body}"
        );
    }
    let (status, body) = guarded_call(clock, router, "GET", "/v1/live").await;
    assert_eq!(
        (status, body["state"].as_str()),
        (200, Some("recovering")),
        "{name}: live says the process answers: {body}"
    );
}

async fn custody_withdrawals(
    clock: &Arc<ManualClock>,
    custody: &axum::Router,
    rail: &str,
) -> (u16, Value) {
    guarded_call(
        clock,
        custody,
        "GET",
        &format!("/internal/v1/withdrawals?rail={rail}"),
    )
    .await
}

async fn named_money_calls_closed(clock: &Arc<ManualClock>, custody: &axum::Router) {
    for path in [
        "/internal/v1/withdrawals?rail=BTC/bitcoin",
        "/internal/v1/authorize",
        "/internal/v1/credit",
        "/internal/v1/broadcast",
        "/internal/v1/sent",
    ] {
        let method = if path.contains("withdrawals") {
            "GET"
        } else {
            "POST"
        };
        let (status, body) = guarded_call(clock, custody, method, path).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (503, Some("recovering")),
            "custody {path} is closed: {body}"
        );
    }
}

async fn serving_after_the_pauses(clock: &Arc<ManualClock>, name: &str, router: &axum::Router) {
    let (status, body) = guarded_call(clock, router, "GET", "/v1/live").await;
    assert_eq!(
        (status, body["state"].as_str()),
        (200, Some("serving")),
        "{name}: live after the pauses: {body}"
    );
}

#[tokio::test]
async fn a_restored_exchange_closes_every_public_route_feedback_included_until_every_rail_is_paused()
 {
    let p = parts().await;
    let (writer, _) = pilot_writer(&p, pilot_records().len()).await;
    let rails: Vec<String> = writer.custody_rails().into_iter().map(|r| r.id).collect();
    let (s, clock) = pilot_server(p, writer).await;
    let dir = tempfile::tempdir().expect("a directory");
    fbx_api::recovery::mark(dir.path()).expect("the marker");
    let guard =
        fbx_api::recovery::Guard::new(dir.path(), true, rails, true, s.app.service_handle())
            .expect("a guard");
    let public = guard.public(s.app.router());
    for (method, path) in [
        ("POST", "/v1/feedback"),
        ("POST", "/v1/page-error"),
        ("GET", "/v1/status"),
        ("GET", "/v1/markets"),
        ("GET", "/v1/balance"),
        ("GET", "/v1/deposit-address"),
        ("GET", "/v1/rails"),
        ("GET", "/v1/deposits"),
        ("POST", "/v1/withdrawals"),
        ("GET", "/v1/withdrawals"),
        ("DELETE", "/v1/withdrawals/1"),
        ("GET", "/v1/orders/open"),
        ("POST", "/v1/orders"),
        ("DELETE", "/v1/orders"),
        ("PATCH", "/v1/orders/1"),
        ("DELETE", "/v1/orders/1"),
        ("GET", "/v1/history"),
    ] {
        let (status, body) = guarded_call(&clock, &public, method, path).await;
        assert_eq!(
            (status, body["code"].as_str(), body["outcome"].as_str()),
            (503, Some("recovering"), Some("not_applied")),
            "public {method} {path} answers recovering while a rail runs: {body}"
        );
    }
}

#[tokio::test]
async fn a_restored_exchange_closes_every_call_on_every_internal_listener_but_the_pause_until_every_rail_is_paused()
 {
    let p = parts().await;
    let (writer, _) = pilot_writer(&p, pilot_records().len()).await;
    let rails: Vec<String> = writer.custody_rails().into_iter().map(|r| r.id).collect();
    let (s, clock) = pilot_server(p, writer).await;
    let dir = tempfile::tempdir().expect("a directory");
    fbx_api::recovery::mark(dir.path()).expect("the marker");
    let guard = fbx_api::recovery::Guard::new(
        dir.path(),
        true,
        rails.clone(),
        true,
        s.app.service_handle(),
    )
    .expect("a guard");
    let custody = guard.custody(fbx_api::internal::custody_api(s.app.service_handle()));
    let operator = guard.operator(fbx_api::internal::operator_api(s.app.service_handle()));
    let verifier = guard.verifier(fbx_api::internal::verifier_api(s.app.service_handle()));
    let open = fbx_api::recovery::OPERATOR_OPEN;
    assert_eq!(
        open.to_vec(),
        vec![
            ("GET", "/operator/v1/identity"),
            ("POST", "/operator/v1/pilot/rail_paused")
        ],
        "only the pin read and the one-key pause stay open"
    );
    let listeners = [
        ("custody", &custody, fbx_api::internal::custody_calls()),
        ("operator", &operator, fbx_api::internal::operator_calls()),
        ("verifier", &verifier, fbx_api::internal::verifier_calls()),
    ];
    for (name, router, calls) in &listeners {
        let kept_open: &[(&str, &str)] = if *name == "operator" { &open } else { &[] };
        closed_while_recovering(&clock, name, router, calls, kept_open).await;
    }
    named_money_calls_closed(&clock, &custody).await;
    let (status, identity) = guarded_call(&clock, &operator, "GET", "/operator/v1/identity").await;
    assert_eq!(status, 200, "the pin read stays open: {identity}");
    let pin = fbx_operator::Pin::parse(&identity.to_string()).expect("a pin");
    let resume = tool_record(
        &pin,
        "rail_resumed",
        &[("rail", &rails[0])],
        0x6100,
        &[0, 1],
    );
    let (status, answer) = ticking(
        &clock,
        post_json(
            operator.clone(),
            "/operator/v1/pilot/rail_resumed",
            resume.body.clone(),
        ),
    )
    .await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (503, Some("recovering")),
        "a two-key resume is closed while recovering: {answer}"
    );
    for (nonce, rail) in (0x6000_u128..).zip(&rails) {
        let (status, body) = custody_withdrawals(&clock, &custody, rail).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (503, Some("recovering")),
            "custody withdrawals stay closed before {rail} is paused: {body}"
        );
        let request = tool_record(&pin, "rail_paused", &[("rail", rail)], nonce, &[1]);
        let (status, answer) = ticking(
            &clock,
            post_json(
                operator.clone(),
                "/operator/v1/pilot/rail_paused",
                request.body.clone(),
            ),
        )
        .await;
        assert_eq!(status, 200, "{rail}: one key pauses it: {answer}");
    }
    for rail in &rails {
        let (status, body) = custody_withdrawals(&clock, &custody, rail).await;
        assert_eq!(
            status, 200,
            "custody withdrawals for {rail} after the pauses: {body}"
        );
    }
    for (name, router, _) in &listeners {
        serving_after_the_pauses(&clock, name, router).await;
    }
    assert!(
        !dir.path().join("recovery-pending").exists(),
        "the marker goes when the last rail is paused"
    );
}

#[tokio::test]
async fn the_recovery_gate_changes_nothing_without_a_marker_or_without_rails() {
    let p = parts().await;
    let (writer, _) = pilot_writer(&p, pilot_records().len()).await;
    let rails: Vec<String> = writer.custody_rails().into_iter().map(|r| r.id).collect();
    let (s, clock) = pilot_server(p, writer).await;
    let dir = tempfile::tempdir().expect("a directory");
    let unmarked = fbx_api::recovery::guard(
        s.app.router(),
        dir.path(),
        true,
        rails,
        true,
        s.app.service_handle(),
    )
    .expect("a router");
    assert_eq!(
        guarded_live(&clock, &unmarked).await.0,
        200,
        "no marker, unpaused rails"
    );
    fbx_api::recovery::mark(dir.path()).expect("the marker");
    let railless = fbx_api::recovery::guard(
        s.app.router(),
        dir.path(),
        false,
        Vec::new(),
        false,
        s.app.service_handle(),
    )
    .expect("a router");
    assert_eq!(
        guarded_live(&clock, &railless).await.0,
        200,
        "no rails to pause"
    );
    assert!(
        !dir.path().join("recovery-pending").exists(),
        "a journal without rails drops the marker"
    );
    fbx_api::recovery::mark(dir.path()).expect("the marker");
    let refused = fbx_api::recovery::guard(
        s.app.router(),
        dir.path(),
        true,
        vec!["BTC/bitcoin".to_owned()],
        false,
        s.app.service_handle(),
    );
    assert!(
        refused
            .err()
            .is_some_and(|why| why.contains("FBX_OPERATOR_LISTEN")),
        "no operator listener, no way to open"
    );
}

#[tokio::test]
async fn the_archive_walk_records_a_breach_and_the_writer_stops_trading() {
    let p = parts().await;
    let writer = seeded(&p, 5).await;
    let key = nth_segment(&p, 1).await;
    s3_at(&env("FBX_TEST_S3_ENDPOINT"))
        .delete_object()
        .bucket(&p.bucket)
        .key(key.to_string())
        .send()
        .await
        .expect("a lock allows a delete marker");
    let clock = Arc::new(SystemClock::with_health(HEALTHY));
    let s = Box::pin(serve_writer(p, Arc::clone(&clock), config(), writer)).await;
    let b = trader(&s, B).await;
    let (report, _lines) = walk_lines();
    let walk = tokio::spawn(s.app.archive_walk(
        s.parts.journal_url.clone(),
        s.parts.store.clone(),
        clock,
        report,
    ));
    let ended = tokio::time::timeout(Duration::from_secs(20), walk)
        .await
        .expect("the walk ends on the breach")
        .expect("the walk task");
    assert!(
        ended.contains("integrity breach") && ended.contains(&key.to_string()),
        "the walk ends naming the breach and its key: {ended}"
    );
    let cause = tokio::time::timeout(Duration::from_secs(20), s.app.stopped())
        .await
        .expect("the writer stops");
    assert!(
        cause.contains(&key.to_string()),
        "the stop's cause, which the process logs as it exits, names the key: {cause}"
    );
    let (_, v) = until("a stopped answer", || async {
        let (status, v) = s.call(&b, "GET", "/v1/balance", Value::Null).await;
        (status == 503 && v["code"] == "stopped").then_some((status, v))
    })
    .await;
    assert_eq!(v["message"], "the writer has stopped", "{v}");
    let mark = ArchiveReader::connect(&s.parts.journal_url)
        .await
        .expect("a reader")
        .walk_mark()
        .await
        .expect("the mark");
    assert_eq!(mark.breach.map(|b| b.key), Some(key));
}

#[tokio::test]
async fn the_archive_walk_judges_expiry_by_the_service_clock() {
    let p = parts().await;
    let writer = seeded(&p, 5).await;
    let key = nth_segment(&p, 1).await;
    s3_at(&env("FBX_TEST_S3_ENDPOINT"))
        .delete_object()
        .bucket(&p.bucket)
        .key(key.to_string())
        .send()
        .await
        .expect("a lock allows a delete marker");
    let expiry = Duration::from_hours(48);
    let past = now_micros().get()
        + u64::try_from((expiry + fbx_budget::RETENTION_DAY).as_micros()).expect("in range");
    let clock = Arc::new(ManualClock::new(UtcMicros::new(past), HEALTHY));
    let s = Box::pin(serve_writer(p, Arc::clone(&clock), config(), writer)).await;
    let (report, mut lines) = walk_lines();
    let _walk = tokio::spawn(s.app.archive_walk(
        s.parts.journal_url.clone(),
        s.parts.store.clone().with_expiry(expiry),
        Arc::clone(&clock),
        report,
    ));
    let line = tokio::time::timeout(Duration::from_secs(20), lines.recv())
        .await
        .expect("a walk within 20 s")
        .expect("a line");
    assert!(
        line.starts_with("archive walk: ") && line.contains(" checked, 1 expired, "),
        "on a service clock past the expiry the missing segment is expired, not a breach: {line}"
    );
    let mark = ArchiveReader::connect(&s.parts.journal_url)
        .await
        .expect("a reader")
        .walk_mark()
        .await
        .expect("the mark");
    assert_eq!(mark.breach, None, "no breach is recorded");
}

#[tokio::test]
async fn a_walk_page_the_writer_cannot_record_is_retried_and_trading_goes_on() {
    let p = parts().await;
    let writer = seeded(&p, 5).await;
    connect(&p.journal_admin)
        .await
        .batch_execute(&format!(
            "REVOKE EXECUTE ON FUNCTION public.fbx_note_walk(bigint, bigint, bytea, bigint, bytea, text) FROM \"{}\"",
            p.role
        ))
        .await
        .expect("the writer may no longer record the walk");
    let clock = Arc::new(SystemClock::with_health(HEALTHY));
    let s = Box::pin(serve_writer(p, Arc::clone(&clock), config(), writer)).await;
    let b = trader(&s, B).await;
    let (report, mut lines) = walk_lines();
    let walk = tokio::spawn(s.app.archive_walk(
        s.parts.journal_url.clone(),
        s.parts.store.clone(),
        clock,
        report,
    ));
    let line = tokio::time::timeout(Duration::from_secs(20), lines.recv())
        .await
        .expect("a walk line within 20 s")
        .expect("a line");
    assert!(
        line.starts_with("archive walk: failed, tried again in "),
        "a page the writer cannot record is a retry: {line}"
    );
    assert!(!walk.is_finished(), "the walk goes on");
    let (status, v) = s.call(&b, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 200, "trading goes on: {v}");
}

#[tokio::test]
async fn the_archive_walk_runs_at_start_and_on_the_next_utc_hour() {
    const DAY: u64 = 86_400_000_000;
    const HOUR: u64 = 3_600_000_000;
    let p = parts().await;
    let writer = seeded(&p, 5).await;
    let start = UtcMicros::new((now_micros().get() / DAY + 1) * DAY + HOUR);
    let clock = Arc::new(ManualClock::new(start, HEALTHY));
    let s = Box::pin(serve_writer(p, Arc::clone(&clock), config(), writer)).await;
    let (report, mut lines) = walk_lines();
    let _walk = tokio::spawn(s.app.archive_walk(
        s.parts.journal_url.clone(),
        s.parts.store.clone(),
        Arc::clone(&clock),
        report,
    ));
    let first = next_walk(&mut lines).await;
    assert!(
        first >= 5,
        "the start's walk compares every seeded segment: {first}"
    );
    clock.advance(Duration::from_micros(HOUR - 1_000));
    let early = tokio::time::timeout(Duration::from_millis(500), lines.recv()).await;
    assert!(
        early.is_err(),
        "no walk before 02:00 UTC on the service clock: {early:?}"
    );
    let reader = ArchiveReader::connect(&s.parts.journal_url)
        .await
        .expect("a reader");
    clock.advance(Duration::from_millis(1));
    let second = next_walk(&mut lines).await;
    let through = reader
        .walk_mark()
        .await
        .expect("the mark")
        .through
        .expect("walked")
        .position
        .seq();
    let walked: i64 = connect(&s.parts.journal_admin)
        .await
        .query_one(
            "SELECT count(*) FROM segment WHERE last <= $1",
            &[&i64::try_from(through).expect("a sequence")],
        )
        .await
        .expect("a count")
        .get(0);
    assert_eq!(
        first + second,
        u64::try_from(walked).expect("a count"),
        "the hourly walk starts where the first ended: {first} then {second}"
    );
}

async fn band_server() -> (Server, Arc<ManualClock>, Arc<FixedFeed>) {
    band_server_on(RecordFormat::One).await
}

async fn band_server_on(format: RecordFormat) -> (Server, Arc<ManualClock>, Arc<FixedFeed>) {
    band_server_every(format, Duration::from_hours(1)).await
}

async fn band_server_every(
    format: RecordFormat,
    seal_interval: Duration,
) -> (Server, Arc<ManualClock>, Arc<FixedFeed>) {
    let p = parts().await;
    let writer = if format == RecordFormat::Two {
        traders_format_2_writer(&p).await
    } else {
        let db = JournalDb::connect(&p.journal_url, "http", p.lease)
            .await
            .expect("the lease is free");
        Writer::start(db, p.store.clone(), G1, now_micros(), TEST_CLOCK_ERROR_NS)
            .await
            .expect("start")
    };
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let feed = Arc::new(FixedFeed::new(None));
    let s = Box::pin(serve_writer_with_feed(
        p,
        Arc::clone(&clock),
        config(),
        writer,
        BackupSource::None,
        ServiceConfig {
            seal_interval,
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
        Arc::clone(&feed),
    ))
    .await;
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    ticking(&clock, tokio::time::sleep(fbx_budget::TICK * 2)).await;
    (s, clock, feed)
}

/// Waits for two service turns after the call: a reply comes from a turn's dispatch and that
/// turn publishes after it, so the second reply follows the first turn's publication.
async fn after_a_published_turn(s: &Server) {
    for _ in 0..2 {
        s.app.journal_head().await.expect("the service answers");
    }
}

#[tokio::test]
async fn markets_states_the_reference_its_time_and_the_prices_accepted_now() {
    let (s, clock, feed) = band_server().await;
    let at = clock.now_utc();
    feed.set(Some(quote_at(5_946_003, at)));
    after_a_published_turn(&s).await;
    let v = markets_of(&s).await;
    assert_eq!(
        v["reference"],
        json!({"price": "59460.03", "time": time_text(at)}),
        "{v}"
    );
    assert_eq!(v["collar_percent"], "10", "{v}");
    assert_eq!(
        v["accepted"],
        json!({"buy_max": "65406.03", "sell_min": "53514.03"}),
        "a 10% collar on 5,946,003 ticks: 6,540,603.3 rounds down for a buy, 5,351,402.7 up for a sell: {v}"
    );
}

#[tokio::test]
async fn markets_says_no_reference_when_the_exchange_has_none() {
    let (s, _clock, feed) = band_server().await;
    feed.set(None);
    after_a_published_turn(&s).await;
    let v = markets_of(&s).await;
    assert_eq!(v["reference"], Value::Null, "{v}");
    assert_eq!(v["accepted"], Value::Null, "{v}");
    assert_eq!(v["collar_percent"], "10", "{v}");
}

fn outside_fields(v: &Value) -> (Option<Value>, Option<Value>) {
    (v.get("outside").cloned(), v.get("outside_reason").cloned())
}

fn seconds_before(clock: &ManualClock, seconds: u64) -> UtcMicros {
    UtcMicros::new(
        clock
            .now_utc()
            .get()
            .saturating_sub(micros_of(Duration::from_secs(seconds))),
    )
}

#[tokio::test]
async fn markets_outside_states_the_feeds_mid_its_time_and_its_age() {
    let (s, clock, feed) = band_server().await;
    let read = seconds_before(&clock, 3);
    feed.set(Some(quote_at(6_000_000, read)));
    after_a_published_turn(&s).await;
    let v = markets_of(&s).await;
    assert_eq!(
        outside_fields(&v),
        (
            Some(json!({"price": "60000", "time": time_text(read), "age_ms": 3000})),
            Some(Value::Null),
        ),
        "{v}"
    );
}

#[tokio::test]
async fn markets_outside_is_null_with_the_reason_none_when_the_feed_has_no_quote() {
    let (s, clock, feed) = band_server().await;
    feed.set(None);
    after_a_published_turn(&s).await;
    let v = markets_of(&s).await;
    assert_eq!(
        outside_fields(&v),
        (Some(Value::Null), Some(json!("none"))),
        "no quote: {v}"
    );
    feed.set(Some(quote_at(0, clock.now_utc())));
    after_a_published_turn(&s).await;
    let v = markets_of(&s).await;
    assert_eq!(
        outside_fields(&v),
        (Some(Value::Null), Some(json!("none"))),
        "a zero mid is no quote: {v}"
    );
}

#[tokio::test]
async fn markets_outside_is_null_with_the_reason_stale_once_the_quote_is_10_seconds_old() {
    let (s, clock, feed) = band_server().await;
    let at = clock.now_utc();
    feed.set(Some(quote_at(6_000_000, at)));
    after_a_published_turn(&s).await;
    assert_eq!(
        outside_fields(&markets_of(&s).await).1,
        Some(Value::Null),
        "fresh first"
    );
    clock.set_now(UtcMicros::new(
        at.get() + micros_of(fbx_budget::QUOTE_AGE) - 1_000,
    ));
    let v = markets_of(&s).await;
    assert_eq!(
        outside_fields(&v),
        (
            Some(json!({"price": "60000", "time": time_text(at), "age_ms": 9999})),
            Some(Value::Null),
        ),
        "a wall step wakes no service turn, so the answer judges the quote itself: {v}"
    );
    clock.set_now(UtcMicros::new(at.get() + micros_of(fbx_budget::QUOTE_AGE)));
    let v = markets_of(&s).await;
    assert_eq!(
        outside_fields(&v),
        (Some(Value::Null), Some(json!("stale"))),
        "10 seconds old is stale, never served as current: {v}"
    );
    let old = UtcMicros::new(
        clock
            .now_utc()
            .get()
            .saturating_sub(micros_of(fbx_budget::QUOTE_AGE)),
    );
    feed.set(Some(quote_at(6_000_000, old)));
    after_a_published_turn(&s).await;
    let v = markets_of(&s).await;
    assert_eq!(
        (outside_fields(&v), v.get("reference")),
        (
            (Some(Value::Null), Some(json!("stale"))),
            Some(&Value::Null)
        ),
        "a quote published already stale: {v}"
    );
}

#[tokio::test]
async fn markets_outside_is_null_with_the_reason_clock_while_the_clock_is_in_a_fault() {
    let (s, clock, feed) = band_server().await;
    let at = clock.now_utc();
    feed.set(Some(quote_at(6_000_000, at)));
    after_a_published_turn(&s).await;
    assert_eq!(
        outside_fields(&markets_of(&s).await).1,
        Some(Value::Null),
        "fresh first"
    );
    clock.set_health(ClockHealth {
        synced: false,
        ..HEALTHY
    });
    let v = markets_of(&s).await;
    assert_eq!(
        outside_fields(&v),
        (Some(Value::Null), Some(json!("clock"))),
        "an untrusted clock cannot judge the quote fresh: {v}"
    );
    clock.set_health(HEALTHY);
    let v = markets_of(&s).await;
    assert_eq!(
        outside_fields(&v),
        (
            Some(json!({"price": "60000", "time": time_text(at), "age_ms": 0})),
            Some(Value::Null),
        ),
        "a trusted clock again: {v}"
    );
}

#[tokio::test]
async fn markets_outside_is_null_with_the_reason_unusable_for_a_quote_over_1_second_ahead() {
    let (s, clock, feed) = band_server().await;
    let ahead = UtcMicros::new(clock.now_utc().get() + micros_of(fbx_budget::QUOTE_AHEAD) + 1);
    feed.set(Some(quote_at(6_000_000, ahead)));
    after_a_published_turn(&s).await;
    let v = markets_of(&s).await;
    assert_eq!(
        outside_fields(&v),
        (Some(Value::Null), Some(json!("unusable"))),
        "{v}"
    );
}

fn ticks_of(text: &Value) -> u64 {
    let text = text.as_str().expect("a decimal string");
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let cents = format!("{fraction:0<2}");
    assert_eq!(cents.len(), 2, "{text} has at most two decimal places");
    format!("{whole}{cents}")
        .parse()
        .expect("a whole number of ticks")
}

#[tokio::test]
async fn the_prices_markets_accepts_now_are_the_engines_own_edges() {
    let (s, clock, feed) = band_server().await;
    let mut keys = Vec::new();
    for account in [A, B] {
        ticking(&clock, s.app.open_account(account))
            .await
            .expect("provisioned");
        let key = s.key(account, Scope::Trade, &[]).await;
        let (status, v) = ticking(&clock, s.call(&key, "POST", "/v1/faucet", Value::Null)).await;
        assert_eq!(status, 200, "{v}");
        keys.push(key);
    }
    feed.set(Some(quote_at(5_946_003, clock.now_utc())));
    after_a_published_turn(&s).await;
    let v = markets_of(&s).await;
    let buy_max = ticks_of(&v["accepted"]["buy_max"]);
    let sell_min = ticks_of(&v["accepted"]["sell_min"]);
    for (key, client_id, side, price, want) in [
        (&keys[0], 1, "buy", buy_max + 1, Some("collar")),
        (&keys[0], 2, "buy", buy_max, None),
        (&keys[1], 3, "sell", sell_min - 1, Some("collar")),
        (&keys[1], 4, "sell", sell_min, None),
    ] {
        feed.set(Some(quote_at(5_946_003, clock.now_utc())));
        let (status, answer) = ticking(
            &clock,
            s.call(key, "POST", "/v1/orders", order(client_id, side, price, 1)),
        )
        .await;
        match want {
            Some(code) => assert_eq!(
                (status, answer["code"].clone()),
                (409, json!(code)),
                "a {side} at {price} ticks: {answer}"
            ),
            None => assert_eq!(
                (status, answer["reply"].clone()),
                (200, json!("accepted")),
                "a {side} at {price} ticks: {answer}"
            ),
        }
    }
}

/// A format-2 launch with A holding 1,000 USDT and B 1 BTC, credited through custody: under
/// format 2 the faucet draws on the houses, which hold nothing here.
async fn traders_format_2_writer(p: &Parts) -> Writer {
    let mut writer = custody_writer_with_extra_rails(p, true).await;
    let rail = "USDT/ethereum-anvil";
    let address = "0xdepositaddressforaccountaaaaaaaaaaaaaaaa";
    writer.request_address(A, rail).expect("ask");
    writer
        .address(A, rail, address.to_owned(), now_micros())
        .await
        .expect("address");
    let identity = fbx_journal::Identity {
        amount: 1_000_000_000_u128.into(),
        k: 0,
        network: "ethereum-anvil".to_owned(),
        to: address.to_owned(),
        token: Some("0x5FbDB2315678afecb367f032d93F642f64180aa3".to_owned()),
        txid: [5; 32],
    };
    writer
        .credit(
            rail,
            identity,
            fbx_journal::Block {
                hash: [2; 32],
                height: 1,
            },
            now_micros(),
        )
        .await
        .expect("credit A");
    fund_account_b(&mut writer, "BTC/bitcoin-regtest").await;
    archive_all(&mut writer).await;
    writer
}

/// A buy and a sell at 101000.00 rest under a feed mid of 100000.00; the archive is cut and the
/// next seal clears them. Until the outcome is public under spec 1 rule 13 (in the bucket and,
/// under record format 2, confirmed), `/v1/markets` serves the feed's reference and band; then
/// the clear's, at its outcome's time.
async fn a_clear_is_served_only_once_public(
    format: RecordFormat,
) -> (Server, Arc<ManualClock>, Arc<FixedFeed>) {
    let (s, clock, feed) = band_server_on(format).await;
    let mut keys = Vec::new();
    for account in [A, B] {
        if format == RecordFormat::One {
            ticking(&clock, s.app.open_account(account))
                .await
                .expect("provisioned");
        }
        let key = s.key(account, Scope::Trade, &[]).await;
        if format == RecordFormat::One {
            let (status, v) =
                ticking(&clock, s.call(&key, "POST", "/v1/faucet", Value::Null)).await;
            assert_eq!(status, 200, "{v}");
        }
        keys.push(key);
    }
    feed.set(Some(quote_at(10_000_000, clock.now_utc())));
    for (key, client_id, side) in [(&keys[0], 1, "buy"), (&keys[1], 2, "sell")] {
        let (status, v) = ticking(
            &clock,
            s.call(
                key,
                "POST",
                "/v1/orders",
                order(client_id, side, 10_100_000, 1),
            ),
        )
        .await;
        assert_eq!(
            (status, v["reply"].clone()),
            (200, json!("accepted")),
            "{v}"
        );
    }
    let hour = micros_of(Duration::from_hours(1));
    let now = clock.now_utc().get();
    let seal = (now / hour + 1) * hour;
    s.parts.cut.cut();
    feed.set(Some(quote_at(10_000_000, UtcMicros::new(seal))));
    clock.advance(Duration::from_micros(seal + 1_000 - now));
    let admin = connect(&s.parts.journal_admin).await;
    let (_, outcome) = until("the seal's clear commits", || async {
        journal_records(&admin)
            .await
            .into_iter()
            .find_map(|r| match r.body {
                Body::Outcome {
                    outcome: fbx_journal::RecordedOutcome::Clear { price, .. },
                    ..
                } => Some((
                    200,
                    json!({"price": price.ticks(), "time": time_text(r.time)}),
                )),
                _ => None,
            })
    })
    .await;
    assert_eq!(outcome["price"], 10_100_000, "{outcome}");
    after_a_published_turn(&s).await;
    let withheld = markets_of(&s).await;
    assert_eq!(
        (withheld["reference"].clone(), withheld["accepted"].clone()),
        (
            json!({"price": "100000", "time": time_text(UtcMicros::new(seal))}),
            json!({"buy_max": "110000", "sell_min": "90000"}),
        ),
        "the clear's outcome is not public yet, so the feed's reference and band are served: {withheld}"
    );
    s.parts.cut.mend();
    let (_, public) = ticking(
        &clock,
        until("the clear is served once its outcome is public", || async {
            let (status, v) = s.call_unsigned("GET", "/v1/markets").await;
            (status == 200 && v["reference"]["price"] == "101000").then_some((status, v))
        }),
    )
    .await;
    assert_eq!(
        (public["reference"].clone(), public["accepted"].clone()),
        (
            json!({"price": "101000", "time": outcome["time"]}),
            json!({"buy_max": "111100", "sell_min": "90900"}),
        ),
        "{public}"
    );
    (s, clock, feed)
}

#[tokio::test]
async fn markets_serves_a_clear_only_once_its_outcome_is_confirmed() {
    a_clear_is_served_only_once_public(RecordFormat::Two).await;
}

#[tokio::test]
async fn markets_serves_a_clear_only_once_the_bucket_has_its_outcome() {
    a_clear_is_served_only_once_public(RecordFormat::One).await;
}

#[tokio::test]
async fn markets_outside_is_the_feeds_mid_beside_a_clear_reference() {
    let (s, clock, feed) = a_clear_is_served_only_once_public(RecordFormat::One).await;
    let read = seconds_before(&clock, 3);
    feed.set(Some(quote_at(6_000_000, read)));
    after_a_published_turn(&s).await;
    let v = markets_of(&s).await;
    assert_eq!(
        v["reference"]["price"], "101000",
        "the clear is the reference: {v}"
    );
    assert_eq!(
        outside_fields(&v),
        (
            Some(json!({"price": "60000", "time": time_text(read), "age_ms": 3000})),
            Some(Value::Null),
        ),
        "the outside quote is the feed's mid, not the clear: {v}"
    );
}

const MINUTE_SEALS: Duration = Duration::from_mins(1);

async fn band_traders(s: &Server, clock: &Arc<ManualClock>, format: RecordFormat) -> Vec<Key> {
    let mut keys = Vec::new();
    for account in [A, B] {
        if format == RecordFormat::One {
            ticking(clock, s.app.open_account(account))
                .await
                .expect("provisioned");
        }
        let key = s.key(account, Scope::Trade, &[]).await;
        if format == RecordFormat::One {
            let (status, v) = ticking(clock, s.call(&key, "POST", "/v1/faucet", Value::Null)).await;
            assert_eq!(status, 200, "{v}");
        }
        keys.push(key);
    }
    keys
}

async fn rest_a_cross(
    s: &Server,
    clock: &Arc<ManualClock>,
    keys: &[Key],
    first_id: u64,
    price: u64,
) {
    for (key, client_id, side) in [
        (&keys[0], first_id, "buy"),
        (&keys[1], first_id + 1, "sell"),
    ] {
        let (status, v) = ticking(
            clock,
            s.call(key, "POST", "/v1/orders", order(client_id, side, price, 1)),
        )
        .await;
        assert_eq!(
            (status, v["reply"].clone()),
            (200, json!("accepted")),
            "{v}"
        );
    }
}

fn to_the_next_minute_seal(clock: &ManualClock, feed: &FixedFeed) -> UtcMicros {
    let every = micros_of(MINUTE_SEALS);
    let now = clock.now_utc().get();
    let seal = (now / every + 1) * every;
    feed.set(Some(quote_at(10_000_000, UtcMicros::new(seal))));
    let jump = (seal + 1_000 - now).max(micros_of(fbx_budget::TICK) + 1_000);
    clock.advance(Duration::from_micros(jump));
    UtcMicros::new(seal)
}

async fn outcomes_and_clears(admin: &Client) -> (usize, Vec<(u64, UtcMicros)>) {
    let records = journal_records(admin).await;
    let outcomes = records
        .iter()
        .filter(|r| matches!(r.body, Body::Outcome { .. }))
        .count();
    let clears = records
        .iter()
        .filter_map(|r| match r.body {
            Body::Outcome {
                outcome: fbx_journal::RecordedOutcome::Clear { price, .. },
                ..
            } => Some((price.ticks(), r.time)),
            _ => None,
        })
        .collect();
    (outcomes, clears)
}

async fn skipped_at(admin: &Client, seal: UtcMicros) -> Option<String> {
    journal_records(admin)
        .await
        .into_iter()
        .find_map(|r| match r.body {
            Body::SealSkipped { scheduled, reason } if scheduled == seal => {
                Some(format!("{reason:?}"))
            }
            _ => None,
        })
}

async fn until_outcomes(
    admin: &Client,
    what: &str,
    outcomes: usize,
    seal: UtcMicros,
) -> Vec<(u64, UtcMicros)> {
    until(what, || async {
        let (n, _) = outcomes_and_clears(admin).await;
        (n >= outcomes || skipped_at(admin, seal).await.is_some()).then_some((200, Value::Null))
    })
    .await;
    assert_eq!(
        skipped_at(admin, seal).await,
        None,
        "{what}: the seal at {seal:?} was skipped"
    );
    outcomes_and_clears(admin).await.1
}

async fn served(s: &Server) -> Value {
    after_a_published_turn(s).await;
    let v = markets_of(s).await;
    json!({"reference": v["reference"], "accepted": v["accepted"]})
}

/// Mends the cut archive with the clock untrusted, so the bucket takes the records a restart
/// inherited but no format-2 outcome among them is confirmed (`segment_confirmed` needs a
/// trusted reading), and returns the first `/v1/markets` answer once the records are in the
/// bucket; then trusts the clock again.
async fn first_answer_once_mended(s: &Server, clock: &Arc<ManualClock>) -> Value {
    clock.set_health(ClockHealth {
        synced: false,
        ..HEALTHY
    });
    s.parts.cut.mend();
    let (_, v) = ticking(
        clock,
        until("markets answers once mended", || async {
            let (status, body) = s
                .http
                .send(s.addr, "GET", "/v1/markets", &[], Vec::new())
                .await;
            (status == 200).then(|| {
                let v: Value = serde_json::from_slice(&body).expect("json");
                (
                    200,
                    json!({"reference": v["reference"], "accepted": v["accepted"]}),
                )
            })
        }),
    )
    .await;
    clock.set_health(HEALTHY);
    v
}

/// Shuts the server's service down, so its writer puts nothing more, and starts a new writer on
/// the same journal and bucket, at the manual clock's time and stamped by it, as `main.rs` starts
/// one. With `cut`, the archive is cut again once the new writer has started, so the records the
/// last writer left out of the bucket stay out.
async fn restart_band_server(
    s: Server,
    clock: &Arc<ManualClock>,
    feed: &Arc<FixedFeed>,
    cut: bool,
) -> Server {
    let Server {
        app, parts, nonce, ..
    } = s;
    app.shutdown().await.expect("the last service stops");
    drop(app);
    release_the_writer_lease(&parts).await;
    parts.cut.mend();
    let db = JournalDb::connect(&parts.journal_url, "http-restart", parts.lease)
        .await
        .expect("the lease is free");
    let stamps = Arc::clone(clock);
    let writer = Writer::start_stamped(
        db,
        parts.store.clone(),
        G1,
        clock.now_utc(),
        TEST_CLOCK_ERROR_NS,
        move || {
            let (now, health) = stamps.reading();
            health.synced.then_some((now, health.error_ns))
        },
    )
    .await
    .expect("restart");
    if cut {
        parts.cut.cut();
    }
    let s = Box::pin(serve_writer_with_feed(
        parts,
        Arc::clone(clock),
        config(),
        writer,
        BackupSource::None,
        ServiceConfig {
            seal_interval: MINUTE_SEALS,
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
        Arc::clone(feed),
    ))
    .await;
    s.nonce.store(nonce.into_inner(), Ordering::SeqCst);
    #[expect(clippy::disallowed_methods, reason = "the served loop's first steps")]
    ticking(clock, tokio::time::sleep(fbx_budget::TICK * 2)).await;
    s
}

/// A9 (plan 1zj section 4.1): a restart serves what the service would have served without it.
/// At a 1-minute seal, clear 1 at 101000.00 is public. Under a cut archive a seal with no trade
/// leaves later records out of the bucket; after a restart the bucket takes them with the clock
/// untrusted, so under format 2 none is confirmed, and the first answer serves clear 1. Clear 2
/// at 102000.00 commits under a cut; after a restart the first answer serves clear 1 under
/// format 2 (clear 2 waits for its confirmation) and clear 2 under format 1 (the bucket copy
/// makes it public); with the clock trusted, clear 2. With no clear inside rule 3's 10 minutes,
/// a restart serves the feed. Under format 1 the gate opens only once the bucket holds the
/// journal's head, so the first build's head-tagged clear was public then too: there this is a
/// guard, and format 2 is the case the first build failed.
async fn a_restart_serves_the_clear_it_served_before(format: RecordFormat) {
    let (mut s, clock, feed) = band_server_every(format, MINUTE_SEALS).await;
    let keys = aligned_band_traders(&s, &clock, &feed, format).await;
    let admin = connect(&s.parts.journal_admin).await;
    feed.set(Some(quote_at(10_000_000, clock.now_utc())));
    rest_a_cross(&s, &clock, &keys, 1, 10_100_000).await;
    archived_to_the_head(&s, &clock).await;
    let (before, _) = outcomes_and_clears(&admin).await;
    let seal = to_the_next_minute_seal(&clock, &feed);
    let clears = until_outcomes(&admin, "clear 1 commits", before + 1, seal).await;
    assert_eq!(clears.len(), 1, "{clears:?}");
    let first = json!({
        "reference": {"price": "101000", "time": time_text(clears[0].1)},
        "accepted": {"buy_max": "111100", "sell_min": "90900"},
    });
    ticking(
        &clock,
        until("clear 1 is served once public", || async {
            let v = served(&s).await;
            (v == first).then_some((200, v))
        }),
    )
    .await;

    archived_to_the_head(&s, &clock).await;
    s.parts.cut.cut();
    let (before, _) = outcomes_and_clears(&admin).await;
    let seal = to_the_next_minute_seal(&clock, &feed);
    until_outcomes(&admin, "a seal with no trade commits", before + 1, seal).await;
    s = restart_band_server(s, &clock, &feed, true).await;
    assert_eq!(
        first_answer_once_mended(&s, &clock).await,
        first,
        "after a restart with later records not yet public, the newest public clear is served"
    );

    rest_a_cross(&s, &clock, &keys, 3, 10_200_000).await;
    archived_to_the_head(&s, &clock).await;
    s.parts.cut.cut();
    let (before, _) = outcomes_and_clears(&admin).await;
    let seal = to_the_next_minute_seal(&clock, &feed);
    let clears = until_outcomes(&admin, "clear 2 commits", before + 1, seal).await;
    assert_eq!(clears.len(), 2, "{clears:?}");
    let second = json!({
        "reference": {"price": "102000", "time": time_text(clears[1].1)},
        "accepted": {"buy_max": "112200", "sell_min": "91800"},
    });
    s = restart_band_server(s, &clock, &feed, true).await;
    assert_eq!(
        first_answer_once_mended(&s, &clock).await,
        if format == RecordFormat::Two {
            first
        } else {
            second.clone()
        },
        "after a restart with the newest clear in the bucket but, under format 2, not confirmed"
    );
    ticking(
        &clock,
        until("clear 2 is served once public", || async {
            let v = served(&s).await;
            (v == second).then_some((200, v))
        }),
    )
    .await;

    clock.advance(fbx_budget::LAST_CLEAR_AGE + MINUTE_SEALS);
    s = restart_band_server(s, &clock, &feed, false).await;
    let quoted = clock.now_utc();
    feed.set(Some(quote_at(10_000_000, quoted)));
    assert_eq!(
        served(&s).await,
        json!({
            "reference": {"price": "100000", "time": time_text(quoted)},
            "accepted": {"buy_max": "110000", "sell_min": "90000"},
        }),
        "after a restart with no clear inside rule 3's window, the feed is served"
    );
}

#[tokio::test]
async fn a_restart_serves_the_clear_it_served_before_format_1() {
    a_restart_serves_the_clear_it_served_before(RecordFormat::One).await;
}

#[tokio::test]
async fn a_restart_serves_the_clear_it_served_before_format_2() {
    a_restart_serves_the_clear_it_served_before(RecordFormat::Two).await;
}

/// The statements `Writer::recent_clears` makes on a journal with `old` outcomes more than rule
/// 3's 10 minutes before 3 newer ones, none of them a clear.
async fn recent_clear_statements(old: u64) -> usize {
    let p = parts().await;
    let trace = fbx_io::trace::Trace::default();
    let db = JournalDb::connect(&p.journal_url, "http", p.lease)
        .await
        .expect("the lease is free")
        .traced(trace.clone());
    let mut writer = Writer::start(db, p.store.clone(), G1, now_micros(), TEST_CLOCK_ERROR_NS)
        .await
        .expect("start");
    let every = micros_of(MINUTE_SEALS);
    let first = now_micros().get().next_multiple_of(every);
    let newer = first + every * old + micros_of(fbx_budget::LAST_CLEAR_AGE);
    for at in (0..old)
        .map(|i| first + every * i)
        .chain((0..3).map(|i| newer + every * i))
    {
        let at = UtcMicros::new(at);
        writer
            .seal(at, at, Some(Price::new(10_000_000)))
            .await
            .expect("seal");
        writer
            .outcome(at, TEST_CLOCK_ERROR_NS)
            .await
            .expect("outcome");
    }
    trace.clear();
    let clears = writer.recent_clears(|_| true).await.expect("the read");
    assert!(clears.is_empty(), "{clears:?}");
    trace
        .events()
        .iter()
        .filter(|e| matches!(e, fbx_io::trace::Event::Op(fbx_budget::Op::Statement)))
        .count()
}

/// A10 (plan 1zj section 4.1): the start's read of the clears inside rule 3's window reads the
/// outcomes inside it and one before, however long the journal is.
#[tokio::test]
async fn the_starts_read_of_recent_clears_does_not_grow_with_the_journal() {
    let short = recent_clear_statements(3).await;
    let long = recent_clear_statements(300).await;
    assert_eq!(
        (short, long),
        (4, 4),
        "three outcomes inside the window and the first before it, at 3 and at 300 older outcomes"
    );
}

fn cache_control(headers: &axum::http::HeaderMap) -> Vec<String> {
    headers
        .get_all("cache-control")
        .iter()
        .map(|v| v.to_str().expect("ascii").to_owned())
        .collect()
}

#[tokio::test]
async fn every_markets_answer_is_no_store_without_credentials() {
    let s = server().await;
    let a = trader(&s, A).await;
    let (status, headers, body) = s
        .http
        .send_with_headers(s.addr, "GET", "/v1/markets", &[], Vec::new())
        .await;
    assert_eq!(
        (status, cache_control(&headers)),
        (200, vec!["no-store".to_owned()]),
        "an unsigned markets answer: {}",
        String::from_utf8_lossy(&body)
    );
    connect(&env("FBX_TEST_DATABASE_URL"))
        .await
        .execute(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE usename = $1",
            &[&s.parts.role],
        )
        .await
        .expect("the writer's sessions end");
    s.call(&a, "POST", "/v1/orders", order(1, "buy", 9_900_000, 1))
        .await;
    let (_, refused) = until("an unsigned markets answer refused as stopped", || async {
        let (status, headers, body) = s
            .http
            .send_with_headers(s.addr, "GET", "/v1/markets", &[], Vec::new())
            .await;
        let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        (status == 503 && v["code"] == "stopped").then(|| {
            (
                status,
                json!({"cache": cache_control(&headers), "answer": v}),
            )
        })
    })
    .await;
    assert_eq!(refused["cache"], json!(["no-store"]), "{refused}");
}

/// `/v1/markets` once the replayed journal's records are in the bucket, as the page reads it.
async fn markets_once_archived(s: &Server, clock: &Arc<ManualClock>) -> Value {
    for _ in 0..40 {
        let (status, m) = ticking(clock, s.call_unsigned("GET", "/v1/markets")).await;
        if status == 200 {
            return m;
        }
        assert_eq!(m["code"], "records_unavailable", "{m}");
    }
    panic!("/v1/markets never answered 200");
}

fn rail_of<'a>(rails: &'a Value, network: &str) -> &'a Value {
    rails
        .as_array()
        .and_then(|all| all.iter().find(|r| r["network"] == network))
        .unwrap_or_else(|| panic!("a {network} rail in {rails}"))
}

#[tokio::test]
async fn markets_on_a_mainnet_journal_name_the_mode_its_rails_and_no_faucet() {
    let p = parts().await;
    let (writer, _) = pilot_writer(&p, 63).await;
    let (s, clock) = pilot_server(p, writer).await;
    let m = markets_once_archived(&s, &clock).await;
    assert_eq!(m["mode"], "mainnet", "{m}");
    assert_eq!(m["faucet"], false, "a mainnet journal has no faucet: {m}");
    let rails = &m["rails"];
    assert_eq!(
        rails.as_array().map(Vec::len),
        Some(2),
        "BTC and USDT only: {m}"
    );
    assert_eq!(
        rail_of(rails, "bitcoin"),
        &json!({"asset": "BTC", "network": "bitcoin", "state": "open", "minimum": "0.0001",
                "finality": {"confirmations": 6}, "owner_wallet_delay_hours": 24}),
    );
    assert_eq!(
        rail_of(rails, "ethereum"),
        &json!({"asset": "USDT", "network": "ethereum", "state": "open", "minimum": "1",
                "finality": {"finalized": true}, "owner_wallet_delay_hours": 24}),
    );
    let text = m.to_string();
    assert!(
        !text.contains("a001") && !text.contains("account"),
        "nothing about an account: {text}"
    );
}

#[tokio::test]
async fn markets_name_a_closing_mainnet_rail_closing() {
    let p = parts().await;
    let (writer, records) = pilot_writer(&p, pilot_records().len()).await;
    assert!(records.len() > 63);
    let (s, clock) = pilot_server(p, writer).await;
    let m = markets_once_archived(&s, &clock).await;
    assert_eq!(rail_of(&m["rails"], "bitcoin")["state"], "closing", "{m}");
    assert_eq!(rail_of(&m["rails"], "ethereum")["state"], "open", "{m}");
}

#[tokio::test]
async fn markets_withhold_a_faucet_the_houses_cannot_pay_and_keep_one_they_can() {
    let p = parts().await;
    let writer = custody_address_writer(&p).await;
    let s = served_rails(writer, p).await;
    let (status, m) = s.call_unsigned("GET", "/v1/markets").await;
    assert_eq!(status, 200, "{m}");
    assert_eq!(m["mode"], "certification", "{m}");
    assert_eq!(
        m["faucet"], false,
        "no house can pay the terms' faucet: {m}"
    );
    assert_eq!(
        m["rails"],
        json!([{"asset": "BTC", "network": "bitcoin-regtest", "state": "open", "minimum": "0.0001",
                "finality": {"confirmations": 6}}]),
    );

    let p = parts().await;
    let writer = funded_faucet_writer(&p).await;
    let s = served_rails(writer, p).await;
    let (status, m) = s.call_unsigned("GET", "/v1/markets").await;
    assert_eq!(status, 200, "{m}");
    assert_eq!(
        m["faucet"], true,
        "the BTC house covers the BTC faucet: {m}"
    );

    let p = parts().await;
    let s = serve_on(p, Arc::new(SystemClock::with_health(HEALTHY))).await;
    until_archived(&s).await;
    let (status, m) = s.call_unsigned("GET", "/v1/markets").await;
    assert_eq!(status, 200, "{m}");
    assert_eq!(
        m["faucet"], true,
        "a format-1 journal pays from its baseline: {m}"
    );
}

#[tokio::test]
async fn rails_tell_a_mainnet_seat_what_it_can_still_withdraw_today() {
    let p = parts().await;
    let (writer, _) = pilot_writer(&p, 63).await;
    let (s, clock) = pilot_server(p, writer).await;
    let key = s.key(PILOT_A001, Scope::Read, &[]).await;
    let (status, v) = ticking(&clock, s.call(&key, "GET", "/v1/rails", Value::Null)).await;
    assert_eq!(status, 200, "{v}");
    let btc = rail_of(&v["rails"], "bitcoin");
    assert_eq!(btc["state"], "open", "{v}");
    assert_eq!(btc["finality"], json!({"confirmations": 6}), "{v}");
    assert_eq!(btc["day"], "2026-11-21", "{v}");
    assert_eq!(
        (&btc["account_day_left"], &btc["exchange_day_left"]),
        (&json!("0.0178"), &json!("0.0002")),
        "1,800,000 and 40,000 satoshis a day (plan 1zs section 3.3), 20,000 withdrawn today: {v}"
    );
    let usdt = rail_of(&v["rails"], "ethereum");
    assert_eq!(
        (&usdt["account_day_left"], &usdt["exchange_day_left"]),
        (&json!("990"), &json!("990")),
        "1,000 USDT a day (plan 1zs section 3.3), 10 withdrawn today: {v}"
    );
}

#[tokio::test]
async fn a_started_mainnet_server_serves_rails_though_its_first_archive_put_failed_once() {
    let p = parts().await;
    let (writer, _) = pilot_writer(&p, 63).await;
    p.cut.cut();
    let (blocked, refused) = (Arc::clone(&p.cut.blocked), Arc::clone(&p.cut.refused));
    let mender = async move {
        while refused.load(Ordering::SeqCst) == 0 {
            #[expect(
                clippy::disallowed_methods,
                reason = "polls every 10 ms until the first archive put has been refused"
            )]
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        blocked.store(false, Ordering::SeqCst);
    };
    let ((s, clock), ()) = tokio::join!(pilot_server(p, writer), mender);
    let key = s.key(PILOT_A001, Scope::Read, &[]).await;
    let (status, v) = ticking(&clock, s.call(&key, "GET", "/v1/rails", Value::Null)).await;
    assert_eq!(status, 200, "{v}");
}

#[tokio::test]
async fn a_mainnet_withdrawal_to_an_address_off_the_owner_list_is_answered_owner_wallet() {
    let p = parts().await;
    let (writer, _) = pilot_writer(&p, 63).await;
    let (s, clock) = pilot_server(p, writer).await;
    let key = s.withdraw_key(PILOT_A001, &["127.0.0.1/32"]).await;
    let head = journal_head(&s).await;
    let body = json!({
        "client_id": 9,
        "asset": "USDT",
        "network": "ethereum",
        "to": "0x1111111111111111111111111111111111111112",
        "amount": "1",
    });
    let (status, answer) = ticking(&clock, s.call(&key, "POST", "/v1/withdrawals", body)).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (409, Some("owner_wallet")),
        "{answer}"
    );
    assert_head(&s, head, "a refused withdrawal writes nothing").await;
    next_request_served(&s, &clock, &key).await;
}

async fn post_feedback(
    s: &Server,
    from: &str,
    body: &Value,
    cookie: Option<(&str, &[(&'static str, String)])>,
) -> (u16, Value) {
    let mut headers = vec![
        ("content-type", "application/json".to_owned()),
        ("x-forwarded-for", from.to_owned()),
        ("user-agent", "Browser/1.0 (test)".to_owned()),
    ];
    if let Some((cookie, write)) = cookie {
        headers.push(("cookie", cookie.to_owned()));
        for (k, v) in write {
            headers.push((*k, v.clone()));
        }
    }
    let (status, bytes) = s
        .http
        .send(
            s.addr,
            "POST",
            "/v1/feedback",
            &headers,
            serde_json::to_vec(body).expect("json"),
        )
        .await;
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn stored_feedback(s: &Server) -> Vec<(String, Option<String>, String, String, bool)> {
    connect(&s.parts.identity_admin)
        .await
        .query(
            "SELECT message, identity, view, agent, may_reply FROM feedback ORDER BY id",
            &[],
        )
        .await
        .expect("feedback rows")
        .iter()
        .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4)))
        .collect()
}

#[tokio::test]
async fn feedback_from_a_visitor_is_stored_with_its_view_and_browser_and_no_account() {
    let s = server().await;
    let (status, v) = post_feedback(
        &s,
        "203.0.113.4",
        &json!({"message": "The sign-up page is clear.", "may_reply": false, "view": "sign-in"}),
        None,
    )
    .await;
    assert_eq!((status, &v["received"]), (200, &json!(true)), "{v}");
    assert_eq!(
        stored_feedback(&s).await,
        [(
            "The sign-up page is clear.".to_owned(),
            None,
            "sign-in".to_owned(),
            "Browser/1.0 (test)".to_owned(),
            false
        )]
    );
}

#[tokio::test]
async fn feedback_refuses_nothing_to_say_too_long_markup_and_control_characters_in_plain_words() {
    let s = server().await;
    let accepted = "é".repeat(fbx_budget::FEEDBACK_MAX_CHARS);
    let (status, v) = post_feedback(
        &s,
        "203.0.113.4",
        &json!({"message": accepted, "may_reply": true, "view": "account"}),
        None,
    )
    .await;
    assert_eq!(status, 200, "a limit counts characters, not bytes: {v}");
    let refused = [
        ("", "say something"),
        ("   \n ", "say something"),
        (
            &"x".repeat(fbx_budget::FEEDBACK_MAX_CHARS + 1),
            "2,000 characters",
        ),
        ("see <b>this</b>", "< or >"),
        ("a\u{7}bell", "control characters"),
        ("a\u{1b}[31mred", "control characters"),
        ("a\u{85}next line", "control characters"),
    ];
    for (n, (message, words)) in refused.into_iter().enumerate() {
        let from = format!("203.0.113.{}", 20 + n);
        let (status, v) = post_feedback(
            &s,
            &from,
            &json!({"message": message, "may_reply": false, "view": "account"}),
            None,
        )
        .await;
        assert_eq!(
            (status, v["code"].as_str()),
            (400, Some("feedback")),
            "{message:?}: {v}"
        );
        assert!(
            v["message"].as_str().expect("words").contains(words),
            "{message:?}: {v}"
        );
    }
    for body in [
        json!({"message": "ok", "may_reply": "yes", "view": "account"}),
        json!({"message": "ok", "may_reply": false, "view": "Account<script>"}),
        json!({"message": 7, "may_reply": false, "view": "account"}),
        json!({"message": "ok", "may_reply": false, "view": "account", "extra": 1}),
    ] {
        let (status, v) = post_feedback(&s, "203.0.113.40", &body, None).await;
        assert_eq!(
            (status, v["code"].as_str()),
            (400, Some("feedback")),
            "{body}: {v}"
        );
    }
    assert_eq!(
        stored_feedback(&s).await.len(),
        1,
        "only the accepted one was stored"
    );
}

#[tokio::test]
async fn feedback_that_is_not_json_is_refused_and_a_browser_cannot_send_it_across_sites() {
    let s = server().await;
    let (status, bytes) = s
        .http
        .send(
            s.addr,
            "POST",
            "/v1/feedback",
            &[("content-type", "text/plain".to_owned())],
            br#"{"message":"hi","may_reply":false,"view":"account"}"#.to_vec(),
        )
        .await;
    assert_eq!(status, 415, "{}", String::from_utf8_lossy(&bytes));
    assert!(stored_feedback(&s).await.is_empty());
}

#[tokio::test]
async fn a_signed_in_testers_feedback_carries_their_account_and_a_stale_cookie_is_still_taken_without_one()
 {
    let page = page_server(false).await;
    let (status, v) = post_feedback(
        &page.s,
        "203.0.113.4",
        &json!({"message": "Funds view is slow.", "may_reply": true, "view": "funds"}),
        Some((&page.cookie, &page.write)),
    )
    .await;
    assert_eq!((status, &v["received"]), (200, &json!(true)), "{v}");
    let (status, v) = post_feedback(
        &page.s,
        "203.0.113.4",
        &json!({"message": "Signed out by now.", "may_reply": false, "view": "sign-in"}),
        Some(("ory_kratos_session=unknown", &page.write)),
    )
    .await;
    assert_eq!((status, &v["received"]), (200, &json!(true)), "{v}");
    let rows = stored_feedback(&page.s).await;
    assert_eq!(rows[0].1.as_deref(), Some(IDENTITY_X));
    assert!(rows[0].4);
    assert_eq!(rows[1].1, None);
    let listed = connect(&page.s.parts.identity_admin)
        .await
        .query_one(
            "SELECT count(*) FROM feedback f JOIN account a ON a.identity = f.identity",
            &[],
        )
        .await
        .expect("a count")
        .get::<_, i64>(0);
    assert_eq!(listed, 1, "the signed-in row joins to an account");
}

#[tokio::test]
async fn feedback_is_limited_per_account_and_per_network_and_a_limit_names_the_wait() {
    let page = page_server(false).await;
    let body = json!({"message": "Again.", "may_reply": false, "view": "account"});
    for n in 0..fbx_budget::FEEDBACK_PER_IDENTITY {
        let from = format!("198.51.100.{}", n + 1);
        let (status, v) =
            post_feedback(&page.s, &from, &body, Some((&page.cookie, &page.write))).await;
        assert_eq!(status, 200, "{n}: {v}");
    }
    let (status, v) = post_feedback(
        &page.s,
        "198.51.100.200",
        &body,
        Some((&page.cookie, &page.write)),
    )
    .await;
    assert_eq!(
        (status, v["code"].as_str()),
        (429, Some("feedback_rate")),
        "{v}"
    );
    assert!(
        v["message"].as_str().expect("words").contains("hour"),
        "{v}"
    );
    for n in 0..fbx_budget::FEEDBACK_PER_UNIT {
        let (status, v) = post_feedback(&page.s, "203.0.113.77", &body, None).await;
        assert_eq!(status, 200, "{n}: {v}");
    }
    let (status, v) = post_feedback(&page.s, "203.0.113.77", &body, None).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (429, Some("feedback_rate")),
        "{v}"
    );
    let (status, v) = post_feedback(&page.s, "203.0.113.78", &body, None).await;
    assert_eq!(status, 200, "another network is not held back: {v}");
}

#[tokio::test]
async fn feedback_pauses_at_the_days_ceiling() {
    let p = parts().await;
    let s = serve_with(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        AppConfig {
            daily: fbx_api::sign_up::Daily {
                feedback: 2,
                ..fbx_api::sign_up::Daily::default()
            },
            ..config()
        },
    )
    .await;
    let body = json!({"message": "Hello.", "may_reply": false, "view": "account"});
    for n in 0..2 {
        let from = format!("203.0.113.{}", 50 + n);
        assert_eq!(post_feedback(&s, &from, &body, None).await.0, 200);
    }
    let (status, v) = post_feedback(&s, "203.0.113.60", &body, None).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (429, Some("feedback_paused")),
        "{v}"
    );
    assert_eq!(
        v["message"].as_str(),
        Some("feedback is paused for today; try again tomorrow")
    );
    assert_eq!(stored_feedback(&s).await.len(), 2);
}

async fn post_page_error(
    s: &Server,
    from: &str,
    body: &Value,
    cookie: Option<&str>,
) -> (u16, Value) {
    let mut headers = vec![
        ("content-type", "application/json".to_owned()),
        ("x-forwarded-for", from.to_owned()),
        ("user-agent", "Browser/1.0 (test)".to_owned()),
    ];
    if let Some(cookie) = cookie {
        headers.push(("cookie", cookie.to_owned()));
    }
    let (status, bytes) = s
        .http
        .send(
            s.addr,
            "POST",
            "/v1/page-error",
            &headers,
            serde_json::to_vec(body).expect("json"),
        )
        .await;
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn stored_page_errors(
    s: &Server,
) -> Vec<(String, Option<i32>, Option<String>, Option<String>, String)> {
    connect(&s.parts.identity_admin)
        .await
        .query(
            "SELECT view, status, code, identity, message FROM page_error ORDER BY id",
            &[],
        )
        .await
        .expect("page error rows")
        .iter()
        .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4)))
        .collect()
}

#[tokio::test]
async fn a_page_error_from_a_visitor_and_a_signed_in_one_are_stored_with_their_fields_for_errors() {
    let page = page_server(false).await;
    let (status, v) = post_page_error(
        &page.s,
        "203.0.113.4",
        &json!({"message": "TypeError: boom", "view": "trade", "status": 503, "code": "unavailable"}),
        None,
    )
    .await;
    assert_eq!((status, &v["received"]), (200, &json!(true)), "{v}");
    let (status, v) = post_page_error(
        &page.s,
        "203.0.113.4",
        &json!({"message": "Error: bad", "view": "account", "status": null, "code": null}),
        Some(&page.cookie),
    )
    .await;
    assert_eq!((status, &v["received"]), (200, &json!(true)), "{v}");
    assert_eq!(
        stored_page_errors(&page.s).await,
        [
            (
                "trade".to_owned(),
                Some(503),
                Some("unavailable".to_owned()),
                None,
                "TypeError: boom".to_owned()
            ),
            (
                "account".to_owned(),
                None,
                None,
                Some(IDENTITY_X.to_owned()),
                "Error: bad".to_owned()
            ),
        ]
    );
}

#[tokio::test]
async fn page_error_answers_are_no_store_without_credentials() {
    let s = server().await;
    let report = json!({"message": "Request failed", "view": "trade", "status": 503, "code": null});
    for (content_type, body, want) in [
        ("application/json", &report, 200),
        ("application/json", &Value::Null, 400),
        ("text/plain", &report, 415),
    ] {
        let (status, headers, bytes) = s
            .http
            .send_with_headers(
                s.addr,
                "POST",
                "/v1/page-error",
                &[("content-type", content_type.to_owned())],
                serde_json::to_vec(body).expect("json"),
            )
            .await;
        assert_eq!(status, want, "{}", String::from_utf8_lossy(&bytes));
        assert_eq!(cache_control(&headers), ["no-store"], "status {status}");
    }
}

#[tokio::test]
async fn page_error_refuses_a_bad_body_status_code_or_view_and_stores_nothing() {
    let s = server().await;
    let refused = [
        json!({"message": "ok", "view": "trade", "status": 503}),
        json!({"message": "ok", "view": "trade", "status": 503, "code": null, "extra": 1}),
        json!({"message": "", "view": "trade", "status": 503, "code": null}),
        json!({"message": "   \n", "view": "trade", "status": 503, "code": null}),
        json!({"message": "x".repeat(fbx_budget::FEEDBACK_MAX_CHARS + 1), "view": "trade", "status": 503, "code": null}),
        json!({"message": "see <b>this</b>", "view": "trade", "status": 503, "code": null}),
        json!({"message": "a\u{7}bell", "view": "trade", "status": 503, "code": null}),
        json!({"message": "ok", "view": "Trade", "status": 503, "code": null}),
        json!({"message": "ok", "view": "", "status": 503, "code": null}),
        json!({"message": "ok", "view": "x".repeat(21), "status": 503, "code": null}),
        json!({"message": "ok", "view": "trade", "status": -1, "code": null}),
        json!({"message": "ok", "view": "trade", "status": 600, "code": null}),
        json!({"message": "ok", "view": "trade", "status": "503", "code": null}),
        json!({"message": "ok", "view": "trade", "status": 1.5, "code": null}),
        json!({"message": "ok", "view": "trade", "status": 503, "code": "Bad Code"}),
        json!({"message": "ok", "view": "trade", "status": 503, "code": "x".repeat(65)}),
        json!({"message": "ok", "view": "trade", "status": 503, "code": 7}),
    ];
    for (n, body) in refused.into_iter().enumerate() {
        let from = format!("203.0.113.{}", 20 + n);
        let (status, v) = post_page_error(&s, &from, &body, None).await;
        assert_eq!(
            (status, v["code"].as_str()),
            (400, Some("page_error")),
            "{body}: {v}"
        );
    }
    let (status, bytes) = s
        .http
        .send(
            s.addr,
            "POST",
            "/v1/page-error",
            &[("content-type", "text/plain".to_owned())],
            b"{\"message\":\"ok\",\"view\":\"trade\",\"status\":503,\"code\":null}".to_vec(),
        )
        .await;
    assert_eq!(status, 415, "{}", String::from_utf8_lossy(&bytes));
    assert!(stored_page_errors(&s).await.is_empty());
}

#[tokio::test]
async fn page_errors_hold_feedbacks_limits_per_identity_per_network_and_at_the_days_ceiling() {
    let page = page_server(false).await;
    let body =
        json!({"message": "Repeated error", "view": "trade", "status": 503, "code": "unavailable"});
    for n in 0..fbx_budget::FEEDBACK_PER_IDENTITY {
        let from = format!("198.51.100.{}", n + 1);
        let (status, v) = post_page_error(&page.s, &from, &body, Some(&page.cookie)).await;
        assert_eq!(status, 200, "{n}: {v}");
    }
    let (status, v) = post_page_error(&page.s, "198.51.100.200", &body, Some(&page.cookie)).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (429, Some("page_error_rate")),
        "{v}"
    );
    for n in 0..fbx_budget::FEEDBACK_PER_UNIT {
        let (status, v) = post_page_error(&page.s, "203.0.113.77", &body, None).await;
        assert_eq!(status, 200, "{n}: {v}");
    }
    let (status, v) = post_page_error(&page.s, "203.0.113.77", &body, None).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (429, Some("page_error_rate")),
        "{v}"
    );
    let p = parts().await;
    let s = serve_with(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        AppConfig {
            daily: fbx_api::sign_up::Daily {
                feedback: 2,
                ..fbx_api::sign_up::Daily::default()
            },
            ..config()
        },
    )
    .await;
    for n in 0..2 {
        let from = format!("203.0.113.{}", 50 + n);
        assert_eq!(post_page_error(&s, &from, &body, None).await.0, 200);
    }
    let (status, v) = post_page_error(&s, "203.0.113.60", &body, None).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (429, Some("page_error_paused")),
        "{v}"
    );
    assert_eq!(
        v["message"].as_str(),
        Some("page errors are paused for today; try again tomorrow")
    );
    assert_eq!(stored_page_errors(&s).await.len(), 2);
}

#[tokio::test]
async fn answers_are_counted_by_route_template_status_and_code_with_the_account_only_when_signed_in()
 {
    let s = server().await;
    let (status, bytes) = s
        .http
        .send(
            s.addr,
            "POST",
            "/v1/feedback",
            &[
                ("content-type", "text/plain".to_owned()),
                ("x-forwarded-for", "203.0.113.9".to_owned()),
            ],
            b"secret-body-marker".to_vec(),
        )
        .await;
    assert_eq!(status, 415, "{}", String::from_utf8_lossy(&bytes));
    let (status, v) = s
        .http
        .send(
            s.addr,
            "GET",
            "/v1/markets",
            &[("x-forwarded-for", "203.0.113.9".to_owned())],
            Vec::new(),
        )
        .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&v));
    let key = trader(&s, A).await;
    let (status, v) = s.call(&key, "DELETE", "/v1/orders/123", json!({})).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (409, Some("unknown_order")),
        "{v}"
    );
    let metrics = s.app.answer_metrics_for_test();
    let counts = metrics.counts();
    assert_eq!(
        counts.get(&("/v1/feedback".to_owned(), 415, "feedback".to_owned())),
        Some(&1)
    );
    assert!(
        counts
            .get(&("/v1/markets".to_owned(), 200, String::new()))
            .is_some_and(|n| *n >= 1)
    );
    assert_eq!(
        counts.get(&(
            "/v1/orders/{id}".to_owned(),
            409,
            "unknown_order".to_owned()
        )),
        Some(&1)
    );
    let last = metrics.last_answer().expect("the last answer");
    assert_eq!(last.route, "/v1/orders/{id}");
    assert_eq!(last.method, "DELETE");
    assert_eq!(last.status, 409);
    assert_eq!(last.code.as_deref(), Some("unknown_order"));
    assert_eq!(
        last.account.as_deref(),
        Some("00000000000000000000000000000001")
    );
    let line = last.log_line();
    let logged: Value = serde_json::from_str(&line).expect("a JSON line");
    assert_eq!(logged["kind"], "answer");
    assert_eq!(logged["route"], "/v1/orders/{id}");
    assert_eq!(logged["status"], 409);
    assert_eq!(logged["code"], "unknown_order");
    assert_eq!(logged["account"], "00000000000000000000000000000001");
    assert!(!line.contains("203.0.113"));
    assert!(!line.contains("secret-body-marker"));
}

#[tokio::test]
async fn the_faucet_pays_no_more_claims_in_a_day_than_its_ceiling_and_a_refused_claim_keeps_no_place()
 {
    let p = parts().await;
    let s = serve_with(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        AppConfig {
            daily: fbx_api::sign_up::Daily {
                faucet_claims: 2,
                ..fbx_api::sign_up::Daily::default()
            },
            ..config()
        },
    )
    .await;
    let mut keys = Vec::new();
    for account in [A, B, C] {
        s.app.open_account(account).await.expect("provisioned");
        keys.push(s.key(account, Scope::Trade, &[]).await);
    }
    let (status, v) = s.call(&keys[0], "POST", "/v1/faucet", Value::Null).await;
    assert_eq!((status, v["reply"].as_str()), (200, Some("done")), "{v}");
    let (status, v) = s.call(&keys[0], "POST", "/v1/faucet", Value::Null).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (409, Some("faucet_used")),
        "the account's own once a day still holds: {v}"
    );
    let (status, v) = s.call(&keys[1], "POST", "/v1/faucet", Value::Null).await;
    assert_eq!(
        (status, v["reply"].as_str()),
        (200, Some("done")),
        "the refused claim kept no place in the day: {v}"
    );
    let (status, v) = s.call(&keys[2], "POST", "/v1/faucet", Value::Null).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (429, Some("faucet_paused")),
        "{v}"
    );
    assert_eq!(
        v["message"].as_str(),
        Some("the faucet has paid its limit for today; try again tomorrow")
    );
}

#[tokio::test]
async fn the_global_feedback_ceiling_stops_signed_out_senders_and_never_a_signed_in_tester() {
    let page = page_server_with(
        false,
        fbx_api::sign_up::Daily {
            feedback: 2,
            ..fbx_api::sign_up::Daily::default()
        },
    )
    .await;
    let body = json!({"message": "Hello.", "may_reply": false, "view": "account"});
    for n in 0..2 {
        let from = format!("203.0.113.{}", 50 + n);
        assert_eq!(post_feedback(&page.s, &from, &body, None).await.0, 200);
    }
    let (status, v) = post_feedback(&page.s, "203.0.113.60", &body, None).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (429, Some("feedback_paused")),
        "{v}"
    );
    let (status, v) = post_feedback(
        &page.s,
        "203.0.113.61",
        &body,
        Some((&page.cookie, &page.write)),
    )
    .await;
    assert_eq!(
        (status, &v["received"]),
        (200, &json!(true)),
        "a signed-in tester is still heard when signed-out senders have filled the day: {v}"
    );
}

async fn claim(s: &Server, key: &Key, from: &str) -> (u16, Value) {
    let n = s.nonce.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let extra = [("x-forwarded-for", from.to_owned())];
    s.signed_with(key, n, "POST", "/v1/faucet", &Value::Null, &extra)
        .await
}

async fn faucet_network_server(daily: fbx_api::sign_up::Daily) -> Server {
    serve_with(
        parts().await,
        Arc::new(SystemClock::with_health(HEALTHY)),
        AppConfig {
            open_registration: true,
            daily,
            ..config()
        },
    )
    .await
}

async fn faucet_network_key(s: &Server, account: u128) -> Key {
    let account = AccountId::new(account);
    s.app.open_account(account).await.expect("provisioned");
    s.key(account, Scope::Trade, &[]).await
}

async fn mark_faucet_operator(db: &Client, account: u128) {
    db.execute(
        "INSERT INTO leaderboard_profile (account, operator) VALUES ($1, true)",
        &[&account.to_be_bytes().as_slice()],
    )
    .await
    .expect("mark the operator");
}

async fn link_faucet_smoke_mailbox(db: &Client, account: u128, side: char) {
    let identity = format!("00000000-0000-4000-8000-{account:012x}");
    let mailbox = format!(
        "smoke-20270102t000000z-{account:08x}-{side}@{}",
        "pilot.fbatchex.com"
    );
    db.execute(
        "INSERT INTO account (identity, account, state) VALUES ($1, $2, 'open')",
        &[&identity, &account.to_be_bytes().as_slice()],
    )
    .await
    .expect("account mapping");
    db.execute(
        "INSERT INTO competition_mail (mailbox, identity) VALUES ($1, $2)",
        &[&mailbox, &identity],
    )
    .await
    .expect("link the stored mailbox");
}

async fn seeded_faucet_wide_quota(db: &Client) {
    db.execute(
        "INSERT INTO competition_faucet (day, kind, subject, n) \
         VALUES ((now() AT TIME ZONE 'UTC')::date, 'wide', '2001:db8:1::', $1) \
         ON CONFLICT (day, kind, subject) DO UPDATE SET n = EXCLUDED.n",
        &[&i32::try_from(fbx_budget::FAUCET_PER_WIDE).expect("faucet limit")],
    )
    .await
    .expect("the wide unit has reached its daily faucet limit");
}

async fn faucet_claim_with_headers(
    s: &Server,
    key: &Key,
    from: &str,
) -> (u16, axum::http::HeaderMap, Value) {
    let nonce = s.nonce.fetch_add(1, Ordering::SeqCst);
    let extra = [("x-forwarded-for", from.to_owned())];
    s.signed_with_headers(key, nonce, "POST", "/v1/faucet", &Value::Null, &extra)
        .await
}

#[tokio::test]
async fn faucet_network_exhaustion_still_allows_operator_and_smoke_claims() {
    let s = faucet_network_server(fbx_api::sign_up::Daily::default()).await;
    let db = connect(&s.parts.identity_admin).await;
    let from = "2001:db8:1:1::1";
    for n in 1..=fbx_budget::FAUCET_PER_UNIT {
        let key = faucet_network_key(&s, u128::from(n)).await;
        let (status, body) = claim(&s, &key, from).await;
        assert_eq!(status, 200, "{body}");
    }
    seeded_faucet_wide_quota(&db).await;

    let next = u128::from(fbx_budget::FAUCET_PER_UNIT) + 1;
    let operator = faucet_network_key(&s, next).await;
    mark_faucet_operator(&db, next).await;
    let smoke = faucet_network_key(&s, next + 1).await;
    link_faucet_smoke_mailbox(&db, next + 1, 'b').await;
    let ordinary = faucet_network_key(&s, next + 2).await;
    link_faucet_smoke_mailbox(&db, next + 2, 'c').await;

    let (status, body) = claim(&s, &ordinary, from).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (429, Some("faucet_rate")),
        "{body}"
    );
    let operator_paid = claim(&s, &operator, from).await;
    let smoke_paid = claim(&s, &smoke, from).await;
    assert_eq!(
        (operator_paid.0, smoke_paid.0),
        (200, 200),
        "operator: {operator_paid:?}, smoke: {smoke_paid:?}"
    );
    for key in [&operator, &smoke] {
        let (status, body) = claim(&s, key, from).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (409, Some("faucet_used")),
            "{body}"
        );
    }
}

#[tokio::test]
async fn faucet_network_operator_claims_leave_the_full_allowance_for_ordinary_accounts() {
    let s = faucet_network_server(fbx_api::sign_up::Daily::default()).await;
    let db = connect(&s.parts.identity_admin).await;
    let from = "2001:db8:1:1::1";
    let limit = u128::from(fbx_budget::FAUCET_PER_UNIT);
    for account in 1..=limit {
        let key = faucet_network_key(&s, account).await;
        mark_faucet_operator(&db, account).await;
        let (status, body) = claim(&s, &key, from).await;
        assert_eq!(status, 200, "{body}");
    }
    let smoke = faucet_network_key(&s, limit + 1).await;
    link_faucet_smoke_mailbox(&db, limit + 1, 'a').await;
    let smoke_paid = claim(&s, &smoke, from).await;
    let wide: i64 = db
        .query_one(
            "SELECT count(*) FROM competition_faucet WHERE kind = 'wide' AND n > 0",
            &[],
        )
        .await
        .expect("count wide reservations")
        .get(0);
    for account in limit + 2..=limit * 2 + 1 {
        let key = faucet_network_key(&s, account).await;
        let (status, body) = claim(&s, &key, from).await;
        assert_eq!(status, 200, "ordinary claim {account}: {body}");
    }
    assert_eq!(smoke_paid.0, 200, "{smoke_paid:?}");
    assert_eq!(wide, 0, "our claims left no wide reservation");
    let extra = faucet_network_key(&s, limit * 2 + 2).await;
    let (status, body) = claim(&s, &extra, from).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (429, Some("faucet_rate")),
        "{body}"
    );
}

#[tokio::test]
async fn faucet_network_exempt_claims_pay_into_and_are_bound_by_the_exchange_cap() {
    let s = faucet_network_server(fbx_api::sign_up::Daily {
        faucet_claims: 2,
        ..fbx_api::sign_up::Daily::default()
    })
    .await;
    let db = connect(&s.parts.identity_admin).await;
    let operator = faucet_network_key(&s, 1).await;
    mark_faucet_operator(&db, 1).await;
    let smoke = faucet_network_key(&s, 2).await;
    link_faucet_smoke_mailbox(&db, 2, 'a').await;
    let from = "2001:db8:1:1::1";
    seeded_faucet_wide_quota(&db).await;
    let operator_paid = claim(&s, &operator, from).await;
    let smoke_paid = claim(&s, &smoke, from).await;
    assert_eq!(
        (operator_paid.0, smoke_paid.0),
        (200, 200),
        "operator: {operator_paid:?}, smoke: {smoke_paid:?}"
    );

    let operator = faucet_network_key(&s, 3).await;
    mark_faucet_operator(&db, 3).await;
    let smoke = faucet_network_key(&s, 4).await;
    link_faucet_smoke_mailbox(&db, 4, 'b').await;
    let ordinary = faucet_network_key(&s, 5).await;
    for key in [&operator, &smoke, &ordinary] {
        let (status, body) = claim(&s, key, "2001:db8:2:1::1").await;
        assert_eq!(
            (status, body["code"].as_str()),
            (429, Some("faucet_paused")),
            "{body}"
        );
    }
}

#[tokio::test]
async fn faucet_network_retry_headers_report_the_rolling_wait_when_available() {
    let s = faucet_network_server(fbx_api::sign_up::Daily::default()).await;
    let from = "198.51.100.7";
    for n in 1..=fbx_budget::FAUCET_PER_UNIT {
        let key = faucet_network_key(&s, u128::from(n)).await;
        let (status, body) = claim(&s, &key, from).await;
        assert_eq!(status, 200, "{body}");
    }
    let extra = faucet_network_key(&s, u128::from(fbx_budget::FAUCET_PER_UNIT) + 1).await;
    let (status, headers, body) = faucet_claim_with_headers(&s, &extra, from).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (429, Some("faucet_rate")),
        "{body}"
    );
    let wait = body["retry_after"]
        .as_u64()
        .expect("a rolling wait in seconds");
    let refill = fbx_budget::FAUCET_WINDOW / fbx_budget::FAUCET_PER_UNIT;
    assert!((1..=refill.as_secs()).contains(&wait), "{body}");
    assert_eq!(headers["retry-after"], wait.to_string());
    assert_eq!(
        body["message"],
        format!("too many faucet claims from your network; try again in {wait} seconds"),
    );

    let db = connect(&s.parts.identity_admin).await;
    seeded_faucet_wide_quota(&db).await;
    let (status, headers, body) = faucet_claim_with_headers(&s, &extra, "2001:db8:1:1::1").await;
    assert_eq!(
        (status, body["code"].as_str()),
        (429, Some("faucet_rate")),
        "{body}"
    );
    assert!(!headers.contains_key("retry-after"), "{headers:?}");
    assert!(body.get("retry_after").is_none(), "{body}");
    assert_eq!(
        body["message"],
        "too many faucet claims from your network or sign-in address; try again later"
    );
}

#[tokio::test]
async fn with_open_registration_the_faucet_pays_one_network_no_more_claims_than_its_limit_and_another_network_still_claims()
 {
    let s = serve_with(
        parts().await,
        Arc::new(SystemClock::with_health(HEALTHY)),
        AppConfig {
            open_registration: true,
            ..config()
        },
    )
    .await;
    let mut keys = Vec::new();
    for n in 0..=fbx_budget::FAUCET_PER_UNIT {
        let account = AccountId::new(u128::from(n) + 1);
        s.app.open_account(account).await.expect("provisioned");
        keys.push(s.key(account, Scope::Trade, &[]).await);
    }
    for key in &keys[..keys.len() - 1] {
        let (status, v) = claim(&s, key, "198.51.100.7").await;
        assert_eq!(status, 200, "{v}");
    }
    let last = keys.last().expect("a key");
    let (status, v) = claim(&s, last, "198.51.100.7").await;
    assert_eq!(
        (status, v["code"].as_str()),
        (429, Some("faucet_rate")),
        "{v}"
    );
    assert!(
        v["message"]
            .as_str()
            .expect("words")
            .contains("your network"),
        "{v}"
    );
    let (status, v) = claim(&s, last, "198.51.100.8").await;
    assert_eq!(status, 200, "another network is not held back: {v}");
}

#[tokio::test]
async fn with_invitations_enforced_the_faucet_quota_is_still_shared_across_accounts() {
    let s = server().await;
    let mut keys = Vec::new();
    for n in 0..=fbx_budget::FAUCET_PER_UNIT {
        let account = AccountId::new(u128::from(n) + 1);
        s.app.open_account(account).await.expect("provisioned");
        keys.push(s.key(account, Scope::Trade, &[]).await);
    }
    let (last, first) = keys.split_last().expect("keys");
    for key in first {
        let (status, v) = claim(&s, key, "198.51.100.7").await;
        assert_eq!(status, 200, "{v}");
    }
    let (status, v) = claim(&s, last, "198.51.100.7").await;
    assert_eq!((status, &v["code"]), (429, &json!("faucet_rate")), "{v}");
    assert_eq!(claim(&s, last, "198.51.100.8").await.0, 200);
}

const PILOT_OPERATOR_SECRETS: [&str; 2] = [
    "14fccbaaa7255c078b5b5e2f9a5ec60c07203b626d43ca0f45b981142b9b00d8",
    "490f5dbe7691ae36109623d12506fbbd4582b1603ac948d012cd15dbac16104d",
];

fn pilot_operator(n: usize) -> SigningKey {
    let secret = PILOT_OPERATOR_SECRETS[n];
    let bytes: Vec<u8> = (0..secret.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&secret[i..i + 2], 16).expect("hex"))
        .collect();
    SigningKey::from_bytes(&bytes.try_into().expect("32 bytes"))
}

/// A record the operator tool drafts for the served journal and signs with the named vector
/// operators: the tool builds the signed message, each key signs it, the tool adds the signature.
fn tool_record(
    pin: &fbx_operator::Pin,
    kind: &str,
    fields: &[(&str, &str)],
    nonce: u128,
    signers: &[usize],
) -> fbx_operator::Request {
    let fields: Vec<(String, String)> = fields
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    let mut request = fbx_operator::draft(kind, &fields, pin, nonce).expect("the tool drafts it");
    let message = fbx_operator::message(&request).expect("the signed message");
    for n in signers {
        let key = pilot_operator(*n);
        fbx_operator::add_signature(
            &mut request,
            OperatorKey::from_bytes(key.verifying_key().to_bytes()),
            key.sign(&message).to_bytes(),
        )
        .expect("a signature the tool takes");
    }
    request
}

async fn operator_identity(s: &Server) -> (u16, Value) {
    use axum::body::Body as HttpBody;
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let request = axum::http::Request::builder()
        .method("GET")
        .uri("/operator/v1/identity")
        .body(HttpBody::empty())
        .expect("request");
    let response = fbx_api::internal::operator_api(s.app.service_handle())
        .oneshot(request)
        .await
        .expect("response");
    let status = response.status().as_u16();
    let body = response
        .into_body()
        .collect()
        .await
        .expect("a body")
        .to_bytes();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

/// One record of each operator-signed kind the mainnet vector journal takes now, as the tool
/// drafts and signs them.
fn operator_records_taken(pin: &fbx_operator::Pin) -> Vec<fbx_operator::Request> {
    vec![
        tool_record(
            pin,
            "pilot_account_enrolled",
            &[
                ("account", "0000000000000000000000000000a003"),
                ("seat", "maker"),
            ],
            0x2001,
            &[0, 1],
        ),
        tool_record(
            pin,
            "owner_wallet_added",
            &[
                ("rail", "USDT/ethereum"),
                ("address", "0x000000000000000000000000000000000000dead"),
                ("active_at", "2026-11-22T23:26:40.000000Z"),
                (
                    "evidence",
                    "0x84f23c5d9433d65103a59de235b469db2d42e681626e76b5dc3225f355aa32d24cf339eb4197f977642761fe84d961b9f011cc7d66d3d5c48491d5ab8c3f93d91b",
                ),
            ],
            0x2002,
            &[0, 1],
        ),
        tool_record(
            pin,
            "owner_wallet_removed",
            &[("rail", "USDT/ethereum"), ("address", PILOT_OWNER_WALLET)],
            0x2003,
            &[0, 1],
        ),
        tool_record(
            pin,
            "house_address",
            &[
                ("rail", "BTC/bitcoin"),
                ("asset", "BTC"),
                ("address", "bc1qpctyyuvqjvnka5w0y4pca2dtr25hvvtkpc9t35"),
            ],
            0x2004,
            &[0, 1],
        ),
        tool_record(
            pin,
            "rail_paused",
            &[("rail", "ETH/ethereum")],
            0x2005,
            &[1],
        ),
        tool_record(
            pin,
            "rail_resumed",
            &[("rail", "ETH/ethereum")],
            0x2006,
            &[0, 1],
        ),
        tool_record(
            pin,
            "rail_closing",
            &[("rail", "USDT/ethereum")],
            0x2007,
            &[0, 1],
        ),
    ]
}

#[tokio::test]
async fn every_signed_pilot_record_the_tool_builds_is_taken_on_its_operator_route() {
    let p = parts().await;
    let (mut writer, records) = pilot_writer(&p, pilot_records().len()).await;
    archive_all(&mut writer).await;
    let (s, clock) = pilot_server(p, writer).await;
    startup_audit_done(&s, &clock).await;
    let (status, identity) = ticking(&clock, operator_identity(&s)).await;
    assert_eq!(status, 200, "{identity}");
    let pin = fbx_operator::Pin::parse(&identity.to_string()).expect("the identity is a pin");
    assert_eq!(pin.launch_hash, records[0].hash().expect("the launch hash"));
    assert_eq!(
        pin.generation,
        records.last().expect("a record").position.generation()
    );
    assert!(pin.mainnet);
    let operator = || fbx_api::internal::operator_api(s.app.service_handle());
    for request in operator_records_taken(&pin) {
        let head = journal_head(&s).await;
        let path = format!("/operator/v1/pilot/{}", request.kind);
        let (status, answer) =
            ticking(&clock, post_json(operator(), &path, request.body.clone())).await;
        assert_eq!(status, 200, "{}: {answer}", request.kind);
        assert_eq!(answer["first"], true, "{}: {answer}", request.kind);
        let written = requested_after(&s, head).await;
        assert!(
            written.iter().any(|r| r
                .to_line()
                .expect("a line")
                .contains(&format!("\"kind\":\"{}\"", request.kind))),
            "{}: the record is journaled",
            request.kind
        );
    }
    let rail = ticking(
        &clock,
        s.app.service_handle().rail_state("ETH/ethereum".to_owned()),
    )
    .await
    .expect("the rail state");
    assert!(rail.paused.is_empty(), "paused by one key, resumed by both");
}

#[tokio::test]
async fn an_operator_route_refuses_one_key_where_two_are_needed_a_service_cause_and_another_kind() {
    let p = parts().await;
    let (writer, _) = pilot_writer(&p, pilot_records().len()).await;
    let (s, clock) = pilot_server(p, writer).await;
    let (_, identity) = ticking(&clock, operator_identity(&s)).await;
    let pin = fbx_operator::Pin::parse(&identity.to_string()).expect("a pin");
    let operator = || fbx_api::internal::operator_api(s.app.service_handle());
    let mut service_cause = tool_record(
        &pin,
        "rail_paused",
        &[("rail", "ETH/ethereum")],
        0x3003,
        &[],
    );
    service_cause.body["cause"] = json!("node");
    let refused = [
        (
            "/operator/v1/pilot/rail_resumed",
            tool_record(
                &pin,
                "rail_resumed",
                &[("rail", "BTC/bitcoin")],
                0x3001,
                &[0],
            )
            .body,
        ),
        (
            "/operator/v1/pilot/rail_closing",
            tool_record(
                &pin,
                "rail_closing",
                &[("rail", "ETH/ethereum")],
                0x3002,
                &[1],
            )
            .body,
        ),
        ("/operator/v1/pilot/rail_paused", service_cause.body),
        (
            "/operator/v1/pilot/rail_closing",
            tool_record(
                &pin,
                "rail_resumed",
                &[("rail", "BTC/bitcoin")],
                0x3004,
                &[0, 1],
            )
            .body,
        ),
        (
            "/operator/v1/pilot/attempt_resolved",
            tool_record(
                &pin,
                "attempt_resolved",
                &[
                    ("id", "27"),
                    ("attempt", "1"),
                    ("occurrence", "2"),
                    ("outcome", "not_paid"),
                    ("block.hash", &"ab".repeat(32)),
                    ("block.height", "870009"),
                    ("evidence", "a completed withdrawal is not ambiguous"),
                ],
                0x3005,
                &[0, 1],
            )
            .body,
        ),
    ];
    for (path, body) in refused {
        let head = journal_head(&s).await;
        let (status, answer) = ticking(&clock, post_json(operator(), path, body)).await;
        assert!(
            (400..500).contains(&status),
            "{path} refuses: {status} {answer}"
        );
        assert_head(&s, head, "a refused operator record writes nothing").await;
    }
}

#[tokio::test]
async fn recovery_holds_scheduled_snapshots_until_the_gate_opens() {
    let p = parts().await;
    let (writer, _) = pilot_writer(&p, 28).await;
    let rails: Vec<String> = writer.custody_rails().into_iter().map(|r| r.id).collect();
    let hour = u64::try_from(fbx_budget::SNAPSHOT_EVERY.as_micros()).expect("an hour");
    let boundary = (PILOT_NOW / hour + 1) * hour;
    let now = UtcMicros::new(boundary - 2_000_000);
    let (s, clock) = Box::pin(pilot_server_at(p, writer, now)).await;
    let (_, identity) = ticking(&clock, operator_identity(&s)).await;
    let pin = fbx_operator::Pin::parse(&identity.to_string()).expect("a pin");
    let dir = tempfile::tempdir().expect("the data directory");
    fbx_api::recovery::mark(dir.path()).expect("the marker");
    let guard = fbx_api::recovery::Guard::new(
        dir.path(),
        true,
        rails.clone(),
        true,
        s.app.service_handle(),
    )
    .expect("the recovery guard");
    let public = guard.public(s.app.router());
    let operator = guard.operator(fbx_api::internal::operator_api(s.app.service_handle()));
    let admin = connect(&s.parts.journal_admin).await;
    let snapshots = || async {
        journal_records(&admin)
            .await
            .iter()
            .filter(|row| matches!(row.body, Body::Snapshot { .. }))
            .count()
    };
    let before = snapshots().await;
    clock.advance(Duration::from_secs(3));
    archived_to_the_head(&s, &clock).await;
    assert_eq!(guarded_get(&clock, &public, "/v1/status").await.0, 503);
    assert_eq!(
        snapshots().await,
        before,
        "the scheduled snapshot wrote during recovery"
    );
    for (nonce, rail) in (0x4400_u128..).zip(&rails) {
        let request = tool_record(&pin, "rail_paused", &[("rail", rail)], nonce, &[1]);
        let (status, answer) = ticking(
            &clock,
            post_json(
                operator.clone(),
                "/operator/v1/pilot/rail_paused",
                request.body,
            ),
        )
        .await;
        assert_eq!(status, 200, "{rail}: {answer}");
    }
    assert_eq!(guarded_get(&clock, &public, "/v1/status").await.0, 200);
    tokio::time::timeout(
        fbx_budget::FEEDBACK_EXPIRY_WAIT,
        ticking(&clock, async {
            while snapshots().await == before {
                tokio::task::yield_now().await;
            }
        }),
    )
    .await
    .expect("the due snapshot runs after opening");
}

#[tokio::test]
async fn an_order_past_the_book_open_limit_is_answered_book_full_and_writes_nothing() {
    let p = parts().await;
    let db = JournalDb::connect(&p.journal_url, "http", p.lease)
        .await
        .expect("the lease is free");
    let mut writer = Writer::start(db, p.store.clone(), G1, now_micros(), TEST_CLOCK_ERROR_NS)
        .await
        .expect("start");
    writer.set_book_open_max(BookOpenMax::new(1).expect("from 1 to BOOK_OPEN_MAX"));
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    let key = trader(&s, A).await;
    let (status, v) = s
        .call(&key, "POST", "/v1/orders", order(1, "buy", 10_000_000, 1))
        .await;
    assert_eq!(
        (status, v["reply"].as_str()),
        (200, Some("accepted")),
        "{v}"
    );
    let head = journal_head(&s).await;
    let (status, answer) = s
        .call(&key, "POST", "/v1/orders", order(2, "buy", 9_999_999, 1))
        .await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (409, Some("book_full")),
        "{answer}"
    );
    assert_head(&s, head, "a refused order writes nothing").await;
}

#[tokio::test]
async fn an_account_at_its_open_max_is_answered_too_many_open_and_markets_shows_the_cap() {
    let p = parts().await;
    let db = JournalDb::connect(&p.journal_url, "http", p.lease)
        .await
        .expect("the lease is free");
    let mut writer = Writer::start(db, p.store.clone(), G1, now_micros(), TEST_CLOCK_ERROR_NS)
        .await
        .expect("start");
    writer.set_account_open_max(Some(AccountOpenMax::new(1).expect("from 1 to 200")));
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    let markets = markets_of(&s).await;
    assert_eq!(
        (
            markets["max_open_orders"].clone(),
            markets["max_open_orders_next"].clone()
        ),
        (json!(1), Value::Null),
        "{markets}"
    );
    let key = trader(&s, A).await;
    let (status, v) = s
        .call(&key, "POST", "/v1/orders", order(1, "buy", 10_000_000, 1))
        .await;
    assert_eq!(
        (status, v["reply"].as_str()),
        (200, Some("accepted")),
        "{v}"
    );
    let head = journal_head(&s).await;
    let (status, answer) = s
        .call(&key, "POST", "/v1/orders", order(2, "buy", 9_999_999, 1))
        .await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (409, Some("too_many_open")),
        "{answer}"
    );
    assert_head(&s, head, "a refused order writes nothing").await;
}

async fn place_market_order(
    s: &Server,
    clock: &Arc<ManualClock>,
    key: &Key,
    client_id: u64,
    side: &str,
    price: u64,
    lots: u64,
) -> Value {
    let (status, v) = ticking(
        clock,
        s.call(
            key,
            "POST",
            "/v1/orders",
            order(client_id, side, price, lots),
        ),
    )
    .await;
    assert_eq!(
        (status, v["reply"].clone()),
        (200, json!("accepted")),
        "place {side} {lots} @ {price}: {v}"
    );
    v
}

/// Opens the two band traders, then runs the clock to the next seal so the first order of a test
/// can not meet a seal that falls between it and the second.
async fn aligned_band_traders(
    s: &Server,
    clock: &Arc<ManualClock>,
    feed: &FixedFeed,
    format: RecordFormat,
) -> Vec<Key> {
    let keys = band_traders(s, clock, format).await;
    align_to_a_seal(s, clock, feed).await;
    keys
}

async fn align_to_a_seal(s: &Server, clock: &Arc<ManualClock>, feed: &FixedFeed) {
    archived_to_the_head(s, clock).await;
    let admin = connect(&s.parts.journal_admin).await;
    let before = outcomes_and_clears(&admin).await.0;
    let aligned = to_the_next_minute_seal(clock, feed);
    until_outcomes(&admin, "an empty seal commits", before + 1, aligned).await;
    s.app.beat_at_for_test(clock.monotonic()).await;
}

#[tokio::test]
async fn a_seal_less_than_a_loop_tick_away_is_committed_by_the_jump_to_it() {
    let MarketClock { s, clock, feed } = market_clock(RecordFormat::One, MINUTE_SEALS).await;
    band_traders(&s, &clock, RecordFormat::One).await;
    archived_to_the_head(&s, &clock).await;
    let every = micros_of(MINUTE_SEALS);
    let tick = micros_of(fbx_budget::TICK);
    let near = tick / 4;
    let to_boundary = every - clock.now_utc().get() % every;
    let step = if to_boundary > near + tick {
        to_boundary - near
    } else {
        to_boundary + every - near
    };
    clock.advance(Duration::from_micros(step));
    s.app.beat_at_for_test(clock.monotonic()).await;
    let admin = connect(&s.parts.journal_admin).await;
    let before = outcomes_and_clears(&admin).await.0;
    let aligned = to_the_next_minute_seal(&clock, &feed);
    until_outcomes(
        &admin,
        "the seal a few ms away commits",
        before + 1,
        aligned,
    )
    .await;
}

#[tokio::test]
async fn aligning_the_clock_returns_only_after_the_loop_has_beaten_past_the_jump() {
    let MarketClock { s, clock, feed } = market_clock(RecordFormat::One, MINUTE_SEALS).await;
    band_traders(&s, &clock, RecordFormat::One).await;
    archived_to_the_head(&s, &clock).await;
    s.parts.cut.hold(true);
    let mut aligning = Box::pin(align_to_a_seal(&s, &clock, &feed));
    let early = tokio::time::timeout(Duration::from_secs(1), &mut aligning).await;
    assert!(
        early.is_err(),
        "it returned while the loop was still in the turn that took the jump"
    );
    s.parts.cut.hold(false);
    aligning.await;
    let (status, v) = s.call_unsigned("GET", "/v1/book?depth=1").await;
    assert_eq!(status, 200, "{v}");
}

#[tokio::test]
async fn aligning_the_clock_to_a_seal_leaves_no_record_unacknowledged_across_the_jump() {
    let MarketClock { s, clock, feed } = market_clock(RecordFormat::One, MINUTE_SEALS).await;
    let every = micros_of(MINUTE_SEALS);
    let now = clock.now_utc().get();
    clock.advance(Duration::from_micros(every + 1_000_000 - now % every));
    band_traders(&s, &clock, RecordFormat::One).await;
    archived_to_the_head(&s, &clock).await;
    let arrived = s.parts.cut.arrived();
    s.parts.cut.hold(true);
    clock.advance(fbx_budget::SAMPLE_EVERY);
    until("a clock sample waits for the archive", || async {
        let head = journal_head(&s).await.seq();
        (public_watermark(&s).await < Some(head)).then_some((200, Value::Null))
    })
    .await;
    let before_jump = clock.now_utc().get();
    let released = async {
        until("the sample's upload waits at the cut", || async {
            (s.parts.cut.arrived() > arrived).then_some((200, Value::Null))
        })
        .await;
        let moved = clock.now_utc().get() - before_jump;
        assert!(
            moved < micros_of(MINUTE_SEALS) / 2,
            "the clock jumped {moved} us while the archive lacked a record"
        );
        s.parts.cut.hold(false);
    };
    tokio::join!(align_to_a_seal(&s, &clock, &feed), released);
    let (status, v) = s.call_unsigned("GET", "/v1/book?depth=1").await;
    assert_eq!(status, 200, "{v}");
}

struct MarketClock {
    s: Server,
    clock: Arc<ManualClock>,
    feed: Arc<FixedFeed>,
}

async fn market_clock(format: RecordFormat, interval: Duration) -> MarketClock {
    let (s, clock, feed) = band_server_every(format, interval).await;
    feed.set(Some(quote_at(10_000_000, clock.now_utc())));
    MarketClock { s, clock, feed }
}

async fn until_market_read<F, Fut>(clock: &Arc<ManualClock>, what: &str, mut f: F) -> Value
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Option<Value>>,
{
    ticking(clock, async move {
        for _ in 0..200 {
            if let Some(v) = f().await {
                return v;
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "the 100 ms poll of until_market_read; 200 polls are the failure bound"
            )]
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("not within 20 s: {what}");
    })
    .await
}

#[tokio::test]
async fn public_trades_are_clears_newest_first_paged_by_sequence() {
    let MarketClock { s, clock, feed } = market_clock(RecordFormat::One, MINUTE_SEALS).await;
    let keys = aligned_band_traders(&s, &clock, &feed, RecordFormat::One).await;
    let (status, first) = s.call_unsigned("GET", "/v1/trades").await;
    assert_eq!(status, 200, "{first}");
    assert_eq!(first["trades"].as_array().map(Vec::len), Some(0), "{first}");
    let admin = connect(&s.parts.journal_admin).await;
    let mut before = outcomes_and_clears(&admin).await.0;

    rest_a_cross(&s, &clock, &keys, 1, 10_100_000).await;
    archived_to_the_head(&s, &clock).await;
    let seal1 = to_the_next_minute_seal(&clock, &feed);
    let clears = until_outcomes(&admin, "clear 1 commits", before + 1, seal1).await;
    before += 1;
    archived_to_the_head(&s, &clock).await;
    let v = until_market_read(&clock, "the first trade is public", || async {
        let (status, v) = s.call_unsigned("GET", "/v1/trades").await;
        (status == 200 && v["trades"].as_array().is_some_and(|t| t.len() == 1)).then_some(v)
    })
    .await;
    let trade1 = v["trades"][0].clone();
    assert_eq!(trade1["price"], json!(10_100_000), "{v}");
    assert_eq!(trade1["volume"], json!("1"), "{v}");
    assert_eq!(trade1["time"], json!(time_text(clears[0].1)), "{v}");
    assert!(
        trade1.get("aggressor").is_none(),
        "spec 1 defines no batch aggressor: {v}"
    );
    assert_eq!(trade1["position"]["gen"], json!(s.generation), "{v}");
    assert!(
        trade1["batch"]["seq"].as_u64().expect("a batch seq")
            < trade1["position"]["seq"].as_u64().expect("a position seq"),
        "the batch is its seal, before the outcome: {v}"
    );

    let seal2 = to_the_next_minute_seal(&clock, &feed);
    until_outcomes(&admin, "a no-trade commits", before + 1, seal2).await;
    before += 1;
    archived_to_the_head(&s, &clock).await;
    let (status, v) = s.call_unsigned("GET", "/v1/trades").await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(
        v["trades"].as_array().map(Vec::len),
        Some(1),
        "a no-trade makes no trade: {v}"
    );

    place_market_order(&s, &clock, &keys[0], 5, "buy", 10_200_000, 2).await;
    place_market_order(&s, &clock, &keys[1], 6, "sell", 10_200_000, 2).await;
    archived_to_the_head(&s, &clock).await;
    let seal3 = to_the_next_minute_seal(&clock, &feed);
    until_outcomes(&admin, "clear 2 commits", before + 1, seal3).await;
    archived_to_the_head(&s, &clock).await;
    let v = until_market_read(&clock, "the second trade is public", || async {
        let (status, v) = s.call_unsigned("GET", "/v1/trades").await;
        (status == 200 && v["trades"].as_array().is_some_and(|t| t.len() == 2)).then_some(v)
    })
    .await;
    assert_eq!(v["trades"][0]["price"], json!(10_200_000), "{v}");
    assert_eq!(v["trades"][0]["volume"], json!("2"), "{v}");
    assert_eq!(v["trades"][1]["price"], json!(10_100_000), "{v}");
    assert!(v["next"].is_null() || v["next"].is_number(), "{v}");

    let (status, ticker) = s.call_unsigned("GET", "/v1/ticker").await;
    assert_eq!(status, 200, "{ticker}");
    assert_eq!(ticker["last"]["price"], v["trades"][0]["price"], "{ticker}");
    assert_eq!(ticker["last"]["time"], v["trades"][0]["time"], "{ticker}");
    assert_eq!(
        ticker["day"],
        json!({"high": 10_200_000, "low": 10_100_000, "volume_lots": "3",
               "volume_microusdt": "30500000", "batches": 2, "previous_price": null}),
        "{ticker}"
    );

    let (status, page1) = s.call_unsigned("GET", "/v1/trades?limit=1").await;
    assert_eq!(status, 200, "{page1}");
    assert_eq!(page1["trades"].as_array().map(Vec::len), Some(1), "{page1}");
    assert_eq!(page1["trades"][0]["price"], json!(10_200_000), "{page1}");
    let next = page1["next"].as_u64().expect("an older trade is next");
    assert_eq!(
        next,
        page1["trades"][0]["position"]["seq"].as_u64().expect("seq")
    );
    let (status, page2) = s
        .call_unsigned("GET", &format!("/v1/trades?limit=1&before={next}"))
        .await;
    assert_eq!(status, 200, "{page2}");
    assert_eq!(page2["trades"].as_array().map(Vec::len), Some(1), "{page2}");
    assert_eq!(page2["trades"][0]["price"], json!(10_100_000), "{page2}");
    assert!(
        page2["next"].is_null(),
        "the oldest trade has no next: {page2}"
    );
}

async fn trades_and_candles_wait_for_public(format: RecordFormat) {
    let MarketClock { s, clock, feed } = market_clock(format, MINUTE_SEALS).await;
    let keys = aligned_band_traders(&s, &clock, &feed, format).await;
    let admin = connect(&s.parts.journal_admin).await;
    let (status, v) = s.call_unsigned("GET", "/v1/trades").await;
    assert_eq!(status, 200, "{v}");
    let (status, v) = s.call_unsigned("GET", "/v1/candles?interval=1m").await;
    assert_eq!(status, 200, "{v}");
    rest_a_cross(&s, &clock, &keys, 1, 10_100_000).await;
    archived_to_the_head(&s, &clock).await;
    let before = outcomes_and_clears(&admin).await.0;
    s.parts.cut.cut();
    let seal = to_the_next_minute_seal(&clock, &feed);
    until_outcomes(
        &admin,
        "the clear commits under a cut archive",
        before + 1,
        seal,
    )
    .await;
    after_a_published_turn(&s).await;
    let (status, trades) = s.call_unsigned("GET", "/v1/trades").await;
    assert_eq!(status, 200, "{trades}");
    assert_eq!(
        trades["trades"].as_array().map(Vec::len),
        Some(0),
        "not public yet: {trades}"
    );
    let (status, candles) = s.call_unsigned("GET", "/v1/candles?interval=1m").await;
    assert_eq!(status, 200, "{candles}");
    assert_eq!(
        candles["candles"].as_array().map(Vec::len),
        Some(0),
        "not public yet: {candles}"
    );
    let (status, ticker) = s.call_unsigned("GET", "/v1/ticker").await;
    assert_eq!(status, 200, "{ticker}");
    assert_eq!(ticker["last"], Value::Null, "{ticker}");
    assert_eq!(ticker["day"]["batches"], json!(0), "{ticker}");
    let (status, book) = s.call_unsigned("GET", "/v1/book?depth=1").await;
    assert_eq!(status, 200, "{book}");
    assert_eq!(book["bids"], json!([]), "not public yet: {book}");
    s.parts.cut.mend();
    let v = until_market_read(
        &clock,
        "the trade is public after the archive mends",
        || async {
            let (status, v) = s.call_unsigned("GET", "/v1/trades").await;
            (status == 200 && v["trades"].as_array().is_some_and(|t| t.len() == 1)).then_some(v)
        },
    )
    .await;
    assert_eq!(v["trades"][0]["price"], json!(10_100_000), "{v}");
}

#[tokio::test]
async fn public_trades_and_candles_wait_for_a_public_outcome() {
    trades_and_candles_wait_for_public(RecordFormat::Two).await;
    trades_and_candles_wait_for_public(RecordFormat::One).await;
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one journey through three buckets and two pages"
)]
async fn candles_summarize_clears_into_utc_buckets_and_page_without_splitting_one() {
    let MarketClock { s, clock, feed } = market_clock(RecordFormat::One, MINUTE_SEALS).await;
    let keys = aligned_band_traders(&s, &clock, &feed, RecordFormat::One).await;
    let admin = connect(&s.parts.journal_admin).await;
    let (status, v) = s.call_unsigned("GET", "/v1/candles?interval=5m").await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["candles"].as_array().map(Vec::len), Some(0), "{v}");
    let block = 300_000_000_u64;
    let now = clock.now_utc().get();
    let first_bucket = (now / block + 1) * block;
    let mut before = outcomes_and_clears(&admin).await.0;

    rest_a_cross(&s, &clock, &keys, 1, 10_100_000).await;
    archived_to_the_head(&s, &clock).await;
    feed.set(Some(quote_at(10_000_000, UtcMicros::new(first_bucket))));
    clock.advance(Duration::from_micros(first_bucket + 1_000 - now));
    until_outcomes(
        &admin,
        "the older bucket's clear",
        before + 1,
        UtcMicros::new(first_bucket),
    )
    .await;
    before += 1;
    archived_to_the_head(&s, &clock).await;

    let second_bucket = first_bucket + block;
    let at = clock.now_utc().get();
    place_market_order(&s, &clock, &keys[0], 5, "buy", 10_200_000, 1).await;
    place_market_order(&s, &clock, &keys[1], 6, "sell", 10_200_000, 1).await;
    archived_to_the_head(&s, &clock).await;
    feed.set(Some(quote_at(10_000_000, UtcMicros::new(second_bucket))));
    clock.advance(Duration::from_micros(second_bucket + 1_000 - at));
    until_outcomes(
        &admin,
        "the newer bucket's first clear",
        before + 1,
        UtcMicros::new(second_bucket),
    )
    .await;
    before += 1;
    archived_to_the_head(&s, &clock).await;

    let at = clock.now_utc().get();
    place_market_order(&s, &clock, &keys[0], 7, "buy", 10_100_000, 2).await;
    place_market_order(&s, &clock, &keys[1], 8, "sell", 10_100_000, 2).await;
    archived_to_the_head(&s, &clock).await;
    let third = second_bucket + 60_000_000;
    feed.set(Some(quote_at(10_000_000, UtcMicros::new(third))));
    clock.advance(Duration::from_micros(third + 1_000 - at));
    until_outcomes(
        &admin,
        "the newer bucket's second clear",
        before + 1,
        UtcMicros::new(third),
    )
    .await;
    archived_to_the_head(&s, &clock).await;

    let v = until_market_read(&clock, "two candles are public", || async {
        let (status, v) = s.call_unsigned("GET", "/v1/candles?interval=5m").await;
        (status == 200 && v["candles"].as_array().is_some_and(|c| c.len() == 2)).then_some(v)
    })
    .await;
    let newest = &v["candles"][0];
    assert_eq!(
        newest["start"],
        json!(time_text(UtcMicros::new(second_bucket))),
        "{v}"
    );
    assert_eq!(newest["open"], json!(10_200_000), "{v}");
    assert_eq!(newest["high"], json!(10_200_000), "{v}");
    assert_eq!(newest["low"], json!(10_100_000), "{v}");
    assert_eq!(newest["close"], json!(10_100_000), "{v}");
    assert_eq!(newest["volume"], json!("3"), "{v}");
    let older = &v["candles"][1];
    assert_eq!(
        older["start"],
        json!(time_text(UtcMicros::new(first_bucket))),
        "{v}"
    );
    assert_eq!(older["open"], json!(10_100_000), "{v}");
    assert_eq!(older["close"], json!(10_100_000), "{v}");
    assert_eq!(older["volume"], json!("1"), "{v}");
    assert!(v["next"].is_null(), "both buckets fit in one page: {v}");

    let (status, page1) = s
        .call_unsigned("GET", "/v1/candles?interval=5m&limit=1")
        .await;
    assert_eq!(status, 200, "{page1}");
    assert_eq!(
        page1["candles"].as_array().map(Vec::len),
        Some(1),
        "{page1}"
    );
    assert_eq!(
        page1["candles"][0]["start"],
        json!(time_text(UtcMicros::new(second_bucket))),
        "{page1}"
    );
    let next = page1["next"].as_u64().expect("an older bucket is next");
    let (status, page2) = s
        .call_unsigned(
            "GET",
            &format!("/v1/candles?interval=5m&limit=1&before={next}"),
        )
        .await;
    assert_eq!(status, 200, "{page2}");
    assert_eq!(
        page2["candles"].as_array().map(Vec::len),
        Some(1),
        "{page2}"
    );
    assert_eq!(
        page2["candles"][0]["start"],
        json!(time_text(UtcMicros::new(first_bucket))),
        "{page2}"
    );
    assert!(page2["next"].is_null(), "{page2}");
}

#[tokio::test]
async fn candles_require_a_known_interval() {
    let MarketClock { s, .. } = market_clock(RecordFormat::One, MINUTE_SEALS).await;
    for target in [
        "/v1/candles",
        "/v1/candles?interval=2m",
        "/v1/candles?interval=10m",
    ] {
        let (status, v) = s.call_unsigned("GET", target).await;
        assert_eq!(status, 400, "{target}: {v}");
        assert_eq!(v["code"], json!("body"), "{target}: {v}");
    }
}

#[tokio::test]
async fn book_depth_one_two_and_three_show_resting_orders_never_the_open_batch() {
    let MarketClock { s, clock, feed } = market_clock(RecordFormat::One, MINUTE_SEALS).await;
    let keys = aligned_band_traders(&s, &clock, &feed, RecordFormat::One).await;
    let admin = connect(&s.parts.journal_admin).await;
    let (status, v) = s.call_unsigned("GET", "/v1/book?depth=1").await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(
        (v["bids"].clone(), v["asks"].clone()),
        (json!([]), json!([])),
        "{v}"
    );

    place_market_order(&s, &clock, &keys[0], 1, "sell", 10_100_000, 2).await;
    place_market_order(&s, &clock, &keys[1], 2, "buy", 10_100_000, 1).await;
    place_market_order(&s, &clock, &keys[0], 3, "buy", 9_900_000, 2).await;
    place_market_order(&s, &clock, &keys[1], 4, "sell", 10_200_000, 2).await;
    archived_to_the_head(&s, &clock).await;
    let before = outcomes_and_clears(&admin).await.0;
    let seal = to_the_next_minute_seal(&clock, &feed);
    until_outcomes(&admin, "the clear leaves resting orders", before + 1, seal).await;
    archived_to_the_head(&s, &clock).await;
    let v = until_market_read(&clock, "the resting book is public", || async {
        let (status, v) = s.call_unsigned("GET", "/v1/book?depth=1").await;
        (status == 200 && v["bids"].as_array().is_some_and(|b| b.len() == 1)).then_some(v)
    })
    .await;
    assert_eq!(v["bids"], json!([{"price": 9_900_000, "size": "2"}]), "{v}");
    assert_eq!(
        v["asks"],
        json!([{"price": 10_100_000, "size": "1"}]),
        "{v}"
    );

    let (status, two) = s.call_unsigned("GET", "/v1/book?depth=2").await;
    assert_eq!(status, 200, "{two}");
    assert_eq!(
        two["bids"],
        json!([{"price": 9_900_000, "size": "2"}]),
        "{two}"
    );
    assert_eq!(
        two["asks"],
        json!([
            {"price": 10_100_000, "size": "1"},
            {"price": 10_200_000, "size": "2"}
        ]),
        "{two}"
    );

    let (status, three) = s.call_unsigned("GET", "/v1/book?depth=3").await;
    assert_eq!(status, 200, "{three}");
    let bid = &three["bids"][0];
    assert_eq!(bid["price"], json!(9_900_000), "{three}");
    assert_eq!(bid["size"], json!("2"), "{three}");
    let seal_seq = bid["batch"].as_u64().expect("the arrival batch");
    assert_eq!(
        three["asks"]
            .as_array()
            .expect("asks")
            .iter()
            .map(|a| a["batch"].as_u64().expect("a batch"))
            .collect::<Vec<_>>(),
        vec![seal_seq, seal_seq],
        "each resting order carries the batch it joined: {three}"
    );
    for side in ["bids", "asks"] {
        for order in three[side].as_array().expect("levels") {
            let keys: Vec<&str> = order
                .as_object()
                .expect("a level")
                .keys()
                .map(String::as_str)
                .collect();
            assert_eq!(keys, vec!["batch", "price", "size"], "{three}");
        }
    }

    place_market_order(&s, &clock, &keys[0], 9, "buy", 9_950_000, 1).await;
    after_a_published_turn(&s).await;
    let (status, open) = s.call_unsigned("GET", "/v1/book?depth=1").await;
    assert_eq!(status, 200, "{open}");
    assert_eq!(
        open["bids"],
        json!([{"price": 9_900_000, "size": "2"}]),
        "an order of the open batch is not public: {open}"
    );
}

#[tokio::test]
async fn book_three_carries_no_account_or_order_id() {
    let MarketClock { s, clock, feed } = market_clock(RecordFormat::One, MINUTE_SEALS).await;
    let keys = band_traders(&s, &clock, RecordFormat::One).await;
    let admin = connect(&s.parts.journal_admin).await;
    let placed = place_market_order(&s, &clock, &keys[0], 1, "sell", 10_100_000, 1).await;
    let order_id = placed["order"].as_u64().expect("an order id");
    archived_to_the_head(&s, &clock).await;
    let before = outcomes_and_clears(&admin).await.0;
    let seal = to_the_next_minute_seal(&clock, &feed);
    until_outcomes(&admin, "the resting order stays", before + 1, seal).await;
    archived_to_the_head(&s, &clock).await;
    let book = until_market_read(&clock, "the resting order is public", || async {
        let (status, v) = s.call_unsigned("GET", "/v1/book?depth=3").await;
        (status == 200 && !v["asks"].as_array().is_some_and(Vec::is_empty)).then_some(v)
    })
    .await;
    assert!(!book["asks"].as_array().expect("asks").is_empty(), "{book}");
    let text = serde_json::to_string(&book).expect("json");
    for account in [A, B] {
        assert!(
            !text.contains(&format!("{:032x}", account.get())),
            "no account id: {book}"
        );
    }
    for side in ["bids", "asks"] {
        for order in book[side].as_array().expect("levels") {
            let object = order.as_object().expect("a level");
            let fields: Vec<&str> = object.keys().map(String::as_str).collect();
            assert_eq!(fields, vec!["batch", "price", "size"], "{book}");
            assert!(
                object
                    .values()
                    .all(|value| value.as_u64() != Some(order_id)),
                "no field carries the order id: {book}"
            );
        }
    }
}

#[tokio::test]
async fn book_is_as_of_the_last_public_outcome() {
    let MarketClock { s, clock, feed } = market_clock(RecordFormat::Two, MINUTE_SEALS).await;
    let keys = aligned_band_traders(&s, &clock, &feed, RecordFormat::Two).await;
    let admin = connect(&s.parts.journal_admin).await;
    let (status, v) = s.call_unsigned("GET", "/v1/book?depth=1").await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(
        (v["bids"].clone(), v["asks"].clone()),
        (json!([]), json!([])),
        "{v}"
    );

    place_market_order(&s, &clock, &keys[0], 1, "buy", 10_100_000, 2).await;
    place_market_order(&s, &clock, &keys[1], 2, "sell", 10_100_000, 1).await;
    archived_to_the_head(&s, &clock).await;
    let before = outcomes_and_clears(&admin).await.0;
    let seal1 = to_the_next_minute_seal(&clock, &feed);
    until_outcomes(
        &admin,
        "the first clear leaves a resting bid",
        before + 1,
        seal1,
    )
    .await;
    archived_to_the_head(&s, &clock).await;
    let first = until_market_read(&clock, "the first resting book is public", || async {
        let (status, v) = s.call_unsigned("GET", "/v1/book?depth=1").await;
        (status == 200 && v["bids"].as_array().is_some_and(|b| b.len() == 1)).then_some(v)
    })
    .await;
    assert_eq!(
        first["bids"],
        json!([{"price": 10_100_000, "size": "1"}]),
        "{first}"
    );

    place_market_order(&s, &clock, &keys[0], 3, "buy", 10_050_000, 1).await;
    place_market_order(&s, &clock, &keys[1], 4, "sell", 10_050_000, 1).await;
    archived_to_the_head(&s, &clock).await;
    s.parts.cut.cut();
    let before = outcomes_and_clears(&admin).await.0;
    let seal2 = to_the_next_minute_seal(&clock, &feed);
    until_outcomes(
        &admin,
        "the second clear commits under a cut",
        before + 1,
        seal2,
    )
    .await;
    after_a_published_turn(&s).await;
    let (status, during) = s.call_unsigned("GET", "/v1/book?depth=1").await;
    assert_eq!(status, 200, "{during}");
    assert_eq!(
        during["bids"],
        json!([{"price": 10_100_000, "size": "1"}]),
        "the previous public book is served while the new outcome waits: {during}"
    );
    s.parts.cut.mend();
    let after = until_market_read(&clock, "the new resting book is public", || async {
        let (status, v) = s.call_unsigned("GET", "/v1/book?depth=1").await;
        (status == 200 && v["bids"][0]["price"] == 10_050_000).then_some(v)
    })
    .await;
    assert_eq!(after["bids"][0]["price"], json!(10_050_000), "{after}");
    assert_eq!(after["bids"][0]["size"], json!("1"), "{after}");
}

#[tokio::test]
async fn book_survives_a_restart() {
    let MarketClock { s, clock, feed } = market_clock(RecordFormat::One, MINUTE_SEALS).await;
    let keys = aligned_band_traders(&s, &clock, &feed, RecordFormat::One).await;
    let admin = connect(&s.parts.journal_admin).await;
    place_market_order(&s, &clock, &keys[0], 1, "sell", 10_100_000, 2).await;
    place_market_order(&s, &clock, &keys[1], 2, "buy", 10_100_000, 1).await;
    archived_to_the_head(&s, &clock).await;
    let before = outcomes_and_clears(&admin).await.0;
    let seal = to_the_next_minute_seal(&clock, &feed);
    until_outcomes(&admin, "the resting ask is public", before + 1, seal).await;
    archived_to_the_head(&s, &clock).await;
    let first = until_market_read(&clock, "the resting ask is public", || async {
        let (status, v) = s.call_unsigned("GET", "/v1/book?depth=2").await;
        (status == 200 && v["asks"].as_array().is_some_and(|a| a.len() == 1)).then_some(v)
    })
    .await;
    let s = restart_band_server(s, &clock, &feed, false).await;
    let again = until_market_read(&clock, "the same book after a restart", || async {
        let (status, v) = s.call_unsigned("GET", "/v1/book?depth=2").await;
        (status == 200 && v["asks"].as_array().is_some_and(|a| a.len() == 1)).then_some(v)
    })
    .await;
    assert_eq!(again["asks"], first["asks"], "{again}");
    assert_eq!(again["bids"], first["bids"], "{again}");
}

#[tokio::test]
async fn fills_are_the_accounts_own_newest_first_with_fee_and_liquidity() {
    let MarketClock { s, clock, feed } = market_clock(RecordFormat::One, MINUTE_SEALS).await;
    let keys = aligned_band_traders(&s, &clock, &feed, RecordFormat::One).await;
    let admin = connect(&s.parts.journal_admin).await;
    let (status, v) = s.call(&keys[0], "GET", "/v1/fills", Value::Null).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["fills"].as_array().map(Vec::len), Some(0), "{v}");
    let mut before = outcomes_and_clears(&admin).await.0;

    place_market_order(&s, &clock, &keys[0], 1, "sell", 10_100_000, 1).await;
    archived_to_the_head(&s, &clock).await;
    let seal1 = to_the_next_minute_seal(&clock, &feed);
    until_outcomes(&admin, "the resting sell stays", before + 1, seal1).await;
    before += 1;
    archived_to_the_head(&s, &clock).await;

    place_market_order(&s, &clock, &keys[1], 2, "buy", 10_100_000, 1).await;
    archived_to_the_head(&s, &clock).await;
    let seal2 = to_the_next_minute_seal(&clock, &feed);
    until_outcomes(&admin, "the resting sell fills", before + 1, seal2).await;
    before += 1;
    archived_to_the_head(&s, &clock).await;
    let fills_a = until_market_read(&clock, "A sees one resting fill", || async {
        let (status, v) = s.call(&keys[0], "GET", "/v1/fills", Value::Null).await;
        (status == 200 && v["fills"].as_array().is_some_and(|f| f.len() == 1)).then_some(v)
    })
    .await;
    let fills_b = until_market_read(&clock, "B sees one arriving fill", || async {
        let (status, v) = s.call(&keys[1], "GET", "/v1/fills", Value::Null).await;
        (status == 200 && v["fills"].as_array().is_some_and(|f| f.len() == 1)).then_some(v)
    })
    .await;
    assert_eq!(
        fills_a["fills"][0]["liquidity"],
        json!("resting"),
        "{fills_a}"
    );
    assert_eq!(fills_a["fills"][0]["fee"], json!(0), "{fills_a}");
    assert_eq!(
        fills_b["fills"][0]["liquidity"],
        json!("arriving"),
        "{fills_b}"
    );
    assert_eq!(fills_b["fills"][0]["fee"], json!(4_000), "{fills_b}");
    assert_eq!(fills_a["fills"][0]["price"], json!(10_100_000), "{fills_a}");
    assert_eq!(fills_a["fills"][0]["lots"], json!(1), "{fills_a}");

    place_market_order(&s, &clock, &keys[0], 3, "buy", 10_100_000, 1).await;
    place_market_order(&s, &clock, &keys[1], 4, "sell", 10_100_000, 1).await;
    archived_to_the_head(&s, &clock).await;
    let seal3 = to_the_next_minute_seal(&clock, &feed);
    until_outcomes(&admin, "A buys arriving", before + 1, seal3).await;
    archived_to_the_head(&s, &clock).await;
    let fills_a = until_market_read(&clock, "A sees two fills", || async {
        let (status, v) = s.call(&keys[0], "GET", "/v1/fills", Value::Null).await;
        (status == 200 && v["fills"].as_array().is_some_and(|f| f.len() == 2)).then_some(v)
    })
    .await;
    assert_eq!(
        fills_a["fills"][0]["liquidity"],
        json!("arriving"),
        "{fills_a}"
    );
    assert_eq!(fills_a["fills"][0]["fee"], json!(4_000), "{fills_a}");
    assert_eq!(
        fills_a["fills"][1]["liquidity"],
        json!("resting"),
        "{fills_a}"
    );

    let (status, page1) = s
        .call(&keys[0], "GET", "/v1/fills?limit=1", Value::Null)
        .await;
    assert_eq!(status, 200, "{page1}");
    assert_eq!(page1["fills"].as_array().map(Vec::len), Some(1), "{page1}");
    let next = page1["next"].as_u64().expect("an older fill is next");
    assert_eq!(
        next,
        page1["fills"][0]["position"]["seq"].as_u64().expect("seq")
    );
    let (status, page2) = s
        .call(
            &keys[0],
            "GET",
            &format!("/v1/fills?limit=1&before={next}"),
            Value::Null,
        )
        .await;
    assert_eq!(status, 200, "{page2}");
    assert_eq!(page2["fills"].as_array().map(Vec::len), Some(1), "{page2}");
    assert_eq!(page2["fills"][0]["liquidity"], json!("resting"), "{page2}");
    assert!(page2["next"].is_null(), "{page2}");
}

#[tokio::test]
async fn orders_history_lists_the_accounts_order_events_newest_first() {
    let MarketClock { s, clock, feed } = market_clock(RecordFormat::One, MINUTE_SEALS).await;
    let keys = aligned_band_traders(&s, &clock, &feed, RecordFormat::One).await;
    let admin = connect(&s.parts.journal_admin).await;
    let (status, v) = s
        .call(&keys[0], "GET", "/v1/orders/history", Value::Null)
        .await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["entries"].as_array().map(Vec::len), Some(0), "{v}");

    let placed = place_market_order(&s, &clock, &keys[0], 1, "buy", 9_900_000, 2).await;
    let id = placed["order"].as_u64().expect("an order id");
    let (status, m) = ticking(
        &clock,
        s.call(
            &keys[0],
            "PATCH",
            &format!("/v1/orders/{id}"),
            json!({"price": 9_900_000, "lots": 1, "expected": 2}),
        ),
    )
    .await;
    assert_eq!(
        (status, m["reply"].clone()),
        (200, json!("modified")),
        "{m}"
    );
    let (status, c) = ticking(
        &clock,
        s.call(&keys[0], "DELETE", &format!("/v1/orders/{id}"), Value::Null),
    )
    .await;
    assert_eq!(
        (status, c["reply"].clone()),
        (200, json!("cancelled")),
        "{c}"
    );
    place_market_order(&s, &clock, &keys[0], 2, "buy", 10_100_000, 1).await;
    place_market_order(&s, &clock, &keys[1], 3, "sell", 10_100_000, 1).await;
    archived_to_the_head(&s, &clock).await;
    let before = outcomes_and_clears(&admin).await.0;
    let seal = to_the_next_minute_seal(&clock, &feed);
    until_outcomes(&admin, "A's buy fills", before + 1, seal).await;
    archived_to_the_head(&s, &clock).await;
    let entries = until_market_read(&clock, "A's order history has its fill", || async {
        let (status, v) = s
            .call(&keys[0], "GET", "/v1/orders/history", Value::Null)
            .await;
        (status == 200 && v["entries"].as_array().is_some_and(|e| e.len() >= 5)).then_some(v)
    })
    .await;
    let kinds: Vec<String> = entries["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|e| e["kind"].as_str().expect("a kind").to_owned())
        .collect();
    assert_eq!(kinds.len(), 5, "{entries}");
    assert_eq!(kinds[0], "fill", "newest first: {entries}");
    assert_eq!(
        entries["entries"][0]["liquidity"],
        json!("arriving"),
        "{entries}"
    );
    assert_eq!(kinds[1], "order_accepted", "{entries}");
    assert_eq!(kinds[2], "order_cancelled", "{entries}");
    assert_eq!(kinds[3], "order_modified", "{entries}");
    assert_eq!(kinds[4], "order_accepted", "{entries}");
    let seqs: Vec<u64> = entries["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|e| e["position"]["seq"].as_u64().expect("seq"))
        .collect();
    assert!(seqs.windows(2).all(|w| w[0] > w[1]), "{seqs:?}");
    let (status, page) = s
        .call(&keys[0], "GET", "/v1/orders/history?limit=2", Value::Null)
        .await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["entries"].as_array().map(Vec::len), Some(2), "{page}");
    assert_eq!(page["entries"][0]["kind"], json!("fill"), "{page}");
    assert!(page["next"].is_number(), "older entries are next: {page}");
}

#[tokio::test]
async fn private_history_refuses_unsigned_and_isolates_accounts() {
    let MarketClock { s, clock, feed } = market_clock(RecordFormat::One, MINUTE_SEALS).await;
    let keys = aligned_band_traders(&s, &clock, &feed, RecordFormat::One).await;
    let admin = connect(&s.parts.journal_admin).await;
    for target in ["/v1/fills", "/v1/orders/history"] {
        let (status, v) = s.call_unsigned("GET", target).await;
        assert_eq!(status, 401, "{target}: {v}");
        assert_eq!(v["code"], json!("header"), "{target}: {v}");
    }
    rest_a_cross(&s, &clock, &keys, 1, 10_100_000).await;
    archived_to_the_head(&s, &clock).await;
    let before = outcomes_and_clears(&admin).await.0;
    let seal = to_the_next_minute_seal(&clock, &feed);
    until_outcomes(&admin, "the trade fills", before + 1, seal).await;
    archived_to_the_head(&s, &clock).await;
    let a = until_market_read(&clock, "A sees its fill", || async {
        let (status, v) = s.call(&keys[0], "GET", "/v1/fills", Value::Null).await;
        (status == 200 && v["fills"].as_array().is_some_and(|f| f.len() == 1)).then_some(v)
    })
    .await;
    let b = until_market_read(&clock, "B sees its fill", || async {
        let (status, v) = s.call(&keys[1], "GET", "/v1/fills", Value::Null).await;
        (status == 200 && v["fills"].as_array().is_some_and(|f| f.len() == 1)).then_some(v)
    })
    .await;
    assert_ne!(
        a["fills"][0]["position"], b["fills"][0]["position"],
        "{a} {b}"
    );
    assert_ne!(a["fills"][0]["order"], b["fills"][0]["order"], "{a} {b}");
    assert_eq!(a["fills"][0]["liquidity"], json!("arriving"), "{a}");
    assert_eq!(b["fills"][0]["liquidity"], json!("arriving"), "{b}");
}

#[tokio::test]
async fn market_reads_share_the_network_limit() {
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = serve_with(
        parts().await,
        clock,
        AppConfig {
            peer_requests_per_second: 2,
            ..config()
        },
    )
    .await;
    let ask = async |target: &str| {
        let extra = [("x-forwarded-for", "198.51.100.7".to_owned())];
        let (status, _, body) = s
            .http
            .send_with_headers(s.addr, "GET", target, &extra, Vec::new())
            .await;
        let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        (status, v["code"].as_str() == Some("rate"))
    };
    assert_eq!(ask("/v1/trades").await, (200, false));
    assert_eq!(ask("/v1/candles?interval=1m").await, (200, false));
    assert_eq!(ask("/v1/book?depth=1").await, (429, true));
}

#[tokio::test]
async fn public_market_reads_answer_no_store_without_credentials() {
    let MarketClock { s, .. } = market_clock(RecordFormat::One, MINUTE_SEALS).await;
    for target in [
        "/v1/trades",
        "/v1/candles?interval=1m",
        "/v1/book?depth=1",
        "/v1/ticker",
    ] {
        let (status, headers, body) = s
            .http
            .send_with_headers(s.addr, "GET", target, &[], Vec::new())
            .await;
        assert_eq!(status, 200, "{target}: {}", String::from_utf8_lossy(&body));
        assert_eq!(
            cache_control(&headers),
            vec!["no-store".to_owned()],
            "{target}"
        );
    }
}

#[tokio::test]
async fn book_depth_requires_a_known_depth() {
    let MarketClock { s, .. } = market_clock(RecordFormat::One, MINUTE_SEALS).await;
    for target in ["/v1/book", "/v1/book?depth=0", "/v1/book?depth=4"] {
        let (status, v) = s.call_unsigned("GET", target).await;
        assert_eq!(status, 400, "{target}: {v}");
        assert_eq!(v["code"], json!("body"), "{target}: {v}");
    }
}

fn hex_of(bytes: &[u8]) -> String {
    hex::encode(bytes)
}

#[tokio::test]
async fn an_api_without_the_faucet_has_no_leaderboard_route() {
    let with = server().await;
    let (status, v) = with.call_unsigned("GET", "/v1/leaderboard").await;
    assert_eq!(status, 200, "{v}");
    let without = serve_with(
        parts().await,
        Arc::new(SystemClock::with_health(HEALTHY)),
        AppConfig {
            faucet: false,
            ..config()
        },
    )
    .await;
    for (method, target) in [
        ("GET", "/v1/leaderboard"),
        ("GET", "/v1/leaderboard?period=day"),
        ("GET", "/v1/leaderboard?period=week"),
        ("GET", "/v1/leaderboard/me"),
        ("POST", "/v1/leaderboard/me"),
    ] {
        let (status, _) = without.call_unsigned(method, target).await;
        assert_eq!(status, 404, "{method} {target}: the route does not exist");
    }
}

#[tokio::test]
async fn the_leaderboard_is_public_answers_no_store_and_refuses_a_bad_query() {
    let MarketClock { s, .. } = market_clock(RecordFormat::One, MINUTE_SEALS).await;
    let (status, headers, body) = s
        .http
        .send_with_headers(s.addr, "GET", "/v1/leaderboard", &[], Vec::new())
        .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    assert_eq!(cache_control(&headers), vec!["no-store".to_owned()]);
    let v: Value = serde_json::from_slice(&body).expect("JSON");
    assert_eq!(v["period"], json!("all"), "{v}");
    assert_eq!(v["ranked"], json!([]), "{v}");
    for (target, code) in [
        ("/v1/leaderboard?period=year", "body"),
        ("/v1/leaderboard?sort=luck", "body"),
        ("/v1/leaderboard?limit=x", "range"),
    ] {
        let (status, v) = s.call_unsigned("GET", target).await;
        assert_eq!(status, 400, "{target}: {v}");
        assert_eq!(v["code"], json!(code), "{target}: {v}");
    }
}

#[tokio::test]
async fn the_leaderboard_answers_warming_while_the_competition_read_is_unavailable() {
    let p = parts().await;
    let admin = connect(&p.identity_admin).await;
    admin
        .batch_execute("ALTER TABLE competition_mail RENAME TO competition_mail_unavailable")
        .await
        .expect("disable competition reads");
    let s = serve_on(p, Arc::new(SystemClock::with_health(HEALTHY))).await;
    let (status, board) = s.call_unsigned("GET", "/v1/leaderboard").await;
    assert_eq!(status, 200, "the board answers during backfill: {board}");
    assert_eq!(board["warming"], json!(true), "{board}");
    assert_eq!(board["ranked"], json!([]), "{board}");
}

async fn leaderboard_at_the_head(s: &Server, clock: &Arc<ManualClock>) -> Value {
    let head = journal_head(s).await.seq();
    clock.advance(fbx_budget::LEADERBOARD_REFRESH);
    until_market_read(clock, "the board has folded the head", || async {
        let (status, board) = s.call_unsigned("GET", "/v1/leaderboard").await;
        assert_eq!(status, 200, "{board}");
        let warming = board["warming"].as_bool().expect("warming status");
        (!warming && board["watermark"]["seq"].as_u64() >= Some(head)).then_some(board)
    })
    .await
}

#[tokio::test]
async fn the_leaderboard_route_leaks_no_account_key_or_address() {
    let MarketClock { s, clock, feed } = market_clock(RecordFormat::One, MINUTE_SEALS).await;
    let keys = aligned_band_traders(&s, &clock, &feed, RecordFormat::One).await;
    let admin = connect(&s.parts.journal_admin).await;
    let before = outcomes_and_clears(&admin).await.0;
    rest_a_cross(&s, &clock, &keys, 1, 10_100_000).await;
    archived_to_the_head(&s, &clock).await;
    let seal = to_the_next_minute_seal(&clock, &feed);
    until_outcomes(&admin, "the cross clears", before + 1, seal).await;
    archived_to_the_head(&s, &clock).await;
    until_market_read(&clock, "the trade is public", || async {
        let (status, v) = s.call_unsigned("GET", "/v1/trades").await;
        (status == 200 && v["trades"].as_array().is_some_and(|t| t.len() == 1)).then_some(v)
    })
    .await;
    let board = leaderboard_at_the_head(&s, &clock).await;
    let unranked = board["unranked"].as_array().expect("a list");
    assert_eq!(unranked.len(), 2, "both accounts traded once: {board}");
    for row in unranked {
        assert_eq!(row["fills"], json!(1), "{board}");
        assert_eq!(row["reason"], json!("needs_fills"), "{board}");
        assert!(
            row["name"]
                .as_str()
                .is_some_and(|n| n.starts_with("trader-")),
            "{board}"
        );
    }
    let text = board.to_string();
    for account in [A, B] {
        let id = format!("{:032x}", account.get());
        assert!(!text.contains(&id), "an account id is in {text}");
    }
    for key in &keys {
        assert!(!text.contains(&hex_of(&key.id)), "a key id is in {text}");
    }
    assert!(!text.contains('@'), "{text}");
    assert!(!text.contains("account"), "{text}");
}

async fn set_name(s: &Server, key: &Key, name: &str) -> (u16, Value) {
    s.call(key, "POST", "/v1/leaderboard/me", json!({"name": name}))
        .await
}

#[tokio::test]
async fn the_weekly_challenge_keeps_the_oldest_operator() {
    let MarketClock { s, clock, .. } = market_clock(RecordFormat::One, MINUTE_SEALS).await;
    for account in [C, B, A] {
        clock.advance(fbx_budget::TICK);
        ticking(&clock, s.app.open_account(account))
            .await
            .expect("provisioned");
        let key = s.key(account, Scope::Trade, &[]).await;
        let (status, body) = ticking(&clock, s.call(&key, "POST", "/v1/faucet", Value::Null)).await;
        assert_eq!(status, 200, "{body}");
    }
    let identity = connect(&s.parts.identity_admin).await;
    archived_to_the_head(&s, &clock).await;
    let head = journal_head(&s).await.seq();
    let mark = async |account: AccountId, name: &str| {
        identity
            .execute(
                "INSERT INTO leaderboard_profile (account, name, operator) VALUES ($1, $2, true)",
                &[&account.get().to_be_bytes().as_slice(), &name],
            )
            .await
            .expect("mark the operator");
    };
    let weekly = async |count| {
        clock.advance(fbx_budget::LEADERBOARD_REFRESH);
        until_market_read(
            &clock,
            "the leaderboard has all the marked operators",
            || async {
                let (status, body) = s.call_unsigned("GET", "/v1/leaderboard?period=week").await;
                assert_eq!(status, 200, "{body}");
                (body["warming"] == json!(false)
                    && body["watermark"]["seq"].as_u64() >= Some(head)
                    && body["operator"].as_array().map(Vec::len) == Some(count))
                .then_some(body)
            },
        )
        .await
    };

    mark(C, "first-house").await;
    let single = weekly(1).await;
    let (status, all) = s.call_unsigned("GET", "/v1/leaderboard?period=all").await;
    assert_eq!(status, 200, "{all}");
    let challenge = &single["challenge"];
    let expected = json!({
        "bot_all_time": all["operator"][0],
        "this_week": {
            "ahead": 0, "behind": 0, "tied": 0, "top": [],
            "bot": single["operator"][0], "starts_at": challenge["this_week"]["starts_at"],
        },
        "last_week": {
            "ahead": null, "behind": null, "tied": null, "top": [],
            "bot": null, "starts_at": challenge["last_week"]["starts_at"],
        },
    });
    assert_eq!(challenge["bot_all_time"]["name"], json!("first-house"));
    assert_eq!(challenge.to_string(), expected.to_string());

    mark(B, "second-house").await;
    let two = weekly(2).await;
    mark(A, "third-house").await;
    let three = weekly(3).await;
    assert_eq!(
        three["challenge"]["bot_all_time"]["name"],
        json!("first-house")
    );
    assert_eq!(two["challenge"].to_string(), challenge.to_string());
    assert_eq!(three["challenge"].to_string(), challenge.to_string());
}

#[tokio::test]
async fn the_weekly_leaderboard_serves_public_challenge_scores_and_keeps_the_bot_apart() {
    let MarketClock { s, clock, .. } = market_clock(RecordFormat::One, MINUTE_SEALS).await;
    let keys = band_traders(&s, &clock, RecordFormat::One).await;
    let identity = connect(&s.parts.identity_admin).await;
    identity
        .execute(
            "INSERT INTO leaderboard_profile (account, name, operator) VALUES ($1, 'house-bot', true)",
            &[&B.get().to_be_bytes().as_slice()],
        )
        .await
        .expect("mark the bot");
    archived_to_the_head(&s, &clock).await;
    let head = journal_head(&s).await.seq();
    clock.advance(fbx_budget::LEADERBOARD_REFRESH);
    until_market_read(&clock, "the leaderboard has the marked bot", || async {
        let (status, board) = s.call_unsigned("GET", "/v1/leaderboard").await;
        assert_eq!(status, 200, "{board}");
        (board["warming"] == json!(false) && board["watermark"]["seq"].as_u64() >= Some(head))
            .then_some(board)
    })
    .await;

    let target = "/v1/leaderboard?period=week&limit=1&sort=risk";
    let (status, headers, body) = s
        .http
        .send_with_headers(s.addr, "GET", target, &[], Vec::new())
        .await;
    assert_eq!(status, 200);
    assert_eq!(cache_control(&headers), vec!["no-store".to_owned()]);
    let body: Value = serde_json::from_slice(&body).expect("JSON");
    let challenge = &body["challenge"];
    assert_eq!(
        challenge["bot_all_time"]["name"],
        json!("house-bot"),
        "{body}"
    );
    assert_eq!(challenge["this_week"]["bot"]["rank"], Value::Null, "{body}");
    assert!(challenge["this_week"]["bot"]["pnl"].is_string(), "{body}");
    assert!(
        challenge["this_week"]["bot"]["return_percent"].is_string(),
        "{body}"
    );
    assert_eq!(challenge["this_week"]["top"], json!([]), "{body}");
    assert_eq!(challenge["this_week"]["ahead"], json!(0), "{body}");
    assert_eq!(challenge["this_week"]["behind"], json!(0), "{body}");
    assert_eq!(challenge["last_week"]["top"], json!([]), "{body}");
    for account in [A, B] {
        assert!(
            !challenge
                .to_string()
                .contains(&format!("{:032x}", account.get()))
        );
    }
    let (status, own) = s
        .call(
            &keys[0],
            "GET",
            "/v1/leaderboard/me?period=week",
            Value::Null,
        )
        .await;
    assert_eq!(status, 200, "{own}");
    assert_eq!(own["week_starts_at"], challenge["this_week"]["starts_at"]);
}

#[tokio::test]
async fn the_weekly_board_keeps_its_scores_when_a_later_refresh_fails() {
    let MarketClock { s, clock, .. } = market_clock(RecordFormat::One, MINUTE_SEALS).await;
    band_traders(&s, &clock, RecordFormat::One).await;
    archived_to_the_head(&s, &clock).await;
    leaderboard_at_the_head(&s, &clock).await;
    let week = "/v1/leaderboard?period=week&limit=5";
    let (status, ready) = s.call_unsigned("GET", week).await;
    assert_eq!(status, 200, "{ready}");
    assert_eq!(ready["warming"], json!(false), "{ready}");
    let admin = connect(&s.parts.identity_admin).await;
    admin
        .batch_execute("ALTER TABLE competition_mail RENAME TO competition_mail_unavailable")
        .await
        .expect("disable competition reads");
    for _ in 0..40 {
        clock.advance(fbx_budget::LEADERBOARD_REFRESH);
        #[expect(
            clippy::disallowed_methods,
            reason = "lets the leaderboard worker take its refresh and fail it"
        )]
        tokio::time::sleep(Duration::from_millis(50)).await;
        let (status, board) = s.call_unsigned("GET", week).await;
        assert_eq!(status, 200, "{board}");
        assert_eq!(
            board["warming"],
            json!(false),
            "a failed refresh must not unpublish the weekly scores: {board}"
        );
    }
}

#[tokio::test]
async fn a_signed_account_names_itself_once_a_day_and_can_hide() {
    let MarketClock { s, clock, .. } = market_clock(RecordFormat::One, MINUTE_SEALS).await;
    let keys = band_traders(&s, &clock, RecordFormat::One).await;
    archived_to_the_head(&s, &clock).await;
    let before = leaderboard_at_the_head(&s, &clock).await;
    assert_eq!(before["unranked"].as_array().map(Vec::len), Some(2));
    let (status, v) = set_name(&s, &keys[0], "Alpha-1").await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["name"], json!("Alpha-1"), "{v}");
    let (status, v) = set_name(&s, &keys[0], "alpha-two").await;
    assert_eq!(
        (status, v["code"].clone()),
        (409, json!("name_changed_today")),
        "{v}"
    );
    let (status, v) = set_name(&s, &keys[1], "alpha-1").await;
    assert_eq!(
        (status, v["code"].clone()),
        (409, json!("name_taken")),
        "{v}"
    );
    for bad in ["a", "has space", "trader-abc123", "fbx-admin"] {
        let (status, v) = set_name(&s, &keys[1], bad).await;
        assert_eq!(
            (status, v["code"].clone()),
            (400, json!("name_unfit")),
            "{bad}: {v}"
        );
    }
    let (status, v) = s
        .call(&keys[1], "POST", "/v1/leaderboard/me", json!({}))
        .await;
    assert_eq!((status, v["code"].clone()), (400, json!("body")), "{v}");
    let (status, v) = s
        .call(
            &keys[1],
            "POST",
            "/v1/leaderboard/me",
            json!({"hidden": true}),
        )
        .await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["hidden"], json!(true), "{v}");
    let (status, board) = s.call_unsigned("GET", "/v1/leaderboard").await;
    assert_eq!(status, 200, "{board}");
    let listed: Vec<&str> = board["unranked"]
        .as_array()
        .expect("a list")
        .iter()
        .filter_map(|row| row["name"].as_str())
        .collect();
    assert_eq!(
        listed,
        ["Alpha-1"],
        "the hidden account is not listed: {board}"
    );
    let (status, me) = s
        .call(&keys[0], "GET", "/v1/leaderboard/me", Value::Null)
        .await;
    assert_eq!(status, 200, "{me}");
    assert_eq!(me["name"], json!("Alpha-1"), "{me}");
    assert_eq!(me["rank"], Value::Null, "{me}");
    assert_eq!(me["ranked"], json!(false), "{me}");
    assert!(me["name_changeable_at"].is_string(), "{me}");
    let (status, me) = s
        .call(&keys[1], "GET", "/v1/leaderboard/me", Value::Null)
        .await;
    assert_eq!(status, 200, "{me}");
    assert_eq!(me["hidden"], json!(true), "{me}");
    assert!(
        me["name"]
            .as_str()
            .is_some_and(|n| n.starts_with("trader-")),
        "{me}"
    );
    let (status, _) = s.call_unsigned("GET", "/v1/leaderboard/me").await;
    assert_eq!(status, 401, "the caller's row needs a key or a session");
}

#[tokio::test]
async fn faucet_links_persist_across_addresses_and_a_refused_claim_does_not_consume_the_network() {
    let s = serve_with(
        parts().await,
        Arc::new(SystemClock::with_health(HEALTHY)),
        AppConfig {
            open_registration: true,
            ..config()
        },
    )
    .await;
    let admin = connect(&s.parts.identity_admin).await;
    let identities = [
        "00000000-0000-4000-8000-000000000001",
        "00000000-0000-4000-8000-000000000002",
    ];
    let mut keys = Vec::new();
    for (account, identity) in [A, B].into_iter().zip(identities) {
        s.app.open_account(account).await.expect("provisioned");
        admin
            .execute(
                "INSERT INTO account (identity, account, state) VALUES ($1, $2, 'open')",
                &[&identity, &account.get().to_be_bytes().to_vec()],
            )
            .await
            .expect("account mapping");
        admin
            .execute(
                "INSERT INTO competition_mail (mailbox, identity) VALUES ('fixture', $1)",
                &[&identity],
            )
            .await
            .expect("legacy aliases recorded");
        keys.push(s.key(account, Scope::Trade, &[]).await);
    }
    assert_eq!(claim(&s, &keys[0], "198.51.100.7").await.0, 200);
    let (status, answer) = claim(&s, &keys[0], "198.51.100.7").await;
    assert_eq!(
        (status, &answer["code"]),
        (409, &json!("faucet_used")),
        "{answer}"
    );
    let (status, answer) = claim(&s, &keys[1], "198.51.100.8").await;
    assert_eq!(
        (status, &answer["code"]),
        (429, &json!("faucet_rate")),
        "{answer}"
    );
    let rows: i64 = admin
        .query_one(
            "SELECT count(*) FROM competition_faucet WHERE kind = 'network' AND n > 0",
            &[],
        )
        .await
        .expect("counts")
        .get(0);
    assert_eq!(rows, 1);
}

#[tokio::test]
async fn normalised_mail_and_used_key_ranges_link_accounts_transitively() {
    let MarketClock { s, clock, .. } = market_clock(RecordFormat::One, MINUTE_SEALS).await;
    let admin = connect(&s.parts.identity_admin).await;
    for account in [A, B, C] {
        ticking(&clock, s.app.open_account(account))
            .await
            .expect("provisioned");
    }
    for (account, identity) in [A, B].into_iter().zip([
        "00000000-0000-4000-8000-000000000001",
        "00000000-0000-4000-8000-000000000002",
    ]) {
        admin
            .execute(
                "INSERT INTO account (identity, account, state) VALUES ($1, $2, 'open')",
                &[&identity, &account.get().to_be_bytes().to_vec()],
            )
            .await
            .expect("legacy account");
        admin
            .execute(
                "INSERT INTO competition_mail (mailbox, identity) VALUES ('fixture', $1)",
                &[&identity],
            )
            .await
            .expect("normalised mailbox");
    }
    for (account, range, from) in [
        (B, "198.51.100.0/24", "198.51.100.3"),
        (C, "198.51.100.64/26", "198.51.100.67"),
    ] {
        let key = s.key(account, Scope::Read, &[range]).await;
        let n = s.nonce.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let (status, answer) = s
            .signed_with(
                &key,
                n,
                "GET",
                "/v1/balance",
                &Value::Null,
                &[("x-forwarded-for", from.to_owned())],
            )
            .await;
        assert_eq!(status, 200, "{answer}");
    }
    archived_to_the_head(&s, &clock).await;
    let board = leaderboard_at_the_head(&s, &clock).await;
    let rows = board["unranked"].as_array().expect("rows");
    assert_eq!(rows.len(), 3, "{board}");
    assert_eq!(
        rows.iter()
            .filter(|row| row["reason"] == "shares a network with another account")
            .count(),
        2,
        "{board}"
    );
    let first = s.key(A, Scope::Read, &[]).await;
    let (status, own) = s
        .call(&first, "GET", "/v1/leaderboard/me", Value::Null)
        .await;
    assert_eq!((status, &own["reason"]), (200, &json!("no_claim")), "{own}");
}

#[tokio::test]
async fn a_guest_key_is_funded_once_and_cannot_use_custody() {
    let s = server().await;
    let (status, issued) = s.call_unsigned("POST", "/v1/guest").await;
    assert_eq!(status, 200);
    let key = Key {
        id: unhex(issued["id"].as_str().expect("key id")),
        secret: unhex(issued["secret"].as_str().expect("one-time secret")),
    };
    let (status, balance) = s.call(&key, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 200, "{balance}");
    assert_eq!(
        balance["usdt_available"],
        json!(fbx_core::engine::USDT_FAUCET_MICROS.to_string())
    );
    let (status, claim) = s.call(&key, "POST", "/v1/faucet", Value::Null).await;
    assert_eq!((status, claim["code"].as_str()), (409, Some("faucet_used")));
    let (status, _) = s.call(&key, "GET", "/v1/deposits", Value::Null).await;
    assert_eq!(status, 403);
    let (status, _) = s.call(&key, "DELETE", "/v1/guest", Value::Null).await;
    assert_eq!(status, 200);
    let (status, _) = s.call(&key, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 401);
}

#[tokio::test]
async fn guest_browser_creation_and_writes_require_the_visitors_origin_and_csrf() {
    let Page { s, write, .. } = page_server(true).await;
    let origin = write
        .iter()
        .find(|(name, _)| *name == "origin")
        .expect("page origin")
        .clone();
    let (status, _) = s.call_unsigned("POST", "/v1/guest/browser").await;
    assert_eq!(status, 403);
    let (status, headers, body) = s
        .http
        .send_with_headers(
            s.addr,
            "POST",
            "/v1/guest/browser",
            std::slice::from_ref(&origin),
            Vec::new(),
        )
        .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let cookie = headers["set-cookie"].to_str().expect("guest cookie");
    assert!(cookie.contains("; HttpOnly"));
    assert!(cookie.contains("; SameSite=Lax"));
    let (cookie, _) = cookie.split_once(';').expect("cookie attributes");
    let (status, session, _) = s
        .with_cookie(cookie, "GET", "/v1/session", &[], &Value::Null)
        .await;
    assert_eq!(status, 200, "{session}");
    assert_eq!(session["guest"], json!(true));
    let (status, _, _) = s
        .with_cookie(cookie, "DELETE", "/v1/guest", &[origin], &Value::Null)
        .await;
    assert_eq!(status, 403);
    let csrf = [
        ("origin", ORIGIN.to_owned()),
        (
            "x-csrf-token",
            session["csrf"].as_str().expect("guest CSRF").to_owned(),
        ),
    ];
    let (status, issued, _) = s
        .with_cookie(
            cookie,
            "POST",
            "/v1/keys",
            &csrf,
            &json!({"scope": "trade", "ranges": []}),
        )
        .await;
    assert_eq!(status, 200);
    let key = Key {
        id: unhex(issued["id"].as_str().expect("key id")),
        secret: unhex(issued["secret"].as_str().expect("one-time secret")),
    };
    let (status, _, _) = s
        .with_cookie(
            cookie,
            "POST",
            "/v1/keys",
            &csrf,
            &json!({"scope": "trade", "ranges": []}),
        )
        .await;
    assert_eq!(status, 409);
    let (status, balance) = s.call(&key, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(
        (status, &balance["usdt_available"]),
        (
            200,
            &json!(fbx_core::engine::USDT_FAUCET_MICROS.to_string())
        )
    );
    let (status, _, _) = s
        .with_cookie(cookie, "GET", "/v1/deposits", &[], &Value::Null)
        .await;
    assert_eq!(status, 403);
}

#[tokio::test]
async fn agent_league_api_guests_have_a_separate_admission_and_funding_allowance() {
    let Page { s, write, .. } = page_server(true).await;
    let origin = write
        .iter()
        .find(|(name, _)| *name == "origin")
        .expect("page origin")
        .clone();
    let (status, _) = s
        .http
        .send(s.addr, "POST", "/v1/guest/browser", &[origin], Vec::new())
        .await;
    assert_eq!(status, 200);
    let admin = connect(&s.parts.identity_admin).await;
    admin
        .execute(
            "INSERT INTO competition_faucet (day, kind, subject, n) \
         VALUES ((now() AT TIME ZONE 'UTC')::date, 'network', '127.0.0.1', $1) \
         ON CONFLICT (day, kind, subject) DO UPDATE SET n = EXCLUDED.n",
            &[&i32::try_from(fbx_budget::FAUCET_PER_UNIT).expect("faucet limit")],
        )
        .await
        .expect("the human faucet is at its limit");
    for _ in 0..4 {
        let (status, reply) = s.call_unsigned("POST", "/v1/guest").await;
        assert_eq!(status, 200, "{reply}");
    }
}

#[tokio::test]
async fn guest_order_capacity_is_lower_and_close_cancels_its_resting_orders() {
    let s = server().await;
    let (status, issued) = s.call_unsigned("POST", "/v1/guest").await;
    assert_eq!(status, 200);
    let key = Key {
        id: unhex(issued["id"].as_str().expect("key id")),
        secret: unhex(issued["secret"].as_str().expect("one-time secret")),
    };
    for client_id in 1..=5 {
        let (status, placed) = s.call(&key, "POST", "/v1/orders",
            json!({"client_id": client_id, "side": "buy", "price": 9_500_000, "lots": 1, "tif": "gtc"})).await;
        if client_id < 5 {
            assert_eq!((status, placed["reply"].as_str()), (200, Some("accepted")));
        } else {
            assert_eq!(
                (status, placed["code"].as_str()),
                (409, Some("too_many_open"))
            );
        }
    }
    let (status, closed) = s.call(&key, "DELETE", "/v1/guest", Value::Null).await;
    assert_eq!(status, 200);
    let count = |name: &str| {
        closed[name]
            .as_array()
            .expect("cancelled or queued orders")
            .len()
    };
    assert_eq!(count("cancelled") + count("queued"), 4);
}

#[tokio::test]
async fn guest_session_cannot_cancel_another_accounts_order() {
    let Page {
        s,
        cookie: owner,
        write,
        ..
    } = page_server(true).await;
    let (status, _, _) = s
        .with_cookie(&owner, "POST", "/v1/faucet", &write, &Value::Null)
        .await;
    assert_eq!(status, 200);
    let (status, order, _) = s
        .with_cookie(
            &owner,
            "POST",
            "/v1/orders",
            &write,
            &json!({"client_id": 1, "side": "buy", "price": 9_500_000, "lots": 1, "tif": "gtc"}),
        )
        .await;
    assert_eq!(status, 200, "{order}");
    let origin = write
        .iter()
        .find(|(name, _)| *name == "origin")
        .expect("page origin")
        .clone();
    let (status, headers, _) = s
        .http
        .send_with_headers(
            s.addr,
            "POST",
            "/v1/guest/browser",
            std::slice::from_ref(&origin),
            Vec::new(),
        )
        .await;
    assert_eq!(status, 200);
    let cookie = headers["set-cookie"]
        .to_str()
        .expect("guest cookie")
        .split(';')
        .next()
        .expect("cookie");
    let (status, session, _) = s
        .with_cookie(cookie, "GET", "/v1/session", &[], &Value::Null)
        .await;
    assert_eq!(status, 200);
    let auth = [
        origin,
        (
            "x-csrf-token",
            session["csrf"].as_str().expect("guest CSRF").to_owned(),
        ),
    ];
    let (status, _, _) = s
        .with_cookie(
            &format!("{owner}; {cookie}"),
            "POST",
            "/v1/guest/upgrade",
            &auth,
            &Value::Null,
        )
        .await;
    assert_eq!(
        status, 409,
        "an existing account cannot be replaced by a guest"
    );
    let target = format!("/v1/orders/{}", order["order"]);
    let (status, _, _) = s
        .with_cookie(cookie, "DELETE", &target, &auth, &Value::Null)
        .await;
    assert_eq!(status, 409);
    let (status, orders, _) = s
        .with_cookie(&owner, "GET", "/v1/orders/open", &[], &Value::Null)
        .await;
    assert_eq!(status, 200);
    assert_eq!(orders["orders"][0]["id"], order["order"]);
}

#[tokio::test]
async fn guest_expiry_and_production_refuse_guest_credentials() {
    let s = server().await;
    let (status, issued) = s.call_unsigned("POST", "/v1/guest").await;
    assert_eq!(status, 200);
    let key = Key {
        id: unhex(issued["id"].as_str().expect("key id")),
        secret: unhex(issued["secret"].as_str().expect("one-time secret")),
    };
    connect(&s.parts.identity_admin)
        .await
        .execute("UPDATE guest_account SET activity_at = '-infinity'", &[])
        .await
        .expect("make the guest inactive");
    let (status, _) = s.call(&key, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 401);

    let production = serve_with(
        parts().await,
        Arc::new(SystemClock::with_health(HEALTHY)),
        AppConfig {
            faucet: false,
            ..config()
        },
    )
    .await;
    let (status, _) = production.call_unsigned("POST", "/v1/guest").await;
    assert_eq!(status, 404);
}

#[tokio::test]
async fn a_browser_guest_the_faucet_refuses_leaves_no_account_and_no_allowance_place() {
    let Page { s, write, .. } = page_server(true).await;
    let origin = page_origin(&write);
    let identity = connect(&s.parts.identity_admin).await;
    identity
        .execute(
            "INSERT INTO competition_faucet (day, kind, subject, n) \
         VALUES ((now() AT TIME ZONE 'UTC')::date, 'network', '127.0.0.1', $1) \
         ON CONFLICT (day, kind, subject) DO UPDATE SET n = EXCLUDED.n",
            &[&i32::try_from(fbx_budget::FAUCET_PER_UNIT).expect("faucet limit")],
        )
        .await
        .expect("the network has reached its daily faucet limit");
    let (first, second, third) = tokio::join!(
        browser_guest_from(&s, &origin, None),
        browser_guest_from(&s, &origin, None),
        browser_guest_from(&s, &origin, None),
    );
    for (status, answer) in [first, second, third] {
        assert_eq!(
            (status, answer["code"].as_str()),
            (429, Some("faucet_rate")),
            "{answer}"
        );
    }
    let guests: i64 = identity
        .query_one("SELECT count(*) FROM guest_account", &[])
        .await
        .expect("a guest count")
        .get(0);
    let places: i64 = identity
        .query_one("SELECT coalesce(sum(n), 0)::bigint FROM guest_quota", &[])
        .await
        .expect("a place count")
        .get(0);
    assert_eq!(
        (guests, places),
        (0, 0),
        "a refused claim left a guest or a place"
    );
    identity
        .execute("DELETE FROM competition_faucet", &[])
        .await
        .expect("the faucet limit is cleared");
    for _ in 0..fbx_budget::GUESTS_PER_UNIT_HOUR {
        let (status, answer) = browser_guest_from(&s, &origin, None).await;
        assert_eq!(status, 200, "{answer}");
    }
    let (status, answer) = browser_guest_from(&s, &origin, None).await;
    assert_eq!((status, answer["code"].as_str()), (429, Some("guest_rate")));
}

#[tokio::test]
async fn a_browser_guest_cookie_ends_30_days_after_creation_even_while_the_guest_is_active() {
    let (s, _sessions) = session_with(&[]).await;
    let (cookie, auth) = browser_guest_cookie(&s).await;
    let (key, _) = browser_guest_key(&s, &cookie, &auth).await;
    let identity = connect(&s.parts.identity_admin).await;
    identity
        .execute(
            "UPDATE guest_account SET created_at = now() - interval '29 days'",
            &[],
        )
        .await
        .expect("a guest made 29 days ago");
    let (status, session, _) = s
        .with_cookie(&cookie, "GET", "/v1/session", &[], &Value::Null)
        .await;
    assert_eq!(
        (status, &session["guest"]),
        (200, &json!(true)),
        "{session}"
    );
    identity
        .execute(
            "UPDATE guest_account SET created_at = now() - interval '30 days 1 minute'",
            &[],
        )
        .await
        .expect("a guest made over 30 days ago");
    let (status, ended, _) = s
        .with_cookie(&cookie, "GET", "/v1/session", &[], &Value::Null)
        .await;
    assert_eq!(status, 401, "the cookie outlived its 30 days: {ended}");
    let (status, headers, _) = s
        .http
        .send_with_headers(
            s.addr,
            "POST",
            "/v1/guest/browser",
            &[("origin", ORIGIN.to_owned()), ("cookie", cookie.clone())],
            Vec::new(),
        )
        .await;
    assert_eq!(status, 401);
    assert!(
        headers["set-cookie"]
            .to_str()
            .expect("cleared cookie")
            .contains("Max-Age=0")
    );
    let (status, balance) = s.call(&key, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 200, "the key follows the idle rule: {balance}");
}

const SECURE_ORIGIN: &str = "https://fbx.test";

async fn secure_guest_server(sessions: &Sessions) -> Server {
    let kratos = kratos_whoami(Arc::clone(sessions)).await;
    let mut config = session_config(&kratos, None);
    SECURE_ORIGIN.clone_into(&mut config.sessions.as_mut().expect("sessions").origin);
    serve_with(
        parts().await,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config,
    )
    .await
}

async fn secure_guest_post(
    s: &Server,
    cookie: Option<String>,
) -> (u16, axum::http::HeaderMap, Vec<u8>) {
    let mut headers = vec![("origin", SECURE_ORIGIN.to_owned())];
    headers.extend(cookie.map(|value| ("cookie", value)));
    s.http
        .send_with_headers(s.addr, "POST", "/v1/guest/browser", &headers, Vec::new())
        .await
}

#[tokio::test]
async fn a_secure_guest_cookie_has_the_host_prefix_and_the_old_name_is_read_and_replaced() {
    let s = secure_guest_server(&Arc::default()).await;
    let (status, headers, body) = secure_guest_post(&s, None).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let set = headers["set-cookie"].to_str().expect("guest cookie");
    assert!(set.starts_with("__Host-fbx_guest="), "{set}");
    assert!(set.contains("; Secure"), "{set}");
    assert!(set.contains("; Path=/"), "{set}");
    assert!(!set.contains("Domain"), "{set}");
    let token = set
        .split(';')
        .next()
        .and_then(|pair| pair.split_once('='))
        .expect("a cookie pair")
        .1
        .to_owned();
    for name in ["__Host-fbx_guest", "fbx_guest"] {
        let (status, session, _) = s
            .with_cookie(
                &format!("{name}={token}"),
                "GET",
                "/v1/session",
                &[],
                &Value::Null,
            )
            .await;
        assert_eq!((status, &session["guest"]), (200, &json!(true)), "{name}");
    }
    let (status, headers, _) = secure_guest_post(&s, Some(format!("fbx_guest={token}"))).await;
    assert_eq!(status, 200);
    let set: Vec<_> = headers
        .get_all("set-cookie")
        .iter()
        .map(|value| value.to_str().expect("a cookie").to_owned())
        .collect();
    assert!(
        set.iter()
            .any(|value| value.starts_with(&format!("__Host-fbx_guest={token};"))),
        "{set:?}"
    );
    assert!(
        set.iter()
            .any(|value| value.starts_with("fbx_guest=;") && value.contains("Max-Age=0")),
        "{set:?}"
    );
}

#[tokio::test]
async fn a_host_prefixed_guest_cookie_is_not_forwarded_to_kratos() {
    let sessions: Sessions = Arc::default();
    sessions.lock().expect("sessions").insert(
        "ory_kratos_session=u1".to_owned(),
        kratos_session("sess-u1", IDENTITY_X, "aal1", true, true),
    );
    let s = secure_guest_server(&sessions).await;
    let (status, headers, _) = secure_guest_post(&s, None).await;
    assert_eq!(status, 200);
    let host = headers["set-cookie"]
        .to_str()
        .expect("guest cookie")
        .split(';')
        .next()
        .expect("cookie")
        .to_owned();
    let (status, session, _) = s
        .with_cookie(&host, "GET", "/v1/session", &[], &Value::Null)
        .await;
    assert_eq!(status, 200, "{session}");
    let auth = [
        ("origin", SECURE_ORIGIN.to_owned()),
        (
            "x-csrf-token",
            session["csrf"].as_str().expect("guest CSRF").to_owned(),
        ),
    ];
    let (status, attached, _) = s
        .with_cookie(
            &format!("ory_kratos_session=u1; {host}"),
            "POST",
            "/v1/guest/upgrade",
            &auth,
            &Value::Null,
        )
        .await;
    assert_eq!(
        (status, &attached["guest"]),
        (200, &json!(true)),
        "the guest cookie reached Kratos: {attached}"
    );
}

#[tokio::test]
async fn agent_league_api_guest_daily_limits_name_the_retry_and_sign_up() {
    let s = server().await;
    let identity = connect(&s.parts.identity_admin).await;
    identity
        .execute(
            "INSERT INTO guest_quota (kind, subject, window_start, n) \
         VALUES ('api_unit_day', '127.0.0.1', date_trunc('day', now(), 'UTC'), $1)",
            &[&i32::MAX],
        )
        .await
        .expect("a network used its daily places");
    let (status, answer) = s.call_unsigned("POST", "/v1/guest").await;
    assert_eq!((status, answer["code"].as_str()), (429, Some("guest_rate")));
    assert_eq!(answer["signup"], "/#signup");
    assert!(
        answer["retry_at"]
            .as_str()
            .is_some_and(|value| value.ends_with("T00:00:00Z"))
    );
    identity
        .execute(
            "INSERT INTO guest_quota (kind, subject, window_start, n) \
         VALUES ('api_day', '', date_trunc('day', now(), 'UTC'), $1)",
            &[&i32::MAX],
        )
        .await
        .expect("the exchange used its daily places");
    let (status, body) = s
        .http
        .send(
            s.addr,
            "POST",
            "/v1/guest",
            &[("x-forwarded-for", "198.51.100.1".to_owned())],
            Vec::new(),
        )
        .await;
    let answer: Value = serde_json::from_slice(&body).expect("a quota refusal");
    assert_eq!((status, answer["code"].as_str()), (429, Some("guest_rate")));
    assert_eq!(answer["signup"], "/#signup");
    assert!(
        answer["retry_at"]
            .as_str()
            .is_some_and(|value| value.ends_with("T00:00:00Z"))
    );
}

async fn set_guest_quota(identity: &Client, kind: &str, subject: &str, n: i32) {
    identity
        .execute(
            "INSERT INTO guest_quota (kind, subject, window_start, n) \
         VALUES ($1, $2, date_trunc(CASE WHEN $1 LIKE '%hour' THEN 'hour' ELSE 'day' END, now(), 'UTC'), $3) \
         ON CONFLICT (kind, subject, window_start) DO UPDATE SET n = EXCLUDED.n",
            &[&kind, &subject, &n],
        )
        .await
        .expect("set a guest allowance counter");
}

fn page_origin(write: &[(&'static str, String)]) -> (&'static str, String) {
    write
        .iter()
        .find(|(name, _)| *name == "origin")
        .expect("page origin")
        .clone()
}

async fn browser_guest_from(
    s: &Server,
    origin: &(&'static str, String),
    network: Option<&str>,
) -> (u16, Value) {
    let mut headers = vec![origin.clone()];
    if let Some(network) = network {
        headers.push(("x-forwarded-for", network.to_owned()));
    }
    let (status, body) = s
        .http
        .send(s.addr, "POST", "/v1/guest/browser", &headers, Vec::new())
        .await;
    let answer = serde_json::from_slice(&body).unwrap_or(Value::Null);
    (status, answer)
}

async fn api_guest_from(s: &Server, network: &str) -> (u16, Value) {
    let (status, body) = s
        .http
        .send(
            s.addr,
            "POST",
            "/v1/guest",
            &[("x-forwarded-for", network.to_owned())],
            Vec::new(),
        )
        .await;
    let answer = serde_json::from_slice(&body).unwrap_or(Value::Null);
    (status, answer)
}

#[tokio::test]
async fn browser_guest_per_network_hourly_limit_refuses_the_next_guest() {
    let Page { s, write, .. } = page_server(true).await;
    let origin = page_origin(&write);
    let identity = connect(&s.parts.identity_admin).await;
    set_guest_quota(
        &identity,
        "unit_hour",
        "127.0.0.1",
        fbx_budget::GUESTS_PER_UNIT_HOUR - 1,
    )
    .await;
    let (status, answer) = browser_guest_from(&s, &origin, None).await;
    assert_eq!(status, 200, "{answer}");
    let (status, answer) = browser_guest_from(&s, &origin, None).await;
    assert_eq!((status, answer["code"].as_str()), (429, Some("guest_rate")));
    assert_eq!(
        answer["message"].as_str(),
        Some("too many new guests from this network or exchange; try again later"),
        "{answer}"
    );
    let (status, answer) = browser_guest_from(&s, &origin, Some("198.51.100.1")).await;
    assert_eq!(status, 200, "{answer}");
}

#[tokio::test]
async fn browser_guest_daily_limit_holds_with_a_fresh_hour_and_is_per_network() {
    let Page { s, write, .. } = page_server(true).await;
    let origin = page_origin(&write);
    let identity = connect(&s.parts.identity_admin).await;
    set_guest_quota(
        &identity,
        "unit_day",
        "127.0.0.1",
        fbx_budget::GUESTS_PER_UNIT_DAY,
    )
    .await;
    let (status, answer) = browser_guest_from(&s, &origin, None).await;
    assert_eq!((status, answer["code"].as_str()), (429, Some("guest_rate")));
    let (status, answer) = browser_guest_from(&s, &origin, Some("198.51.100.1")).await;
    assert_eq!(status, 200, "{answer}");
}

#[tokio::test]
async fn browser_guest_global_ceiling_refuses_a_second_network() {
    let Page { s, write, .. } = page_server(true).await;
    let origin = page_origin(&write);
    let identity = connect(&s.parts.identity_admin).await;
    set_guest_quota(&identity, "day", "", fbx_budget::GUESTS_PER_DAY - 1).await;
    let (status, answer) = browser_guest_from(&s, &origin, Some("198.51.100.1")).await;
    assert_eq!(status, 200, "{answer}");
    let (status, answer) = browser_guest_from(&s, &origin, Some("198.51.100.2")).await;
    assert_eq!((status, answer["code"].as_str()), (429, Some("guest_rate")));
}

#[tokio::test]
async fn api_guest_per_network_boundary_passes_at_the_ceiling_and_refuses_the_next() {
    let s = server().await;
    let identity = connect(&s.parts.identity_admin).await;
    set_guest_quota(
        &identity,
        "api_unit_day",
        "127.0.0.1",
        fbx_budget::API_GUESTS_PER_UNIT_DAY - 1,
    )
    .await;
    let (status, answer) = s.call_unsigned("POST", "/v1/guest").await;
    assert_eq!(status, 200, "{answer}");
    let (status, answer) = s.call_unsigned("POST", "/v1/guest").await;
    assert_eq!((status, answer["code"].as_str()), (429, Some("guest_rate")));
    assert_eq!(answer["signup"], "/#signup");
    assert!(
        answer["retry_at"]
            .as_str()
            .is_some_and(|value| value.ends_with("T00:00:00Z")),
        "{answer}"
    );
    let (status, answer) = api_guest_from(&s, "198.51.100.1").await;
    assert_eq!(status, 200, "{answer}");
}

#[tokio::test]
async fn api_guest_global_boundary_passes_at_the_ceiling_and_refuses_another_network() {
    let s = server().await;
    let identity = connect(&s.parts.identity_admin).await;
    set_guest_quota(&identity, "api_day", "", fbx_budget::API_GUESTS_PER_DAY - 1).await;
    let (status, answer) = api_guest_from(&s, "198.51.100.1").await;
    assert_eq!(status, 200, "{answer}");
    let (status, answer) = api_guest_from(&s, "198.51.100.2").await;
    assert_eq!((status, answer["code"].as_str()), (429, Some("guest_rate")));
    assert_eq!(answer["signup"], "/#signup");
    assert!(
        answer["retry_at"]
            .as_str()
            .is_some_and(|value| value.ends_with("T00:00:00Z")),
        "{answer}"
    );
}

#[tokio::test]
async fn an_exhausted_api_allowance_leaves_browser_guests_possible() {
    let Page { s, write, .. } = page_server(true).await;
    let origin = page_origin(&write);
    let identity = connect(&s.parts.identity_admin).await;
    set_guest_quota(&identity, "api_unit_day", "127.0.0.1", i32::MAX).await;
    set_guest_quota(&identity, "api_day", "", i32::MAX).await;
    let (status, answer) = s.call_unsigned("POST", "/v1/guest").await;
    assert_eq!((status, answer["code"].as_str()), (429, Some("guest_rate")));
    let (status, answer) = browser_guest_from(&s, &origin, None).await;
    assert_eq!(status, 200, "{answer}");
}

#[tokio::test]
async fn an_exhausted_browser_allowance_leaves_api_guests_possible() {
    let Page { s, write, .. } = page_server(true).await;
    let origin = page_origin(&write);
    let identity = connect(&s.parts.identity_admin).await;
    set_guest_quota(&identity, "unit_hour", "127.0.0.1", i32::MAX).await;
    set_guest_quota(&identity, "unit_day", "127.0.0.1", i32::MAX).await;
    set_guest_quota(&identity, "day", "", i32::MAX).await;
    let (status, answer) = browser_guest_from(&s, &origin, None).await;
    assert_eq!((status, answer["code"].as_str()), (429, Some("guest_rate")));
    let (status, answer) = s.call_unsigned("POST", "/v1/guest").await;
    assert_eq!(status, 200, "{answer}");
}

#[tokio::test]
async fn browser_guest_refused_by_the_network_faucet_quota_offers_sign_up() {
    let Page { s, write, .. } = page_server(true).await;
    let origin = page_origin(&write);
    let identity = connect(&s.parts.identity_admin).await;
    identity
        .execute(
            "INSERT INTO competition_faucet (day, kind, subject, n) \
         VALUES ((now() AT TIME ZONE 'UTC')::date, 'network', '127.0.0.1', $1) \
         ON CONFLICT (day, kind, subject) DO UPDATE SET n = EXCLUDED.n",
            &[&i32::try_from(fbx_budget::FAUCET_PER_UNIT).expect("faucet limit")],
        )
        .await
        .expect("the network has reached its daily faucet limit");
    let (status, answer) = browser_guest_from(&s, &origin, None).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (429, Some("faucet_rate"))
    );
    assert_eq!(answer["signup"].as_str(), Some("/#signup"), "{answer}");
}

#[tokio::test]
async fn guest_board_lists_the_guest_and_groups_trades_with_a_linked_tester() {
    let MarketClock { s, clock, feed } = market_clock(RecordFormat::One, MINUTE_SEALS).await;
    let tester = aligned_band_traders(&s, &clock, &feed, RecordFormat::One)
        .await
        .into_iter()
        .next()
        .expect("tester key");
    let (status, issued) = ticking(&clock, s.call_unsigned("POST", "/v1/guest")).await;
    assert_eq!(status, 200);
    let guest = Key {
        id: unhex(issued["id"].as_str().expect("key id")),
        secret: unhex(issued["secret"].as_str().expect("one-time secret")),
    };
    let identity = connect(&s.parts.identity_admin).await;
    identity.execute(
        "INSERT INTO competition_key_range (account, network) VALUES ($1, '127.0.0.1') ON CONFLICT DO NOTHING",
        &[&A.get().to_be_bytes().as_slice()],
    ).await.expect("record a tester using the guest's network");
    let admin = connect(&s.parts.journal_admin).await;
    let before = outcomes_and_clears(&admin).await.0;
    let keys = [tester, guest];
    rest_a_cross(&s, &clock, &keys, 1, 10_100_000).await;
    archived_to_the_head(&s, &clock).await;
    let seal = to_the_next_minute_seal(&clock, &feed);
    until_outcomes(&admin, "the cross clears", before + 1, seal).await;
    archived_to_the_head(&s, &clock).await;
    let board = leaderboard_at_the_head(&s, &clock).await;
    assert!(
        board["ranked"].as_array().is_some_and(Vec::is_empty),
        "{board}"
    );
    assert!(
        board["unranked"]
            .as_array()
            .expect("a list")
            .iter()
            .any(|row| row["name"] == "guest" && row["reason"] == "guest"),
        "{board}"
    );
    let (status, row) = s
        .call(&keys[0], "GET", "/v1/leaderboard/me", Value::Null)
        .await;
    assert_eq!(status, 200, "{row}");
    assert_eq!(row["fills"], 2, "{row}");
}

async fn browser_guest_cookie(s: &Server) -> (String, Vec<(&'static str, String)>) {
    let origin = ("origin", ORIGIN.to_owned());
    let (status, headers, body) = s
        .http
        .send_with_headers(
            s.addr,
            "POST",
            "/v1/guest/browser",
            std::slice::from_ref(&origin),
            Vec::new(),
        )
        .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let cookie = headers["set-cookie"]
        .to_str()
        .expect("guest cookie")
        .split(';')
        .next()
        .expect("cookie")
        .to_owned();
    let (status, session, _) = s
        .with_cookie(&cookie, "GET", "/v1/session", &[], &Value::Null)
        .await;
    assert_eq!(status, 200, "{session}");
    let auth = vec![
        origin,
        (
            "x-csrf-token",
            session["csrf"].as_str().expect("guest CSRF").to_owned(),
        ),
    ];
    (cookie, auth)
}

async fn browser_guest_key(s: &Server, cookie: &str, auth: &[(&str, String)]) -> (Key, String) {
    let (status, issued, _) = s
        .with_cookie(
            cookie,
            "POST",
            "/v1/keys",
            auth,
            &json!({"scope": "trade", "ranges": []}),
        )
        .await;
    assert_eq!(status, 200, "{issued}");
    let id = issued["id"].as_str().expect("key id").to_owned();
    let key = Key {
        id: unhex(&id),
        secret: unhex(issued["secret"].as_str().expect("one-time secret")),
    };
    (key, id)
}

async fn session_with(entries: &[(&str, (u16, Value))]) -> (Server, Sessions) {
    let sessions: Sessions = Arc::default();
    for (cookie, answer) in entries {
        sessions
            .lock()
            .expect("sessions")
            .insert((*cookie).to_owned(), answer.clone());
    }
    (session_server(&sessions, None).await, sessions)
}

#[tokio::test]
async fn a_guest_cannot_modify_another_accounts_order_and_is_answered_as_for_a_missing_one() {
    let s = server().await;
    let owner = trader(&s, A).await;
    let (status, placed) = s
        .call(&owner, "POST", "/v1/orders", order(1, "buy", 10_000_000, 5))
        .await;
    assert_eq!(status, 200, "{placed}");
    let target = format!("/v1/orders/{}", placed["order"]);
    let (status, issued) = s.call_unsigned("POST", "/v1/guest").await;
    assert_eq!(status, 200, "{issued}");
    let guest = Key {
        id: unhex(issued["id"].as_str().expect("key id")),
        secret: unhex(issued["secret"].as_str().expect("one-time secret")),
    };
    let change = json!({"price": 10_000_000, "lots": 1, "expected": 5});
    let (status, foreign) = s.call(&guest, "PATCH", &target, change.clone()).await;
    assert_eq!(
        (status, foreign["code"].as_str()),
        (409, Some("unknown_order")),
        "{foreign}"
    );
    let (missing_status, missing) = s.call(&guest, "PATCH", "/v1/orders/999999", change).await;
    assert_eq!(
        (status, &foreign["code"], &foreign["message"]),
        (missing_status, &missing["code"], &missing["message"]),
        "{foreign} against {missing}"
    );
    let (status, open) = s.call(&owner, "GET", "/v1/orders/open", Value::Null).await;
    assert_eq!(status, 200, "{open}");
    assert_eq!(open["orders"][0]["id"], placed["order"], "{open}");
    assert_eq!(open["orders"][0]["lots"], json!(5), "{open}");
}

#[tokio::test]
async fn a_successful_upgrade_refuses_the_guests_old_key_and_old_cookie() {
    let (s, _sessions) = session_with(&[(
        "ory_kratos_session=u1",
        kratos_session("sess-u1", IDENTITY_X, "aal2", true, true),
    )])
    .await;
    let (cookie, auth) = browser_guest_cookie(&s).await;
    let (key, _) = browser_guest_key(&s, &cookie, &auth).await;
    let (status, balance) = s.call(&key, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 200, "{balance}");
    let (status, upgraded, headers) = s
        .with_cookie(
            &format!("ory_kratos_session=u1; {cookie}"),
            "POST",
            "/v1/guest/upgrade",
            &auth,
            &Value::Null,
        )
        .await;
    assert_eq!(
        (status, &upgraded["guest"]),
        (200, &json!(false)),
        "{upgraded}"
    );
    assert!(
        headers["set-cookie"]
            .to_str()
            .expect("cleared cookie")
            .contains("Max-Age=0")
    );
    let (status, refused) = s.call(&key, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 401, "the old key still signs: {refused}");
    let (status, old, _) = s
        .with_cookie(&cookie, "GET", "/v1/session", &[], &Value::Null)
        .await;
    assert_eq!(status, 401, "the old cookie still signs in: {old}");
    let (status, full, _) = s
        .with_cookie(
            "ory_kratos_session=u1",
            "GET",
            "/v1/session",
            &[],
            &Value::Null,
        )
        .await;
    assert_eq!((status, &full["guest"]), (200, &json!(false)), "{full}");
}

#[tokio::test]
async fn an_email_attached_at_aal1_upgrades_the_guest_only_at_the_aal2_sign_in() {
    let (s, sessions) = session_with(&[
        (
            "ory_kratos_session=u1",
            kratos_session("sess-u1", IDENTITY_X, "aal1", true, true),
        ),
        (
            "ory_kratos_session=u2",
            kratos_session("sess-u2", IDENTITY_Y, "aal1", true, true),
        ),
    ])
    .await;
    let (cookie, auth) = browser_guest_cookie(&s).await;
    let (key, _) = browser_guest_key(&s, &cookie, &auth).await;
    let (status, attached, headers) = s
        .with_cookie(
            &format!("ory_kratos_session=u1; {cookie}"),
            "POST",
            "/v1/guest/upgrade",
            &auth,
            &Value::Null,
        )
        .await;
    assert_eq!(
        (status, &attached["guest"]),
        (200, &json!(true)),
        "{attached}"
    );
    assert!(headers.get("set-cookie").is_none(), "{headers:?}");
    let (status, balance) = s.call(&key, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 200, "the guest keeps its key at aal1: {balance}");
    let (status, session, _) = s
        .with_cookie(&cookie, "GET", "/v1/session", &[], &Value::Null)
        .await;
    assert_eq!(status, 200, "{session}");
    assert_eq!(
        (&session["guest"], &session["guest_email_attached"]),
        (&json!(true), &json!(true)),
        "{session}"
    );
    let (status, taken, _) = s
        .with_cookie(
            &format!("ory_kratos_session=u2; {cookie}"),
            "POST",
            "/v1/guest/upgrade",
            &auth,
            &Value::Null,
        )
        .await;
    assert_eq!(
        (status, taken["code"].as_str()),
        (409, Some("state")),
        "{taken}"
    );
    let (status, low, _) = s
        .with_cookie(
            "ory_kratos_session=u1",
            "GET",
            "/v1/session",
            &[],
            &Value::Null,
        )
        .await;
    assert_eq!((status, low["code"].as_str()), (403, Some("aal")), "{low}");
    let (status, still, _) = s
        .with_cookie(&cookie, "GET", "/v1/session", &[], &Value::Null)
        .await;
    assert_eq!((status, &still["guest"]), (200, &json!(true)), "{still}");

    sessions.lock().expect("sessions").insert(
        "ory_kratos_session=u1".to_owned(),
        kratos_session("sess-u1", IDENTITY_X, "aal2", true, true),
    );
    let (status, full, _) = s
        .with_cookie(
            "ory_kratos_session=u1",
            "GET",
            "/v1/session",
            &[],
            &Value::Null,
        )
        .await;
    assert_eq!((status, &full["guest"]), (200, &json!(false)), "{full}");
    let (status, refused) = s.call(&key, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 401, "the old key still signs: {refused}");
    let (status, old, _) = s
        .with_cookie(&cookie, "GET", "/v1/session", &[], &Value::Null)
        .await;
    assert_eq!(status, 401, "the old cookie still signs in: {old}");
}

#[tokio::test]
async fn a_guest_key_cannot_gain_withdraw_scope_and_a_browser_guest_holds_one_key() {
    let (s, _sessions) = session_with(&[]).await;
    let (cookie, auth) = browser_guest_cookie(&s).await;
    let (_, id) = browser_guest_key(&s, &cookie, &auth).await;
    let withdraw = json!({
        "permissions": ["read", "trade", "withdraw"],
        "ip_ranges": ["203.0.113.0/24"],
        "withdraw": true,
    });
    let target = format!("/v1/keys/{id}");
    let (status, refused, _) = s
        .with_cookie(&cookie, "PATCH", &target, &auth, &withdraw)
        .await;
    assert_eq!(
        (
            status,
            refused["code"].as_str(),
            refused["message"].as_str()
        ),
        (
            403,
            Some("scope"),
            Some("guest keys are for test-money trading")
        ),
        "{refused}"
    );
    let (status, listed, _) = s
        .with_cookie(&cookie, "GET", "/v1/keys", &[], &Value::Null)
        .await;
    assert_eq!(status, 200, "{listed}");
    assert_eq!(listed["keys"][0]["scope"], json!("trade"), "{listed}");
    let (status, second, _) = s
        .with_cookie(
            &cookie,
            "POST",
            "/v1/keys",
            &auth,
            &json!({"scope": "read", "ranges": []}),
        )
        .await;
    assert_eq!(
        (status, second["code"].as_str()),
        (409, Some("state")),
        "{second}"
    );

    let (status, issued) = s.call_unsigned("POST", "/v1/guest").await;
    assert_eq!(status, 200, "{issued}");
    let api_id = issued["id"].as_str().expect("key id").to_owned();
    let api = Key {
        id: unhex(&api_id),
        secret: unhex(issued["secret"].as_str().expect("one-time secret")),
    };
    let (status, refused) = s
        .call(&api, "PATCH", &format!("/v1/keys/{api_id}"), withdraw)
        .await;
    assert_eq!(
        (status, refused["code"].as_str()),
        (403, Some("scope")),
        "{refused}"
    );
}

async fn place_order_id(
    s: &Server,
    clock: &Arc<ManualClock>,
    key: &Key,
    client_id: u64,
    side: &str,
    lots: u64,
) -> u64 {
    let (status, placed) = ticking(
        clock,
        s.call(
            key,
            "POST",
            "/v1/orders",
            order(client_id, side, 10_100_000, lots),
        ),
    )
    .await;
    assert_eq!(
        (status, placed["reply"].clone()),
        (200, json!("accepted")),
        "{placed}"
    );
    placed["order"].as_u64().expect("an order id")
}

fn only_own_rows(rows: &Value, own: u64, what: &str) {
    for row in rows.as_array().expect(what) {
        let body = &row["body"];
        assert!(
            body["order"].is_null() || body["order"] == json!(own),
            "{what} holds another account's row: {row}"
        );
    }
}

#[tokio::test]
async fn a_guests_fills_and_histories_hold_only_its_own_rows_when_others_trade_in_the_batch() {
    let MarketClock { s, clock, feed } = market_clock(RecordFormat::One, MINUTE_SEALS).await;
    let keys = aligned_band_traders(&s, &clock, &feed, RecordFormat::One).await;
    let (status, issued) = ticking(&clock, s.call_unsigned("POST", "/v1/guest")).await;
    assert_eq!(status, 200, "{issued}");
    let guest = Key {
        id: unhex(issued["id"].as_str().expect("key id")),
        secret: unhex(issued["secret"].as_str().expect("one-time secret")),
    };
    let admin = connect(&s.parts.journal_admin).await;
    let before = outcomes_and_clears(&admin).await.0;
    place_order_id(&s, &clock, &keys[0], 1, "buy", 2).await;
    let mine = place_order_id(&s, &clock, &guest, 2, "sell", 1).await;
    let theirs = place_order_id(&s, &clock, &keys[1], 3, "sell", 1).await;
    archived_to_the_head(&s, &clock).await;
    let seal = to_the_next_minute_seal(&clock, &feed);
    until_outcomes(&admin, "the batch clears", before + 1, seal).await;
    archived_to_the_head(&s, &clock).await;
    let fills = until_market_read(&clock, "the guest sees its fill", || async {
        let (status, v) = s.call(&guest, "GET", "/v1/fills", Value::Null).await;
        (status == 200 && v["fills"].as_array().is_some_and(|f| !f.is_empty())).then_some(v)
    })
    .await;
    let rows = fills["fills"].as_array().expect("fills");
    assert_eq!(rows.len(), 1, "{fills}");
    assert_eq!(rows[0]["order"], json!(mine), "{fills}");
    let (status, other) = s.call(&keys[1], "GET", "/v1/fills", Value::Null).await;
    assert_eq!(status, 200, "{other}");
    assert_eq!(other["fills"][0]["order"], json!(theirs), "{other}");
    let (status, orders) = s
        .call(&guest, "GET", "/v1/orders/history", Value::Null)
        .await;
    assert_eq!(status, 200, "{orders}");
    assert!(
        orders["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .any(|row| row["kind"] == "fill"),
        "{orders}"
    );
    only_own_rows(&orders["entries"], mine, "the order history");
    let (status, history) = s
        .call(
            &guest,
            "GET",
            &format!(
                "/v1/history?from_gen={}&from_seq=1&limit=1000",
                s.generation
            ),
            Value::Null,
        )
        .await;
    assert_eq!(status, 200, "{history}");
    assert!(
        !history["entries"].as_array().expect("entries").is_empty(),
        "{history}"
    );
    only_own_rows(&history["entries"], mine, "the history");
}

async fn guest_post(s: &Server, route: &str, forwarded: &str) -> (u16, Value) {
    let mut headers = vec![("x-forwarded-for", forwarded.to_owned())];
    if route == "/v1/guest/browser" {
        headers.push(("origin", ORIGIN.to_owned()));
    }
    let (status, body) = s
        .http
        .send(s.addr, "POST", route, &headers, Vec::new())
        .await;
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

async fn counted_networks(s: &Server) -> Vec<String> {
    connect(&s.parts.identity_admin)
        .await
        .query(
            "SELECT DISTINCT subject FROM guest_quota WHERE subject <> '' ORDER BY subject",
            &[],
        )
        .await
        .expect("the counted networks")
        .iter()
        .map(|row| row.get(0))
        .collect()
}

#[tokio::test]
async fn guest_creation_counts_the_rightmost_forwarded_address_on_both_routes() {
    let (s, _sessions) = session_with(&[]).await;
    let identity = connect(&s.parts.identity_admin).await;
    let (status, answer) = guest_post(&s, "/v1/guest", "203.0.113.200, 198.51.100.7").await;
    assert_eq!(status, 200, "{answer}");
    let (status, answer) = guest_post(&s, "/v1/guest/browser", "203.0.113.201, 198.51.100.7").await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(counted_networks(&s).await, ["198.51.100.7"]);

    set_guest_quota(
        &identity,
        "api_unit_day",
        "198.51.100.7",
        fbx_budget::API_GUESTS_PER_UNIT_DAY,
    )
    .await;
    let (status, answer) = guest_post(&s, "/v1/guest", "203.0.113.202, 198.51.100.7").await;
    assert_eq!((status, answer["code"].as_str()), (429, Some("guest_rate")));
    let (status, answer) = guest_post(&s, "/v1/guest", "198.51.100.7, 203.0.113.203").await;
    assert_eq!(status, 200, "{answer}");

    set_guest_quota(
        &identity,
        "unit_hour",
        "198.51.100.7",
        fbx_budget::GUESTS_PER_UNIT_HOUR,
    )
    .await;
    let (status, answer) = guest_post(&s, "/v1/guest/browser", "203.0.113.204, 198.51.100.7").await;
    assert_eq!((status, answer["code"].as_str()), (429, Some("guest_rate")));
    let (status, answer) = guest_post(&s, "/v1/guest/browser", "198.51.100.7, 203.0.113.205").await;
    assert_eq!(status, 200, "{answer}");
}

#[tokio::test]
async fn guest_creation_ignores_a_forwarded_address_from_a_caller_outside_the_trusted_hop() {
    let kratos = kratos_whoami(Arc::default()).await;
    let s = serve_with(
        parts().await,
        Arc::new(SystemClock::with_health(HEALTHY)),
        AppConfig {
            trusted_hop: TrustedHop::Ranges(vec!["10.0.0.0/8".parse().expect("a range")]),
            ..session_config(&kratos, None)
        },
    )
    .await;
    for route in ["/v1/guest", "/v1/guest/browser"] {
        let (status, answer) = guest_post(&s, route, "198.51.100.7").await;
        assert_eq!(status, 200, "{route}: {answer}");
    }
    assert_eq!(counted_networks(&s).await, ["127.0.0.1"]);
}

#[tokio::test]
async fn api_guest_wide_ipv6_limit_admits_the_last_place_and_refuses_the_next() {
    let s = server().await;
    let identity = connect(&s.parts.identity_admin).await;
    set_guest_quota(
        &identity,
        "api_wide_day",
        "2001:db8:1::",
        fbx_budget::API_GUESTS_PER_WIDE_DAY - 1,
    )
    .await;
    let (status, answer) = api_guest_from(&s, "2001:db8:1:5::1").await;
    assert_eq!(status, 200, "{answer}");
    let (status, answer) = api_guest_from(&s, "2001:db8:1:9::1").await;
    assert_eq!((status, answer["code"].as_str()), (429, Some("guest_rate")));
    assert_eq!(answer["signup"], "/#signup");
    let used: i32 = identity
        .query_one(
            "SELECT n FROM guest_quota WHERE kind = 'api_wide_day' AND subject = '2001:db8:1::'",
            &[],
        )
        .await
        .expect("the wide counter")
        .get(0);
    assert_eq!(used, fbx_budget::API_GUESTS_PER_WIDE_DAY);
    let refused_unit = identity
        .query_opt(
            "SELECT n FROM guest_quota WHERE kind = 'api_unit_day' AND subject = '2001:db8:1:9::'",
            &[],
        )
        .await
        .expect("the refused unit counter");
    assert!(refused_unit.is_none(), "a refused creation keeps no place");
    let (status, answer) = api_guest_from(&s, "2001:db8:2::1").await;
    assert_eq!(status, 200, "{answer}");
}

#[tokio::test]
async fn public_boards_notes_and_trades_name_no_guest_account_key_or_network() {
    let MarketClock { s, clock, feed } = market_clock(RecordFormat::One, MINUTE_SEALS).await;
    let trader = aligned_band_traders(&s, &clock, &feed, RecordFormat::One)
        .await
        .remove(0);
    let (status, issued) = ticking(&clock, s.call_unsigned("POST", "/v1/guest")).await;
    assert_eq!(status, 200, "{issued}");
    let key_id = issued["id"].as_str().expect("key id").to_owned();
    let guest = Key {
        id: unhex(&key_id),
        secret: unhex(issued["secret"].as_str().expect("one-time secret")),
    };
    let (status, profile) = ticking(
        &clock,
        s.call(
            &guest,
            "POST",
            "/v1/account/agent",
            json!({"name": "Probe-Owl", "model": "Example framework", "source": "https://example.org/agent"}),
        ),
    )
    .await;
    assert_eq!(status, 200, "{profile}");
    let admin = connect(&s.parts.journal_admin).await;
    let before = outcomes_and_clears(&admin).await.0;
    let (status, reply) = ticking(
        &clock,
        s.call(
            &trader,
            "POST",
            "/v1/orders",
            order(1, "buy", 10_100_000, 1),
        ),
    )
    .await;
    assert_eq!(status, 200, "{reply}");
    let mut sell = order(2, "sell", 10_100_000, 1);
    sell["note"] = json!("Crossed the published reference.");
    let (status, reply) = ticking(&clock, s.call(&guest, "POST", "/v1/orders", sell)).await;
    assert_eq!(status, 200, "{reply}");
    archived_to_the_head(&s, &clock).await;
    let next_seal = to_the_next_minute_seal(&clock, &feed);
    until_outcomes(&admin, "the guest's cross clears", before + 1, next_seal).await;
    archived_to_the_head(&s, &clock).await;
    let board = leaderboard_at_the_head(&s, &clock).await;
    let (status, league) = s.call_unsigned("GET", "/v1/leaderboard?period=week").await;
    assert_eq!(status, 200, "{league}");
    let notes = until_market_read(&clock, "the note is public", || async {
        let (status, v) = s.call_unsigned("GET", "/v1/agents/notes").await;
        (status == 200 && v["notes"].as_array().is_some_and(|n| n.len() == 1)).then_some(v)
    })
    .await;
    assert_eq!(notes["notes"][0]["name"], "Probe-Owl", "{notes}");
    let public_trades = until_market_read(&clock, "the trade is public", || async {
        let (status, v) = s.call_unsigned("GET", "/v1/trades").await;
        (status == 200 && v["trades"].as_array().is_some_and(|t| t.len() == 1)).then_some(v)
    })
    .await;
    let row = connect(&s.parts.identity_admin)
        .await
        .query_one(
            "SELECT encode(g.account, 'hex'), a.identity FROM guest_account g \
             JOIN account a USING (account)",
            &[],
        )
        .await
        .expect("the guest's account");
    let secrets: [String; 4] = [row.get(0), row.get(1), key_id, "127.0.0.1".to_owned()];
    for (name, output) in [
        ("leaderboard", &board),
        ("agent league", &league),
        ("notes", &notes),
        ("trades", &public_trades),
    ] {
        let text = output.to_string();
        for secret in &secrets {
            assert!(
                !text.contains(secret.as_str()),
                "{name} shows {secret}: {text}"
            );
        }
    }
}
const FAUCET_EMPTY_SAID: &str = "nothing was credited";

#[tokio::test]
async fn an_empty_faucet_answers_faucet_empty_to_a_claim_and_to_guest_creation_and_creates_no_guest()
 {
    let p = parts().await;
    let writer = format_2_writer(&p).await;
    let s = serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    )
    .await;
    let (status, answer) = s.call_unsigned("POST", "/v1/guest").await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (409, Some("faucet_empty")),
        "{answer}"
    );
    let said = answer["message"].as_str().expect("a message");
    assert!(
        said.contains(FAUCET_EMPTY_SAID) && said.contains("operators fund it"),
        "{answer}"
    );
    let identity = connect(&s.parts.identity_admin).await;
    for table in ["guest_account", "api_guest", "account", "api_key"] {
        let rows: i64 = identity
            .query_one(&format!("SELECT count(*) FROM {table}"), &[])
            .await
            .expect("a count")
            .get(0);
        assert_eq!(rows, 0, "no unfunded guest: {table}");
    }
    let key = s.key(A, Scope::Trade, &[]).await;
    let (status, claim) = s.call(&key, "POST", "/v1/faucet", Value::Null).await;
    assert_eq!(
        (status, claim["code"].as_str()),
        (409, Some("faucet_empty")),
        "{claim}"
    );
    assert_eq!(
        claim["message"], answer["message"],
        "one wording for one state"
    );
}
