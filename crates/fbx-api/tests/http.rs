#![doc = "The HTTP API with signed keys (spec 1 part 2, \"Signing a request\", \"Endpoints\", \"Limits\")."]

use std::net::SocketAddr;
use std::time::Duration;

use aws_sdk_s3::Client as S3;
use aws_sdk_s3::config::{BehaviorVersion, Credentials, Region};
use aws_sdk_s3::types::{
    DefaultRetention, ObjectLockConfiguration, ObjectLockEnabled, ObjectLockRetentionMode,
    ObjectLockRule,
};
use fbx_api::http::{App, AppConfig};
use fbx_api::keys::{Keys, MasterKey, Scope};
use fbx_api::signing::{hex, sign};
use fbx_api::{ClockHealth, FixedFeed, Quote, ServiceConfig, SystemClock};
use fbx_core::{AccountId, Price};
use fbx_io::{JournalDb, SegmentStore, install};
use fbx_journal::{Generation, UtcMicros};
use fbx_server::Writer;
use rand::RngExt;
use serde_json::{Value, json};
use tokio_postgres::{Client, NoTls};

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

async fn bucket(tag: u64) -> SegmentStore {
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
    let name = format!("fbx-http-{tag:016x}");
    s3.create_bucket()
        .bucket(&name)
        .object_lock_enabled_for_bucket(true)
        .send()
        .await
        .expect("a bucket");
    s3.put_object_lock_configuration()
        .bucket(&name)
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
    SegmentStore::new(s3, &name)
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
    let tag: u64 = rand::rng().random();
    let (journal_admin, _) = database(tag, "journal").await;
    let mut admin = connect(&journal_admin).await;
    let role = format!("fbx_writer_{tag:016x}");
    let password = format!("pw{tag:016x}");
    install(&mut admin, &role, &password)
        .await
        .expect("install");
    let journal_url = with_role(&journal_admin, &role, &password);
    let store = bucket(tag).await;
    let db = JournalDb::connect(&journal_url, "http", LEASE)
        .await
        .expect("the lease is free");
    let start = UtcMicros::new(
        u64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("after 1970")
                .as_micros(),
        )
        .expect("in range"),
    );
    let writer = Writer::start(db, store, G1, start).await.expect("start");
    let (identity_admin, _) = database(tag, "identity").await;
    let mut identity = connect(&identity_admin).await;
    Keys::install(&mut identity)
        .await
        .expect("the identity schema");
    let keys = Keys::new(identity, MasterKey::from_bytes([9; 32]));
    let clock = SystemClock::with_health(HEALTHY);
    let feed = FixedFeed::new(Some(Quote {
        mid: Price::new(10_000_000),
        time: start,
    }));
    let app = App::start(
        writer,
        clock,
        std::sync::Arc::new(feed),
        ServiceConfig {
            seal_interval: Duration::from_hours(1),
        },
        Keys::new(
            connect(&identity_admin).await,
            MasterKey::from_bytes([9; 32]),
        ),
        connect(&journal_url).await,
        AppConfig {
            requests_per_second: 20,
        },
    );
    let generation = format!("{:032x}", G1.get());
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
        let headers = [
            ("fbx-key", hex(&key.id)),
            ("fbx-generation", self.generation.clone()),
            ("fbx-timestamp", ts.to_string()),
            ("fbx-nonce", nonce.to_string()),
            ("fbx-signature", sig),
            ("content-type", "application/json".to_owned()),
        ];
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
        assert_ne!(e["kind"], "identity_change");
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
    let s = server().await;
    let a1 = trader(&s, A).await;
    let a2 = s.key(A, Scope::Read, &[]).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let started = std::time::Instant::now();
    let (mut ok, mut refused) = (0_u32, 0_u32);
    for i in 0..60 {
        let key = if i % 2 == 0 { &a1 } else { &a2 };
        let (status, v) = s.call(key, "GET", "/v1/balance", Value::Null).await;
        match status {
            200 => ok += 1,
            429 => {
                assert_eq!(v["code"], "rate");
                refused += 1;
            }
            other => panic!("{other}: {v}"),
        }
    }
    let secs = started.elapsed().as_secs_f64();
    assert!(refused > 0, "60 requests in {secs:.2} s");
    assert!(
        f64::from(ok) <= 20.0 + 20.0 * secs + 1.0,
        "{ok} accepted in {secs:.2} s over two keys of one account"
    );
}
