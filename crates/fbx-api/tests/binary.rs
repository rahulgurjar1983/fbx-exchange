#![doc = "The `fbx-exchange` binary run as deployed: it reads its settings from the environment and fails without them, serves the API, reads chrony for its clock, takes Coinbase's ticker over verified TLS as the reference, and seals on its schedule (spec 1 part 2, \"The server loop\")."]

use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use aws_sdk_s3::Client as S3;
use aws_sdk_s3::config::{BehaviorVersion, Credentials, Region};
use aws_sdk_s3::types::{
    DefaultRetention, ObjectLockConfiguration, ObjectLockEnabled, ObjectLockRetentionMode,
    ObjectLockRule,
};
use axum::Router;
use axum::routing::get;
use axum_server::tls_rustls::RustlsConfig;
use fbx_api::parse_ticker;
use fbx_io::install;
use fbx_journal::{Body, Record};
use rand::RngExt;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio_postgres::{Client, NoTls};

const SYNCED: &str = "A9FEA97B,169.254.169.123,4,1793842916.137732219,0.000000412,0.000000150,0.000000900,-8.124,0.001,0.010,0.000022000,0.000106000,16.0,Normal";
const UNSYNCED: &str = "00000000,,0,0.000000000,0.000000000,0.000000000,0.000000000,0.000,0.000,0.000,1.000000000,1.000000000,0.0,Not synchronised";
const GENERATION: &str = "6f1c3e2a9b8d4f7e0a1b2c3d4e5f6071";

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

async fn database(tag: u64, what: &str) -> String {
    let base = env("FBX_TEST_DATABASE_URL");
    let root = connect(&base).await;
    let name = format!("fbx_{what}_{tag:016x}");
    root.batch_execute(&format!("CREATE DATABASE {name}"))
        .await
        .expect("a test database");
    let (prefix, _) = base.rsplit_once('/').expect("a URL with a database");
    format!("{prefix}/{name}")
}

fn with_role(url: &str, role: &str, password: &str) -> String {
    let (scheme, rest) = url.split_once("://").expect("a URL");
    let (_, host) = rest.split_once('@').expect("credentials");
    format!("{scheme}://{role}:{password}@{host}")
}

async fn bucket(tag: u64) -> String {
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
    let name = format!("fbx-bin-{tag:016x}");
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
    name
}

fn ticker_now() -> String {
    let time = OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .expect("an RFC 3339 time");
    format!("{{\"ask\":\"80665.16\",\"bid\":\"80617.64\",\"time\":\"{time}\"}}")
}

async fn feed() -> (String, String) {
    let ca =
        rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).expect("a certificate");
    let cert = ca.cert.pem();
    let config = RustlsConfig::from_pem(
        cert.clone().into_bytes(),
        ca.signing_key.serialize_pem().into_bytes(),
    )
    .await
    .expect("a TLS config");
    let app = Router::new().route("/products/BTC-USDT/ticker", get(|| async { ticker_now() }));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    listener
        .set_nonblocking(true)
        .expect("tokio takes a non-blocking listener");
    let port = listener.local_addr().expect("an address").port();
    let server = axum_server::from_tcp_rustls(listener, config).expect("a server");
    tokio::spawn(async move { server.serve(app.into_make_service()).await });
    (
        format!("https://localhost:{port}/products/BTC-USDT/ticker"),
        cert,
    )
}

fn write(dir: &Path, name: &str, contents: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, contents).expect("a file");
    path
}

fn chronyc(dir: &Path, line: &str) -> PathBuf {
    let path = write(dir, "chronyc", &format!("#!/bin/sh\necho '{line}'\n"));
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("executable");
    path
}

fn free_port() -> SocketAddr {
    std::net::TcpListener::bind("127.0.0.1:0")
        .expect("a port")
        .local_addr()
        .expect("an address")
}

struct Exchange {
    child: Child,
    addr: SocketAddr,
    journal_url: String,
    _dir: tempfile::TempDir,
}

