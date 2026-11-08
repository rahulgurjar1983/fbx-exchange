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
use fbx_api::http::{App, AppConfig, TrustedHop};
use fbx_api::keys::{Keys, MasterKey, Scope};
use fbx_api::signing::{hex, sign};
use fbx_api::{Clock, ClockHealth, FixedFeed, ManualClock, Quote, ServiceConfig, SystemClock};
use fbx_core::{AccountId, Price};
use fbx_io::{JournalDb, SegmentStore, install};
use fbx_journal::{Chain, Checkpoint, Generation, Record, UtcMicros};
use fbx_server::Writer;
use rand::RngExt;
use serde_json::{Value, json};
use tokio_postgres::{Client, NoTls};

const TEST_CLOCK_ERROR_NS: u64 = 1_000;
const G1: Generation = Generation::new(0x6f1c_3e2a_9b8d_4f7e_0a1b_2c3d_4e5f_6071);
const A: AccountId = AccountId::new(1);
const B: AccountId = AccountId::new(2);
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

async fn database(tag: u64, what: &str) -> (String, String) {
    let base = env("FBX_TEST_DATABASE_URL");
    let root = connect(&base).await;
    let name = format!("fbx_{what}_{tag:016x}");
    root.batch_execute(&format!("CREATE DATABASE {name}"))
        .await
        .expect("a test database");
    let (prefix, _) = base.rsplit_once('/').expect("a URL with a database");
    (format!("{prefix}/{name}"), name)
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
    lease: Duration,
    journal_admin: String,
    journal_url: String,
    api_journal_url: String,
    role: String,
    identity_admin: String,
    store: SegmentStore,
    cut: Cut,
}

async fn parts() -> Parts {
    let tag: u64 = rand::rng().random();
    let (journal_admin, _) = database(tag, "journal").await;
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
    let (identity_admin, _) = database(tag, "identity").await;
    let mut identity = connect(&identity_admin).await;
    Keys::install(&mut identity)
        .await
        .expect("the identity schema");
    Parts {
        lease: LEASE,
        journal_admin,
        api_journal_url: journal_url.clone(),
        journal_url,
        role,
        identity_admin,
        store,
        cut,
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
            let mut b = hyper::Request::builder()
                .method(method)
                .uri(format!("http://{addr}{target}"));
            for (k, v) in headers {
                b = b.header(*k, v);
            }
            let req = b.body(Full::new(Bytes::from(body))).expect("a request");
            let res = self.0.request(req).await.expect("an answer");
            let status = res.status().as_u16();
            let body = res
                .into_body()
                .collect()
                .await
                .expect("a body")
                .to_bytes()
                .to_vec();
            (status, body)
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
        peer_requests_per_second: 100,
        trusted_hop: TrustedHop::Loopback,
        faucet: true,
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
    let start = now_micros();
    let writer = Writer::start(db, p.store.clone(), G1, start, TEST_CLOCK_ERROR_NS)
        .await
        .expect("start");
    let generation = format!("{:032x}", writer.head().generation().get());
    let keys = Keys::new(
        connect(&p.identity_admin).await,
        MasterKey::from_bytes([9; 32]),
    );
    let feed = FixedFeed::new(Some(Quote {
        mid: Price::new(10_000_000),
        time: start,
    }));
    let app = App::start(
        writer,
        clock,
        Arc::new(feed),
        ServiceConfig {
            seal_interval: Duration::from_hours(1),
        },
        Keys::new(
            connect(&p.identity_admin).await,
            MasterKey::from_bytes([9; 32]),
        ),
        connect(&p.api_journal_url).await,
        config,
    );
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
    first
        .handle(fbx_server::Request::Faucet(A, 0), now_micros(), None)
        .await
        .expect("faucet");
    while first.acknowledged().map(|c| c.position) != Some(first.head()) {
        first.archive().await.expect("archive");
    }
    let records: Vec<Record> = first.records().await.expect("records");
    let last = records.last().expect("a record");
    let parent = Checkpoint::new(last.position, last.hash().expect("a hash"));
    let in_g1 = records.iter().filter(|r| r.account == Some(A)).count();
    drop(first);
    tokio::time::sleep(LEASE + Duration::from_millis(500)).await;
    let mut db = JournalDb::connect(&p.journal_url, "recovery", LEASE)
        .await
        .expect("the lease is free");
    let g2 = Generation::new(0x7a2c_4f3b_0c9e_5a8f_1b2c_3d4e_5f60_7182);
    let (_, recovery) =
        Chain::recover(g2, parent, Vec::new(), now_micros()).expect("a recovery record");
    let recovery_seq = recovery.position.seq();
    db.append(&[recovery]).await.expect("append");
    drop(db);
    tokio::time::sleep(LEASE + Duration::from_millis(500)).await;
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

#[tokio::test]
async fn history_pages_across_a_region_loss_recovery_and_an_orphaned_position_names_the_recovery_point()
 {
    let Recovered {
        s,
        a,
        in_g1,
        recovery_seq,
    } = recovered().await;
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
    let s = server().await;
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
        },
        Keys::new(
            connect(&p.identity_admin).await,
            MasterKey::from_bytes([9; 32]),
        ),
        connect(&p.journal_url).await,
        config(),
    );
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
    let s = serve_on(p, Arc::new(SystemClock::with_health(HEALTHY))).await;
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
async fn an_api_journal_that_stops_answering_is_unavailable_within_the_bound() {
    let mut p = parts().await;
    let pg = Cut::new(host_port(&p.journal_url)).await;
    p.api_journal_url = through(&p.journal_url, pg.addr);
    let s = serve_on(p, Arc::new(SystemClock::with_health(HEALTHY))).await;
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
