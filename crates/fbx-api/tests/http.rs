#![doc = "The HTTP API with signed keys (spec 1 part 2, \"Signing a request\", \"Endpoints\", \"Limits\")."]

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aws_sdk_s3::Client as S3;
use aws_sdk_s3::config::{BehaviorVersion, Credentials, Region};
use aws_sdk_s3::types::{
    DefaultRetention, ObjectLockConfiguration, ObjectLockEnabled, ObjectLockRetentionMode,
    ObjectLockRule,
};
use ed25519_dalek::{Signer, SigningKey};
use fbx_api::http::{App, AppConfig, CsrfKeys, SessionConfig, Startup, TrustedHop};
use fbx_api::keys::{Fence, FenceHook, FencePoint, Keys, MasterKey, Permissions, Scope};
use fbx_api::signing::{hex, sign};
use fbx_api::{
    BackupSource, Clock, ClockHealth, CustodyError, FixedFeed, ManualClock, Quote, ServiceConfig,
    SystemClock,
};
use fbx_core::{AccountId, Price};
use fbx_io::{JournalDb, SegmentStore, install};
use fbx_journal::{
    AdjustReason, Asset, AttemptKind, Block, Body, BroadcastResult, Chain, Checkpoint, Custody,
    CustodyEvent, Feed, Generation, Identity, Limits, MarketLimits, OperatorKey, OperatorSignature,
    Position, ProofAttempt, Record, RecordFormat, SNAPSHOT_FORMAT_2, Segment, SegmentKey, Spender,
    Stop, UtcMicros, walk,
};
use fbx_server::{Landing, Request, Writer};
use fbx_test_db::Dropped;
use rand::RngExt;
use serde_json::{Value, json};
use tokio_postgres::{Client, NoTls};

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
        lease: LEASE,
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
        lookup_bound: Duration::from_mins(1),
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