async fn exchange(tracking: &str) -> Exchange {
    let tag: u64 = rand::rng().random();
    let journal_admin = database(tag, "journal").await;
    let mut admin = connect(&journal_admin).await;
    let role = format!("fbx_writer_{tag:016x}");
    let password = format!("pw{tag:016x}");
    install(&mut admin, &role, &password)
        .await
        .expect("install");
    let journal_url = with_role(&journal_admin, &role, &password);
    let keys_url = database(tag, "identity").await;
    let bucket = bucket(tag).await;
    let (feed_url, ca) = feed().await;
    let dir = tempfile::tempdir().expect("a directory");
    let master = write(dir.path(), "master.key", &"ab".repeat(32));
    let ca = write(dir.path(), "feed-ca.pem", &ca);
    let chronyc = chronyc(dir.path(), tracking);
    let addr = free_port();
    let child = Command::new(env!("CARGO_BIN_EXE_fbx-exchange"))
        .env_clear()
        .env("FBX_JOURNAL_URL", &journal_url)
        .env("FBX_KEYS_URL", &keys_url)
        .env("FBX_MASTER_KEY_FILE", &master)
        .env("FBX_BUCKET", &bucket)
        .env("FBX_GENERATION", GENERATION)
        .env("FBX_LISTEN", addr.to_string())
        .env("FBX_SEAL_INTERVAL_MS", "1000")
        .env("FBX_FEED_URL", &feed_url)
        .env("FBX_FEED_CA", &ca)
        .env("FBX_CHRONYC", &chronyc)
        .env("FBX_S3_PATH_STYLE", "1")
        .env("AWS_ENDPOINT_URL", env("FBX_TEST_S3_ENDPOINT"))
        .env("AWS_ACCESS_KEY_ID", env("FBX_TEST_S3_ACCESS_KEY"))
        .env("AWS_SECRET_ACCESS_KEY", env("FBX_TEST_S3_SECRET_KEY"))
        .env("AWS_REGION", "us-east-1")
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .expect("the binary starts");
    Exchange {
        child,
        addr,
        journal_url,
        _dir: dir,
    }
}

async fn get_markets(addr: SocketAddr) -> Option<u16> {
    let mut stream = tokio::net::TcpStream::connect(addr).await.ok()?;
    stream
        .write_all(b"GET /v1/markets HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .ok()?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.ok()?;
    let text = String::from_utf8_lossy(&answer);
    text.split_whitespace().nth(1)?.parse().ok()
}

impl Exchange {
    async fn serving(&mut self) {
        for _ in 0..300 {
            if let Some(status) = get_markets(self.addr).await {
                assert_eq!(status, 200, "the markets route answers");
                return;
            }
            if let Ok(Some(exit)) = self.child.try_wait() {
                panic!("the binary exited: {exit}");
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the binary never served");
    }

    async fn records(&self) -> Vec<Record> {
        connect(&self.journal_url)
            .await
            .query("SELECT line FROM journal ORDER BY seq", &[])
            .await
            .expect("the journal")
            .iter()
            .map(|row| Record::parse_line(row.get(0)).expect("a record"))
            .collect()
    }
}

#[tokio::test]
async fn the_binary_seals_on_its_clock_with_coinbase_as_the_reference() {
    let mut x = exchange(SYNCED).await;
    x.serving().await;
    tokio::time::sleep(Duration::from_secs(4)).await;
    let records = x.records().await;
    let mid = parse_ticker(ticker_now().as_bytes())
        .expect("the served ticker parses")
        .mid;
    let references: Vec<_> = records
        .iter()
        .filter_map(|r| match &r.body {
            Body::Seal { reference, .. } => Some(*reference),
            _ => None,
        })
        .collect();
    assert!(
        references.len() >= 2,
        "a seal each second: {} seals",
        references.len()
    );
    assert!(references.iter().all(|r| *r == Some(mid)), "{references:?}");
    assert!(
        !records
            .iter()
            .any(|r| matches!(r.body, Body::SealSkipped { .. })),
        "nothing skipped on a synced clock"
    );
}

#[tokio::test]
async fn the_binary_skips_seals_while_chrony_is_not_synchronised() {
    let mut x = exchange(UNSYNCED).await;
    x.serving().await;
    tokio::time::sleep(Duration::from_secs(4)).await;
    let records = x.records().await;
    assert!(
        !records.iter().any(|r| matches!(r.body, Body::Seal { .. })),
        "no seal on an untrusted clock"
    );
    assert!(
        records.iter().any(|r| matches!(
            r.body,
            Body::ClockSample {
                error_ns: 1_500_000_000,
                ..
            }
        )),
        "chrony's own error bound is journaled"
    );
}

#[tokio::test]
async fn the_binary_fails_without_its_settings() {
    let output = Command::new(env!("CARGO_BIN_EXE_fbx-exchange"))
        .env_clear()
        .output()
        .await
        .expect("the binary runs");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("FBX_JOURNAL_URL"), "{stderr}");
}