async fn serve_writer<C: Clock + Send + Sync + 'static>(
    p: Parts,
    clock: Arc<C>,
    config: AppConfig,
    writer: Writer,
) -> Server {
    Box::pin(serve_writer_with(
        p,
        clock,
        config,
        writer,
        BackupSource::None,
    ))
    .await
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
        let (status, bytes) = self
            .http
            .send(self.addr, method, target, &headers, body)
            .await;
        let v = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).expect("a JSON answer")
        };
        (status, v)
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
    tokio::time::sleep(Duration::from_millis(5_500)).await;
    let (status, v) = s.call(&a, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(
        (status, v["code"].clone()),
        (503, json!("stopped")),
        "a stop is not a records outage, however long ago: {v}"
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
    tokio::time::sleep(LEASE + Duration::from_millis(500)).await;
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
    let (_, recovery) =
        Chain::recover(g2, parent, format, orphaned, now_micros()).expect("a recovery record");
    let recovery_seq = recovery.position.seq();
    db.append(&[recovery]).await.expect("append");
    drop(db);
    tokio::time::sleep(LEASE + Duration::from_millis(500)).await;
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
    let p = parts().await;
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
    tokio::time::sleep(LEASE + Duration::from_millis(500)).await;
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
    let mut p = parts().await;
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
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
    let out = work.await;
    running.store(false, Ordering::SeqCst);
    ticker.await.expect("the ticker stops");
    out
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
    let p = parts().await;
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
    let p = parts().await;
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
        tokio::time::sleep(LEASE + Duration::from_millis(500)).await;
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
    let p = parts().await;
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
    let s = Box::pin(production_server()).await;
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
    wait_for_lease().await;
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
    let mut p = parts().await;
    p.hook = hook;
    let writer = format_2_writer(&p).await;
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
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
    let db = connect(&p.s.parts.journal_admin).await;
    let head: i64 = db
        .query_one("SELECT max(seq) FROM journal", &[])
        .await
        .expect("head")
        .get(0);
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
    let after: i64 = db
        .query_one("SELECT max(seq) FROM journal", &[])
        .await
        .expect("head")
        .get(0);
    assert_eq!(head, after);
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
    let p = Box::pin(production_page_with_limit(None, 1, 600)).await;
    assert_eq!(p.make(&Value::Null).await.0, 400);
    assert_eq!(p.make(&Value::Null).await.0, 429);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(p.make(&Value::Null).await.0, 400);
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
    let p = Box::pin(production_page()).await;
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
    tokio::time::sleep(LEASE + Duration::from_millis(500)).await;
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
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("withdraw grant was not installed after archival");
}

#[tokio::test]
async fn pending_scope_change_resumed_after_restart_is_journaled_once() {
    let p = Box::pin(production_page()).await;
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
    tokio::time::sleep(LEASE + Duration::from_millis(500)).await;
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
    let p = parts().await;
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
    wait_for_lease().await;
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

async fn wait_for_lease() {
    tokio::time::sleep(LEASE + Duration::from_millis(500)).await;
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

async fn custody_address_writer(p: &Parts) -> Writer {
    custody_writer_with_extra_rails(p, false).await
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
    writer.snapshot(now_micros()).await.expect("snapshot");
    archive_all(&mut writer).await;
    drop(writer);
    wait_for_lease().await;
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
    let parent_record = writer
        .records()
        .await
        .expect("records")
        .last()
        .expect("record")
        .clone();
    let parent = Checkpoint::new(parent_record.position, parent_record.hash().expect("hash"));
    drop(writer);
    wait_for_lease().await;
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
    )
    .expect("recovery");
    let checkpoint = Checkpoint::new(recovery.position, recovery.hash().expect("hash"));
    db.append(&[recovery]).await.expect("append");
    drop(db);
    wait_for_lease().await;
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
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the service starts");
    until_archived(&s).await;
    let before = s.app.journal_head().await.expect("head");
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
    assert_eq!(s.app.journal_head().await.expect("head"), before);
}

#[tokio::test]
async fn address_waiting_for_archive_is_pending_after_recovery() {
    Box::pin(tokio::time::timeout(Duration::from_mins(1), async {
        let mut recovered = parts().await;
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
        wait_for_lease().await;
        let mut db = JournalDb::connect(&recovered.journal_url, "recovery", recovered.lease).await.expect("lease");
        let generation = Generation::new(0x7a2c_4f3b_0c9e_5a8f_1b2c_3d4e_5f60_7182);
        let (_, recovery) = Chain::recover(generation, parent, RecordFormat::Two, Vec::new(), now_micros()).expect("recovery");
        db.append(&[recovery]).await.expect("append");
        drop(db);
        wait_for_lease().await;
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
        let before = s.app.journal_head().await.expect("head");
        let (status, answer) = s.call(&key, "POST", "/v1/withdrawals", body).await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (400, Some(code)),
            "{name}: {answer}"
        );
        assert_eq!(s.app.journal_head().await.expect("head"), before, "{name}");
    }
    let before = s.app.journal_head().await.expect("head");
    let (status, answer) = s
        .call(&key, "POST", "/v1/withdrawals", withdrawal("2"))
        .await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (409, Some("insufficient")),
        "insufficient: {answer}"
    );
    assert_eq!(
        s.app.journal_head().await.expect("head"),
        before,
        "insufficient"
    );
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
    let before = s.app.journal_head().await.expect("head");
    let (status, repeat) = s.call(&key, "POST", "/v1/withdrawals", first_body).await;
    assert_eq!((status, &repeat["id"]), (200, &first["id"]));
    assert_eq!(s.app.journal_head().await.expect("head"), before);
    let mut next = withdrawal("0.001");
    next["client_id"] = json!(2);
    let (status, answer) = s.call(&key, "POST", "/v1/withdrawals", next).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (409, Some("limit")),
        "{answer}"
    );
    assert_eq!(s.app.journal_head().await.expect("head"), before);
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
    assert_eq!(s.app.journal_head().await.expect("head"), before);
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
    let before = s.app.journal_head().await.expect("head");
    clock.set_now(UtcMicros::new(earlier));
    let mut body = withdrawal("0.0001");
    body["client_id"] = json!(2);
    let (status, answer) = s.call(&a, "POST", "/v1/withdrawals", body).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (503, Some("clock")),
        "{answer}"
    );
    assert_eq!(s.app.journal_head().await.expect("head"), before);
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
    let before = s.app.journal_head().await.expect("head");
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

    assert_eq!(s.app.journal_head().await.expect("head"), before);
    let (status, balance) = s.call(&read, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 200, "{balance}");
    assert_eq!(balance["btc_held"], "0.001");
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
        tokio::select! {
            result = &mut answer => panic!("answer escaped archive wait: {result:?}"),
            () = tokio::time::sleep(fbx_budget::TICK) => {}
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
        tokio::select! {
            result = &mut answer => panic!("answer escaped archive wait: {result:?}"),
            () = tokio::time::sleep(fbx_budget::TICK) => {}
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
    let old_head = s.app.journal_head().await.expect("head");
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
        (s.app.journal_head().await.ok()?.seq() > old_head.seq()).then_some((200, Value::Null))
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
    assert_eq!(
        s.app.journal_head().await.expect("head"),
        refused_head,
        "a refusal writes nothing"
    );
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
    let head = s.app.journal_head().await.expect("head");
    let (status, repeat) = post_json(operator(), "/operator/v1/house_address", house).await;
    assert_eq!(status, 200, "{repeat}");
    assert_eq!(repeat["first"], false, "{repeat}");
    assert_eq!(repeat["position"], first["position"], "{repeat}");
    assert_eq!(
        s.app.journal_head().await.expect("head"),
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
    let head = s.app.journal_head().await.expect("head");
    let (status, repeat) = post_json(operator(), "/operator/v1/suspense_credit", credit).await;
    assert_eq!(status, 200, "{repeat}");
    assert_eq!(repeat["first"], false, "{repeat}");
    assert_eq!(repeat["position"], first["position"], "{repeat}");
    assert_eq!(
        s.app.journal_head().await.expect("head"),
        head,
        "a suspense_credit repeat writes nothing"
    );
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
    let head = s.app.journal_head().await.expect("head");
    let (status, reused) = post_json(operator(), "/operator/v1/house_adjust", adjust).await;
    assert_eq!(status, 409, "{reused}");
    assert_eq!(reused["code"], "refused", "{reused}");
    assert!(
        reused["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("nonce")),
        "{reused}"
    );
    assert_eq!(
        s.app.journal_head().await.expect("head"),
        head,
        "a reused nonce writes nothing"
    );
    let change = limits_change_call(2);
    let (status, first) = post_json(operator(), "/operator/v1/limits_change", change.clone()).await;
    assert_eq!(status, 200, "{first}");
    assert_eq!(first["first"], true, "{first}");
    let head = s.app.journal_head().await.expect("head");
    let (status, reused) = post_json(operator(), "/operator/v1/limits_change", change).await;
    assert_eq!(status, 409, "{reused}");
    assert_eq!(reused["code"], "refused", "{reused}");
    assert!(
        reused["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("nonce")),
        "{reused}"
    );
    assert_eq!(
        s.app.journal_head().await.expect("head"),
        head,
        "a reused nonce writes nothing"
    );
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
    let head = s.app.journal_head().await.expect("head");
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
        s.app.journal_head().await.expect("head"),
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
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let holder1 = "00000000000000000000000000000001";
    let holder2 = "00000000000000000000000000000002";
    let head = s.app.journal_head().await.expect("head");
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
    assert_eq!(
        s.app.journal_head().await.expect("head"),
        head,
        "a lease writes no record"
    );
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
        s.app.journal_head().await.expect("head"),
        head,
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
    assert_eq!(s.app.journal_head().await.expect("head"), head);
}

#[tokio::test]
async fn lease_takeover_and_restart_are_visible_over_http() {
    let p = parts().await;
    let writer = custody_address_writer(&p).await;
    let clock1 = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s1 = Box::pin(serve_writer(p, Arc::clone(&clock1), config(), writer)).await;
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
    let head = s.app.journal_head().await.expect("head");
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
    assert_eq!(
        s.app.journal_head().await.expect("head"),
        head,
        "lease calls write no record"
    );
    fence_and_keep_the_row(&s, holder1, holder2, takeover_token, head).await;
}

async fn restart_into_a_fresh_writer(parts: Parts, clock: Arc<ManualClock>) -> Server {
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
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    admin
        .execute(
            "UPDATE lease SET expires_at = clock_timestamp() - interval '1 second' WHERE id = 1",
            &[],
        )
        .await
        .expect("expire the writer lease");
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
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    s
}

async fn fence_and_keep_the_row(
    s: &Server,
    holder1: &str,
    holder2: &str,
    takeover_token: i64,
    head: Position,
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
    let seq: Option<i64> = connect(&s.parts.journal_admin)
        .await
        .query_one("SELECT max(seq) FROM journal", &[])
        .await
        .expect("records")
        .get(0);
    assert_eq!(
        u64::try_from(seq.expect("records")).expect("seq"),
        head.seq(),
        "lease calls write no record"
    );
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
        (status, untrusted["code"].as_str()),
        (503, Some("backup")),
        "{untrusted}"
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
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let (status, before) = get_json(custody(), "/internal/v1/verified_run").await;
    assert_eq!(status, 200, "{before}");
    assert_eq!(before["bucket"], s.parts.bucket.as_str(), "{before}");
    assert_eq!(before["generation"], s.generation.as_str(), "{before}");
    assert_eq!(before["verified_at"], time_text(clock.now()), "{before}");
    let token = s.app.custody_lease(1).await.expect("grant");
    let before_write = s.app.journal_head().await.expect("head");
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
        (s.app.journal_head().await.ok()?.seq() > before_write.seq()).then_some((200, Value::Null))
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
        (status, untrusted["code"].as_str()),
        (503, Some("backup")),
        "{untrusted}"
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
        (status, cache.as_deref(), untrusted["code"].as_str()),
        (503, Some("no-store"), Some("backup")),
        "an untrusted clock is no-store and closed: {untrusted}"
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
    let (_, recovery) = Chain::recover(
        SEGMENT_G2,
        parent,
        RecordFormat::Two,
        Vec::new(),
        now_micros(),
    )
    .expect("a recovery record");
    db.append(&[recovery]).await.expect("append the recovery");
    drop(db);
    expire_segment_leases(&p.journal_admin).await;
    let db = JournalDb::connect(&p.journal_url, "segment-g2", p.lease)
        .await
        .expect("the lease is free");
    let mut writer = Writer::start(db, p.store.clone(), G1, now_micros(), TEST_CLOCK_ERROR_NS)
        .await
        .expect("the recovery replays");
    archive_all(&mut writer).await;
    for id in 4_u128..=6 {
        writer
            .handle(Request::OpenAccount(AccountId::new(id)), now_micros(), None)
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
    let db = JournalDb::connect(&p.journal_url, "segment-serve", p.lease)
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
    (s, segmented)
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
        json!({"code": "unavailable"}),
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
    let unchanged = s.app.journal_head().await.expect("head");
    let (status, repeat) = post_json(custody(), "/internal/v1/address", body).await;
    assert_eq!(status, 200, "{repeat}");
    assert_eq!(repeat["first"], false, "{repeat}");
    assert_eq!(repeat["position"], first["position"], "{repeat}");
    assert_eq!(
        s.app.journal_head().await.expect("head"),
        unchanged,
        "a repeat writes nothing"
    );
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
    let head = s.app.journal_head().await.expect("head");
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
    assert_eq!(
        s.app.journal_head().await.expect("head"),
        head,
        "a repeat writes nothing"
    );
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
    let head = s.app.journal_head().await.expect("head");
    let (status, repeat) = post_json(custody(), "/internal/v1/removed", body).await;
    assert_eq!(status, 200, "{repeat}");
    assert_eq!(repeat["first"], false, "{repeat}");
    assert_eq!(repeat["position"], first["position"], "{repeat}");
    assert_eq!(
        s.app.journal_head().await.expect("head"),
        head,
        "a repeat writes nothing"
    );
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
    let head = s.app.journal_head().await.expect("head");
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
    assert_eq!(
        s.app.journal_head().await.expect("head"),
        head,
        "an unheld lease writes nothing"
    );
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
    assert_eq!(s.app.journal_head().await.expect("head"), head);
}

async fn an_expired_lease_and_an_unknown_occurrence_leave_the_head(
    s: &Server,
    holder: &str,
    token: i64,
    identity: &Value,
) {
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let head = s.app.journal_head().await.expect("head");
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
    assert_eq!(
        s.app.journal_head().await.expect("head"),
        head,
        "an expired pair writes nothing"
    );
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
    assert_eq!(
        s.app.journal_head().await.expect("head"),
        head,
        "a refusal writes nothing"
    );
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
    let before_write = s.app.journal_head().await.expect("head");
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
        (s.app.journal_head().await.ok()?.seq() > before_write.seq()).then_some((200, Value::Null))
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
    let head = s.app.journal_head().await.expect("head");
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
    assert_eq!(
        s.app.journal_head().await.expect("head"),
        head,
        "a report journals nothing"
    );
    let (status, after) = s.call(&key, "GET", "/v1/balance", Value::Null).await;
    assert_eq!(status, 200, "{after}");
    assert_eq!(after, balance, "a report changes no balance");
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
    assert_eq!(
        s.app.journal_head().await.expect("head"),
        head,
        "a replacement journals nothing"
    );
    let cursor = hex(&serde_json::to_vec(&(0u64, "")).expect("cursor"));
    let (status, later) = pending_page(&s, &key, &format!("?before={cursor}")).await;
    assert_eq!(status, 200, "{later}");
    assert!(later.get("pending").is_none(), "{later}");
    assert!(later.get("pending_more").is_none(), "{later}");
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
    tokio::time::sleep(fbx_budget::TICK * 2).await;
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
    let head = s.app.journal_head().await.expect("head");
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
    assert_eq!(
        s.app.journal_head().await.expect("head"),
        head,
        "a refused report writes nothing"
    );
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
        s.app.journal_head().await.expect("head"),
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
    let p = parts().await;
    let writer = custody_address_writer(&p).await;
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let s = Box::pin(serve_writer(p, clock, config(), writer)).await;
    let (held, resume, answer) = s
        .app
        .pause_address_requests_for_test("BTC/bitcoin-regtest".to_owned())
        .await
        .expect("dispatch");
    held.await.expect("the read holds its turn");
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
    let short = fbx_budget::TICK * 4;
    let mut db = JournalDb::connect(&p.journal_url, "fixture", short)
        .await
        .expect("the lease is free");
    db.append(&records).await.expect("the mainnet journal");
    drop(db);
    tokio::time::sleep(short * 2).await;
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
        json!(s.app.journal_head().await.expect("head").seq()),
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
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let attempt = watch_attempt(expiry);
    let watch_body = expected_watch_body(bound, house, id, cancelled, &attempt);
    let listed_body = expected_listed_body(to, id, &attempt);
    let head = s.app.journal_head().await.expect("head");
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
    assert_eq!(
        s.app.journal_head().await.expect("head"),
        head,
        "reads write nothing"
    );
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
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    let custody = || fbx_api::internal::custody_api(s.app.service_handle());
    let (holder, token) = leased_holder(&s).await;
    let prepared = prepared_call(holder, token, id);
    let (status, first) = post_json(custody(), "/internal/v1/prepared", prepared.clone()).await;
    assert_eq!(status, 200, "{first}");
    assert_first_write(&s, &first).await;
    let written = s.app.journal_head().await.expect("head");
    let (status, repeat) = post_json(custody(), "/internal/v1/prepared", prepared).await;
    assert_eq!(status, 200, "{repeat}");
    assert_eq!(
        repeat,
        json!({"position": first["position"].clone(), "first": false}),
        "{repeat}"
    );
    assert_eq!(
        s.app.journal_head().await.expect("head"),
        written,
        "a prepared repeat writes nothing"
    );
    let sent = sent_call(holder, token, id);
    let (status, first_sent) = post_json(custody(), "/internal/v1/sent", sent.clone()).await;
    assert_eq!(status, 200, "{first_sent}");
    assert_first_write(&s, &first_sent).await;
    let written = s.app.journal_head().await.expect("head");
    let (status, repeat) = post_json(custody(), "/internal/v1/sent", sent.clone()).await;
    assert_eq!(status, 200, "{repeat}");
    assert_eq!(
        repeat,
        json!({"position": first_sent["position"].clone(), "first": false}),
        "{repeat}"
    );
    assert_eq!(
        s.app.journal_head().await.expect("head"),
        written,
        "a sent repeat writes nothing"
    );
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
        s.app.journal_head().await.expect("head"),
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
    let mut head = s.app.journal_head().await.expect("head");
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
        let after = s.app.journal_head().await.expect("head");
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
    assert_eq!(
        s.app.journal_head().await.expect("head"),
        head,
        "a refused broadcast writes nothing"
    );
    let mut extra = broadcast_call(holder, token, id, 1, "broadcast", &Value::Null);
    extra["extra"] = json!(1);
    let (status, malformed) = post_json(custody(), "/internal/v1/broadcast", extra).await;
    assert_eq!(
        (status, malformed["code"].as_str()),
        (400, Some("malformed")),
        "{malformed}"
    );
    assert_eq!(s.app.journal_head().await.expect("head"), head);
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
    let head = s.app.journal_head().await.expect("head");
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
    assert_eq!(
        s.app.journal_head().await.expect("head"),
        head,
        "an unheld lease writes nothing"
    );
    let mut extra = prepared.clone();
    extra["extra"] = json!(1);
    let (status, malformed) = post_json(custody(), "/internal/v1/prepared", extra).await;
    assert_eq!(
        (status, malformed["code"].as_str()),
        (400, Some("malformed")),
        "{malformed}"
    );
    assert_eq!(s.app.journal_head().await.expect("head"), head);
    s.parts.cut.cut();
    let before_write = s.app.journal_head().await.expect("head");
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
        (s.app.journal_head().await.ok()?.seq() > before_write.seq()).then_some((200, Value::Null))
    })
    .await;
    assert!(!write.is_finished(), "the answer waited for the archive");
    s.parts.cut.mend();
    clock.advance(fbx_budget::ARCHIVE_EVERY);
    let (status, first) = write.await.expect("task");
    assert_eq!(status, 200, "{first}");
    assert_first_write(&s, &first).await;
    clock.advance(Duration::from_secs(2));
    let head = s.app.journal_head().await.expect("head");
    let (status, expired) = post_json(custody(), "/internal/v1/sent", sent).await;
    assert_eq!(
        (status, expired["code"].as_str()),
        (409, Some("lease")),
        "{expired}"
    );
    assert_eq!(
        s.app.journal_head().await.expect("head"),
        head,
        "an expired pair writes nothing"
    );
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

async fn assert_head(s: &Server, head: fbx_journal::Position, what: &str) {
    assert_eq!(journal_head(s).await, head, "{what}");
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
    let head = s.app.journal_head().await.expect("head");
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
        s.app.journal_head().await.expect("head"),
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
    let head = s.app.journal_head().await.expect("head");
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
        s.app.journal_head().await.expect("head"),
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
        json!(journal_head(s).await.seq()),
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
        Some(3),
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
    let s = Box::pin(serve_writer(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        writer,
    ))
    .await;
    tokio::time::sleep(fbx_budget::TICK * 2).await;
    let (holder, token) = leased_holder(&s).await;
    let db = connect(&s.parts.journal_admin).await;
    let owed = reconciliation_consumes_its_cut(&s, &db, holder, token).await;
    a_stale_pair_is_refused(&s, &db, holder, token, owed).await;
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
    wait_for_lease().await;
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
            journal_head(s).await,
            head,
            "{}: a repeat writes nothing",
            case.label
        );
    }
}

#[tokio::test]
async fn deposit_first_record_repeats_keep_positions_after_restore() {
    let p = parts().await;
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
    let p = parts().await;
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
    let p = parts().await;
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
    let p = parts().await;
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

struct Views {
    s: Server,
    feed: Arc<FixedFeed>,
    clock: Option<Arc<ManualClock>>,
    a: Key,
    b: Key,
}

async fn views_server(interval: Duration) -> Views {
    Box::pin(views_server_on(interval, None)).await
}

async fn views_server_manual(interval: Duration) -> Views {
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    Box::pin(views_server_on(interval, Some(clock))).await
}

async fn views_server_on(interval: Duration, clock: Option<Arc<ManualClock>>) -> Views {
    Box::pin(views_on(parts().await, interval, clock)).await
}

async fn views_on(p: Parts, interval: Duration, clock: Option<Arc<ManualClock>>) -> Views {
    let db = JournalDb::connect(&p.journal_url, "http", p.lease)
        .await
        .expect("the lease is free");
    let writer = Writer::start(db, p.store.clone(), G1, now_micros(), TEST_CLOCK_ERROR_NS)
        .await
        .expect("start");
    Box::pin(views_serving(p, writer, interval, clock, true)).await
}

async fn views_serving(
    parts: Parts,
    writer: Writer,
    interval: Duration,
    clock: Option<Arc<ManualClock>>,
    fund: bool,
) -> Views {
    let now = clock.as_ref().map_or_else(now_micros, |c| c.now_utc());
    let feed = Arc::new(FixedFeed::new(Some(Quote {
        mid: Price::new(10_000_000),
        time: now,
    })));
    let service = ServiceConfig {
        seal_interval: interval,
        custody_lease: fbx_budget::CUSTODY_LEASE,
    };
    let server = match &clock {
        Some(c) => {
            let serving = serve_writer_with_feed(
                parts,
                Arc::clone(c),
                config(),
                writer,
                BackupSource::None,
                service,
                Arc::clone(&feed),
            );
            Box::pin(ticking(c, serving)).await
        }
        None => {
            Box::pin(serve_writer_with_feed(
                parts,
                Arc::new(SystemClock::with_health(HEALTHY)),
                config(),
                writer,
                BackupSource::None,
                service,
                Arc::clone(&feed),
            ))
            .await
        }
    };
    let keys = async {
        if fund {
            (trader(&server, A).await, trader(&server, B).await)
        } else {
            (
                server.key(A, Scope::Trade, &[]).await,
                server.key(B, Scope::Trade, &[]).await,
            )
        }
    };
    let (a, b) = match &clock {
        Some(c) => ticking(c, keys).await,
        None => keys.await,
    };
    let v = Views {
        s: server,
        feed,
        clock,
        a,
        b,
    };
    v.until_built().await;
    v
}

impl Views {
    /// Waits until the views have scanned the chain at start: ready, or broken.
    async fn until_built(&self) {
        let mut last = (0, Value::Null);
        for _ in 0..200 {
            let (status, m) = self.s.call_unsigned("GET", "/v1/markets").await;
            if status == 200 && m["views"]["state"] != "building" {
                return;
            }
            last = (status, m);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!(
            "the views never finished their first scan: {} {}",
            last.0, last.1
        );
    }

    fn now(&self) -> UtcMicros {
        self.clock.as_ref().map_or_else(now_micros, |c| c.now_utc())
    }

    fn fresh(&self) {
        self.feed.set(Some(Quote {
            mid: Price::new(10_000_000),
            time: self.now(),
        }));
    }

    async fn call(&self, key: &Key, method: &str, target: &str, body: Value) -> (u16, Value) {
        match &self.clock {
            Some(c) => ticking(c, self.s.call(key, method, target, body)).await,
            None => self.s.call(key, method, target, body).await,
        }
    }

    async fn place(&self, key: &Key, body: Value) -> Value {
        self.fresh();
        let (status, v) = self.call(key, "POST", "/v1/orders", body).await;
        assert_eq!(status, 200, "{v}");
        v
    }

    async fn place_id(&self, key: &Key, client_id: u64, side: &str, price: u64, lots: u64) -> u64 {
        let v = self.place(key, order(client_id, side, price, lots)).await;
        v["order"].as_u64().expect("an order id")
    }

    async fn order(&self, key: &Key, id: u64) -> Value {
        let (status, v) = self
            .call(key, "GET", &format!("/v1/orders/{id}"), Value::Null)
            .await;
        assert_eq!(status, 200, "{v}");
        v
    }

    async fn until_order(
        &self,
        key: &Key,
        id: u64,
        what: &str,
        done: impl Fn(&Value) -> bool,
    ) -> Value {
        for _ in 0..200 {
            let (status, v) = self
                .call(key, "GET", &format!("/v1/orders/{id}"), Value::Null)
                .await;
            if status == 200 && done(&v) {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("order {id} never {what}");
    }

    async fn markets(&self) -> Value {
        let (status, v) = self.s.call_unsigned("GET", "/v1/markets").await;
        assert_eq!(status, 200, "{v}");
        v
    }

    async fn sealed(&self, key: &Key, id: u64) -> Value {
        self.until_order(key, id, "sealed", |v| v["phase"]["state"] == "sealed")
            .await
    }

    async fn release(&self) {
        for _ in 0..200 {
            if self
                .s
                .app
                .release_outcome_for_test()
                .await
                .expect("release")
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("no outcome was held");
    }

    /// Moves a manual clock to just past the next scheduled seal, with the quote fresh then
    /// unless `quote` is false.
    async fn to_next_seal(&self, interval: Duration, quote: bool) {
        let c = self.clock.as_ref().expect("a manual clock");
        let every = u64::try_from(interval.as_micros()).expect("an interval");
        let now = c.now_utc().get();
        let next = now
            .checked_sub(now % every)
            .and_then(|t| t.checked_add(every))
            .expect("a time");
        c.advance(Duration::from_micros(next - now + 1_000));
        if quote {
            self.fresh();
        }
        tokio::time::sleep(fbx_budget::TICK * 4).await;
    }
}

fn ioc(client_id: u64, side: &str, price: u64, lots: u64) -> Value {
    json!({"client_id": client_id, "side": side, "price": price, "lots": lots, "tif": "ioc"})
}

#[tokio::test]
async fn a_placed_order_reads_back_unsealed_with_its_next_seal() {
    let v = views_server(Duration::from_hours(1)).await;
    let placed = v.place(&v.a, order(7, "buy", 9_900_000, 3)).await;
    let id = placed["order"].as_u64().expect("an id");
    let read = v.order(&v.a, id).await;
    let markets = v.markets().await;
    assert_eq!(
        (
            read["status"].as_str(),
            read["phase"]["state"].as_str(),
            read["client_id"].as_u64(),
            read["side"].as_str(),
            read["price"].as_u64(),
            read["lots"].as_u64(),
            read["tif"].as_str(),
            read["requests"].clone(),
            read["fills"].clone(),
        ),
        (
            Some("open"),
            Some("unsealed"),
            Some(7),
            Some("buy"),
            Some(9_900_000),
            Some(3),
            Some("gtc"),
            json!([]),
            json!([]),
        ),
        "{read}"
    );
    assert_eq!(
        read["phase"]["seals_at"], markets["seal"]["next_at"],
        "the next seal is the market's estimate: {read} {markets}"
    );
    assert!(read["phase"]["seals_at"].is_string(), "{read}");
    let line = journal_line_of(&v.s, id).await;
    assert_eq!(read["entered_at"], line["time"], "{read}");
    assert_eq!(
        read["entered_position"],
        json!({"gen": v.s.generation, "seq": id})
    );
    assert_eq!(
        (
            read["remaining_lots"].as_u64(),
            read["filled_lots"].as_u64(),
            read["cut_lots"].as_u64()
        ),
        (Some(3), Some(0), Some(0)),
        "{read}"
    );
    assert_eq!(read["avg_price"], Value::Null, "{read}");
    assert_eq!(
        read["fee_reserved"], "4000",
        "an unsealed buy holds its fee: {read}"
    );
    assert_eq!(
        read["watermark"]["seq"].as_u64().map(|w| w >= id),
        Some(true),
        "{read}"
    );
}

async fn journal_line_of(s: &Server, seq: u64) -> Value {
    let line: String = connect(&s.parts.journal_admin)
        .await
        .query_one(
            "SELECT line FROM journal WHERE seq = $1",
            &[&i64::try_from(seq).expect("seq")],
        )
        .await
        .expect("a journal line")
        .get(0);
    serde_json::from_str(&line).expect("json")
}

async fn kinds_since(s: &Server, kind: &str, after: u64) -> Vec<Value> {
    connect(&s.parts.journal_admin)
        .await
        .query(
            "SELECT line FROM journal WHERE (line::jsonb ->> 'kind') = $1 AND seq > $2 ORDER BY seq",
            &[&kind, &i64::try_from(after).expect("seq")],
        )
        .await
        .expect("lines")
        .iter()
        .map(|row| serde_json::from_str(&row.get::<_, String>(0)).expect("json"))
        .collect()
}

fn states(order: &Value) -> Vec<(String, Option<String>)> {
    order["requests"]
        .as_array()
        .expect("requests")
        .iter()
        .map(|r| {
            (
                r["state"].as_str().expect("a state").to_owned(),
                r["reason"].as_str().map(str::to_owned),
            )
        })
        .collect()
}

async fn cancel_queued(v: &Views, key: &Key, id: u64) {
    let (status, answer) = v
        .call(key, "DELETE", &format!("/v1/orders/{id}"), json!({}))
        .await;
    assert_eq!(
        (status, answer["reply"].as_str()),
        (200, Some("queued")),
        "{answer}"
    );
}

#[tokio::test]
async fn a_sealed_order_keeps_its_queued_cancels_until_the_outcome() {
    let v = views_server_manual(Duration::from_hours(1)).await;
    v.s.app.hold_outcomes_for_test(true).await.expect("hold");
    let buy = v.place_id(&v.a, 1, "buy", 10_000_000, 2).await;
    v.place_id(&v.b, 1, "sell", 10_000_000, 2).await;
    v.to_next_seal(Duration::from_hours(1), true).await;
    let sealed = v.sealed(&v.a, buy).await;
    assert_eq!(sealed["status"], "open", "{sealed}");
    let batch = sealed["phase"]["batch"].clone();
    let seal = journal_line_of(&v.s, batch["seq"].as_u64().expect("a seal")).await;
    assert_eq!(seal["kind"], "seal", "{sealed}");
    cancel_queued(&v, &v.a, buy).await;
    cancel_queued(&v, &v.a, buy).await;
    let queued = v
        .until_order(&v.a, buy, "shows two queued cancels", |o| {
            o["requests"].as_array().is_some_and(|r| r.len() == 2)
        })
        .await;
    assert_eq!(
        states(&queued),
        vec![("queued".to_owned(), None), ("queued".to_owned(), None)],
        "{queued}"
    );
    assert_eq!(
        queued["status"], "open",
        "a queued cancel is not a cancellation: {queued}"
    );
    v.s.app
        .hold_outcomes_for_test(false)
        .await
        .expect("stop holding");
    v.release().await;
    let filled = v
        .until_order(&v.a, buy, "filled", |o| o["status"] == "filled")
        .await;
    assert_eq!(
        states(&filled),
        vec![
            ("refused".to_owned(), Some("already_filled".to_owned())),
            ("refused".to_owned(), Some("already_filled".to_owned())),
        ],
        "{filled}"
    );
    v.s.app
        .hold_outcomes_for_test(true)
        .await
        .expect("hold again");
    let lone = v.place_id(&v.a, 2, "buy", 9_900_000, 1).await;
    v.to_next_seal(Duration::from_hours(1), true).await;
    v.sealed(&v.a, lone).await;
    cancel_queued(&v, &v.a, lone).await;
    cancel_queued(&v, &v.a, lone).await;
    v.s.app
        .hold_outcomes_for_test(false)
        .await
        .expect("stop holding");
    v.release().await;
    let cancelled = v
        .until_order(&v.a, lone, "cancelled", |o| {
            o["status"] == "cancelled" && o["requests"][1]["state"] == "refused"
        })
        .await;
    assert_eq!(
        states(&cancelled),
        vec![
            ("applied".to_owned(), None),
            ("refused".to_owned(), Some("already_cancelled".to_owned())),
        ],
        "{cancelled}"
    );
    assert_eq!(cancelled["ended"]["by"], "cancel", "{cancelled}");
}

#[tokio::test]
async fn each_order_end_reads_back_with_its_record() {
    let v = views_server(Duration::from_millis(500)).await;
    let filled = v.place_id(&v.a, 1, "buy", 10_000_000, 2).await;
    v.place_id(&v.b, 1, "sell", 10_000_000, 2).await;
    let fill_end = v
        .until_order(&v.a, filled, "filled", |o| o["status"] == "filled")
        .await;
    assert_eq!(
        (
            fill_end["ended"]["by"].as_str(),
            fill_end["filled_lots"].as_u64(),
            fill_end["remaining_lots"].as_u64(),
            fill_end["fills"].as_array().map(Vec::len)
        ),
        (Some("fill"), Some(2), Some(0), Some(1)),
        "{fill_end}"
    );
    ends_by_expiry_and_cancel(&v).await;
    ends_by_replace_and_rejection(&v).await;
}

async fn ends_by_expiry_and_cancel(v: &Views) {
    let partial = v.place_id(&v.a, 2, "buy", 10_000_000, 3).await;
    let _ = partial;
    let expiring = v.place(&v.a, ioc(3, "buy", 10_000_000, 3)).await["order"]
        .as_u64()
        .expect("an id");
    v.place_id(&v.b, 2, "sell", 10_000_000, 1).await;
    let expiry = v
        .until_order(&v.a, expiring, "expired", |o| o["status"] == "expired")
        .await;
    assert_eq!(expiry["ended"]["by"], "expiry", "{expiry}");
    let (status, cancelled) =
        v.s.call(&v.a, "DELETE", &format!("/v1/orders/{partial}"), json!({}))
            .await;
    assert_eq!(status, 200, "{cancelled}");
    let cancel_end = v
        .until_order(&v.a, partial, "cancelled", |o| o["status"] != "open")
        .await;
    assert_eq!(
        (
            cancel_end["status"].as_str(),
            cancel_end["ended"]["by"].as_str()
        ),
        (Some("cancelled"), Some("cancel")),
        "{cancel_end}"
    );
    let by_all = v.place_id(&v.a, 4, "buy", 9_800_000, 1).await;
    let (status, all) = v.s.call(&v.a, "DELETE", "/v1/orders", json!({})).await;
    assert_eq!(status, 200, "{all}");
    let all_end = v
        .until_order(&v.a, by_all, "cancelled by cancel-all", |o| {
            o["status"] != "open"
        })
        .await;
    assert_eq!(
        (all_end["status"].as_str(), all_end["ended"]["by"].as_str()),
        (Some("cancelled"), Some("cancel_all")),
        "{all_end}"
    );
}

async fn ends_by_replace_and_rejection(v: &Views) {
    let old = v.place_id(&v.a, 5, "buy", 9_700_000, 2).await;
    v.fresh();
    let (status, replaced) =
        v.s.call(
            &v.a,
            "PATCH",
            &format!("/v1/orders/{old}"),
            json!({"price": 9_710_000, "lots": 2, "expected": 2}),
        )
        .await;
    assert_eq!(status, 200, "{replaced}");
    let new = replaced["new"].as_u64().expect("a new id");
    let old_view = v.order(&v.a, old).await;
    assert_eq!(
        (
            old_view["status"].as_str(),
            old_view["replaced_by"].as_u64(),
            old_view["ended"]["by"].as_str()
        ),
        (Some("replaced"), Some(new), Some("replace")),
        "{old_view}"
    );
    let new_view = v.order(&v.a, new).await;
    assert_eq!(
        (
            new_view["replaces"].as_u64(),
            new_view["client_id"].as_u64(),
            new_view["price"].as_u64()
        ),
        (Some(old), Some(5), Some(9_710_000)),
        "{new_view}"
    );
    v.fresh();
    let (status, rejected) =
        v.s.call(&v.a, "POST", "/v1/orders", order(6, "buy", 10_000_000, 0))
            .await;
    assert_eq!(
        (status, rejected["code"].as_str()),
        (409, Some("zero_size")),
        "{rejected}"
    );
    let (status, chain) =
        v.s.call(&v.a, "GET", "/v1/orders?client_id=6", Value::Null)
            .await;
    assert_eq!(status, 200, "{chain}");
    let entry = &chain["orders"][0];
    assert_eq!(
        (
            entry["id"].clone(),
            entry["status"].as_str(),
            entry["reason"].as_str(),
            entry["requested_lots"].as_u64()
        ),
        (Value::Null, Some("rejected"), Some("zero_size"), Some(0)),
        "{chain}"
    );
    assert!(
        entry["rejection"]["seq"].is_u64()
            && entry.get("lots").is_none()
            && entry.get("requests").is_none(),
        "{chain}"
    );
}

#[tokio::test]
async fn no_trade_and_hold_leave_gtc_open_and_expire_ioc() {
    let v = views_server(Duration::from_millis(500)).await;
    let gtc = v.place_id(&v.a, 1, "buy", 9_900_000, 1).await;
    let ioc_id = v.place(&v.a, ioc(2, "buy", 9_900_000, 1)).await["order"]
        .as_u64()
        .expect("an id");
    let expired = v
        .until_order(&v.a, ioc_id, "expired after a no-trade", |o| {
            o["status"] == "expired"
        })
        .await;
    assert_eq!(expired["fills"], json!([]), "{expired}");
    let open = v.order(&v.a, gtc).await;
    assert_eq!(
        (
            open["status"].as_str(),
            open["phase"]["state"].as_str(),
            open["fee_released"].as_str(),
            open["fee_reserved"].as_str()
        ),
        (Some("open"), Some("unsealed"), Some("4000"), Some("0")),
        "a no-trade leaves a GTC buy open and passive: {open}"
    );
    let outcome = kinds_since(&v.s, "outcome", 0).await;
    assert!(
        outcome.iter().any(|o| o["body"]["result"] == "no_trade"),
        "{outcome:?}"
    );
    let h = views_server_manual(Duration::from_hours(1)).await;
    let gtc = h.place_id(&h.a, 1, "buy", 9_900_000, 1).await;
    let ioc_id = h.place(&h.a, ioc(2, "buy", 9_900_000, 1)).await["order"]
        .as_u64()
        .expect("an id");
    h.feed.set(None);
    h.to_next_seal(Duration::from_hours(1), false).await;
    let expired = h
        .until_order(&h.a, ioc_id, "expired after a hold", |o| {
            o["status"] == "expired"
        })
        .await;
    assert_eq!(expired["fills"], json!([]), "{expired}");
    let outcome = kinds_since(&h.s, "outcome", 0).await;
    assert_eq!(
        outcome.last().map(|o| o["body"]["result"].clone()),
        Some(json!("hold")),
        "{outcome:?}"
    );
    let open = h.order(&h.a, gtc).await;
    assert_eq!(
        (
            open["status"].as_str(),
            open["phase"]["state"].as_str(),
            open["fee_released"].as_str()
        ),
        (Some("open"), Some("unsealed"), Some("4000")),
        "a hold leaves a GTC buy open: {open}"
    );
}

async fn patch(
    v: &Views,
    key: &Key,
    id: u64,
    price: u64,
    lots: u64,
    expected: u64,
) -> (u16, Value) {
    v.fresh();
    v.call(
        key,
        "PATCH",
        &format!("/v1/orders/{id}"),
        json!({"price": price, "lots": lots, "expected": expected}),
    )
    .await
}

#[tokio::test]
async fn queued_modifies_apply_in_order_and_refusals_keep_the_outcomes_order() {
    let v = views_server_manual(Duration::from_hours(1)).await;
    v.s.app.hold_outcomes_for_test(true).await.expect("hold");
    let buy = v.place_id(&v.a, 1, "buy", 10_000_000, 4).await;
    v.place_id(&v.b, 1, "sell", 10_000_000, 1).await;
    v.to_next_seal(Duration::from_hours(1), true).await;
    v.sealed(&v.a, buy).await;
    for expected in [4, 3] {
        let (status, answer) = patch(&v, &v.a, buy, 10_000_000, 2, expected).await;
        assert_eq!(
            (status, answer["reply"].as_str()),
            (200, Some("queued")),
            "{answer}"
        );
    }
    v.s.app
        .hold_outcomes_for_test(false)
        .await
        .expect("stop holding");
    v.release().await;
    let after = v
        .until_order(&v.a, buy, "resolves both modifies", |o| {
            o["requests"]
                .as_array()
                .is_some_and(|r| r.iter().all(|r| r["state"] != "queued"))
        })
        .await;
    assert_eq!(
        states(&after),
        vec![
            ("refused".to_owned(), Some("changed_by_fill".to_owned())),
            ("applied".to_owned(), None),
        ],
        "{after}"
    );
    assert_eq!(
        (
            after["status"].as_str(),
            after["filled_lots"].as_u64(),
            after["remaining_lots"].as_u64(),
            after["cut_lots"].as_u64(),
        ),
        (Some("open"), Some(1), Some(2), Some(1)),
        "the second modify applies to the size the outcome left: {after}"
    );
    let h = views_server(Duration::from_hours(1)).await;
    h.place_id(&h.a, 1, "sell", 10_500_000, 1).await;
    let mine = h.place_id(&h.a, 2, "buy", 10_000_000, 1).await;
    let (status, refused) = patch(&h, &h.a, mine, 10_600_000, 1, 1).await;
    assert_eq!(
        (status, refused["code"].as_str()),
        (409, Some("self_trade")),
        "{refused}"
    );
    let kept = h.order(&h.a, mine).await;
    assert_eq!(
        (
            kept["status"].as_str(),
            kept["price"].as_u64(),
            kept["remaining_lots"].as_u64(),
            states(&kept)
        ),
        (
            Some("open"),
            Some(10_000_000),
            Some(1),
            vec![("refused".to_owned(), Some("self_trade".to_owned()))]
        ),
        "{kept}"
    );
}

#[tokio::test]
async fn modify_terms_show_what_the_journal_holds() {
    let h = views_server(Duration::from_hours(1)).await;
    let cut = h.place_id(&h.a, 1, "buy", 10_000_000, 3).await;
    let (status, answer) = patch(&h, &h.a, cut, 10_000_000, 2, 3).await;
    assert_eq!(
        (status, answer["reply"].as_str()),
        (200, Some("modified")),
        "{answer}"
    );
    let read = h.order(&h.a, cut).await;
    let r = &read["requests"][0];
    assert_eq!(
        (
            r["kind"].as_str(),
            r["state"].as_str(),
            r["terms"].clone(),
            r["terms_missing"].clone()
        ),
        (
            Some("modify"),
            Some("applied"),
            json!({"price": 10_000_000, "lots": 2, "expected": null}),
            json!(["expected"])
        ),
        "{read}"
    );
    let old = h.place_id(&h.a, 2, "buy", 9_900_000, 1).await;
    let (status, answer) = patch(&h, &h.a, old, 9_950_000, 1, 1).await;
    assert_eq!(
        (status, answer["reply"].as_str()),
        (200, Some("replaced")),
        "{answer}"
    );
    let read = h.order(&h.a, old).await;
    let r = &read["requests"][0];
    assert_eq!(
        (
            r["state"].as_str(),
            r["terms"].clone(),
            r["terms_missing"].clone()
        ),
        (
            Some("applied"),
            json!({"price": 9_950_000, "lots": 1, "expected": null}),
            json!(["expected"])
        ),
        "{read}"
    );
    h.place_id(&h.a, 3, "sell", 10_500_000, 1).await;
    let crossing = h.place_id(&h.a, 4, "buy", 9_800_000, 1).await;
    let (status, _) = patch(&h, &h.a, crossing, 10_600_000, 1, 1).await;
    assert_eq!(status, 409);
    let read = h.order(&h.a, crossing).await;
    let r = &read["requests"][0];
    assert_eq!(
        (
            r["state"].as_str(),
            r["terms"].clone(),
            r.get("terms_missing")
        ),
        (
            Some("refused"),
            json!({"price": 10_600_000, "lots": 1, "expected": 1}),
            None
        ),
        "{read}"
    );
    let q = views_server(Duration::from_millis(500)).await;
    q.s.app.hold_outcomes_for_test(true).await.expect("hold");
    let sealed = q.place_id(&q.a, 1, "buy", 9_900_000, 2).await;
    q.sealed(&q.a, sealed).await;
    let (status, answer) = patch(&q, &q.a, sealed, 9_900_000, 1, 2).await;
    assert_eq!(
        (status, answer["reply"].as_str()),
        (200, Some("queued")),
        "{answer}"
    );
    let read = q
        .until_order(&q.a, sealed, "shows its queued modify", |o| {
            o["requests"].as_array().is_some_and(|r| !r.is_empty())
        })
        .await;
    let r = &read["requests"][0];
    assert_eq!(
        (
            r["state"].as_str(),
            r["terms"].clone(),
            r.get("terms_missing")
        ),
        (
            Some("queued"),
            json!({"price": 9_900_000, "lots": 1, "expected": 2}),
            None
        ),
        "{read}"
    );
    q.s.app
        .hold_outcomes_for_test(false)
        .await
        .expect("stop holding");
    q.release().await;
}

async fn until_filled(v: &Views, key: &Key, id: u64, lots: u64) -> Value {
    v.until_order(key, id, "filled enough", |o| {
        o["filled_lots"].as_u64() == Some(lots)
    })
    .await
}

async fn until_passive(v: &Views, key: &Key, id: u64) -> Value {
    v.until_order(key, id, "rested past its first batch", |o| {
        o["priority_batch"].is_object()
            && o["phase"]["state"] == "unsealed"
            && o["fee_reserved"] == "0"
    })
    .await
}

#[tokio::test]
async fn order_quantities_equal_the_sums_of_their_records() {
    let v = views_server(Duration::from_millis(500)).await;
    let buy = v.place_id(&v.a, 1, "buy", 10_200_000, 10).await;
    until_passive(&v, &v.a, buy).await;
    let (status, cut) = patch(&v, &v.a, buy, 10_200_000, 6, 10).await;
    assert_eq!(
        (status, cut["reply"].as_str()),
        (200, Some("modified")),
        "{cut}"
    );
    v.place_id(&v.b, 1, "sell", 9_900_000, 2).await;
    until_filled(&v, &v.a, buy, 2).await;
    v.place_id(&v.b, 2, "sell", 10_100_000, 1).await;
    let read = until_filled(&v, &v.a, buy, 3).await;
    let prices: Vec<u64> = read["fills"]
        .as_array()
        .expect("fills")
        .iter()
        .map(|f| f["price"].as_u64().expect("a price"))
        .collect();
    assert_eq!(
        prices,
        vec![9_900_000, 10_100_000],
        "a resting buy fills at the aggressive sell's price: {read}"
    );
    let fees: u64 = read["fills"]
        .as_array()
        .expect("fills")
        .iter()
        .map(|f| {
            f["fee"]
                .as_str()
                .expect("a fee")
                .parse::<u64>()
                .expect("a number")
        })
        .sum();
    assert_eq!(
        (
            read["lots"].as_u64(),
            read["cut_lots"].as_u64(),
            read["filled_lots"].as_u64(),
            read["remaining_lots"].as_u64(),
            read["filled_quote"].as_str(),
            read["avg_price"].as_str(),
            read["fees_paid"].as_str().map(str::to_owned),
        ),
        (
            Some(10),
            Some(4),
            Some(3),
            Some(3),
            Some("29900000"),
            Some("9966666.6667"),
            Some(fees.to_string()),
        ),
        "{read}"
    );
    let (status, gone) = v
        .call(&v.a, "DELETE", &format!("/v1/orders/{buy}"), json!({}))
        .await;
    assert_eq!(status, 200, "{gone}");
    let tie = v.place_id(&v.a, 2, "buy", 10_000_000, 32).await;
    until_passive(&v, &v.a, tie).await;
    v.place_id(&v.b, 3, "sell", 9_900_000, 31).await;
    until_filled(&v, &v.a, tie, 31).await;
    v.place_id(&v.b, 4, "sell", 9_900_001, 1).await;
    let tied = until_filled(&v, &v.a, tie, 32).await;
    assert_eq!(
        (tied["filled_quote"].as_str(), tied["avg_price"].as_str()),
        (Some("316800001"), Some("9900000.0312")),
        "9,900,000.03125 rounds half to even at four places: {tied}"
    );
}

#[tokio::test]
async fn an_unsealed_buy_holds_its_fee_across_a_format_upgrade() {
    let p = parts().await;
    let db = JournalDb::connect(&p.journal_url, "first", LEASE)
        .await
        .expect("the lease is free");
    let mut first = Writer::start(db, p.store.clone(), G1, now_micros(), TEST_CLOCK_ERROR_NS)
        .await
        .expect("start");
    for request in [
        fbx_server::Request::OpenAccount(A),
        fbx_server::Request::Faucet(A, 0),
    ] {
        first
            .handle(request, now_micros(), None)
            .await
            .expect("a format-1 account with funds");
    }
    archive_all(&mut first).await;
    drop(first);
    wait_for_lease().await;
    let db = JournalDb::connect(&p.journal_url, "upgrade", p.lease)
        .await
        .expect("the lease is free");
    let keys = operator_keys().map(|k| OperatorKey::from_bytes(k.verifying_key().to_bytes()));
    let upgraded = Writer::start_format_2(
        db,
        p.store.clone(),
        Generation::new(0x2b3c_4d5e_6f70_8192_a3b4_c5d6_e7f8_0912),
        now_micros(),
        TEST_CLOCK_ERROR_NS,
        Custody::new(Vec::new(), keys).expect("custody terms"),
    )
    .await
    .expect("the upgrade");
    let mut upgraded = upgraded;
    archive_all(&mut upgraded).await;
    let feed = Arc::new(FixedFeed::new(Some(Quote {
        mid: Price::new(10_000_000),
        time: now_micros(),
    })));
    let s = Box::pin(serve_writer_with_feed(
        p,
        Arc::new(SystemClock::with_health(HEALTHY)),
        config(),
        upgraded,
        BackupSource::None,
        ServiceConfig {
            seal_interval: Duration::from_hours(1),
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
        feed,
    ))
    .await;
    let upgrade = kinds_since(&s, "format_upgrade", 0).await;
    assert_eq!(upgrade.len(), 1, "{upgrade:?}");
    let a = s.key(A, Scope::Trade, &[]).await;
    let (status, placed) = s
        .call(&a, "POST", "/v1/orders", order(1, "buy", 9_900_000, 1))
        .await;
    assert_eq!(status, 200, "{placed}");
    let buy = placed["order"].as_u64().expect("an id");
    let (status, read) = s
        .call(&a, "GET", &format!("/v1/orders/{buy}"), Value::Null)
        .await;
    assert_eq!(status, 200, "{read}");
    assert_eq!(
        (
            read["fee_reserved"].as_str(),
            read["phase"]["state"].as_str()
        ),
        (Some("4000"), Some("unsealed")),
        "the batch open across the upgrade is version 1, whose fee the buy holds: {read}"
    );
    assert!(
        kinds_since(&s, "seal", 0).await.is_empty(),
        "no seal is needed to know it"
    );
}

fn liquidity(order: &Value) -> Vec<String> {
    order["fills"]
        .as_array()
        .expect("fills")
        .iter()
        .map(|f| f["liquidity"].as_str().expect("liquidity").to_owned())
        .collect()
}

#[tokio::test]
async fn a_fill_names_its_batch_time_and_liquidity() {
    let m = views_server_manual(Duration::from_hours(1)).await;
    let first = m.place_id(&m.a, 1, "buy", 10_000_000, 3).await;
    let (status, _) = patch(&m, &m.a, first, 10_000_000, 2, 3).await;
    assert_eq!(status, 200);
    m.place_id(&m.b, 1, "sell", 10_000_000, 2).await;
    m.to_next_seal(Duration::from_hours(1), true).await;
    let read = until_filled(&m, &m.a, first, 2).await;
    assert_eq!(
        liquidity(&read),
        vec!["aggressive"],
        "entered and cut before the first seal ever: {read}"
    );
    let fill = &read["fills"][0];
    let outcome = journal_line_of(&m.s, fill["outcome"]["seq"].as_u64().expect("an outcome")).await;
    assert_eq!(outcome["kind"], "outcome", "{fill}");
    assert_eq!(fill["batch"]["seq"], outcome["body"]["batch_seq"], "{fill}");
    assert_eq!(
        fill["time"], outcome["time"],
        "a fill's time is its outcome's: {fill}"
    );
    let v = views_server(Duration::from_millis(500)).await;
    let rested = v.place_id(&v.a, 1, "buy", 10_000_000, 3).await;
    until_passive(&v, &v.a, rested).await;
    let (status, _) = patch(&v, &v.a, rested, 10_000_000, 2, 3).await;
    assert_eq!(status, 200);
    let still = v.place_id(&v.a, 2, "buy", 10_000_000, 1).await;
    until_passive(&v, &v.a, still).await;
    v.s.app.hold_outcomes_for_test(true).await.expect("hold");
    let replaced = v.place_id(&v.a, 3, "buy", 9_800_000, 1).await;
    v.sealed(&v.a, replaced).await;
    let (status, queued) = patch(&v, &v.a, replaced, 10_000_000, 1, 1).await;
    assert_eq!(
        (status, queued["reply"].as_str()),
        (200, Some("queued")),
        "{queued}"
    );
    let joined = v.place_id(&v.a, 4, "buy", 10_000_000, 1).await;
    v.place_id(&v.b, 1, "sell", 10_000_000, 5).await;
    v.s.app
        .hold_outcomes_for_test(false)
        .await
        .expect("stop holding");
    v.release().await;
    let gone = v
        .until_order(&v.a, replaced, "replaced after the outcome", |o| {
            o["status"] == "replaced"
        })
        .await;
    let new = gone["replaced_by"].as_u64().expect("the new order");
    for (id, lots, expected, what) in [
        (rested, 2, "passive", "cut after resting"),
        (still, 1, "passive", "rested with no cut"),
        (
            joined,
            1,
            "aggressive",
            "entered while the previous outcome was held",
        ),
        (
            new,
            1,
            "aggressive",
            "a replacement applied after an outcome",
        ),
    ] {
        let read = until_filled(&v, &v.a, id, lots).await;
        assert_eq!(liquidity(&read), vec![expected], "{what}: {read}");
    }
}

const G2: Generation = Generation::new(0x7a2c_4f3b_0c9e_5a8f_1b2c_3d4e_5f60_7182);

async fn stop_views(v: Views) -> Parts {
    let Views { s, .. } = v;
    let Server { app, parts, .. } = s;
    drop(app);
    let admin = connect(&parts.journal_admin).await;
    admin
        .execute(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE usename = $1 AND pid <> pg_backend_pid()",
            &[&parts.role],
        )
        .await
        .expect("stop the writer");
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
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    expire_writer_lease(&parts).await;
    parts
}

async fn expire_writer_lease(parts: &Parts) {
    connect(&parts.journal_admin)
        .await
        .execute(
            "UPDATE lease SET expires_at = clock_timestamp() - interval '1 second' WHERE id = 1",
            &[],
        )
        .await
        .expect("expire the writer lease");
}

async fn restarted_views(parts: Parts, clock: Option<Arc<ManualClock>>) -> Views {
    let db = JournalDb::connect(&parts.journal_url, "restarted", parts.lease)
        .await
        .expect("the lease is free");
    let now = clock.as_ref().map_or_else(now_micros, |c| c.now_utc());
    let writer = Writer::start(db, parts.store.clone(), G1, now, TEST_CLOCK_ERROR_NS)
        .await
        .expect("restart");
    Box::pin(views_serving(
        parts,
        writer,
        Duration::from_hours(1),
        clock,
        false,
    ))
    .await
}

fn test_token(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn position_bytes(generation: &str, seq: u64) -> Vec<u8> {
    let mut out = u128::from_str_radix(generation, 16)
        .expect("a generation")
        .to_be_bytes()
        .to_vec();
    out.extend_from_slice(&seq.to_be_bytes());
    out
}

fn position_token(generation: &str, seq: u64) -> String {
    test_token(&position_bytes(generation, seq))
}

fn cursor(version: u8, as_of: (&str, u64), after: (&str, u64), filters: &str) -> String {
    use sha2::Digest as _;
    let mut bytes = vec![version];
    bytes.extend(position_bytes(as_of.0, as_of.1));
    bytes.extend(position_bytes(after.0, after.1));
    bytes.extend(sha2::Sha256::digest(filters.as_bytes()));
    test_token(&bytes)
}

fn ids(page: &Value) -> Vec<Option<u64>> {
    page["orders"]
        .as_array()
        .expect("orders")
        .iter()
        .map(|o| o["id"].as_u64())
        .collect()
}

struct RecoveredViews {
    v: Views,
    g1: String,
    survivors: Vec<u64>,
    orphaned: Vec<u64>,
    later: Vec<u64>,
    stale: String,
    reused: u64,
    recovery: Value,
    parent: Value,
}

async fn recovered_views() -> RecoveredViews {
    let v = views_server_manual(Duration::from_hours(1)).await;
    let g1 = v.s.generation.clone();
    let mut survivors = Vec::new();
    for c in 1..=3 {
        survivors.push(v.place_id(&v.a, c, "buy", 9_900_000, 1).await);
    }
    let (_, open) = v.call(&v.a, "GET", "/v1/orders/open", Value::Null).await;
    let head = open["watermark"]["seq"].as_u64().expect("a head");
    let reused = head + 12;
    let (status, answer) = v
        .call(&v.a, "DELETE", &format!("/v1/orders/{reused}"), json!({}))
        .await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (409, Some("unknown_order")),
        "{answer}"
    );
    let refusal = answer["watermark"]["seq"].as_u64().expect("the refusal");
    assert_eq!(refusal, head + 1, "nothing came between: {answer}");
    let mut orphaned = Vec::new();
    for c in 4..=5 {
        orphaned.push(v.place_id(&v.a, c, "buy", 9_900_000, 1).await);
    }
    let (status, page) = v.call(&v.a, "GET", "/v1/orders?limit=4", Value::Null).await;
    assert_eq!(status, 200, "{page}");
    let stale = page["next"].as_str().expect("a cursor").to_owned();
    let clock = v.clock.clone();
    let parts = stop_views(v).await;
    let (parent, recovery) = orphan_after(&parts, refusal).await;
    let v = Box::pin(restarted_views(parts, clock)).await;
    let mut later = Vec::new();
    for c in 6..40 {
        let (_, open) = v.call(&v.a, "GET", "/v1/orders/open", Value::Null).await;
        let next = open["watermark"]["seq"].as_u64().expect("a head") + 1;
        assert!(next <= reused, "the new chain passed {reused} at {next}");
        if (reused - next) % 2 == 1 {
            let (status, _) = v
                .call(&v.a, "DELETE", "/v1/orders/900000000", json!({}))
                .await;
            assert_eq!(status, 409, "one refusal record moves the head by one");
            continue;
        }
        let id = v.place_id(&v.a, c, "buy", 9_900_000, 1).await;
        later.push(id);
        if id == reused {
            break;
        }
    }
    later.push(v.place_id(&v.a, 40, "buy", 9_900_000, 1).await);
    RecoveredViews {
        v,
        g1,
        survivors,
        orphaned,
        later,
        stale,
        reused,
        recovery: json!({"gen": format!("{:032x}", recovery.position.generation().get()), "seq": recovery.position.seq()}),
        parent: json!({"gen": format!("{:032x}", parent.position.generation().get()), "seq": parent.position.seq()}),
    }
}

/// Loses the region past `tail` and writes a recovery from it in `G2`: the parent record and the
/// recovery record.
async fn orphan_after(parts: &Parts, tail: u64) -> (Record, Record) {
    let admin = connect(&parts.journal_admin).await;
    let tail = i64::try_from(tail).expect("seq");
    let line: String = admin
        .query_one("SELECT line FROM journal WHERE seq = $1", &[&tail])
        .await
        .expect("the parent")
        .get(0);
    let parent = Record::parse_line(&line).expect("the parent record");
    let orphan_keys: Vec<SegmentKey> = admin
        .query(
            "SELECT first FROM segment WHERE first > $1 ORDER BY first",
            &[&tail],
        )
        .await
        .expect("segments")
        .iter()
        .map(|row| SegmentKey::new(G1, u64::try_from(row.get::<_, i64>(0)).expect("seq")))
        .collect();
    admin
        .execute("DELETE FROM segment WHERE first > $1", &[&tail])
        .await
        .expect("the lost region's segment rows");
    admin
        .execute("DELETE FROM journal WHERE seq > $1", &[&tail])
        .await
        .expect("the lost region's tail");
    let mut db = JournalDb::connect(&parts.journal_url, "recovery", parts.lease)
        .await
        .expect("the lease is free");
    let checkpoint = Checkpoint::new(parent.position, parent.hash().expect("a hash"));
    let (_, recovery) =
        Chain::recover(G2, checkpoint, RecordFormat::One, orphan_keys, now_micros())
            .expect("a recovery record");
    db.append(std::slice::from_ref(&recovery))
        .await
        .expect("append");
    drop(db);
    expire_writer_lease(parts).await;
    (parent, recovery)
}

async fn pages(v: &Views, key: &Key, first: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let mut target = first.to_owned();
    for _ in 0..50 {
        let (status, page) = v.call(key, "GET", &target, Value::Null).await;
        assert_eq!(status, 200, "{target}: {page}");
        out.push(page.clone());
        let Some(next) = page["next"].as_str() else {
            return out;
        };
        let base = first.split_once('?').map_or(first, |(path, _)| path);
        let query = first.split_once('?').map_or("", |(_, q)| q);
        let kept: Vec<&str> = query
            .split('&')
            .filter(|kv| !kv.starts_with("after=") && !kv.is_empty())
            .collect();
        target = if kept.is_empty() {
            format!("{base}?cursor={next}")
        } else {
            format!("{base}?{}&cursor={next}", kept.join("&"))
        };
    }
    panic!("the traversal never ended");
}

#[tokio::test]
async fn a_traversal_answers_as_of_its_first_page() {
    let v = views_server(Duration::from_hours(1)).await;
    let o1 = v.place_id(&v.a, 1, "buy", 9_900_000, 1).await;
    let o2 = v.place_id(&v.a, 2, "buy", 9_900_000, 1).await;
    let o3 = v.place_id(&v.a, 3, "buy", 9_900_000, 1).await;
    let (status, first) = v
        .call(&v.a, "GET", "/v1/orders?status=open&limit=1", Value::Null)
        .await;
    assert_eq!((status, ids(&first)), (200, vec![Some(o1)]), "{first}");
    let (status, _) = v
        .call(&v.a, "DELETE", &format!("/v1/orders/{o2}"), json!({}))
        .await;
    assert_eq!(status, 200);
    let o4 = v.place_id(&v.a, 4, "buy", 9_900_000, 1).await;
    let mut seen = ids(&first);
    let mut next = first["next"].as_str().map(str::to_owned);
    while let Some(c) = next {
        let (status, page) = v
            .call(
                &v.a,
                "GET",
                &format!("/v1/orders?status=open&limit=1&cursor={c}"),
                Value::Null,
            )
            .await;
        assert_eq!(status, 200, "{page}");
        assert_eq!(
            page["watermark"], first["watermark"],
            "every page is as of the first: {page}"
        );
        for o in page["orders"].as_array().expect("orders") {
            assert_eq!(
                o["status"], "open",
                "membership and status are the first page's: {page}"
            );
        }
        seen.extend(ids(&page));
        next = page["next"].as_str().map(str::to_owned);
    }
    assert_eq!(
        seen,
        vec![Some(o1), Some(o2), Some(o3)],
        "the cancelled order stays, the new one is absent"
    );
    let (_, fresh) = v
        .call(&v.a, "GET", "/v1/orders?status=open", Value::Null)
        .await;
    assert_eq!(
        ids(&fresh),
        vec![Some(o1), Some(o3), Some(o4)],
        "a new traversal sees both changes: {fresh}"
    );
    a_chain_is_as_of_its_first_page(&v).await;
    a_traversal_crosses_a_recovery().await;
}

async fn a_chain_is_as_of_its_first_page(v: &Views) {
    let chain_first = v.place_id(&v.a, 10, "buy", 9_800_000, 1).await;
    let (status, replaced) = patch(v, &v.a, chain_first, 9_810_000, 1, 1).await;
    assert_eq!(status, 200, "{replaced}");
    let chain_second = replaced["new"].as_u64().expect("the replacement");
    let (status, chain) = v
        .call(&v.a, "GET", "/v1/orders?client_id=10&limit=1", Value::Null)
        .await;
    assert_eq!(
        (status, ids(&chain)),
        (200, vec![Some(chain_first)]),
        "{chain}"
    );
    let (status, again) = patch(v, &v.a, chain_second, 9_820_000, 1, 1).await;
    assert_eq!(status, 200, "{again}");
    let chain_third = again["new"].as_u64().expect("the second replacement");
    let token = chain["next"].as_str().expect("a second page");
    let (status, page) = v
        .call(
            &v.a,
            "GET",
            &format!("/v1/orders?client_id=10&limit=1&cursor={token}"),
            Value::Null,
        )
        .await;
    assert_eq!(
        (status, ids(&page), page["next"].clone()),
        (200, vec![Some(chain_second)], Value::Null),
        "{page}"
    );
    assert_eq!(
        page["orders"][0]["status"], "open",
        "the chain is as of the first page: {page}"
    );
    let (_, grown) = v
        .call(&v.a, "GET", "/v1/orders?client_id=10", Value::Null)
        .await;
    assert_eq!(
        ids(&grown),
        vec![Some(chain_first), Some(chain_second), Some(chain_third)],
        "a new traversal sees the chain grow: {grown}"
    );
}

async fn a_traversal_crosses_a_recovery() {
    let r = Box::pin(recovered_views()).await;
    let all: Vec<Option<u64>> = pages(&r.v, &r.v.a, "/v1/orders?limit=1")
        .await
        .iter()
        .flat_map(ids)
        .collect();
    let expected: Vec<Option<u64>> = r
        .survivors
        .iter()
        .chain(&r.later)
        .map(|id| Some(*id))
        .collect();
    assert_eq!(
        all, expected,
        "a traversal pages through both generations with no gap"
    );
}

async fn cursor_answer(v: &Views, target: &str) -> (u16, Value) {
    v.call(&v.a, "GET", target, Value::Null).await
}

#[tokio::test]
async fn cursors_are_checked_in_full_and_filters_follow_their_grammar() {
    let v = views_server(Duration::from_hours(1)).await;
    let o1 = v.place_id(&v.a, 1, "buy", 9_900_000, 1).await;
    let o2 = v.place_id(&v.a, 2, "buy", 9_900_000, 1).await;
    let o3 = v.place_id(&v.a, 3, "buy", 9_800_000, 1).await;
    let (_, page) = cursor_answer(&v, "/v1/orders?limit=1").await;
    let real = page["next"].as_str().expect("a cursor").to_owned();
    let g = v.s.generation.clone();
    let head = page["watermark"]["seq"].as_u64().expect("a head");
    malformed_cursors_name_their_problem(&v, &real, &g, head).await;
    let (status, both) = cursor_answer(
        &v,
        &format!("/v1/orders?cursor={real}&after={}", position_token(&g, 1)),
    )
    .await;
    assert_eq!(
        (status, both["code"].as_str()),
        (400, Some("body")),
        "{both}"
    );
    let (status, unknown) = cursor_answer(&v, "/v1/orders?colour=red").await;
    assert_eq!(
        (status, unknown["code"].as_str()),
        (400, Some("body")),
        "{unknown}"
    );
    let (status, colon) = cursor_answer(&v, "/v1/orders?start=2026-11-17T00:00:00Z").await;
    assert_eq!(
        (status, colon["code"].as_str()),
        (400, Some("target")),
        "{colon}"
    );
    let (status, word) = cursor_answer(&v, "/v1/orders?start=noon").await;
    assert_eq!(
        (status, word["code"].as_str()),
        (400, Some("range")),
        "{word}"
    );
    filters_follow_their_grammar(&v, [o1, o2, o3]).await;
    fills_filter_by_order().await;
}

async fn malformed_cursors_name_their_problem(v: &Views, real: &str, g: &str, head: u64) {
    let mut bad_version = {
        use base64::Engine as _;
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(real)
            .expect("base64")
    };
    bad_version[0] = 2;
    let cases: Vec<(&str, String, u16, &str)> = vec![
        (
            "not base64url",
            "/v1/orders?limit=1&cursor=a.b".to_owned(),
            400,
            "target",
        ),
        (
            "too short",
            "/v1/orders?limit=1&cursor=abc".to_owned(),
            400,
            "malformed",
        ),
        (
            "an unknown version",
            format!("/v1/orders?limit=1&cursor={}", test_token(&bad_version)),
            400,
            "malformed",
        ),
        (
            "changed filters",
            format!("/v1/orders?limit=2&cursor={real}"),
            400,
            "filters",
        ),
        (
            "after past as_of",
            format!(
                "/v1/orders?limit=1&cursor={}",
                cursor(1, (g, 5), (g, 6), "limit=1")
            ),
            400,
            "order",
        ),
        (
            "a future position",
            format!(
                "/v1/orders?limit=1&cursor={}",
                cursor(1, (g, head + 100), (g, 1), "limit=1")
            ),
            400,
            "future",
        ),
        (
            "a wrong generation",
            format!(
                "/v1/orders?limit=1&cursor={}",
                cursor(
                    1,
                    ("0123456789abcdef0123456789abcdef", 3),
                    (g, 1),
                    "limit=1"
                )
            ),
            400,
            "generation",
        ),
        (
            "a malformed after",
            "/v1/orders?after=abc".to_owned(),
            400,
            "malformed",
        ),
        (
            "a future after",
            format!("/v1/orders?after={}", position_token(g, head + 100)),
            400,
            "future",
        ),
    ];
    for (what, target, status, problem) in cases {
        let (got, answer) = cursor_answer(v, &target).await;
        let named = if problem == "target" {
            answer["code"].as_str()
        } else {
            answer["problem"].as_str()
        };
        assert_eq!((got, named), (status, Some(problem)), "{what}: {answer}");
    }
}

async fn filters_follow_their_grammar(v: &Views, [o1, o2, o3]: [u64; 3]) {
    let second = v.order(&v.a, o2).await;
    let at = time::OffsetDateTime::parse(
        second["entered_at"].as_str().expect("a time"),
        &time::format_description::well_known::Rfc3339,
    )
    .expect("an RFC 3339 time");
    let micros = u64::try_from(at.unix_timestamp_nanos() / 1_000).expect("micros");
    let (_, from) = cursor_answer(v, &format!("/v1/orders?start={micros}")).await;
    assert_eq!(
        ids(&from),
        vec![Some(o2), Some(o3)],
        "start is inclusive: {from}"
    );
    let (_, until) = cursor_answer(v, &format!("/v1/orders?end={micros}")).await;
    assert_eq!(ids(&until), vec![Some(o1)], "end is exclusive: {until}");
    let (_, by_client) = cursor_answer(v, "/v1/orders?client_id=3").await;
    assert_eq!(ids(&by_client), vec![Some(o3)], "{by_client}");
    let (status, _) = v
        .call(&v.a, "DELETE", &format!("/v1/orders/{o3}"), json!({}))
        .await;
    assert_eq!(status, 200);
    let (_, open) = cursor_answer(v, "/v1/orders?status=open").await;
    assert_eq!(ids(&open), vec![Some(o1), Some(o2)], "{open}");
    let (_, closed) = cursor_answer(v, "/v1/orders?status=closed").await;
    assert_eq!(ids(&closed), vec![Some(o3)], "{closed}");
    let (status, bad) = cursor_answer(v, "/v1/orders?status=done").await;
    assert_eq!(
        (status, bad["code"].as_str()),
        (400, Some("range")),
        "{bad}"
    );
    let (status, big) = cursor_answer(v, "/v1/orders?limit=1001").await;
    assert_eq!(
        (status, big["code"].as_str()),
        (400, Some("range")),
        "{big}"
    );
}

async fn fills_filter_by_order() {
    let m = views_server(Duration::from_millis(500)).await;
    let f1 = m.place_id(&m.a, 1, "buy", 10_000_000, 1).await;
    let f2 = m.place_id(&m.a, 2, "buy", 10_000_000, 1).await;
    m.place_id(&m.b, 1, "sell", 10_000_000, 2).await;
    until_filled(&m, &m.a, f2, 1).await;
    until_filled(&m, &m.a, f1, 1).await;
    let (_, fills) = m
        .call(&m.a, "GET", &format!("/v1/fills?order={f2}"), Value::Null)
        .await;
    let orders: Vec<u64> = fills["fills"]
        .as_array()
        .expect("fills")
        .iter()
        .map(|f| f["order"].as_u64().expect("an order"))
        .collect();
    assert_eq!(orders, vec![f2], "the order filter: {fills}");
    let (status, extra) = m
        .call(&m.a, "GET", "/v1/fills?status=open", Value::Null)
        .await;
    assert_eq!(
        (status, extra["code"].as_str()),
        (400, Some("body")),
        "{extra}"
    );
}

#[tokio::test]
async fn each_account_sees_only_its_own_orders_and_fills() {
    let v = views_server(Duration::from_millis(500)).await;
    let mine = v.place_id(&v.a, 1, "buy", 10_000_000, 1).await;
    let theirs = v.place_id(&v.b, 1, "sell", 10_000_000, 1).await;
    let theirs_open = v.place_id(&v.b, 2, "sell", 10_400_000, 1).await;
    until_filled(&v, &v.a, mine, 1).await;
    let (_, unknown) = v.call(&v.a, "GET", "/v1/orders/9000000", Value::Null).await;
    for id in [theirs, theirs_open] {
        let (status, other) = v
            .call(&v.a, "GET", &format!("/v1/orders/{id}"), Value::Null)
            .await;
        assert_eq!(
            (status, other["code"].clone(), other["message"].clone()),
            (404, unknown["code"].clone(), unknown["message"].clone()),
            "another account's order is answered as an unknown one: {other}"
        );
        let (status, filtered) = v
            .call(&v.a, "GET", &format!("/v1/fills?order={id}"), Value::Null)
            .await;
        assert_eq!(
            (status, filtered["code"].as_str()),
            (404, Some("not_found")),
            "{filtered}"
        );
    }
    let (_, list) = v.call(&v.a, "GET", "/v1/orders", Value::Null).await;
    assert_eq!(ids(&list), vec![Some(mine)], "{list}");
    let (_, fills) = v.call(&v.a, "GET", "/v1/fills", Value::Null).await;
    assert!(
        fills["fills"]
            .as_array()
            .expect("fills")
            .iter()
            .all(|f| f["order"] == mine),
        "{fills}"
    );
    let g = v.s.generation.clone();
    let head = list["watermark"]["seq"].as_u64().expect("a head");
    let crafted = cursor(1, (&g, head), (&g, theirs), "");
    let (status, from_theirs) = v
        .call(
            &v.a,
            "GET",
            &format!("/v1/orders?cursor={crafted}"),
            Value::Null,
        )
        .await;
    assert_eq!(status, 200, "{from_theirs}");
    assert!(
        ids(&from_theirs)
            .iter()
            .all(|id| *id != Some(theirs) && *id != Some(theirs_open)),
        "{from_theirs}"
    );
    let (status, refused) = v
        .call(
            &v.a,
            "DELETE",
            &format!("/v1/orders/{theirs_open}"),
            json!({}),
        )
        .await;
    assert_eq!(
        (status, refused["code"].as_str()),
        (409, Some("unknown_order")),
        "{refused}"
    );
    let own = v.order(&v.a, mine).await;
    assert_eq!(
        own["requests"],
        json!([]),
        "A's refusal is in none of A's views: {own}"
    );
    let other = v.order(&v.b, theirs_open).await;
    assert_eq!(other["requests"], json!([]), "nor in B's: {other}");
    assert_eq!(list["orders"][0]["fill_count"], 1, "{list}");
    let r = Box::pin(recovered_views()).await;
    let renumbered = r
        .later
        .iter()
        .copied()
        .find(|id| *id == r.reused)
        .expect("an order reuses the refused number");
    let read = r.v.order(&r.v.a, renumbered).await;
    assert_eq!(
        read["requests"],
        json!([]),
        "an unknown_order refusal never joins the order its number later names: {read}"
    );
}

#[tokio::test]
async fn recovery_restarts_from_a_checkpoint_without_gaps_or_repeats() {
    let r = Box::pin(recovered_views()).await;
    let (status, stale) =
        r.v.call(
            &r.v.a,
            "GET",
            &format!("/v1/orders?limit=4&cursor={}", r.stale),
            Value::Null,
        )
        .await;
    assert_eq!(
        (
            status,
            stale["code"].as_str(),
            stale["orphaned"].as_str(),
            stale["recovery"].clone(),
            stale["parent"].clone()
        ),
        (
            409,
            Some("off_chain"),
            Some("as_of"),
            r.recovery.clone(),
            r.parent.clone()
        ),
        "{stale}"
    );
    let (_, now) = r.v.call(&r.v.a, "GET", "/v1/orders", Value::Null).await;
    let g2 = r.v.s.generation.clone();
    let head = now["watermark"]["seq"].as_u64().expect("a head");
    let after_orphaned = cursor(1, (&g2, head), (&r.g1, r.orphaned[0]), "limit=4");
    let (status, half) =
        r.v.call(
            &r.v.a,
            "GET",
            &format!("/v1/orders?limit=4&cursor={after_orphaned}"),
            Value::Null,
        )
        .await;
    assert_eq!(
        (status, half["orphaned"].as_str()),
        (409, Some("after")),
        "{half}"
    );
    let checkpoint = position_token(&r.g1, r.survivors[0]);
    let (status, again) =
        r.v.call(
            &r.v.a,
            "GET",
            &format!("/v1/orders?after={checkpoint}"),
            Value::Null,
        )
        .await;
    assert_eq!(status, 200, "{again}");
    let expected: Vec<Option<u64>> = r.survivors[1..]
        .iter()
        .chain(&r.later)
        .map(|id| Some(*id))
        .collect();
    assert_eq!(
        ids(&again),
        expected,
        "every survivor once, none orphaned: {again}"
    );
    let (_, after_parent) =
        r.v.call(
            &r.v.a,
            "GET",
            &format!("/v1/orders?after={}", position_token(&r.g1, r.orphaned[0])),
            Value::Null,
        )
        .await;
    assert_eq!(after_parent["code"], "off_chain", "{after_parent}");
}

fn without_live(mut v: Value) -> Value {
    if let Value::Object(map) = &mut v {
        map.remove("watermark");
        map.remove("generation");
    }
    if let Some(orders) = v.get_mut("orders").and_then(Value::as_array_mut) {
        for o in orders {
            if let Some(phase) = o.get_mut("phase").and_then(Value::as_object_mut) {
                phase.remove("seals_at");
            }
        }
    }
    if let Some(phase) = v.get_mut("phase").and_then(Value::as_object_mut) {
        phase.remove("seals_at");
    }
    v
}

async fn every_view(v: &Views, key: &Key) -> Vec<Value> {
    let (_, orders) = v.call(key, "GET", "/v1/orders", Value::Null).await;
    let (_, fills) = v.call(key, "GET", "/v1/fills", Value::Null).await;
    let mut out = vec![without_live(orders.clone()), without_live(fills)];
    for id in ids(&orders).into_iter().flatten() {
        out.push(without_live(v.order(key, id).await));
    }
    out
}

async fn snapshot_of(parts: &Parts, clock: &Arc<ManualClock>) -> Position {
    let db = JournalDb::connect(&parts.journal_url, "snapshot", parts.lease)
        .await
        .expect("the lease is free");
    let mut writer = Writer::start(
        db,
        parts.store.clone(),
        G1,
        clock.now_utc(),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a replay");
    archive_all(&mut writer).await;
    let covers = writer.snapshot(clock.now_utc()).await.expect("a snapshot");
    archive_all(&mut writer).await;
    drop(writer);
    expire_writer_lease(parts).await;
    covers
}

#[tokio::test]
async fn order_views_are_rebuilt_from_the_whole_verified_chain() {
    let interval = Duration::from_hours(1);
    let v = views_server_manual(interval).await;
    let clock = v.clock.clone().expect("a manual clock");
    let filled = v.place_id(&v.a, 1, "buy", 10_000_000, 2).await;
    v.place_id(&v.b, 1, "sell", 10_000_000, 1).await;
    let old = v.place_id(&v.a, 2, "buy", 9_800_000, 1).await;
    let (status, _) = patch(&v, &v.a, old, 9_810_000, 1, 1).await;
    assert_eq!(status, 200);
    v.to_next_seal(interval, true).await;
    until_filled(&v, &v.a, filled, 1).await;
    v.s.app.hold_outcomes_for_test(true).await.expect("hold");
    v.to_next_seal(interval, true).await;
    v.sealed(&v.a, filled).await;
    cancel_queued(&v, &v.a, filled).await;
    v.s.app
        .hold_outcomes_for_test(false)
        .await
        .expect("stop holding");
    v.release().await;
    v.until_order(&v.a, filled, "cancelled", |o| o["status"] == "cancelled")
        .await;
    let before = every_view(&v, &v.a).await;
    let parts = stop_views(v).await;
    let covers = Box::pin(snapshot_of(&parts, &clock)).await;
    let db = JournalDb::connect(&parts.journal_url, "restored", parts.lease)
        .await
        .expect("the lease is free");
    let restored = Writer::start(
        db,
        parts.store.clone(),
        G1,
        clock.now_utc(),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a restore");
    assert_eq!(
        restored.restored_from(),
        Some(covers),
        "the writer restored from the snapshot"
    );
    let v = Box::pin(views_serving(
        parts,
        restored,
        interval,
        Some(Arc::clone(&clock)),
        false,
    ))
    .await;
    assert_eq!(
        every_view(&v, &v.a).await,
        before,
        "the views read the whole chain, the part before the snapshot included"
    );
    v.place_id(&v.a, 3, "buy", 9_700_000, 1).await;
    let after = every_view(&v, &v.a).await;
    let v = Box::pin(restored_past_a_recovery(v, &clock, covers, &after)).await;
    Box::pin(building_until_the_head(v, &clock, filled, &after)).await;
}

/// Orphans two orders placed after `after` was read, restores from the snapshot `covers` past
/// the recovery, and checks the views are `after` and the orphans no orders.
async fn restored_past_a_recovery(
    v: Views,
    clock: &Arc<ManualClock>,
    covers: Position,
    after: &[Value],
) -> Views {
    let (_, open) = v.call(&v.a, "GET", "/v1/orders/open", Value::Null).await;
    let tail = open["watermark"]["seq"].as_u64().expect("a head");
    let mut orphaned = Vec::new();
    for c in 4..=5 {
        orphaned.push(v.place_id(&v.a, c, "buy", 9_700_000, 1).await);
    }
    let parts = stop_views(v).await;
    orphan_after(&parts, tail).await;
    let db = JournalDb::connect(&parts.journal_url, "recovered", parts.lease)
        .await
        .expect("the lease is free");
    let recovered = Writer::start(
        db,
        parts.store.clone(),
        G1,
        clock.now_utc(),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a restore past a recovery");
    assert_eq!(
        recovered.restored_from(),
        Some(covers),
        "the writer restored from the snapshot again"
    );
    let v = Box::pin(views_serving(
        parts,
        recovered,
        Duration::from_hours(1),
        Some(Arc::clone(clock)),
        false,
    ))
    .await;
    assert_eq!(
        every_view(&v, &v.a).await,
        after,
        "a restore past a recovery gives the same views and no orphaned entry"
    );
    for id in &orphaned {
        let (status, answer) = v
            .call(&v.a, "GET", &format!("/v1/orders/{id}"), Value::Null)
            .await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (404, Some("not_found")),
            "an orphaned order is no order: {answer}"
        );
    }
    v
}

/// Restarts `v` holding the scan: every projection-backed route answers `building` until it
/// reaches the head, then the views are `after` again.
async fn building_until_the_head(v: Views, clock: &Arc<ManualClock>, filled: u64, after: &[Value]) {
    let parts = stop_views(v).await;
    let v = Box::pin(restarted_views(parts, Some(Arc::clone(clock)))).await;
    let start = v.s.app.rebuild_views_for_test();
    for target in [
        "/v1/orders".to_owned(),
        format!("/v1/orders/{filled}"),
        "/v1/fills".to_owned(),
    ] {
        let (status, building) = v.call(&v.a, "GET", &target, Value::Null).await;
        assert_eq!(
            (
                status,
                building["code"].as_str(),
                building["state"].as_str()
            ),
            (503, Some("records"), Some("building")),
            "{target}: no view is served before the scan reaches the head: {building}"
        );
    }
    assert_eq!(v.markets().await["views"], json!({"state": "building"}));
    start.send(()).expect("release the scan");
    let mut again = Vec::new();
    let mut last = Value::Null;
    for _ in 0..200 {
        let (status, answer) = v.call(&v.a, "GET", "/v1/orders", Value::Null).await;
        if status == 200 {
            again = every_view(&v, &v.a).await;
            break;
        }
        last = answer;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!again.is_empty(), "the views never came back: {last}");
    assert_eq!(again, after, "a restart gives the same views");
    assert_eq!(v.markets().await["views"], json!({"state": "ready"}));
}

async fn unlocked_parts() -> Parts {
    let mut p = parts().await;
    let name = format!("{}-open", p.bucket);
    let s3 = s3_at(&env("FBX_TEST_S3_ENDPOINT"));
    s3.create_bucket()
        .bucket(&name)
        .send()
        .await
        .expect("a bucket");
    p.store = SegmentStore::new(s3, &name);
    p.bucket = name;
    p
}

async fn segment_of(parts: &Parts, seq: u64) -> SegmentKey {
    let row = connect(&parts.journal_admin)
        .await
        .query_one(
            "SELECT first, generation FROM segment WHERE first <= $1 AND last >= $1",
            &[&i64::try_from(seq).expect("seq")],
        )
        .await
        .expect("the segment holding it");
    let generation: Vec<u8> = row.get(1);
    SegmentKey::new(
        Generation::new(u128::from_be_bytes(
            generation.try_into().expect("16 bytes"),
        )),
        u64::try_from(row.get::<_, i64>(0)).expect("seq"),
    )
}

async fn broken_views(
    parts: Parts,
    clock: &Arc<ManualClock>,
    spoil: impl AsyncFnOnce(&Parts),
) -> Views {
    let db = JournalDb::connect(&parts.journal_url, "spoiled", parts.lease)
        .await
        .expect("the lease is free");
    let writer = Writer::start(
        db,
        parts.store.clone(),
        G1,
        clock.now_utc(),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a writer on its complete local journal");
    spoil(&parts).await;
    Box::pin(views_serving(
        parts,
        writer,
        Duration::from_hours(1),
        Some(Arc::clone(clock)),
        false,
    ))
    .await
}

async fn until_views(v: &Views, state: &str) -> Value {
    for _ in 0..200 {
        let m = v.markets().await;
        if m["views"]["state"] == state {
            return m;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the views never became {state}");
}

#[tokio::test]
async fn a_missing_or_invalid_segment_breaks_the_views_but_not_markets() {
    let p = unlocked_parts().await;
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let db = JournalDb::connect(&p.journal_url, "http", p.lease)
        .await
        .expect("the lease is free");
    let writer = Writer::start(
        db,
        p.store.clone(),
        G1,
        clock.now_utc(),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start");
    let v = Box::pin(views_serving(
        p,
        writer,
        Duration::from_hours(1),
        Some(Arc::clone(&clock)),
        true,
    ))
    .await;
    let id = v.place_id(&v.a, 1, "buy", 9_900_000, 1).await;
    v.place_id(&v.a, 2, "buy", 9_900_000, 1).await;
    let mut parts = stop_views(v).await;
    let key = segment_of(&parts, id).await;
    let held = parts
        .store
        .get(key)
        .await
        .expect("a read")
        .expect("the segment");
    let mut changed = held.clone();
    changed[0] ^= 1;
    for (what, replacement) in [("missing", None), ("changed", Some(changed))] {
        parts = Box::pin(break_and_repair(
            parts,
            &clock,
            key,
            &held,
            what,
            replacement,
        ))
        .await;
    }
}

async fn break_and_repair(
    parts: Parts,
    clock: &Arc<ManualClock>,
    key: SegmentKey,
    held: &[u8],
    what: &str,
    replacement: Option<Vec<u8>>,
) -> Parts {
    let s3 = s3_at(&env("FBX_TEST_S3_ENDPOINT"));
    let bucket = parts.bucket.clone();
    let token = position_token(&format!("{:032x}", key.generation().get()), key.first());
    let (s3c, bucket_c) = (s3.clone(), bucket.clone());
    let v = Box::pin(broken_views(
        parts,
        clock,
        async move |_| match replacement {
            None => {
                s3c.delete_object()
                    .bucket(&bucket_c)
                    .key(key.to_string())
                    .send()
                    .await
                    .expect("delete");
            }
            Some(bytes) => {
                s3c.put_object()
                    .bucket(&bucket_c)
                    .key(key.to_string())
                    .body(bytes.into())
                    .send()
                    .await
                    .expect("overwrite");
            }
        },
    ))
    .await;
    let m = until_views(&v, "broken").await;
    assert_eq!(
        m["views"],
        json!({"state": "broken", "at": token, "segment": key.to_string()}),
        "{what}: {m}"
    );
    assert_eq!(
        (
            m["seal"]["last_seal"].clone(),
            m["seal"]["last_outcome"].clone(),
            m["seal"]["state"].as_str()
        ),
        (Value::Null, Value::Null, Some("unknown")),
        "{what}: {m}"
    );
    let (status, answer) = v.call(&v.a, "GET", "/v1/orders", Value::Null).await;
    assert_eq!(
        (
            status,
            answer["code"].as_str(),
            answer["state"].as_str(),
            answer["at"].clone(),
            answer["segment"].clone()
        ),
        (
            503,
            Some("records"),
            Some("broken"),
            json!(token),
            json!(key.to_string())
        ),
        "{what}: {answer}"
    );
    let stopped = stop_views(v).await;
    s3.put_object()
        .bucket(&bucket)
        .key(key.to_string())
        .body(held.to_vec().into())
        .send()
        .await
        .expect("put it back");
    let v = Box::pin(restarted_views(stopped, Some(Arc::clone(clock)))).await;
    until_views(&v, "ready").await;
    let (status, _) = v.call(&v.a, "GET", "/v1/orders", Value::Null).await;
    assert_eq!(
        status, 200,
        "{what}: a restart with the segment back serves again"
    );
    stop_views(v).await
}

async fn plant_a_fill(parts: &Parts, seq: u64, order: u64) -> (String, Vec<u8>) {
    let admin = connect(&parts.journal_admin).await;
    let row = admin
        .query_one(
            "SELECT line, hash FROM journal WHERE seq = $1",
            &[&i64::try_from(seq).expect("seq")],
        )
        .await
        .expect("the row");
    let line: String = row.get(0);
    let hash: Vec<u8> = row.get(1);
    let held = Record::parse_line(&line).expect("a record");
    let planted = Record {
        position: held.position,
        format: held.format,
        time: held.time,
        account: Some(A),
        prev: held.prev,
        body: Body::Fill {
            order,
            lots: fbx_core::Lots::new(1),
            price: Price::new(10_000_000),
            fee: 0,
        },
    };
    admin
        .execute(
            "UPDATE journal SET line = $1, hash = $2 WHERE seq = $3",
            &[
                &planted.to_line().expect("a line"),
                &planted.hash().expect("a hash").as_bytes().to_vec(),
                &i64::try_from(seq).expect("seq"),
            ],
        )
        .await
        .expect("plant a fill that follows no outcome");
    (line, hash)
}

async fn repair(parts: &Parts, seq: u64, (line, hash): (String, Vec<u8>)) {
    connect(&parts.journal_admin)
        .await
        .execute(
            "UPDATE journal SET line = $1, hash = $2 WHERE seq = $3",
            &[&line, &hash, &i64::try_from(seq).expect("seq")],
        )
        .await
        .expect("repair");
}

async fn every_route_is_broken_at(v: &Views, id: u64, at: &str) {
    let expected = (503, Some("records"), Some("broken"), json!(at), Value::Null);
    for target in [
        "/v1/orders".to_owned(),
        format!("/v1/orders/{id}"),
        "/v1/fills".to_owned(),
        format!("/v1/orders?after={}", position_token(&v.s.generation, 1)),
    ] {
        let (status, answer) = v.call(&v.a, "GET", &target, Value::Null).await;
        assert_eq!(
            (
                status,
                answer["code"].as_str(),
                answer["state"].as_str(),
                answer["at"].clone(),
                answer["segment"].clone()
            ),
            expected.clone(),
            "{target}: {answer}"
        );
    }
    let m = v.markets().await;
    assert_eq!(
        m["views"],
        json!({"state": "broken", "at": at, "segment": null}),
        "{m}"
    );
}

#[tokio::test]
async fn a_broken_journal_stops_every_view_with_one_answer() {
    let p = parts().await;
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let db = JournalDb::connect(&p.journal_url, "http", p.lease)
        .await
        .expect("the lease is free");
    let writer = Writer::start(
        db,
        p.store.clone(),
        G1,
        clock.now_utc(),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("start");
    let v = Box::pin(views_serving(
        p,
        writer,
        Duration::from_hours(1),
        Some(Arc::clone(&clock)),
        true,
    ))
    .await;
    let id = v.place_id(&v.a, 1, "buy", 9_900_000, 1).await;
    let next = v.place_id(&v.a, 2, "buy", 9_900_000, 1).await;
    let parts = stop_views(v).await;
    let spoiled = Arc::new(Mutex::new(None));
    let keep = Arc::clone(&spoiled);
    let v = Box::pin(broken_views(parts, &clock, async move |p: &Parts| {
        *keep.lock().expect("lock") = Some(plant_a_fill(p, next, id).await);
    }))
    .await;
    let at = position_token(&v.s.generation, next);
    until_views(&v, "broken").await;
    every_route_is_broken_at(&v, id, &at).await;
    let parts = stop_views(v).await;
    let held = spoiled.lock().expect("lock").take().expect("the held row");
    repair(&parts, next, held).await;
    let v = Box::pin(restarted_views(parts, Some(Arc::clone(&clock)))).await;
    until_views(&v, "ready").await;
    let read = v.order(&v.a, next).await;
    assert_eq!(
        read["status"], "open",
        "a restart on a repaired chain serves again: {read}"
    );
    let c = Arc::clone(&clock);
    v.fresh();
    let placing = tokio::time::timeout(
        Duration::from_secs(20),
        v.s.call(&v.a, "POST", "/v1/orders", order(3, "buy", 9_900_000, 1)),
    );
    let admin = connect(&v.s.parts.journal_admin).await;
    let watch_head = async {
        for _ in 0..400 {
            let accepted: i64 = admin
                .query_one("SELECT max(seq) FROM journal WHERE (line::jsonb ->> 'kind') = 'order_accepted'", &[])
                .await
                .expect("the accepted")
                .get(0);
            let accepted = u64::try_from(accepted).expect("seq");
            if accepted > next {
                return accepted;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the third order never reached the journal");
    };
    let (_, written) = tokio::join!(placing, async {
        watch_head.await;
        let tail: i64 = admin
            .query_one("SELECT max(seq) FROM journal", &[])
            .await
            .expect("the tail")
            .get(0);
        let written = u64::try_from(tail).expect("seq");
        plant_a_fill(&v.s.parts, written, id).await;
        c.advance(fbx_budget::ARCHIVE_EVERY);
        for _ in 0..40 {
            c.advance(Duration::from_millis(50));
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        written
    });
    until_views(&v, "broken").await;
    every_route_is_broken_at(&v, id, &position_token(&v.s.generation, written)).await;
}

async fn until_accepted_past(admin: &tokio_postgres::Client, after: u64, count: i64) -> u64 {
    for _ in 0..400 {
        let accepted: i64 = admin
            .query_one(
                "SELECT count(*) FROM journal WHERE seq > $1 AND (line::jsonb ->> 'kind') = 'order_accepted'",
                &[&i64::try_from(after).expect("seq")],
            )
            .await
            .expect("the accepted")
            .get(0);
        if accepted >= count {
            let tail: i64 = admin
                .query_one("SELECT max(seq) FROM journal", &[])
                .await
                .expect("the tail")
                .get(0);
            return u64::try_from(tail).expect("seq");
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the orders never reached the journal");
}

#[tokio::test]
async fn a_read_never_sees_a_page_that_breaks() {
    let v = Box::pin(views_server_manual(Duration::from_hours(1))).await;
    let clock = v.clock.clone().expect("a manual clock");
    let id = v.place_id(&v.a, 1, "buy", 9_900_000, 1).await;
    let admin = connect(&v.s.parts.journal_admin).await;
    let (read_held, release_read) = v.s.app.hold_next_read_for_test();
    let read = v.s.call(&v.a, "GET", "/v1/orders", Value::Null);
    let drive = async {
        read_held.await.expect("the read reaches its hold");
        let (follow_held, release_follow) = v.s.app.hold_next_follow_for_test();
        v.fresh();
        let placing = tokio::time::timeout(Duration::from_secs(20), async {
            tokio::join!(
                v.s.call(&v.a, "POST", "/v1/orders", order(2, "buy", 9_900_000, 1)),
                v.s.call(&v.a, "POST", "/v1/orders", order(3, "buy", 9_900_000, 1)),
            )
        });
        let planting = async {
            let tail = until_accepted_past(&admin, id, 2).await;
            plant_a_fill(&v.s.parts, tail, id).await;
            ticking(&clock, follow_held)
                .await
                .expect("the follow step holds the page it took");
            tail
        };
        let (_, tail) = tokio::join!(placing, planting);
        release_read.send(()).expect("release the read");
        (tail, release_follow)
    };
    let ((status, answer), (tail, release_follow)) =
        tokio::time::timeout(Duration::from_mins(1), async { tokio::join!(read, drive) })
            .await
            .expect("the race ends");
    let at = position_token(&v.s.generation, tail);
    assert_eq!(
        (
            status,
            answer["code"].as_str(),
            answer["state"].as_str(),
            answer["at"].clone()
        ),
        (503, Some("records"), Some("broken"), json!(at)),
        "a read racing a page that breaks never sees the page's earlier records: {answer}"
    );
    release_follow.send(()).expect("release the follow step");
    until_views(&v, "broken").await;
    every_route_is_broken_at(&v, id, &at).await;
}

/// Swaps the records at `first` and the next, chains every later row again, and writes each
/// segment holding them to the bucket from the journal, so only the record order is wrong.
async fn swap_and_reseal(parts: &Parts, first: u64) {
    rewrite_and_reseal(parts, first, |records| {
        let (one, two) = (records[0].clone(), records[1].clone());
        records[0].account = two.account;
        records[0].body = two.body;
        records[1].account = one.account;
        records[1].body = one.body;
    })
    .await;
}

/// Edits the records from `first` on, chains every later row again, and writes each segment
/// holding them to the bucket from the journal, so only the edit is wrong.
async fn rewrite_and_reseal(parts: &Parts, first: u64, edit: impl FnOnce(&mut [Record])) {
    let admin = connect(&parts.journal_admin).await;
    let from = i64::try_from(first).expect("seq");
    let rows = admin
        .query(
            "SELECT seq, line FROM journal WHERE seq >= $1 ORDER BY seq",
            &[&from],
        )
        .await
        .expect("the rows");
    let mut records: Vec<Record> = rows
        .iter()
        .map(|row| Record::parse_line(&row.get::<_, String>(1)).expect("a record"))
        .collect();
    edit(&mut records);
    let mut prev = records[0].prev;
    for record in &mut records {
        record.prev = prev;
        prev = record.hash().expect("a hash");
        admin
            .execute(
                "UPDATE journal SET line = $1, hash = $2 WHERE seq = $3",
                &[
                    &record.to_line().expect("a line"),
                    &prev.as_bytes().to_vec(),
                    &i64::try_from(record.position.seq()).expect("seq"),
                ],
            )
            .await
            .expect("chain the row again");
    }
    let s3 = s3_at(&env("FBX_TEST_S3_ENDPOINT"));
    let segments = admin
        .query(
            "SELECT first, last FROM segment WHERE last >= $1 ORDER BY first",
            &[&from],
        )
        .await
        .expect("the segments");
    for segment in segments {
        let held: Vec<Record> = admin
            .query(
                "SELECT line FROM journal WHERE seq >= $1 AND seq <= $2 ORDER BY seq",
                &[&segment.get::<_, i64>(0), &segment.get::<_, i64>(1)],
            )
            .await
            .expect("the segment's rows")
            .iter()
            .map(|row| Record::parse_line(&row.get::<_, String>(0)).expect("a record"))
            .collect();
        let cut = Segment::cut(&held).expect("a segment");
        s3.put_object()
            .bucket(&parts.bucket)
            .key(cut.key().to_string())
            .body(cut.bytes().to_vec().into())
            .send()
            .await
            .expect("the segment as the journal holds it");
    }
}

#[tokio::test]
async fn two_fills_out_of_order_break_the_views() {
    let interval = Duration::from_hours(1);
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let v = Box::pin(views_on(
        unlocked_parts().await,
        interval,
        Some(Arc::clone(&clock)),
    ))
    .await;
    let buy = v.place_id(&v.a, 1, "buy", 10_000_000, 1).await;
    v.place_id(&v.b, 1, "sell", 10_000_000, 1).await;
    v.to_next_seal(interval, true).await;
    until_filled(&v, &v.a, buy, 1).await;
    let first: i64 = connect(&v.s.parts.journal_admin)
        .await
        .query_one(
            "SELECT min(seq) FROM journal WHERE (line::jsonb ->> 'kind') = 'fill'",
            &[],
        )
        .await
        .expect("the first fill")
        .get(0);
    let first = u64::try_from(first).expect("seq");
    let start = v.s.app.rebuild_views_for_test();
    swap_and_reseal(&v.s.parts, first).await;
    start.send(()).expect("release the scan");
    let at = position_token(&v.s.generation, first + 1);
    until_views(&v, "broken").await;
    every_route_is_broken_at(&v, buy, &at).await;
}

#[tokio::test]
async fn a_quantity_that_does_not_fit_breaks_every_route() {
    let interval = Duration::from_hours(1);
    let clock = Arc::new(ManualClock::new(now_micros(), HEALTHY));
    let v = Box::pin(views_on(
        unlocked_parts().await,
        interval,
        Some(Arc::clone(&clock)),
    ))
    .await;
    let buy = v.place_id(&v.a, 1, "buy", 10_000_000, 1).await;
    v.place_id(&v.b, 1, "sell", 10_000_000, 1).await;
    v.to_next_seal(interval, true).await;
    until_filled(&v, &v.a, buy, 1).await;
    let first: i64 = connect(&v.s.parts.journal_admin)
        .await
        .query_one(
            "SELECT min(seq) FROM journal WHERE (line::jsonb ->> 'kind') = 'fill'",
            &[],
        )
        .await
        .expect("the first fill")
        .get(0);
    let first = u64::try_from(first).expect("seq");
    let start = v.s.app.rebuild_views_for_test();
    rewrite_and_reseal(&v.s.parts, first, |records| {
        if let Body::Fill { lots, .. } = &mut records[0].body {
            *lots = fbx_core::Lots::new(2);
        }
    })
    .await;
    start.send(()).expect("release the scan");
    let at = position_token(&v.s.generation, first);
    until_views(&v, "broken").await;
    every_route_is_broken_at(&v, buy, &at).await;
}

#[tokio::test]
async fn a_journal_short_of_the_acknowledged_head_breaks_the_views() {
    let v = Box::pin(views_server_manual(Duration::from_hours(1))).await;
    let id = v.place_id(&v.a, 1, "buy", 9_900_000, 1).await;
    v.place_id(&v.a, 2, "buy", 9_900_000, 1).await;
    let start = v.s.app.rebuild_views_for_test();
    let admin = connect(&v.s.parts.journal_admin).await;
    let last: i64 = admin
        .query_one("SELECT max(last) FROM segment", &[])
        .await
        .expect("the archived head")
        .get(0);
    admin
        .execute("DELETE FROM journal WHERE seq >= $1", &[&last])
        .await
        .expect("lose the journal's tail");
    start.send(()).expect("release the scan");
    let missing = u64::try_from(last).expect("seq");
    let at = position_token(&v.s.generation, missing);
    until_views(&v, "broken").await;
    every_route_is_broken_at(&v, id, &at).await;
}

async fn lose_the_journal_from(v: &Views, first: u64, with_segments: bool) {
    let start = v.s.app.rebuild_views_for_test();
    let admin = connect(&v.s.parts.journal_admin).await;
    let from = i64::try_from(first).expect("seq");
    if with_segments {
        admin
            .execute("DELETE FROM segment WHERE first >= $1", &[&from])
            .await
            .expect("lose the segment rows");
    }
    admin
        .execute("DELETE FROM journal WHERE seq >= $1", &[&from])
        .await
        .expect("lose the journal's tail");
    start.send(()).expect("release the scan");
}

#[tokio::test]
async fn a_short_journal_names_its_first_missing_position() {
    let r = Box::pin(recovered_views()).await;
    let recovery = r.recovery["seq"].as_u64().expect("the recovery");
    let g2 = r.recovery["gen"]
        .as_str()
        .expect("its generation")
        .to_owned();
    lose_the_journal_from(&r.v, recovery, false).await;
    until_views(&r.v, "broken").await;
    every_route_is_broken_at(&r.v, r.later[0], &position_token(&g2, recovery)).await;

    let v = Box::pin(views_server_manual(Duration::from_hours(1))).await;
    let id = v.place_id(&v.a, 1, "buy", 9_900_000, 1).await;
    lose_the_journal_from(&v, 1, false).await;
    until_views(&v, "broken").await;
    every_route_is_broken_at(&v, id, &position_token(&v.s.generation, 1)).await;

    let v = Box::pin(views_server_manual(Duration::from_hours(1))).await;
    let id = v.place_id(&v.a, 1, "buy", 9_900_000, 1).await;
    for c in 2..=3 {
        v.place_id(&v.a, c, "buy", 9_900_000, 1).await;
    }
    let admin = connect(&v.s.parts.journal_admin).await;
    let firsts: Vec<i64> = admin
        .query("SELECT first FROM segment ORDER BY first DESC LIMIT 2", &[])
        .await
        .expect("the last segments")
        .iter()
        .map(|row| row.get(0))
        .collect();
    let lost = u64::try_from(firsts[1]).expect("seq");
    let head: i64 = admin
        .query_one("SELECT max(last) FROM segment", &[])
        .await
        .expect("the archived head")
        .get(0);
    let acknowledged = position_token(&v.s.generation, u64::try_from(head).expect("seq"));
    lose_the_journal_from(&v, lost, true).await;
    let m = until_views(&v, "broken").await;
    let none_taken = Box::pin(views_server_manual(Duration::from_hours(1))).await;
    let id_none = none_taken
        .place_id(&none_taken.a, 1, "buy", 9_900_000, 1)
        .await;
    let (_, before) = none_taken
        .call(&none_taken.a, "GET", "/v1/orders", Value::Null)
        .await;
    let target = position_token(
        &none_taken.s.generation,
        before["watermark"]["seq"].as_u64().expect("a head"),
    );
    lose_the_journal_from(&none_taken, 1, true).await;
    let empty = until_views(&none_taken, "broken").await;
    assert_eq!(
        empty["views"],
        json!({"state": "broken", "at": null, "segment": null, "acknowledged": target}),
        "an empty journal no segment row names: {empty}"
    );
    let (status, answer) = none_taken
        .call(
            &none_taken.a,
            "GET",
            &format!("/v1/orders/{id_none}"),
            Value::Null,
        )
        .await;
    assert_eq!(
        (status, answer["at"].clone(), answer["acknowledged"].clone()),
        (503, Value::Null, json!(target)),
        "{answer}"
    );
    let last_taken = position_token(&v.s.generation, lost - 1);
    assert_eq!(
        m["views"],
        json!({"state": "broken", "at": last_taken, "segment": null, "acknowledged": acknowledged}),
        "no segment row names the first missing position: {m}"
    );
    let (status, answer) = v
        .call(&v.a, "GET", &format!("/v1/orders/{id}"), Value::Null)
        .await;
    assert_eq!(
        (
            status,
            answer["state"].as_str(),
            answer["at"].clone(),
            answer["acknowledged"].clone()
        ),
        (503, Some("broken"), json!(last_taken), json!(acknowledged)),
        "{answer}"
    );
}

#[tokio::test]
async fn a_forged_generation_is_not_an_orphan() {
    let r = Box::pin(recovered_views()).await;
    let (_, now) = r.v.call(&r.v.a, "GET", "/v1/orders", Value::Null).await;
    let head = now["watermark"]["seq"].as_u64().expect("a head");
    let g2 = r.v.s.generation.clone();
    let forged = "feedfacefeedfacefeedfacefeedface";
    let cases = [
        (
            "a forged generation past the recovery",
            position_token(forged, r.reused),
            (400, Some("range"), Some("generation")),
        ),
        (
            "a forged generation past the head",
            position_token(forged, head + 5),
            (400, Some("range"), Some("generation")),
        ),
        (
            "the head's generation past the head",
            position_token(&g2, head + 5),
            (400, Some("range"), Some("future")),
        ),
        (
            "the orphaned generation",
            position_token(&r.g1, r.orphaned[0]),
            (409, Some("off_chain"), Some("after")),
        ),
        (
            "the orphaned generation past the head",
            position_token(&r.g1, head + 5),
            (409, Some("off_chain"), Some("after")),
        ),
    ];
    for (what, token, expected) in cases {
        let (status, answer) =
            r.v.call(
                &r.v.a,
                "GET",
                &format!("/v1/orders?after={token}"),
                Value::Null,
            )
            .await;
        let named = if status == 409 {
            answer["orphaned"].as_str()
        } else {
            answer["problem"].as_str()
        };
        assert_eq!(
            (status, answer["code"].as_str(), named),
            expected,
            "{what}: {answer}"
        );
    }
}

#[tokio::test]
async fn a_clock_past_year_9999_is_a_clock_fault() {
    let v = Box::pin(views_server_manual(Duration::from_hours(1))).await;
    let clock = v.clock.clone().expect("a manual clock");
    let id = v.place_id(&v.a, 1, "buy", 9_900_000, 1).await;
    let before = v.order(&v.a, id).await;
    assert!(
        before["phase"]["seals_at"].is_string(),
        "a representable seal time first: {before}"
    );
    assert!(v.markets().await["seal"]["next_at"].is_string());
    clock.set_now(UtcMicros::new(253_402_300_800_000_000));
    let (status, time) = v.s.call_unsigned("GET", "/v1/time").await;
    assert_eq!(
        (status, time["code"].as_str()),
        (503, Some("clock")),
        "{time}"
    );
    let (status, m) = v.s.call_unsigned("GET", "/v1/markets").await;
    assert_eq!(status, 200, "{m}");
    assert_eq!(
        (
            m["seal"]["state"].as_str(),
            m["seal"]["reason"].as_str(),
            m["seal"]["next_at"].clone()
        ),
        (Some("paused"), Some("clock"), Value::Null),
        "{m}"
    );
    let (status, one) =
        v.s.call(&v.a, "GET", &format!("/v1/orders/{id}"), Value::Null)
            .await;
    assert_eq!(
        (status, one["phase"].clone()),
        (200, json!({"state": "unsealed", "seals_at": null})),
        "{one}"
    );
    let (status, list) = v.s.call(&v.a, "GET", "/v1/orders", Value::Null).await;
    assert_eq!(
        (status, list["orders"][0]["phase"].clone()),
        (200, json!({"state": "unsealed", "seals_at": null})),
        "{list}"
    );
}

#[tokio::test]
async fn market_seal_state_shows_faults_and_skips() {
    let v = views_server(Duration::from_hours(1)).await;
    let m = v.markets().await;
    let now = now_micros().get();
    let hour = 3_600_000_000_u64;
    let next = UtcMicros::new(now - now % hour + hour);
    assert_eq!(
        (
            m["seal"]["state"].as_str(),
            m["seal"]["next_at"].clone(),
            m["seal"]["last_seal"].clone(),
            m["views"].clone()
        ),
        (
            Some("scheduled"),
            json!(time_text(next)),
            Value::Null,
            json!({"state": "ready"})
        ),
        "{m}"
    );
    let interval = Duration::from_hours(1);
    let h = views_server_manual(interval).await;
    h.s.app.hold_outcomes_for_test(true).await.expect("hold");
    h.to_next_seal(interval, true).await;
    let mut held = Value::Null;
    for _ in 0..200 {
        held = h.markets().await;
        if held["seal"]["state"] == "awaiting_outcome" {
            break;
        }
        if let Some(c) = &h.clock {
            c.advance(Duration::from_millis(50));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let seal = kinds_since(&h.s, "seal", 0).await;
    let batch = json!({"gen": h.s.generation, "seq": seal.last().expect("a seal")["seq"]});
    assert_eq!(
        (
            held["seal"]["state"].as_str(),
            held["seal"]["batch"].clone(),
            held["seal"]["after_outcome_of"].clone(),
            held["seal"]["last_seal"]["batch"].clone()
        ),
        (
            Some("awaiting_outcome"),
            batch.clone(),
            batch.clone(),
            batch.clone()
        ),
        "{held}"
    );
    assert!(
        held["seal"]["last_seal"]["batch"]["seq"].as_u64() <= held["watermark"]["seq"].as_u64(),
        "nothing past the watermark: {held}"
    );
    h.s.app
        .hold_outcomes_for_test(false)
        .await
        .expect("stop holding");
    h.release().await;
    let f = views_server_manual(Duration::from_mins(1)).await;
    let clock = f.clock.clone().expect("a manual clock");
    clock.set_health(ClockHealth {
        synced: false,
        ..HEALTHY
    });
    for _ in 0..3 {
        f.to_next_seal(Duration::from_mins(1), true).await;
        ticking(&clock, tokio::time::sleep(Duration::from_millis(300))).await;
    }
    let mut faulted = Value::Null;
    for _ in 0..100 {
        faulted = f.markets().await;
        if faulted["seal"]["skipped"]
            .as_array()
            .is_some_and(|s| s.len() >= 2)
        {
            break;
        }
        ticking(&clock, tokio::time::sleep(Duration::from_millis(50))).await;
    }
    let skipped = faulted["seal"]["skipped"].as_array().expect("skipped");
    assert!(skipped.len() >= 2, "{faulted}");
    assert!(skipped.iter().all(|s| s["reason"] == "clock"), "{faulted}");
    assert!(
        skipped
            .windows(2)
            .all(|w| w[0]["position"]["seq"].as_u64() > w[1]["position"]["seq"].as_u64()),
        "newest first: {faulted}"
    );
    assert_eq!(
        (
            faulted["seal"]["state"].as_str(),
            faulted["seal"]["reason"].as_str()
        ),
        (Some("paused"), Some("clock")),
        "{faulted}"
    );
}

#[tokio::test]
async fn time_answers_the_clock_and_its_health() {
    let v = views_server_manual(Duration::from_hours(1)).await;
    let clock = v.clock.clone().expect("a manual clock");
    let (status, t) = v.s.call_unsigned("GET", "/v1/time").await;
    assert_eq!(
        (status, t["time"].clone(), t["clock"].clone()),
        (
            200,
            json!(time_text(clock.now_utc())),
            json!({"synced": true, "error_ns": HEALTHY.error_ns})
        ),
        "{t}"
    );
    clock.set_health(ClockHealth {
        synced: false,
        error_ns: 5_000_000,
        ..HEALTHY
    });
    let (status, t) = v.s.call_unsigned("GET", "/v1/time").await;
    assert_eq!(
        (status, t["clock"].clone()),
        (200, json!({"synced": false, "error_ns": 5_000_000})),
        "{t}"
    );
}

#[tokio::test]
async fn resends_do_what_the_table_says() {
    let v = views_server(Duration::from_hours(1)).await;
    let first = v.place(&v.a, order(7, "buy", 9_900_000, 1)).await;
    let again = v.place(&v.a, order(7, "buy", 9_900_000, 1)).await;
    assert_eq!(
        again["order"], first["order"],
        "a repeated place answers the first: {again}"
    );
    let placed = kinds_since(&v.s, "order_accepted", 0).await;
    assert_eq!(
        placed
            .iter()
            .filter(|l| l["body"]["client_id"] == 7)
            .count(),
        1,
        "and writes nothing"
    );
    let id = first["order"].as_u64().expect("an id");
    let (status, _) = v
        .call(&v.a, "DELETE", &format!("/v1/orders/{id}"), json!({}))
        .await;
    assert_eq!(status, 200);
    let (status, resent) = v
        .call(&v.a, "DELETE", &format!("/v1/orders/{id}"), json!({}))
        .await;
    assert_eq!(
        (status, resent["code"].as_str()),
        (409, Some("already_cancelled")),
        "{resent}"
    );
    let read = v.order(&v.a, id).await;
    assert_eq!(
        states(&read),
        vec![
            ("applied".to_owned(), None),
            ("refused".to_owned(), Some("already_cancelled".to_owned()))
        ],
        "{read}"
    );
    let interval = Duration::from_hours(1);
    for (sell, outcome) in [(0, "unfilled"), (1, "filled")] {
        let m = views_server_manual(interval).await;
        m.s.app.hold_outcomes_for_test(true).await.expect("hold");
        let buy = m.place_id(&m.a, 1, "buy", 10_000_000, 1).await;
        if sell > 0 {
            m.place_id(&m.b, 1, "sell", 10_000_000, sell).await;
        }
        m.to_next_seal(interval, true).await;
        m.sealed(&m.a, buy).await;
        let before = m.order(&m.a, buy).await["watermark"]["seq"]
            .as_u64()
            .expect("a head");
        cancel_queued(&m, &m.a, buy).await;
        cancel_queued(&m, &m.a, buy).await;
        let queued = kinds_since(&m.s, "request_queued", before).await;
        assert_eq!(
            queued.len(),
            2,
            "{outcome}: a resend while sealed queues a second request: {queued:?}"
        );
        m.s.app
            .hold_outcomes_for_test(false)
            .await
            .expect("stop holding");
        m.release().await;
        let done = m
            .until_order(&m.a, buy, "resolves both cancels", |o| {
                o["requests"]
                    .as_array()
                    .is_some_and(|r| r.iter().all(|r| r["state"] != "queued"))
            })
            .await;
        let expected = if sell > 0 {
            vec![
                ("refused".to_owned(), Some("already_filled".to_owned())),
                ("refused".to_owned(), Some("already_filled".to_owned())),
            ]
        } else {
            vec![
                ("applied".to_owned(), None),
                ("refused".to_owned(), Some("already_cancelled".to_owned())),
            ]
        };
        assert_eq!(states(&done), expected, "{outcome}: {done}");
    }
}
