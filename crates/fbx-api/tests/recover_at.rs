#![doc = "The test fixture `fbx-recover-at` run as fbx-custody's tests run it (spec 1y section 3): a primary-region recovery at a cut the test picks, on the real journal database and bucket, checked against what the bucket really holds and never below the verified position the exchange's own `verified_run` would answer, after which the real `fbx-exchange` starts again on the recovered journal. It refuses a mainnet journal, a live writer, a used generation and a cut it cannot stand behind, and says on every run that it is a test fixture, not a recovery procedure."]

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use aws_sdk_s3::Client as S3;
use aws_sdk_s3::config::{BehaviorVersion, Credentials, Region};
use aws_sdk_s3::types::{
    DefaultRetention, ObjectLockConfiguration, ObjectLockEnabled, ObjectLockRetentionMode,
    ObjectLockRule,
};
use fbx_io::{ArchiveReader, Archiver, JournalDb, SegmentStore, install};
use fbx_journal::{
    Body, Chain, Checkpoint, Generation, Position, Record, RecordHash, Segment, SegmentKey,
    UtcMicros,
};
use fbx_server::Writer;
use fbx_test_db::Dropped;
use rand::RngExt;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStderr, ChildStdin, Command};
use tokio_postgres::{Client, NoTls};

const SYNCED: &str = "A9FEA97B,169.254.169.123,4,1793842916.137732219,0.000000412,0.000000150,0.000000900,-8.124,0.001,0.010,0.000022000,0.000106000,16.0,Normal";
const FORMAT_2_LINES: &str = include_str!("../../fbx-journal/tests/record_lines_format2.json");
const MAINNET_LINES: &str = include_str!("../../fbx-journal/tests/record_lines_mainnet.json");
const RAIL: &str = "BTC/bitcoin-regtest";
const FIXTURE_LINE: &str = "fbx-recover-at: test fixture, not a recovery procedure";
const LEASE: Duration = fbx_budget::DEFAULT_LEASE;
const LEASE_GONE: Duration = fbx_budget::MIN_LEASE.saturating_add(Duration::from_millis(500));
const BACKUP_BUCKET: &str = "backup";
const HOLD_LOCK: i64 = 1_729;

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

fn through(url: &str, proxy: SocketAddr) -> String {
    let (head, rest) = url.split_once('@').expect("credentials");
    let (_, path) = rest.split_once('/').expect("a database");
    format!("{head}@{proxy}/{path}")
}

fn s3() -> S3 {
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

async fn bucket(tag: u64) -> String {
    let s3 = s3();
    let name = format!("fbx-rec-{tag:016x}");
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

fn now() -> UtcMicros {
    let micros = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("after 1970")
        .as_micros();
    UtcMicros::new(u64::try_from(micros).expect("a time in range"))
}

fn verified_at() -> String {
    let at = time::OffsetDateTime::now_utc() - Duration::from_secs(1);
    at.format(time::macros::format_description!(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:6]Z"
    ))
    .expect("a time")
}

fn hex_generation(generation: Generation) -> String {
    format!("{:032x}", generation.get())
}

fn fresh_generation() -> Generation {
    Generation::new(rand::rng().random())
}

fn house(n: u32) -> String {
    format!("bcrt1qhouseaddressnumber{n:08}")
}

fn write(dir: &Path, name: &str, contents: &str) -> PathBuf {
    let path = dir.join(name);
    let next = dir.join(format!(".{name}.next"));
    std::fs::write(&next, contents).expect("a file");
    std::fs::rename(&next, &path).expect("the file replaced whole");
    path
}

fn owner_file(dir: &Path, name: &str, contents: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = write(dir, name, contents);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .expect("an owner-only file");
    path
}

fn chronyc(dir: &Path) -> PathBuf {
    write(dir, "tracking", &format!("{SYNCED}\n"));
    write(dir, "mode", "answer\n");
    write(dir, "exit", "0\n");
    let program = dir.join("chronyc");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/chronyc");
    std::os::unix::fs::symlink(fixture, &program).expect("a link to the fixture");
    program
}

async fn feed() -> (String, String) {
    use axum::Router;
    use axum::routing::get;
    use axum_server::tls_rustls::RustlsConfig;
    let ca =
        rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).expect("a certificate");
    let cert = ca.cert.pem();
    let config = RustlsConfig::from_pem(
        cert.clone().into_bytes(),
        ca.signing_key.serialize_pem().into_bytes(),
    )
    .await
    .expect("a TLS config");
    let app = Router::new().route(
        "/products/BTC-USDT/book",
        get(|| async {
            let time = time::OffsetDateTime::now_utc()
                .format(&time::format_description::well_known::Rfc3339)
                .expect("an RFC 3339 time");
            format!(
                "{{\"bids\":[[\"80617.64\",\"1\",1]],\"asks\":[[\"80665.16\",\"1\",1]],\"auction_mode\":false,\"time\":\"{time}\"}}"
            )
        }),
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    listener
        .set_nonblocking(true)
        .expect("tokio takes a non-blocking listener");
    let port = listener.local_addr().expect("an address").port();
    let server = axum_server::from_tcp_rustls(listener, config).expect("a server");
    tokio::spawn(async move { server.serve(app.into_make_service()).await });
    (
        format!("https://localhost:{port}/products/BTC-USDT/book?level=1"),
        cert,
    )
}

fn authority() -> (rcgen::Issuer<'static, rcgen::KeyPair>, String) {
    let key = rcgen::KeyPair::generate().expect("a ca key");
    let mut params = rcgen::CertificateParams::new(Vec::new()).expect("ca params");
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    params.key_usages.push(rcgen::KeyUsagePurpose::KeyCertSign);
    let cert = params.self_signed(&key).expect("a ca");
    let pem = cert.pem();
    (rcgen::Issuer::new(params, key), pem)
}

fn client_leaf(issuer: &rcgen::Issuer<'_, rcgen::KeyPair>) -> (rcgen::Certificate, rcgen::KeyPair) {
    let key = rcgen::KeyPair::generate().expect("a leaf key");
    let mut params =
        rcgen::CertificateParams::new(vec!["localhost".to_owned()]).expect("leaf params");
    params
        .extended_key_usages
        .push(rcgen::ExtendedKeyUsagePurpose::ClientAuth);
    (params.signed_by(&key, issuer).expect("a leaf"), key)
}

fn mutual_tls_client(server_pem: &str, cert_pem: &str, key_pem: &str) -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .add_root_certificate(
            reqwest::Certificate::from_pem(server_pem.as_bytes()).expect("a root"),
        )
        .identity(
            reqwest::Identity::from_pem(format!("{cert_pem}{key_pem}").as_bytes())
                .expect("an identity"),
        )
        .build()
        .expect("a client")
}

/// Where the verified run's position comes from, for the exchange and the fixture alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Primary,
    Verifier,
}

impl Mode {
    const fn setting(self) -> &'static str {
        match self {
            Self::Primary => "primary",
            Self::Verifier => "verifier",
        }
    }
}

/// The three internal listeners' credentials, made once for a journal.
struct Internal {
    settings: Vec<(String, String)>,
    verifier: reqwest::Client,
    custody: reqwest::Client,
    operator: reqwest::Client,
}

fn internal(dir: &Path) -> Internal {
    use rcgen::PublicKeyData;
    use sha2::{Digest, Sha256};
    let (verifier_issuer, verifier_ca) = authority();
    let (custody_issuer, custody_ca) = authority();
    let (operator_issuer, operator_ca) = authority();
    let (verifier_cert, verifier_key) = client_leaf(&verifier_issuer);
    let (custody_cert, custody_key) = client_leaf(&custody_issuer);
    let (operator_cert, operator_key) = client_leaf(&operator_issuer);
    let server =
        rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).expect("a server cert");
    let pin = |key: &rcgen::KeyPair| hex::encode(Sha256::digest(key.subject_public_key_info()));
    let path = |p: PathBuf| p.display().to_string();
    let settings = vec![
        (
            "FBX_VERIFIER_CA".to_owned(),
            path(owner_file(dir, "verifier-ca.pem", &verifier_ca)),
        ),
        ("FBX_VERIFIER_LEAF_KEYS".to_owned(), pin(&verifier_key)),
        ("FBX_CUSTODY_LISTEN".to_owned(), "127.0.0.1:0".to_owned()),
        (
            "FBX_CUSTODY_CA".to_owned(),
            path(owner_file(dir, "custody-ca.pem", &custody_ca)),
        ),
        ("FBX_CUSTODY_LEAF_KEYS".to_owned(), pin(&custody_key)),
        ("FBX_OPERATOR_LISTEN".to_owned(), "127.0.0.1:0".to_owned()),
        (
            "FBX_OPERATOR_CA".to_owned(),
            path(owner_file(dir, "operator-ca.pem", &operator_ca)),
        ),
        ("FBX_OPERATOR_LEAF_KEYS".to_owned(), pin(&operator_key)),
        (
            "FBX_INTERNAL_CERT".to_owned(),
            path(owner_file(dir, "internal.pem", &server.cert.pem())),
        ),
        (
            "FBX_INTERNAL_KEY".to_owned(),
            path(owner_file(
                dir,
                "internal-key.pem",
                &server.signing_key.serialize_pem(),
            )),
        ),
    ];
    let server_pem = server.cert.pem();
    let client = |cert: &rcgen::Certificate, key: &rcgen::KeyPair| {
        mutual_tls_client(&server_pem, &cert.pem(), &key.serialize_pem())
    };
    Internal {
        verifier: client(&verifier_cert, &verifier_key),
        custody: client(&custody_cert, &custody_key),
        operator: client(&operator_cert, &operator_key),
        settings,
    }
}

/// One test journal: its database, writer role, key store, bucket and listener credentials.
struct Journal {
    admin: String,
    url: String,
    bucket: String,
    keys_url: String,
    dir: tempfile::TempDir,
    internal: Internal,
    _databases: [Dropped; 2],
}

/// A row of the `segment` table, and whether its object is in the bucket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Defined {
    key: SegmentKey,
    last: u64,
    stored: bool,
}

/// What a refusal must leave as it was: the journal's rows, the segment rows and the bucket's
/// objects with their bytes.
#[derive(Debug, PartialEq, Eq)]
struct Contents {
    journal: Vec<(i64, Vec<u8>, Vec<u8>)>,
    segments: Vec<(i64, i64, Vec<u8>, Vec<u8>)>,
    objects: BTreeMap<String, Vec<u8>>,
}

async fn journal_with(lines: Option<(&str, usize, usize)>) -> Journal {
    let tag: u64 = rand::rng().random();
    let (admin, journal_db) = database(tag, "recover_journal").await;
    let mut owner = connect(&admin).await;
    let role = format!("fbx_writer_{tag:016x}");
    let password = format!("pw{tag:016x}");
    install(&mut owner, &role, &password)
        .await
        .expect("install");
    let url = with_role(&admin, &role, &password);
    if let Some((fixture, index, count)) = lines {
        let doc: serde_json::Value = serde_json::from_str(fixture).expect("the fixture");
        let records: Vec<Record> = doc["journals"][index]["lines"]
            .as_array()
            .expect("lines")
            .iter()
            .take(count)
            .map(|line| {
                Record::parse_line(line["line"].as_str().expect("a line")).expect("a record")
            })
            .collect();
        assert_eq!(records.len(), count, "the fixture holds the lines");
        let mut db = JournalDb::connect(&url, "the test's launch", LEASE)
            .await
            .expect("the lease is free");
        db.append(&records).await.expect("the fixture journal");
        db.release().await.expect("the launch lease is given back");
    }
    let (keys_url, keys_db) = database(tag, "recover_identity").await;
    let dir = tempfile::tempdir().expect("a directory");
    let internal = internal(dir.path());
    Journal {
        admin,
        url,
        bucket: bucket(tag).await,
        keys_url,
        dir,
        internal,
        _databases: [journal_db, keys_db],
    }
}

/// A test journal launched at record format 2 with a `BTC/bitcoin-regtest` rail, as fbx-custody's
/// tests run on.
async fn journal() -> Journal {
    journal_with(Some((FORMAT_2_LINES, 1, 2))).await
}

impl Journal {
    fn store(&self) -> SegmentStore {
        SegmentStore::new(s3(), &self.bucket)
    }

    async fn writer(&self) -> Writer {
        self.writer_on(self.store()).await
    }

    async fn writer_on(&self, store: SegmentStore) -> Writer {
        let db = JournalDb::connect(&self.url, "the test's writer", LEASE)
            .await
            .expect("the lease is free");
        Writer::start(db, store, fresh_generation(), now(), 900)
            .await
            .expect("the writer starts")
    }

    async fn owner(&self) -> Client {
        connect(&self.admin).await
    }

    async fn record(&self, seq: u64) -> Record {
        let seq = i64::try_from(seq).expect("a sequence");
        let line: String = self
            .owner()
            .await
            .query_one("SELECT line FROM journal WHERE seq = $1", &[&seq])
            .await
            .expect("the record")
            .get(0);
        Record::parse_line(&line).expect("a record")
    }

    async fn records(&self) -> Vec<Record> {
        self.owner()
            .await
            .query("SELECT line FROM journal ORDER BY seq", &[])
            .await
            .expect("the journal")
            .iter()
            .map(|row| Record::parse_line(row.get(0)).expect("a record"))
            .collect()
    }

    async fn tail(&self) -> Record {
        self.records().await.pop().expect("a record")
    }

    async fn epoch(&self) -> i64 {
        self.owner()
            .await
            .query_one("SELECT epoch FROM lease WHERE id = 1", &[])
            .await
            .expect("the lease row")
            .get(0)
    }

    async fn lease_free(&self) -> bool {
        self.owner()
            .await
            .query_one(
                "SELECT expires_at <= clock_timestamp() FROM lease WHERE id = 1",
                &[],
            )
            .await
            .expect("the lease row")
            .get(0)
    }

    async fn objects(&self) -> BTreeMap<String, Vec<u8>> {
        let s3 = s3();
        let mut out = BTreeMap::new();
        let mut pages = s3
            .list_objects_v2()
            .bucket(&self.bucket)
            .into_paginator()
            .send();
        while let Some(page) = pages.next().await {
            for object in page.expect("a listing").contents() {
                let key = object.key().expect("a key").to_owned();
                let body = s3
                    .get_object()
                    .bucket(&self.bucket)
                    .key(&key)
                    .send()
                    .await
                    .expect("the object")
                    .body
                    .collect()
                    .await
                    .expect("its bytes")
                    .into_bytes()
                    .to_vec();
                out.insert(key, body);
            }
        }
        out
    }

    async fn contents(&self) -> Contents {
        let owner = self.owner().await;
        let journal = owner
            .query(
                "SELECT seq, generation, hash FROM journal ORDER BY seq",
                &[],
            )
            .await
            .expect("the journal")
            .iter()
            .map(|row| (row.get(0), row.get(1), row.get(2)))
            .collect();
        let segments = owner
            .query(
                "SELECT first, last, generation, end_hash FROM segment ORDER BY first",
                &[],
            )
            .await
            .expect("the segments")
            .iter()
            .map(|row| (row.get(0), row.get(1), row.get(2), row.get(3)))
            .collect();
        Contents {
            journal,
            segments,
            objects: self.objects().await,
        }
    }

    async fn defined(&self) -> Vec<Defined> {
        let objects = self.objects().await;
        self.owner()
            .await
            .query(
                "SELECT generation, first, last FROM segment ORDER BY first",
                &[],
            )
            .await
            .expect("the segments")
            .iter()
            .map(|row| {
                let generation: &[u8] = row.get(0);
                let generation = Generation::new(u128::from_be_bytes(
                    generation.try_into().expect("16 bytes"),
                ));
                let first: i64 = row.get(1);
                let last: i64 = row.get(2);
                let key = SegmentKey::new(generation, u64::try_from(first).expect("a sequence"));
                Defined {
                    key,
                    last: u64::try_from(last).expect("a sequence"),
                    stored: objects.contains_key(&key.to_string()),
                }
            })
            .collect()
    }

    /// The end of the unbroken run of defined segments whose objects are in the bucket.
    async fn stored_end(&self) -> u64 {
        self.defined()
            .await
            .iter()
            .take_while(|d| d.stored)
            .last()
            .map_or(0, |d| d.last)
    }

    fn fixture_settings(&self, mode: Option<Mode>) -> Vec<(String, String)> {
        let mut settings: Vec<(String, String)> = [
            ("FBX_JOURNAL_URL", self.url.clone()),
            ("FBX_ADMIN_URL", self.admin.clone()),
            ("FBX_BUCKET", self.bucket.clone()),
            ("FBX_ENVIRONMENT", "certification".to_owned()),
            ("FBX_RETENTION_DAYS", "1".to_owned()),
            ("FBX_ARCHIVE_EXPIRY_DAYS", "2".to_owned()),
            ("FBX_S3_PATH_STYLE", "1".to_owned()),
            ("AWS_ENDPOINT_URL", env("FBX_TEST_S3_ENDPOINT")),
            ("AWS_ACCESS_KEY_ID", env("FBX_TEST_S3_ACCESS_KEY")),
            ("AWS_SECRET_ACCESS_KEY", env("FBX_TEST_S3_SECRET_KEY")),
            ("AWS_REGION", "us-east-1".to_owned()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
        if let Some(mode) = mode {
            settings.push(("FBX_BACKUP_POSITION".to_owned(), mode.setting().to_owned()));
        }
        settings
    }

    async fn fixture(&self, mode: Mode, args: &[String]) -> Run {
        run(&self.fixture_settings(Some(mode)), args).await
    }

    fn exchange_settings(&self, mode: Mode) -> Vec<(String, String)> {
        let master = write(self.dir.path(), "master.key", &"ab".repeat(32));
        let path = |p: &Path| p.display().to_string();
        let mut settings: Vec<(String, String)> = [
            ("FBX_JOURNAL_URL", self.url.clone()),
            ("FBX_KEYS_URL", self.keys_url.clone()),
            ("FBX_MASTER_KEY_FILE", path(&master)),
            ("FBX_BUCKET", self.bucket.clone()),
            ("FBX_ENVIRONMENT", "certification".to_owned()),
            ("FBX_RETENTION_DAYS", "1".to_owned()),
            ("FBX_ARCHIVE_EXPIRY_DAYS", "2".to_owned()),
            ("FBX_LISTEN", "127.0.0.1:0".to_owned()),
            ("FBX_SEAL_INTERVAL_MS", "1000".to_owned()),
            ("FBX_BACKUP_POSITION", mode.setting().to_owned()),
            ("FBX_S3_PATH_STYLE", "1".to_owned()),
            ("AWS_ENDPOINT_URL", env("FBX_TEST_S3_ENDPOINT")),
            ("AWS_ACCESS_KEY_ID", env("FBX_TEST_S3_ACCESS_KEY")),
            ("AWS_SECRET_ACCESS_KEY", env("FBX_TEST_S3_SECRET_KEY")),
            ("AWS_REGION", "us-east-1".to_owned()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
        settings.extend(
            self.internal
                .settings
                .iter()
                .filter(|(name, _)| mode == Mode::Verifier || !name.starts_with("FBX_VERIFIER"))
                .cloned(),
        );
        if mode == Mode::Verifier {
            settings.push(("FBX_BACKUP_BUCKET".to_owned(), BACKUP_BUCKET.to_owned()));
            settings.push(("FBX_VERIFIER_LISTEN".to_owned(), "127.0.0.1:0".to_owned()));
        }
        settings
    }

    async fn exchange(&self, mode: Mode) -> Exchange {
        self.exchange_with(mode, &[]).await
    }

    async fn exchange_with(&self, mode: Mode, overrides: &[(&str, String)]) -> Exchange {
        let (feed_url, ca) = feed().await;
        let ca = write(self.dir.path(), "feed-ca.pem", &ca);
        let start: u64 = rand::rng().random();
        let chrony_dir = self.dir.path().join(format!("chrony-{start:016x}"));
        std::fs::create_dir(&chrony_dir).expect("a directory");
        let chronyc = chronyc(&chrony_dir);
        let mut settings = self.exchange_settings(mode);
        settings.push(("FBX_FEED_URL".to_owned(), feed_url));
        settings.push(("FBX_FEED_CA".to_owned(), ca.display().to_string()));
        settings.push(("FBX_CHRONYC".to_owned(), chronyc.display().to_string()));
        for (name, value) in overrides {
            settings.retain(|(k, _)| k != name);
            settings.push(((*name).to_owned(), value.clone()));
        }
        let mut x = spawn(&settings);
        x.chrony = Some(chrony_dir);
        x
    }

    /// Writes house address `n` and gives the exchange's answer. A house address is the same
    /// record however often it is sent, so a 503 for a writer that is catching up, or whose
    /// answer waited too long for the bucket (`outcome` `unknown`), sends it again (plan 1zg
    /// section 5.4), every 100 ms up to 300 times. After an `unknown` answer the record may be
    /// from that try, so `first` then says whether the record lies past the journal's end
    /// before the first try, as the exchange's own `first` would have.
    async fn house_address(&self, x: &mut Exchange, n: u32) -> serde_json::Value {
        let operator = x.listening("FBX_OPERATOR_LISTEN").await;
        let before = self.tail().await.position.seq();
        let mut unsure = false;
        for _ in 0..300 {
            let response = self
                .internal
                .operator
                .post(format!(
                    "https://localhost:{}/operator/v1/house_address",
                    operator.port()
                ))
                .header("content-type", "application/json")
                .body(serde_json::json!({"rail": RAIL, "address": house(n)}).to_string())
                .send()
                .await;
            let response = match response {
                Ok(response) => response,
                Err(e) => {
                    x.alive().await;
                    panic!("the operator listener answers: {e}");
                }
            };
            let status = response.status().as_u16();
            let mut answer: serde_json::Value =
                serde_json::from_str(&response.text().await.expect("an answer"))
                    .expect("an answer");
            if status == 200 {
                if unsure {
                    answer["first"] = serde_json::Value::Bool(answered_at(&answer).seq() > before);
                }
                return answer;
            }
            let unknown =
                status == 503 && answer["code"] == "unavailable" && answer["outcome"] == "unknown";
            assert!(
                unknown || catching_up(status, &answer),
                "a house address is taken: {status} {answer}"
            );
            unsure |= unknown;
            x.alive().await;
            #[expect(
                clippy::disallowed_methods,
                reason = "sends again every 100 ms while the writer catches up or its answer is unknown"
            )]
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("house address {n} was never taken");
    }

    async fn custody_post(
        &self,
        x: &mut Exchange,
        path: &str,
        body: serde_json::Value,
    ) -> (u16, serde_json::Value) {
        let custody = x.listening("FBX_CUSTODY_LISTEN").await;
        for _ in 0..300 {
            let response = self
                .internal
                .custody
                .post(format!("https://localhost:{}{path}", custody.port()))
                .header("content-type", "application/json")
                .body(body.to_string())
                .send()
                .await;
            let response = match response {
                Ok(response) => response,
                Err(e) => {
                    x.alive().await;
                    panic!("the custody listener answers: {e}");
                }
            };
            let status = response.status().as_u16();
            let text = response.text().await.expect("an answer");
            let answer: serde_json::Value = serde_json::from_str(&text).expect("a JSON answer");
            if !catching_up(status, &answer) {
                return (status, answer);
            }
            x.alive().await;
            #[expect(
                clippy::disallowed_methods,
                reason = "sends again every 100 ms while the writer catches up"
            )]
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{path} still answered 503 while the writer caught up after 300 tries");
    }

    async fn verified_run(&self, x: &mut Exchange) -> (u16, serde_json::Value) {
        let custody = x.listening("FBX_CUSTODY_LISTEN").await;
        for _ in 0..300 {
            let response = self
                .internal
                .custody
                .get(format!(
                    "https://localhost:{}/internal/v1/verified_run",
                    custody.port()
                ))
                .send()
                .await;
            let response = match response {
                Ok(response) => response,
                Err(e) => {
                    x.alive().await;
                    panic!("the custody listener answers: {e}");
                }
            };
            let status = response.status().as_u16();
            let text = response.text().await.expect("an answer");
            let answer: serde_json::Value = serde_json::from_str(&text).expect("a JSON answer");
            if !catching_up(status, &answer) {
                return (status, answer);
            }
            x.alive().await;
            #[expect(
                clippy::disallowed_methods,
                reason = "reads again every 100 ms while the writer catches up"
            )]
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the verified run still answered 503 while the writer caught up after 300 tries");
    }

    /// Posts `checkpoint` as the verifier would. The same checkpoint is the same verified run
    /// however often it is posted, so a 503 for a writer that is catching up, or whose answer is
    /// `unknown`, posts it again, every 100 ms up to 300 times.
    async fn post_checkpoint(&self, x: &mut Exchange, checkpoint: Checkpoint) {
        let verifier = x.listening("FBX_VERIFIER_LISTEN").await;
        let body = serde_json::json!({
            "bucket": BACKUP_BUCKET,
            "generation": hex_generation(checkpoint.position.generation()),
            "seq": checkpoint.position.seq(),
            "hash": checkpoint.hash.to_string(),
            "verified_at": verified_at(),
        })
        .to_string();
        for _ in 0..300 {
            let response = self
                .internal
                .verifier
                .post(format!(
                    "https://localhost:{}/internal/v1/verified_run",
                    verifier.port()
                ))
                .header("content-type", "application/json")
                .body(body.clone())
                .send()
                .await;
            let response = match response {
                Ok(response) => response,
                Err(e) => {
                    x.alive().await;
                    panic!("the verifier listener answers: {e}");
                }
            };
            let status = response.status().as_u16();
            if status == 200 {
                return;
            }
            let answer: serde_json::Value =
                serde_json::from_str(&response.text().await.expect("an answer"))
                    .unwrap_or_default();
            let unknown =
                status == 503 && answer["code"] == "unavailable" && answer["outcome"] == "unknown";
            assert!(
                unknown || catching_up(status, &answer),
                "the exchange takes the test's checkpoint: {status} {answer}"
            );
            x.alive().await;
            #[expect(
                clippy::disallowed_methods,
                reason = "posts again every 100 ms while the writer catches up or its answer is unknown"
            )]
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the exchange never took the test's checkpoint");
    }

    /// Waits until the exchange serves a verified position, and gives it. Serving one needs the
    /// position and a trusted clock reading: while the clock is not trusted nothing is inside, so
    /// the route answers `503 backup` (spec 1o section 1), and the exchange reads chrony again on
    /// its own schedule. `503 backup` is therefore "not yet", read again every 100 ms up to 300
    /// times, as `verified_run_answers_503_until_the_new_generation_is_acknowledged` waits for
    /// its acknowledgement; past that bound the last answer fails the test.
    async fn served_run(&self, x: &mut Exchange) -> serde_json::Value {
        let mut last = serde_json::Value::Null;
        for _ in 0..300 {
            let (status, answer) = self.verified_run(x).await;
            if status == 200 {
                return answer;
            }
            assert_eq!(
                (status, answer["code"].as_str()),
                (503, Some("backup")),
                "the verified run answers 200 or 503 backup: {answer}"
            );
            last = answer;
            x.alive().await;
            #[expect(
                clippy::disallowed_methods,
                reason = "reads again every 100 ms until a verified position is served"
            )]
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the exchange never served a verified position after 300 reads: {last}");
    }

    /// Waits until the exchange's verified run answers `503 backup`: with the fake chronyc
    /// hanging, its reads fail and the clock is not trusted, so nothing is inside (spec 1o
    /// section 1).
    async fn clock_untrusted(&self, x: &mut Exchange) {
        for _ in 0..300 {
            let (status, answer) = self.verified_run(x).await;
            if status == 503 && answer["code"] == "backup" {
                return;
            }
            assert_eq!(status, 200, "{answer}");
            x.alive().await;
            #[expect(
                clippy::disallowed_methods,
                reason = "reads again every 100 ms until a failed clock read makes the run untrusted"
            )]
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the verified run never answered 503 backup while chronyc hung");
    }

    /// Waits until the bucket holds the unbroken run through `seq`.
    async fn archived_through(&self, x: &mut Exchange, seq: u64) {
        for _ in 0..300 {
            if self.stored_end().await >= seq {
                return;
            }
            x.alive().await;
            #[expect(
                clippy::disallowed_methods,
                reason = "polls the bucket every 100 ms until the exchange has archived the record"
            )]
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the exchange never archived through {seq}");
    }
}

/// One run of the fixture: its exit code and what it printed.
#[derive(Debug)]
struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Run {
    fn refused(&self, naming: &str) {
        assert_eq!(self.code, Some(2), "{self:?}");
        assert!(
            self.stderr.contains(naming),
            "the refusal names {naming:?}: {self:?}"
        );
    }

    fn report(&self) -> serde_json::Value {
        assert_eq!(self.code, Some(0), "{self:?}");
        let lines: Vec<&str> = self.stdout.lines().collect();
        assert_eq!(lines.len(), 1, "one JSON line on standard output: {self:?}");
        serde_json::from_str(lines[0]).expect("a JSON report")
    }

    fn says_it_is_a_fixture(&self) {
        assert_eq!(
            self.stderr.lines().next(),
            Some(FIXTURE_LINE),
            "the fixture line comes first on standard error: {self:?}"
        );
    }
}

fn fixture_command(settings: &[(String, String)], args: &[String]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_fbx-recover-at"));
    command
        .env_clear()
        .envs(settings.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

async fn run(settings: &[(String, String)], args: &[String]) -> Run {
    let out = tokio::time::timeout(
        Duration::from_mins(1),
        fixture_command(settings, args)
            .stdin(Stdio::null())
            .output(),
    )
    .await
    .expect("the fixture ends within 60 s")
    .expect("the fixture runs");
    Run {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

fn cut_at(at: u64, generation: Generation) -> Vec<String> {
    vec![
        "--at".to_owned(),
        at.to_string(),
        "--generation".to_owned(),
        hex_generation(generation),
    ]
}

fn verified(checkpoint: Checkpoint) -> String {
    format!(
        "{}:{}:{}",
        hex_generation(checkpoint.position.generation()),
        checkpoint.position.seq(),
        checkpoint.hash
    )
}

fn cut_verified(at: u64, generation: Generation, checkpoint: Checkpoint) -> Vec<String> {
    let mut args = cut_at(at, generation);
    args.push("--verified".to_owned());
    args.push(verified(checkpoint));
    args
}

/// A fixture held at a test-util stop point, waiting on its standard input.
struct Held {
    child: Child,
    stdin: Option<ChildStdin>,
    stderr: tokio::io::Lines<tokio::io::BufReader<ChildStderr>>,
    seen: Vec<String>,
    pid: Option<i32>,
}

async fn held(settings: &[(String, String)], args: &[String], stop: &str) -> Held {
    let mut settings = settings.to_vec();
    settings.push(("FBX_RECOVER_AT_STOP".to_owned(), stop.to_owned()));
    let mut child = fixture_command(&settings, args)
        .stdin(Stdio::piped())
        .spawn()
        .expect("the fixture runs");
    let stdin = child.stdin.take();
    let stderr = tokio::io::BufReader::new(child.stderr.take().expect("stderr")).lines();
    let mut held = Held {
        child,
        stdin,
        stderr,
        seen: Vec::new(),
        pid: None,
    };
    let marker = format!("fbx-recover-at: stop point {stop}");
    loop {
        let line = tokio::time::timeout(Duration::from_mins(1), held.stderr.next_line())
            .await
            .expect("the fixture reaches its stop point within 60 s")
            .expect("stderr reads");
        let Some(line) = line else {
            let exit = held.child.wait().await.expect("an exit status");
            panic!(
                "the fixture ended ({exit}) before its stop point {stop}: {:?}",
                held.seen
            );
        };
        held.seen.push(line.clone());
        if let Some(rest) = line.strip_prefix(&marker) {
            held.pid = rest
                .trim()
                .strip_prefix("pid ")
                .and_then(|pid| pid.parse().ok());
            return held;
        }
    }
}

impl Held {
    async fn resume(&mut self) {
        let mut stdin = self.stdin.take().expect("the stop point is resumed once");
        stdin
            .write_all(b"go\n")
            .await
            .expect("the fixture reads on");
        drop(stdin);
    }

    async fn finish(mut self) -> Run {
        let mut stdout = String::new();
        let mut out = self.child.stdout.take().expect("stdout");
        let exit = tokio::time::timeout(Duration::from_mins(1), async {
            out.read_to_string(&mut stdout).await.expect("stdout reads");
            while let Some(line) = self.stderr.next_line().await.expect("stderr reads") {
                self.seen.push(line);
            }
            self.child.wait().await.expect("an exit status")
        })
        .await
        .expect("the fixture ends within 60 s");
        Run {
            code: exit.code(),
            stdout,
            stderr: self.seen.join("\n"),
        }
    }
}

const LISTEN_SETTINGS: [&str; 4] = [
    "FBX_LISTEN",
    "FBX_CUSTODY_LISTEN",
    "FBX_OPERATOR_LISTEN",
    "FBX_VERIFIER_LISTEN",
];

/// The real `fbx-exchange`, started as deployed.
struct Exchange {
    child: Child,
    journal: String,
    chrony: Option<PathBuf>,
    announced: Vec<(
        &'static str,
        tokio::sync::watch::Receiver<Option<SocketAddr>>,
    )>,
}

fn spawn(settings: &[(String, String)]) -> Exchange {
    let mut child = Command::new(env!("CARGO_BIN_EXE_fbx-exchange"))
        .env_clear()
        .envs(settings.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("the binary starts");
    let out = child.stdout.take().expect("stdout");
    let (senders, announced): (Vec<_>, Vec<_>) = LISTEN_SETTINGS
        .iter()
        .map(|name| {
            let (sender, receiver) = tokio::sync::watch::channel(None);
            ((*name, sender), (*name, receiver))
        })
        .unzip();
    tokio::spawn(async move {
        let mut lines = tokio::io::BufReader::new(out).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let mut words = line.split(' ');
            if let (Some("listening"), Some(name), Some(address), None) =
                (words.next(), words.next(), words.next(), words.next())
                && let Some((_, sender)) = senders.iter().find(|(setting, _)| *setting == name)
                && let Ok(address) = address.parse()
            {
                sender.send_replace(Some(address));
            }
        }
    });
    let journal = settings
        .iter()
        .find(|(k, _)| k == "FBX_JOURNAL_URL")
        .and_then(|(_, url)| url.rsplit_once('/'))
        .map_or_else(String::new, |(_, name)| name.to_owned());
    Exchange {
        child,
        journal,
        chrony: None,
        announced,
    }
}

impl Exchange {
    /// Sets how the test's fake chronyc answers each read from now on (`answer`, `slow` or
    /// `hang`).
    fn clock_mode(&self, mode: &str) {
        let dir = self.chrony.as_deref().expect("the test's fake chronyc");
        write(dir, "mode", &format!("{mode}\n"));
    }

    async fn died(&mut self) -> Option<String> {
        let exit = self.child.try_wait().expect("the child")?;
        let mut stderr = String::new();
        if let Some(mut out) = self.child.stderr.take() {
            out.read_to_string(&mut stderr).await.expect("stderr reads");
        }
        Some(format!(
            "the exchange exited: {exit}: {stderr} (journal database {}; the server log names \
             each session's database)",
            self.journal
        ))
    }

    async fn alive(&mut self) {
        if let Some(report) = self.died().await {
            panic!("{report}");
        }
    }

    async fn listening(&mut self, name: &str) -> SocketAddr {
        for _ in 0..300 {
            let (_, announced) = self
                .announced
                .iter()
                .find(|(setting, _)| *setting == name)
                .unwrap_or_else(|| panic!("{name} is not a listen setting"));
            if let Some(address) = *announced.borrow() {
                return address;
            }
            self.alive().await;
            #[expect(
                clippy::disallowed_methods,
                reason = "polls every 100 ms until the child prints the address or dies"
            )]
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("never announced {name}");
    }

    async fn markets(&mut self) -> Option<(u16, String)> {
        let addr = self.listening("FBX_LISTEN").await;
        let mut stream = tokio::net::TcpStream::connect(addr).await.ok()?;
        stream
            .write_all(b"GET /v1/markets HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .ok()?;
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).await.ok()?;
        let text = String::from_utf8_lossy(&answer);
        let status = text.split_whitespace().nth(1)?.parse().ok()?;
        let body = text.split_once("\r\n\r\n").map_or("", |(_, b)| b);
        let code = serde_json::from_str::<serde_json::Value>(body)
            .ok()
            .and_then(|v| v["code"].as_str().map(str::to_owned))
            .unwrap_or_default();
        Some((status, code))
    }

    async fn serving(&mut self) {
        self.serving_through(&[]).await;
    }

    async fn serving_through(&mut self, outages: &[&str]) {
        for _ in 0..300 {
            if let Some((status, code)) = self.markets().await {
                if status == 200 || (status == 503 && outages.contains(&code.as_str())) {
                    return;
                }
                assert_eq!(status, 503, "the markets route answers 200 or 503: {code}");
            }
            self.alive().await;
            #[expect(
                clippy::disallowed_methods,
                reason = "polls every 100 ms until the child serves or exits; 300 polls are the failure bound"
            )]
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the exchange never served");
    }

    async fn stop(mut self) {
        let pid = self.child.id().expect("the process runs");
        let sent = std::process::Command::new("kill")
            .arg("-TERM")
            .arg(pid.to_string())
            .status()
            .expect("kill runs");
        assert!(sent.success(), "kill -TERM {pid}: {sent}");
        let exit = tokio::time::timeout(Duration::from_secs(30), self.child.wait())
            .await
            .expect("it exits within 30 s")
            .expect("an exit status");
        let mut stderr = String::new();
        if let Some(mut out) = self.child.stderr.take() {
            out.read_to_string(&mut stderr).await.expect("stderr reads");
        }
        assert!(
            exit.success(),
            "a stopped exchange gives its lease back: {exit}: {stderr}"
        );
    }
}

/// A bucket endpoint in front of `MinIO` that answers every `PUT` with 503 while it is shut, and
/// passes every other request through, one request a connection.
struct PutGate {
    addr: SocketAddr,
    shut: Arc<AtomicBool>,
}

async fn put_gate(shut: bool) -> PutGate {
    let upstream = env("FBX_TEST_S3_ENDPOINT")
        .strip_prefix("http://")
        .expect("an http endpoint")
        .to_owned();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let addr = listener.local_addr().expect("an address");
    let gate = Arc::new(AtomicBool::new(shut));
    let flag = Arc::clone(&gate);
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            let upstream = upstream.clone();
            let flag = Arc::clone(&flag);
            tokio::spawn(async move {
                let mut head = Vec::new();
                let mut buffer = [0_u8; 4096];
                let end = loop {
                    let Ok(n) = client.read(&mut buffer).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    head.extend_from_slice(&buffer[..n]);
                    if let Some(at) = head.windows(4).position(|w| w == b"\r\n\r\n") {
                        break at;
                    }
                };
                if head.starts_with(b"PUT ") && flag.load(Ordering::SeqCst) {
                    let _ = client
                        .write_all(
                            b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .await;
                    return;
                }
                let Ok(mut server) = tokio::net::TcpStream::connect(upstream.as_str()).await else {
                    return;
                };
                let mut sent = head[..end].to_vec();
                sent.extend_from_slice(b"\r\nConnection: close");
                sent.extend_from_slice(&head[end..]);
                if server.write_all(&sent).await.is_err() {
                    return;
                }
                let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
            });
        }
    });
    PutGate { addr, shut: gate }
}

impl PutGate {
    fn endpoint(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn open(&self) {
        self.shut.store(false, Ordering::SeqCst);
    }
}

/// A TCP proxy in front of `PostgreSQL` whose open connections the test can cut, as a lost
/// client socket does; new connections pass.
struct SocketCutter {
    addr: SocketAddr,
    open: Arc<std::sync::Mutex<Vec<tokio::task::AbortHandle>>>,
}

async fn socket_cutter(upstream: &str) -> SocketCutter {
    let (_, rest) = upstream.split_once('@').expect("credentials");
    let (host, _) = rest.split_once('/').expect("a database");
    let host = host.to_owned();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let addr = listener.local_addr().expect("an address");
    let open = Arc::new(std::sync::Mutex::new(Vec::new()));
    let tasks = Arc::clone(&open);
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            let host = host.clone();
            let task = tokio::spawn(async move {
                let Ok(mut server) = tokio::net::TcpStream::connect(host.as_str()).await else {
                    return;
                };
                let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
            });
            tasks.lock().expect("the list").push(task.abort_handle());
        }
    });
    SocketCutter { addr, open }
}

impl SocketCutter {
    fn cut(&self) {
        for task in self.open.lock().expect("the list").drain(..) {
            task.abort();
        }
    }
}

async fn house_on(writer: &mut Writer, n: u32) -> Position {
    writer
        .house_address(RAIL, house(n), now())
        .await
        .expect("a house address")
}

async fn archive(writer: &mut Writer) -> Checkpoint {
    writer
        .archive()
        .await
        .expect("the archive step")
        .expect("an acknowledged checkpoint")
}

/// A journal whose bucket holds two segments of house addresses: the first ends at the
/// returned checkpoint, the second, after it, holds the second house address.
async fn two_stored_segments() -> (Journal, Checkpoint, Position, Position, Checkpoint) {
    let j = journal().await;
    let mut writer = j.writer().await;
    let first = house_on(&mut writer, 1).await;
    let checkpoint = archive(&mut writer).await;
    let second = house_on(&mut writer, 2).await;
    let end = archive(&mut writer).await;
    writer
        .release()
        .await
        .expect("the writer gives its lease back");
    assert!(
        first.seq() <= checkpoint.position.seq() && second.seq() > checkpoint.position.seq(),
        "the second house address is in the second segment"
    );
    (j, checkpoint, first, second, end)
}

fn orphaned(report: &serde_json::Value) -> Vec<SegmentKey> {
    report["orphaned"]
        .as_array()
        .expect("an orphan list")
        .iter()
        .map(|o| {
            SegmentKey::new(
                Generation::new(
                    u128::from_str_radix(o["gen"].as_str().expect("a generation"), 16)
                        .expect("hex"),
                ),
                o["first"].as_u64().expect("a first sequence"),
            )
        })
        .collect()
}

/// Whether an answer is a 503 the writer gives while it catches up, for a request it did not
/// take: `resuming` (it journals the scheduled times it missed) or `records_unavailable` (the
/// bucket is behind), both `not_applied` (spec 1 part 2, Errors; plan 1zg section 5.4), so the
/// request may be sent again. A loaded host makes a running writer fall into both for a while
/// after it first served.
fn catching_up(status: u16, answer: &serde_json::Value) -> bool {
    status == 503
        && matches!(
            answer["code"].as_str(),
            Some("resuming" | "records_unavailable")
        )
}

fn answered_at(answer: &serde_json::Value) -> Position {
    Position::new(
        Generation::new(
            u128::from_str_radix(
                answer["position"]["generation"]
                    .as_str()
                    .expect("a generation"),
                16,
            )
            .expect("hex"),
        ),
        answer["position"]["seq"].as_u64().expect("a sequence"),
    )
}

async fn recovery_is_the_record_after(j: &Journal, parent: Checkpoint, generation: Generation) {
    let record = j
        .record(parent.position.seq().checked_add(1).expect("a sequence"))
        .await;
    assert_eq!(record.position.generation(), generation, "{record:?}");
    assert!(
        matches!(record.body, Body::RegionLossRecovery { parent: p, .. } if p == parent),
        "the record after the cut is the recovery naming it: {record:?}"
    );
}

#[tokio::test]
async fn a_recovery_at_a_chosen_cut_keeps_every_record_up_to_it() {
    let (j, checkpoint, first, second, _) = two_stored_segments().await;
    let g = fresh_generation();
    let report = j
        .fixture(
            Mode::Verifier,
            &cut_verified(checkpoint.position.seq(), g, checkpoint),
        )
        .await
        .report();
    assert_eq!(report["generation"], hex_generation(g), "{report}");
    assert_eq!(
        report["recovery_seq"],
        checkpoint.position.seq() + 1,
        "{report}"
    );
    let mut x = j.exchange(Mode::Verifier).await;
    x.serving().await;
    recovery_is_the_record_after(&j, checkpoint, g).await;
    let again = j.house_address(&mut x, 1).await;
    assert_eq!(again["first"], false, "a record kept by the cut: {again}");
    assert_eq!(answered_at(&again), first, "its first position: {again}");
    let anew = j.house_address(&mut x, 2).await;
    assert_eq!(anew["first"], true, "a record past the cut is gone: {anew}");
    let at = answered_at(&anew);
    assert!(
        at.generation() == g && at.seq() > checkpoint.position.seq() + 1 && at != second,
        "it is written anew in the new generation: {anew}"
    );
    x.stop().await;
}

async fn walk_mark_through(j: &Journal) -> u64 {
    let through: i64 = j
        .owner()
        .await
        .query_one("SELECT through FROM archive_walk WHERE id = 1", &[])
        .await
        .expect("the walk mark")
        .get(0);
    u64::try_from(through).expect("a sequence")
}

/// Walks the archive from the recorded mark to the writer's acknowledged point, as the
/// background walk does, noting each page through the writer; answers how many it checked.
async fn walk_to_acknowledged(j: &Journal, writer: &mut Writer) -> u64 {
    let reader = ArchiveReader::connect(&j.url)
        .await
        .expect("a read-only journal connection");
    let store = j.store();
    let upto = writer.acknowledged();
    let mut from = reader.walk_mark().await.expect("the walk mark").through;
    let mut checked = 0;
    loop {
        let page = Archiver::walk_page(&reader, &store, from, upto, now())
            .await
            .expect("a walk page");
        assert_eq!(page.breach, None, "{page:?}");
        checked += page.checked;
        writer.note_walk(&page).await.expect("the page is noted");
        if page.done {
            return checked;
        }
        from = page.through;
    }
}

#[tokio::test]
async fn a_recovery_below_the_walk_mark_walks_every_segment_of_the_new_generation() {
    let (j, checkpoint, _, _, _) = two_stored_segments().await;
    let cut = checkpoint.position.seq();
    let mut writer = j.writer().await;
    for n in 3..12 {
        house_on(&mut writer, n).await;
        archive(&mut writer).await;
    }
    walk_to_acknowledged(&j, &mut writer).await;
    writer
        .release()
        .await
        .expect("the writer gives its lease back");
    let marked = walk_mark_through(&j).await;
    assert!(marked > cut, "the walk passed the cut: {marked} > {cut}");
    let g = fresh_generation();
    j.fixture(Mode::Verifier, &cut_verified(cut, g, checkpoint))
        .await
        .report();
    let after = walk_mark_through(&j).await;
    assert!(
        after <= cut,
        "the recovery leaves no walk mark past its cut: {after} > {cut}"
    );
    let mut writer = j.writer().await;
    archive(&mut writer).await;
    for n in 12..16 {
        house_on(&mut writer, n).await;
        archive(&mut writer).await;
    }
    let anew: Vec<Defined> = j
        .defined()
        .await
        .into_iter()
        .filter(|d| d.key.first() > cut)
        .collect();
    assert!(
        anew.iter().all(|d| d.key.generation() == g && d.stored),
        "{anew:?}"
    );
    assert!(
        anew.iter().any(|d| d.last <= marked),
        "a segment of the new generation ends below the old mark {marked}: {anew:?}"
    );
    let checked = walk_to_acknowledged(&j, &mut writer).await;
    assert_eq!(
        checked,
        u64::try_from(anew.len()).expect("a count"),
        "the walk checks every segment of the new generation: {anew:?}"
    );
    writer
        .release()
        .await
        .expect("the writer gives its lease back");
}

#[tokio::test]
async fn the_fixture_says_it_is_not_a_recovery_procedure() {
    let j = journal().await;
    let mut writer = j.writer().await;
    house_on(&mut writer, 1).await;
    let end = archive(&mut writer).await;
    writer
        .release()
        .await
        .expect("the writer gives its lease back");
    let mut missing = j.fixture_settings(Some(Mode::Primary));
    missing.retain(|(name, _)| name != "FBX_BUCKET");
    let refused = run(&missing, &cut_at(end.position.seq(), fresh_generation())).await;
    refused.says_it_is_a_fixture();
    refused.refused("FBX_BUCKET");
    for (days, naming) in [
        (None, "FBX_RETENTION_DAYS must be set"),
        (Some("0"), "FBX_RETENTION_DAYS must be at least 1"),
    ] {
        let mut settings = j.fixture_settings(Some(Mode::Primary));
        settings.retain(|(name, _)| name != "FBX_RETENTION_DAYS");
        if let Some(days) = days {
            settings.push(("FBX_RETENTION_DAYS".to_owned(), days.to_owned()));
        }
        run(&settings, &cut_at(end.position.seq(), fresh_generation()))
            .await
            .refused(naming);
    }
    let done = j
        .fixture(
            Mode::Primary,
            &cut_at(end.position.seq(), fresh_generation()),
        )
        .await;
    done.says_it_is_a_fixture();
    done.report();
}

#[tokio::test]
async fn verified_run_answers_503_until_the_new_generation_is_acknowledged() {
    let j = journal().await;
    let mut writer = j.writer().await;
    house_on(&mut writer, 1).await;
    let end = archive(&mut writer).await;
    writer
        .release()
        .await
        .expect("the writer gives its lease back");
    let g = fresh_generation();
    j.fixture(Mode::Primary, &cut_at(end.position.seq(), g))
        .await
        .report();
    let gate = put_gate(true).await;
    let mut x = j
        .exchange_with(Mode::Primary, &[("AWS_ENDPOINT_URL", gate.endpoint())])
        .await;
    x.serving_through(&["records_unavailable"]).await;
    let (status, answer) = j.verified_run(&mut x).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (503, Some("backup")),
        "no checkpoint of the new generation is acknowledged yet: {answer}"
    );
    gate.open();
    for _ in 0..300 {
        let (status, answer) = j.verified_run(&mut x).await;
        if status == 200 {
            assert_eq!(answer["generation"], hex_generation(g), "{answer}");
            assert!(
                answer["seq"].as_u64() > Some(end.position.seq()),
                "{answer}"
            );
            x.stop().await;
            return;
        }
        assert_eq!(
            (status, answer["code"].as_str()),
            (503, Some("backup")),
            "{answer}"
        );
        x.alive().await;
        #[expect(
            clippy::disallowed_methods,
            reason = "polls every 100 ms until the new generation's first segment is acknowledged"
        )]
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the new generation was never acknowledged");
}

#[tokio::test]
async fn a_cut_below_the_stored_run_is_refused() {
    let (j, checkpoint, _, _, end) = two_stored_segments().await;
    let before = j.contents().await;
    j.fixture(
        Mode::Primary,
        &cut_at(checkpoint.position.seq(), fresh_generation()),
    )
    .await
    .refused(&format!("floor {}", end.position.seq()));
    assert_eq!(j.contents().await, before, "a refusal changes nothing");
}

#[tokio::test]
async fn a_cut_below_a_checkpoint_that_moved_is_refused() {
    let j = journal().await;
    let mut writer = j.writer().await;
    house_on(&mut writer, 1).await;
    let x_end = archive(&mut writer).await;
    writer
        .release()
        .await
        .expect("the writer gives its lease back");
    let g = fresh_generation();
    j.fixture(Mode::Primary, &cut_at(x_end.position.seq(), g))
        .await
        .report();
    let mut x = j.exchange(Mode::Primary).await;
    x.serving().await;
    let answer = j.house_address(&mut x, 2).await;
    j.archived_through(&mut x, answered_at(&answer).seq()).await;
    x.stop().await;
    let ends: Vec<Defined> = j
        .defined()
        .await
        .into_iter()
        .filter(|d| d.key.generation() == g && d.stored)
        .collect();
    let y = j.stored_end().await;
    let below = ends
        .iter()
        .map(|d| d.last)
        .find(|last| *last < y)
        .expect("a segment of the new generation ends below the stored run's end");
    let before = j.contents().await;
    j.fixture(Mode::Primary, &cut_at(below, fresh_generation()))
        .await
        .refused(&format!("floor {y}"));
    assert_eq!(j.contents().await, before, "a refusal changes nothing");
}

/// A journal whose bucket holds the run through the returned checkpoint, then one segment
/// that is defined but was never put, holding a house address: what a put that failed leaves.
async fn a_defined_but_unuploaded_segment() -> (Journal, Checkpoint, Defined) {
    let j = journal().await;
    let mut writer = j.writer().await;
    house_on(&mut writer, 1).await;
    let end = archive(&mut writer).await;
    house_on(&mut writer, 2).await;
    writer
        .release()
        .await
        .expect("the writer gives its lease back");
    let mut db = JournalDb::connect(&j.url, "the writer whose put failed", LEASE)
        .await
        .expect("the lease is free");
    let tail = db.tail().await.expect("the tail").expect("a record");
    let segment = db
        .define_segment(end.position.seq() + 1, tail.position.seq())
        .await
        .expect("the segment is defined");
    db.release().await.expect("the lease is given back");
    let defined = j.defined().await;
    let unuploaded = *defined.last().expect("a segment");
    assert_eq!(unuploaded.key, segment.key(), "{defined:?}");
    assert!(!unuploaded.stored, "its object was never put: {defined:?}");
    assert_eq!(j.stored_end().await, end.position.seq());
    (j, end, unuploaded)
}

#[tokio::test]
async fn a_cut_at_a_defined_but_unuploaded_segment_is_refused() {
    let (j, _, unuploaded) = a_defined_but_unuploaded_segment().await;
    let before = j.contents().await;
    j.fixture(Mode::Primary, &cut_at(unuploaded.last, fresh_generation()))
        .await
        .refused(&unuploaded.key.to_string());
    assert_eq!(j.contents().await, before, "a refusal changes nothing");
}

#[tokio::test]
async fn a_later_unuploaded_segment_is_dropped_and_its_records_are_gone() {
    let (j, end, unuploaded) = a_defined_but_unuploaded_segment().await;
    let dropped: Vec<Record> = j
        .records()
        .await
        .into_iter()
        .filter(|r| r.position.seq() > end.position.seq())
        .collect();
    let g = fresh_generation();
    let report = j
        .fixture(Mode::Primary, &cut_at(end.position.seq(), g))
        .await
        .report();
    assert!(
        !orphaned(&report).contains(&unuploaded.key),
        "a segment with no object is not orphaned: {report}"
    );
    let mut x = j.exchange(Mode::Primary).await;
    x.serving().await;
    let again = j.house_address(&mut x, 2).await;
    assert_eq!(
        again["first"], true,
        "the dropped segment's house address is gone: {again}"
    );
    let at = answered_at(&again);
    assert_eq!(at.generation(), g, "{again}");
    j.archived_through(&mut x, at.seq()).await;
    x.stop().await;
    let records = j.records().await;
    for gone in &dropped {
        assert!(
            !records.contains(gone),
            "a record of the dropped segment is gone: {gone:?}"
        );
    }
    let defined = j.defined().await;
    assert!(
        !defined.iter().any(|d| d.key == unuploaded.key),
        "its row is gone: {defined:?}"
    );
    assert!(
        defined.iter().any(|d| d.key.generation() == g
            && d.stored
            && d.key.first() <= at.seq()
            && d.last >= at.seq()),
        "the new records are archived under the new generation: {defined:?}"
    );
}

#[tokio::test]
async fn a_stored_segment_beyond_the_cut_is_orphaned_under_a_verifier_position() {
    let (j, checkpoint, _, second, _) = two_stored_segments().await;
    let mut x = j.exchange(Mode::Verifier).await;
    x.serving().await;
    j.post_checkpoint(&mut x, checkpoint).await;
    let run = j.served_run(&mut x).await;
    assert_eq!(
        (run["seq"].as_u64(), run["hash"].as_str()),
        (
            Some(checkpoint.position.seq()),
            Some(checkpoint.hash.to_string().as_str())
        ),
        "the exchange answers the checkpoint the test posted: {run}"
    );
    x.stop().await;
    let past: SegmentKey = j
        .defined()
        .await
        .into_iter()
        .find(|d| d.key.first() <= second.seq() && d.last >= second.seq())
        .map(|d| d.key)
        .expect("the second house address's segment");
    let report = j
        .fixture(
            Mode::Verifier,
            &cut_verified(checkpoint.position.seq(), fresh_generation(), checkpoint),
        )
        .await
        .report();
    assert!(
        orphaned(&report).contains(&past),
        "the stored segment past the cut is orphaned: {report}"
    );
    assert!(
        j.objects().await.contains_key(&past.to_string()),
        "nothing in the bucket is deleted"
    );
}

#[tokio::test]
async fn a_posted_checkpoint_is_served_again_once_the_clock_is_trusted() {
    let (j, checkpoint, _, _, _) = two_stored_segments().await;
    let mut x = j.exchange(Mode::Verifier).await;
    x.serving().await;
    j.post_checkpoint(&mut x, checkpoint).await;
    x.clock_mode("hang");
    j.clock_untrusted(&mut x).await;
    x.clock_mode("answer");
    let run = j.served_run(&mut x).await;
    assert_eq!(
        (run["seq"].as_u64(), run["hash"].as_str()),
        (
            Some(checkpoint.position.seq()),
            Some(checkpoint.hash.to_string().as_str())
        ),
        "the exchange answers the checkpoint the test posted: {run}"
    );
    x.stop().await;
}

#[tokio::test]
async fn the_same_cut_is_refused_under_primary() {
    let (j, checkpoint, _, _, end) = two_stored_segments().await;
    let before = j.contents().await;
    j.fixture(
        Mode::Primary,
        &cut_at(checkpoint.position.seq(), fresh_generation()),
    )
    .await
    .refused(&format!("floor {}", end.position.seq()));
    assert_eq!(j.contents().await, before, "a refusal changes nothing");
}

#[tokio::test]
async fn a_verified_checkpoint_off_the_journal_is_refused() {
    let (j, checkpoint, _, _, _) = two_stored_segments().await;
    let before = j.contents().await;
    let at = checkpoint.position.seq();
    let wrong_hash = Checkpoint::new(checkpoint.position, RecordHash::from_bytes([7; 32]));
    let other_generation = Checkpoint::new(Position::new(fresh_generation(), at), checkpoint.hash);
    for off in [wrong_hash, other_generation] {
        j.fixture(Mode::Verifier, &cut_verified(at, fresh_generation(), off))
            .await
            .refused("--verified");
    }
    j.fixture(
        Mode::Primary,
        &cut_verified(at, fresh_generation(), checkpoint),
    )
    .await
    .refused("--verified");
    assert_eq!(j.contents().await, before, "a refusal changes nothing");
}

#[tokio::test]
async fn a_cut_into_an_older_generation_is_refused() {
    let (j, checkpoint, _, _, end) = two_stored_segments().await;
    let g = fresh_generation();
    j.fixture(Mode::Verifier, &cut_verified(end.position.seq(), g, end))
        .await
        .report();
    let mut writer = j.writer().await;
    house_on(&mut writer, 3).await;
    let in_g2 = archive(&mut writer).await;
    writer
        .release()
        .await
        .expect("the writer gives its lease back");
    assert_eq!(in_g2.position.generation(), g);
    let before = j.contents().await;
    j.fixture(
        Mode::Verifier,
        &cut_verified(checkpoint.position.seq(), fresh_generation(), in_g2),
    )
    .await
    .refused(&format!("floor {}", in_g2.position.seq()));
    let older_record_named_active =
        Checkpoint::new(Position::new(g, checkpoint.position.seq()), checkpoint.hash);
    j.fixture(
        Mode::Verifier,
        &cut_verified(
            checkpoint.position.seq(),
            fresh_generation(),
            older_record_named_active,
        ),
    )
    .await
    .refused("--verified");
    assert_eq!(j.contents().await, before, "a refusal changes nothing");
}

#[tokio::test]
async fn a_snapshot_past_the_cut_is_not_used() {
    let j = journal().await;
    let mut writer = j.writer().await;
    let first = house_on(&mut writer, 1).await;
    let checkpoint = archive(&mut writer).await;
    house_on(&mut writer, 2).await;
    let covers = writer.snapshot(now()).await.expect("a snapshot");
    archive(&mut writer).await;
    writer
        .release()
        .await
        .expect("the writer gives its lease back");
    let snapshots = j.store().snapshots().await.expect("the snapshots");
    assert_eq!(snapshots, vec![covers], "the bucket holds the snapshot");
    assert!(covers.seq() > checkpoint.position.seq());
    j.fixture(
        Mode::Verifier,
        &cut_verified(checkpoint.position.seq(), fresh_generation(), checkpoint),
    )
    .await
    .report();
    assert_eq!(
        j.store().snapshots().await.expect("the snapshots"),
        vec![covers],
        "the snapshot object stays in the bucket"
    );
    assert!(
        !j.records()
            .await
            .iter()
            .any(|r| matches!(r.body, Body::Snapshot { .. })),
        "its naming record is cut"
    );
    let mut x = j.exchange(Mode::Verifier).await;
    x.serving().await;
    let kept = j.house_address(&mut x, 1).await;
    assert_eq!(
        (kept["first"].as_bool(), answered_at(&kept)),
        (Some(false), first),
        "the replay to the cut holds the first house address: {kept}"
    );
    let cut = j.house_address(&mut x, 2).await;
    assert_eq!(
        cut["first"], true,
        "the state is the replay to the cut, not the snapshot's: {cut}"
    );
    x.stop().await;
}

async fn stray_launch(j: &Journal) -> Generation {
    let generation = fresh_generation();
    let (_, launch) = Chain::launch(generation, now(), 1).expect("a launch");
    let segment = Segment::cut(&[launch]).expect("a segment");
    j.store()
        .put(&segment)
        .await
        .expect("the stray segment is stored");
    generation
}

#[tokio::test]
async fn a_used_generation_is_refused_before_any_change() {
    let j = journal().await;
    let mut writer = j.writer().await;
    house_on(&mut writer, 1).await;
    let end = archive(&mut writer).await;
    writer
        .release()
        .await
        .expect("the writer gives its lease back");
    let launch = j.record(1).await.position.generation();
    let stray = stray_launch(&j).await;
    let before = j.contents().await;
    for used in [launch, stray] {
        j.fixture(Mode::Primary, &cut_at(end.position.seq(), used))
            .await
            .refused(&hex_generation(used));
        assert_eq!(j.contents().await, before, "a refusal changes nothing");
    }
    let g2 = fresh_generation();
    j.fixture(Mode::Primary, &cut_at(end.position.seq(), g2))
        .await
        .report();
    let mut writer = j.writer().await;
    house_on(&mut writer, 2).await;
    let in_g2 = archive(&mut writer).await;
    writer
        .release()
        .await
        .expect("the writer gives its lease back");
    let before = j.contents().await;
    j.fixture(Mode::Primary, &cut_at(in_g2.position.seq(), g2))
        .await
        .refused(&hex_generation(g2));
    assert_eq!(j.contents().await, before, "a refusal changes nothing");
    j.fixture(
        Mode::Primary,
        &cut_at(in_g2.position.seq(), fresh_generation()),
    )
    .await
    .report();
    let mut x = j.exchange(Mode::Primary).await;
    x.serving().await;
    x.stop().await;
}

fn in_phase(
    settings: &[(String, String)],
    environment: Option<&str>,
    days: Option<&str>,
) -> Vec<(String, String)> {
    let mut settings: Vec<(String, String)> = settings
        .iter()
        .filter(|(name, _)| name != "FBX_ENVIRONMENT" && name != "FBX_RETENTION_DAYS")
        .filter(|(name, _)| environment != Some("production") || name != "FBX_ARCHIVE_EXPIRY_DAYS")
        .cloned()
        .collect();
    for (name, value) in [
        ("FBX_ENVIRONMENT", environment),
        ("FBX_RETENTION_DAYS", days),
    ] {
        if let Some(value) = value {
            settings.push((name.to_owned(), value.to_owned()));
        }
    }
    settings
}

fn unreachable_databases(settings: &[(String, String)]) -> Vec<(String, String)> {
    settings
        .iter()
        .map(|(name, value)| match name.as_str() {
            "FBX_JOURNAL_URL" | "FBX_ADMIN_URL" => (
                name.clone(),
                "postgres://unused@127.0.0.1:1/unused".to_owned(),
            ),
            _ => (name.clone(), value.clone()),
        })
        .collect()
}

#[tokio::test]
async fn a_production_recovery_checks_each_record_against_the_rule_and_certification_against_its_days()
 {
    let (j, end) = one_stored_segment().await;
    let g = fresh_generation();
    let report = run(
        &in_phase(
            &j.fixture_settings(Some(Mode::Primary)),
            Some("production"),
            Some("2557"),
        ),
        &cut_at(end.position.seq(), g),
    )
    .await
    .report();
    assert_eq!(report["generation"], hex_generation(g), "{report}");
    recovery_is_the_record_after(&j, end, g).await;

    let short = journal().await;
    let mut writer = short
        .writer_on(short.store().with_retention(fbx_budget::RETENTION_DAY))
        .await;
    house_on(&mut writer, 1).await;
    let short_end = archive(&mut writer).await;
    writer
        .release()
        .await
        .expect("the writer gives its lease back");
    let before = short.contents().await;
    run(
        &in_phase(
            &short.fixture_settings(Some(Mode::Primary)),
            Some("production"),
            Some("2557"),
        ),
        &cut_at(short_end.position.seq(), fresh_generation()),
    )
    .await
    .refused("inadequate retention");
    assert_eq!(
        short.contents().await,
        before,
        "a production walk over a segment locked a day refuses and changes nothing"
    );
    let g = fresh_generation();
    run(
        &in_phase(
            &short.fixture_settings(Some(Mode::Primary)),
            Some("certification"),
            Some("1"),
        ),
        &cut_at(short_end.position.seq(), g),
    )
    .await
    .report();
    recovery_is_the_record_after(&short, short_end, g).await;
}

#[tokio::test]
async fn a_production_recovery_refuses_any_retention_but_2557_before_it_connects() {
    let (j, end) = one_stored_segment().await;
    let before = j.contents().await;
    let args = cut_at(end.position.seq(), fresh_generation());
    let cases = [
        (Some("production"), None, "FBX_RETENTION_DAYS must be set"),
        (
            Some("production"),
            Some("1"),
            "FBX_RETENTION_DAYS must be 2557 in production, not 1",
        ),
        (
            Some("production"),
            Some("2555"),
            "FBX_RETENTION_DAYS must be 2557 in production, not 2555",
        ),
        (
            Some("production"),
            Some("2556"),
            "FBX_RETENTION_DAYS must be 2557 in production, not 2556",
        ),
        (
            Some("production"),
            Some("2558"),
            "FBX_RETENTION_DAYS must be 2557 in production, not 2558",
        ),
        (None, Some("2557"), "FBX_ENVIRONMENT must be set"),
        (
            Some("prod"),
            Some("2557"),
            "FBX_ENVIRONMENT must be local, certification or production",
        ),
    ];
    for (environment, days, naming) in cases {
        let settings = in_phase(&j.fixture_settings(Some(Mode::Primary)), environment, days);
        run(&settings, &args).await.refused(naming);
        run(&unreachable_databases(&settings), &args)
            .await
            .refused(naming);
    }
    assert_eq!(j.contents().await, before, "a refusal changes nothing");
    assert!(j.lease_free().await, "no refusal took the lease");
}

#[tokio::test]
async fn a_recovery_takes_the_archive_expiry_as_the_server_does_before_it_connects() {
    let (j, end) = one_stored_segment().await;
    let before = j.contents().await;
    let args = cut_at(end.position.seq(), fresh_generation());
    let fixture = j.fixture_settings(Some(Mode::Primary));
    let without: Vec<(String, String)> = fixture
        .iter()
        .filter(|(name, _)| name != "FBX_ARCHIVE_EXPIRY_DAYS")
        .cloned()
        .collect();
    let with = |value: &str| {
        let mut settings = in_phase(&fixture, Some("production"), Some("2557"));
        settings.push(("FBX_ARCHIVE_EXPIRY_DAYS".to_owned(), value.to_owned()));
        settings
    };
    let cases = [
        (
            in_phase(&without, Some("certification"), Some("1")),
            "FBX_ARCHIVE_EXPIRY_DAYS must be set",
        ),
        (
            in_phase(&without, Some("local"), Some("1")),
            "FBX_ARCHIVE_EXPIRY_DAYS must be set",
        ),
        (
            with("2"),
            "FBX_ARCHIVE_EXPIRY_DAYS is refused in production",
        ),
        (with(""), "FBX_ARCHIVE_EXPIRY_DAYS is set but empty"),
        (
            in_phase(
                &[
                    without.clone(),
                    vec![("FBX_ARCHIVE_EXPIRY_DAYS".to_owned(), "0".to_owned())],
                ]
                .concat(),
                Some("certification"),
                Some("1"),
            ),
            "FBX_ARCHIVE_EXPIRY_DAYS must be at least 1",
        ),
    ];
    for (settings, naming) in cases {
        run(&settings, &args).await.refused(naming);
        run(&unreachable_databases(&settings), &args)
            .await
            .refused(naming);
    }
    assert_eq!(j.contents().await, before, "a refusal changes nothing");
    assert!(j.lease_free().await, "no refusal took the lease");
}

#[tokio::test]
async fn a_mainnet_journal_is_refused() {
    let j = journal_with(Some((MAINNET_LINES, 0, 28))).await;
    let before = j.contents().await;
    let tail = j.tail().await;
    j.fixture(
        Mode::Verifier,
        &cut_verified(
            tail.position.seq(),
            fresh_generation(),
            Checkpoint::new(tail.position, tail.hash().expect("a hash")),
        ),
    )
    .await
    .refused("mainnet");
    assert_eq!(j.contents().await, before, "a refusal changes nothing");
}

#[tokio::test]
async fn a_missing_setting_exits_2_naming_it() {
    let (j, checkpoint, _, _, _) = two_stored_segments().await;
    let args = cut_verified(checkpoint.position.seq(), fresh_generation(), checkpoint);
    for name in ["FBX_JOURNAL_URL", "FBX_ADMIN_URL", "FBX_BUCKET"] {
        let mut settings = j.fixture_settings(Some(Mode::Verifier));
        settings.retain(|(k, _)| k != name);
        run(&settings, &args).await.refused(name);
    }
    for flag in ["--at", "--generation"] {
        let at = args
            .iter()
            .position(|a| a == flag)
            .expect("the flag is given");
        let mut without = args.clone();
        without.drain(at..at + 2);
        j.fixture(Mode::Verifier, &without).await.refused(flag);
    }
    run(
        &j.fixture_settings(None),
        &cut_at(checkpoint.position.seq(), fresh_generation()),
    )
    .await
    .refused("--verified");
}

#[tokio::test]
async fn a_live_writer_is_refused_and_nothing_changes() {
    let j = journal().await;
    let mut x = j.exchange(Mode::Primary).await;
    x.serving().await;
    let answer = j.house_address(&mut x, 1).await;
    j.archived_through(&mut x, answered_at(&answer).seq()).await;
    let epoch = j.epoch().await;
    let at = j.stored_end().await;
    j.fixture(Mode::Primary, &cut_at(at, fresh_generation()))
        .await
        .refused("the lease is held");
    assert_eq!(j.epoch().await, epoch, "the live writer keeps its lease");
    assert!(
        !j.records()
            .await
            .iter()
            .any(|r| matches!(r.body, Body::RegionLossRecovery { .. })),
        "nothing is recovered"
    );
    x.serving().await;
    let again = j.house_address(&mut x, 1).await;
    assert_eq!(again["first"], false, "the exchange keeps serving: {again}");
    x.stop().await;
}

async fn one_stored_segment() -> (Journal, Checkpoint) {
    let j = journal().await;
    let mut writer = j.writer().await;
    house_on(&mut writer, 1).await;
    let end = archive(&mut writer).await;
    writer
        .release()
        .await
        .expect("the writer gives its lease back");
    (j, end)
}

#[tokio::test]
async fn a_competing_writer_cannot_take_the_lease_during_the_change() {
    let (j, end) = one_stored_segment().await;
    let g = fresh_generation();
    let mut settings = j.fixture_settings(Some(Mode::Primary));
    settings.push(held_bound());
    let mut held = held(
        &settings,
        &cut_at(end.position.seq(), g),
        "hold_before_commit",
    )
    .await;
    let pid = held.pid.expect("the stop point names the admin session");
    held_past_the_production_bound(&j.owner().await, pid).await;
    let competitor = JournalDb::connect(&j.url, "a competing writer", LEASE).await;
    assert!(
        competitor.as_ref().is_err_and(fbx_io::IoError::is_held),
        "the fixture holds the lease: {competitor:?}"
    );
    held.resume().await;
    held.finish().await.report();
    recovery_is_the_record_after(&j, end, g).await;
}

/// How far the lease clock moves at each of the fixture's long steps: each step stays inside the
/// lease, and two of them together pass it.
const SLOW_STEP: Duration = LEASE.saturating_mul(2).checked_div(3).expect("a step");

#[tokio::test]
async fn a_recovery_whose_steps_together_outlast_the_lease_keeps_it() {
    let (j, end) = one_stored_segment().await;
    fbx_test_db::freeze_lease_clock(&j.admin).await;
    let g = fresh_generation();
    let mut settings = j.fixture_settings(Some(Mode::Primary));
    settings.push(held_bound());
    settings.push((
        "FBX_RECOVER_AT_STOP".to_owned(),
        "hold_each_step".to_owned(),
    ));
    let mut child = fixture_command(&settings, &cut_at(end.position.seq(), g))
        .stdin(Stdio::piped())
        .spawn()
        .expect("the fixture runs");
    let mut stdin = child.stdin.take().expect("stdin");
    let mut stdout = child.stdout.take().expect("stdout");
    let mut lines = tokio::io::BufReader::new(child.stderr.take().expect("stderr")).lines();
    let mut seen = Vec::new();
    let mut steps = 0_u32;
    while let Some(line) = tokio::time::timeout(HELD_BOUND, lines.next_line())
        .await
        .expect("the fixture writes or ends within the deadlock bound")
        .expect("stderr reads")
    {
        if line.starts_with("fbx-recover-at: stop point hold_each_step after ") {
            fbx_test_db::advance_lease_clock(&j.admin, SLOW_STEP).await;
            steps += 1;
            stdin
                .write_all(b"go\n")
                .await
                .expect("the fixture reads on");
        }
        seen.push(line);
    }
    drop(stdin);
    let mut out = String::new();
    stdout.read_to_string(&mut out).await.expect("stdout reads");
    let exit = tokio::time::timeout(HELD_BOUND, child.wait())
        .await
        .expect("the fixture ends within the deadlock bound")
        .expect("an exit status");
    let done = Run {
        code: exit.code(),
        stdout: out,
        stderr: seen.join("\n"),
    };
    assert!(
        SLOW_STEP.saturating_mul(steps) > LEASE,
        "the steps together outlast the lease: {steps} of {SLOW_STEP:?}: {done:?}"
    );
    done.report();
    recovery_is_the_record_after(&j, end, g).await;
}

#[tokio::test]
async fn a_failure_mid_change_leaves_the_database_as_before() {
    let (j, checkpoint, _, _, _) = two_stored_segments().await;
    let before = j.contents().await;
    assert!(
        before.journal.len() > usize::try_from(checkpoint.position.seq()).expect("a length"),
        "rows past the cut, so the delete has work to undo"
    );
    let epoch = j.epoch().await;
    let mut settings = j.fixture_settings(Some(Mode::Verifier));
    settings.push((
        "FBX_RECOVER_AT_STOP".to_owned(),
        "fail_after_delete".to_owned(),
    ));
    run(
        &settings,
        &cut_verified(checkpoint.position.seq(), fresh_generation(), checkpoint),
    )
    .await
    .refused("fail_after_delete");
    assert_eq!(
        j.contents().await,
        before,
        "the change is rolled back whole"
    );
    assert_eq!(j.epoch().await, epoch + 1, "the lease epoch has advanced");
}

#[tokio::test]
async fn a_failed_release_after_commit_exits_3() {
    let (j, end) = one_stored_segment().await;
    let g = fresh_generation();
    let mut settings = j.fixture_settings(Some(Mode::Primary));
    settings.push(("FBX_RECOVER_AT_STOP".to_owned(), "fail_release".to_owned()));
    let done = run(&settings, &cut_at(end.position.seq(), g)).await;
    assert_eq!(done.code, Some(3), "{done:?}");
    let tail = j.tail().await;
    assert_eq!(
        tail.position,
        Position::new(g, end.position.seq() + 1),
        "the recovery is the tail"
    );
    assert!(!j.lease_free().await, "the fixture's lease is still held");
    fbx_test_db::advance_lease_clock(&j.admin, LEASE_GONE).await;
    let mut x = j.exchange(Mode::Primary).await;
    x.serving().await;
    x.stop().await;
}

#[tokio::test]
async fn a_lost_commit_answer_after_the_commit_is_classed_committed() {
    let (j, end) = one_stored_segment().await;
    let g = fresh_generation();
    let mut settings = j.fixture_settings(Some(Mode::Primary));
    settings.push((
        "FBX_RECOVER_AT_STOP".to_owned(),
        "lose_commit_answer".to_owned(),
    ));
    run(&settings, &cut_at(end.position.seq(), g))
        .await
        .report();
    recovery_is_the_record_after(&j, end, g).await;
    assert!(j.lease_free().await, "the lease is released");
    let mut x = j.exchange(Mode::Primary).await;
    x.serving().await;
    x.stop().await;
}

#[tokio::test]
async fn a_lost_commit_answer_before_the_commit_is_classed_not_committed() {
    let (j, end) = one_stored_segment().await;
    let before = j.contents().await;
    let mut settings = j.fixture_settings(Some(Mode::Primary));
    settings.push(held_bound());
    let mut held = held(
        &settings,
        &cut_at(end.position.seq(), fresh_generation()),
        "hold_before_commit",
    )
    .await;
    let pid = held.pid.expect("the stop point names the admin session");
    let owner = j.owner().await;
    held_past_the_production_bound(&owner, pid).await;
    let ended: bool = owner
        .query_one("SELECT pg_terminate_backend($1)", &[&pid])
        .await
        .expect("the backend is ended")
        .get(0);
    assert!(ended, "the fixture's session is ended");
    held.resume().await;
    held.finish().await.refused("not committed");
    assert_eq!(j.contents().await, before, "nothing is changed");
}

/// Makes every commit of a journal row wait, inside `COMMIT`, until the test gives up the
/// advisory lock it holds, and then commit or, with `fail`, roll back.
async fn hold_commits(j: &Journal, fail: bool) -> Client {
    let owner = j.owner().await;
    owner
        .batch_execute(&format!(
            "CREATE TABLE public.test_hold (fail boolean NOT NULL);
             INSERT INTO public.test_hold VALUES ({fail});
             CREATE FUNCTION public.test_hold() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN
                 PERFORM pg_catalog.pg_advisory_xact_lock({HOLD_LOCK});
                 IF (SELECT h.fail FROM public.test_hold h) THEN
                     RAISE EXCEPTION 'the held commit is rolled back';
                 END IF;
                 RETURN NULL;
             END;
             $$;
             CREATE CONSTRAINT TRIGGER test_hold AFTER INSERT ON public.journal
                 DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION public.test_hold();"
        ))
        .await
        .expect("the hold");
    let holder = j.owner().await;
    holder
        .execute("SELECT pg_advisory_lock($1)", &[&HOLD_LOCK])
        .await
        .expect("the advisory lock");
    holder
}

/// The fixture's session bound while a test holds its commit open: long enough for any
/// orchestration, and still a bound, so a deadlock fails the test.
const HELD_BOUND: Duration = Duration::from_mins(1);

/// `HELD_BOUND` as the fixture reads it, in `FBX_RECOVER_AT_BOUND_MS`.
fn held_bound() -> (String, String) {
    (
        "FBX_RECOVER_AT_BOUND_MS".to_owned(),
        HELD_BOUND.as_millis().to_string(),
    )
}

const COMMITTING: &str = "SELECT pid FROM pg_locks WHERE locktype = 'advisory' AND NOT granted \
     AND database = (SELECT oid FROM pg_database WHERE datname = current_database()) \
     AND $1::int IS NULL";
const SETTLING: &str =
    "SELECT a.pid FROM pg_stat_activity a WHERE $1 = ANY(pg_blocking_pids(a.pid))";

/// Waits, with no fixed count of polls, until `sql` names a session; `HELD_BOUND` is only the
/// deadlock bound.
async fn waiting_on(
    owner: &Client,
    sql: &str,
    pid: Option<i32>,
    fixture: &mut tokio::task::JoinHandle<Run>,
) -> i32 {
    tokio::time::timeout(HELD_BOUND, async {
        loop {
            let rows = owner.query(sql, &[&pid]).await.expect("pg_locks");
            if let Some(row) = rows.first() {
                return row.get(0);
            }
            if fixture.is_finished() {
                let run = fixture.await.expect("the fixture's task");
                panic!("the fixture ended before any session waited ({sql}): {run:?}");
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "polls pg_locks every millisecond for a session that waits on a lock"
            )]
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no session waited within the deadlock bound: {sql}"))
}

/// Waits until the held transaction of `pid` is older than the production bound
/// (`fbx_budget::WRITER_TRANSACTION_BOUND`), read on the database's clock, and is still waiting
/// on its lock: the fixture's session bound is then not the production one.
async fn outlives_the_production_bound(owner: &Client, pid: i32) {
    let bound = i64::try_from(fbx_budget::WRITER_TRANSACTION_BOUND.as_millis()).expect("a bound");
    tokio::time::timeout(HELD_BOUND, async {
        loop {
            let row = owner
                .query_opt(
                    "SELECT clock_timestamp() - a.xact_start > $2::bigint * interval '1 millisecond', \
                     EXISTS (SELECT FROM pg_locks l WHERE l.pid = a.pid AND NOT l.granted) \
                     FROM pg_stat_activity a WHERE a.pid = $1",
                    &[&pid, &bound],
                )
                .await
                .expect("pg_stat_activity");
            let Some(row) = row else {
                panic!("the held transaction's session {pid} ended inside the production bound");
            };
            let (older, waiting): (Option<bool>, bool) = (row.get(0), row.get(1));
            assert!(waiting, "the held transaction of {pid} still waits on its lock");
            if older == Some(true) {
                return;
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "polls pg_stat_activity every millisecond until the held transaction is older than the production bound"
            )]
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("the held transaction outlives the production bound within the deadlock bound");
}

/// Waits until the transaction of `pid`, held at a stop point, is older than the production bound
/// (`fbx_budget::WRITER_TRANSACTION_BOUND`), read on the database's clock, with its session still
/// open: what the test does next then cannot depend on how fast it reached the stop point.
async fn held_past_the_production_bound(owner: &Client, pid: i32) {
    let bound = i64::try_from(fbx_budget::WRITER_TRANSACTION_BOUND.as_millis()).expect("a bound");
    tokio::time::timeout(HELD_BOUND, async {
        loop {
            let older: Option<bool> = owner
                .query_opt(
                    "SELECT clock_timestamp() - a.xact_start > $2::bigint * interval '1 millisecond' \
                     FROM pg_stat_activity a WHERE a.pid = $1",
                    &[&pid, &bound],
                )
                .await
                .expect("pg_stat_activity")
                .unwrap_or_else(|| {
                    panic!(
                        "the held transaction's session {pid} ended inside the production bound"
                    )
                })
                .get(0);
            if older == Some(true) {
                return;
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "polls pg_stat_activity every millisecond until the held transaction is older than the production bound"
            )]
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("the held transaction outlives the production bound within the deadlock bound");
}

async fn in_flight(
    fail: bool,
    stop: Option<&str>,
) -> (Journal, Checkpoint, Contents, Generation, Run) {
    let (j, end) = one_stored_segment().await;
    let before = j.contents().await;
    let cutter = socket_cutter(&j.admin).await;
    let holder = hold_commits(&j, fail).await;
    let mut settings = j.fixture_settings(Some(Mode::Primary));
    settings.retain(|(k, _)| k != "FBX_ADMIN_URL");
    settings.push(("FBX_ADMIN_URL".to_owned(), through(&j.admin, cutter.addr)));
    settings.push(held_bound());
    if let Some(stop) = stop {
        settings.push(("FBX_RECOVER_AT_STOP".to_owned(), stop.to_owned()));
    }
    let g = fresh_generation();
    let mut fixture =
        tokio::spawn(async move { run(&settings, &cut_at(end.position.seq(), g)).await });
    let watcher = j.owner().await;
    let committing = waiting_on(&watcher, COMMITTING, None, &mut fixture).await;
    cutter.cut();
    waiting_on(&watcher, SETTLING, Some(committing), &mut fixture).await;
    outlives_the_production_bound(&watcher, committing).await;
    holder
        .execute("SELECT pg_advisory_unlock($1)", &[&HOLD_LOCK])
        .await
        .expect("the advisory lock is given up");
    let done = fixture.await.expect("the fixture's task");
    watcher
        .batch_execute("DROP TRIGGER test_hold ON public.journal")
        .await
        .expect("the hold is taken away");
    (j, end, before, g, done)
}

#[tokio::test]
async fn the_production_bound_ends_a_held_commit() {
    let (j, end) = one_stored_segment().await;
    let before = j.contents().await;
    let holder = hold_commits(&j, false).await;
    let done = j
        .fixture(
            Mode::Primary,
            &cut_at(end.position.seq(), fresh_generation()),
        )
        .await;
    done.refused("timeout");
    let held: bool = holder
        .query_one(
            "SELECT EXISTS (SELECT FROM pg_locks WHERE locktype = 'advisory' AND granted \
             AND pid = pg_backend_pid())",
            &[],
        )
        .await
        .expect("pg_locks")
        .get(0);
    assert!(held, "the test never gave up the held commit's lock");
    holder
        .execute("SELECT pg_advisory_unlock($1)", &[&HOLD_LOCK])
        .await
        .expect("the advisory lock is given up");
    holder
        .batch_execute("DROP TRIGGER test_hold ON public.journal")
        .await
        .expect("the hold is taken away");
    assert_eq!(
        j.contents().await,
        before,
        "the timed-out change left nothing"
    );
}

#[tokio::test]
async fn a_real_commit_error_under_a_stop_point_is_classified() {
    let (j, end, _, g, done) = in_flight(false, Some("lose_commit_answer")).await;
    done.report();
    recovery_is_the_record_after(&j, end, g).await;
    let (j, end) = one_stored_segment().await;
    let cutter = socket_cutter(&j.admin).await;
    let holder = hold_commits(&j, false).await;
    let mut settings = j.fixture_settings(Some(Mode::Primary));
    settings.retain(|(k, _)| k != "FBX_ADMIN_URL");
    settings.push(("FBX_ADMIN_URL".to_owned(), through(&j.admin, cutter.addr)));
    settings.push(held_bound());
    settings.push((
        "FBX_RECOVER_AT_STOP".to_owned(),
        "lose_commit_answer_and_reconnect".to_owned(),
    ));
    let mut fixture = tokio::spawn(async move {
        run(&settings, &cut_at(end.position.seq(), fresh_generation())).await
    });
    let watcher = j.owner().await;
    waiting_on(&watcher, COMMITTING, None, &mut fixture).await;
    cutter.cut();
    let done = fixture.await.expect("the fixture's task");
    assert_eq!(
        done.code,
        Some(4),
        "a real commit error is unknown, not refused: {done:?}"
    );
    holder
        .execute("SELECT pg_advisory_unlock($1)", &[&HOLD_LOCK])
        .await
        .expect("the advisory lock is given up");
    watcher
        .batch_execute("DROP TRIGGER test_hold ON public.journal")
        .await
        .expect("the hold is taken away");
}

#[tokio::test]
async fn an_in_flight_commit_is_waited_out_before_it_is_classed() {
    let (j, end, _, g, done) = in_flight(false, None).await;
    done.report();
    recovery_is_the_record_after(&j, end, g).await;
    assert_eq!(
        j.tail().await.position,
        Position::new(g, end.position.seq() + 1)
    );
    let (j, _, before, _, done) = in_flight(true, None).await;
    done.refused("not committed");
    assert_eq!(
        j.contents().await,
        before,
        "the rolled-back change left nothing"
    );
}

#[tokio::test]
async fn an_unreadable_outcome_exits_4_with_the_query() {
    let (j, end) = one_stored_segment().await;
    let mut settings = j.fixture_settings(Some(Mode::Primary));
    settings.push((
        "FBX_RECOVER_AT_STOP".to_owned(),
        "lose_commit_answer_and_reconnect".to_owned(),
    ));
    let done = run(&settings, &cut_at(end.position.seq(), fresh_generation())).await;
    assert_eq!(done.code, Some(4), "{done:?}");
    assert!(
        done.stderr.contains(
            "BEGIN; SELECT 1 FROM public.lease WHERE id = 1 FOR UPDATE; SELECT seq, encode(generation, 'hex') FROM public.journal ORDER BY seq DESC LIMIT 1; COMMIT;"
        ),
        "standard error holds the lock-then-read transaction: {done:?}"
    );
}

#[tokio::test]
async fn the_exchange_restarts_at_once_after_the_fixture() {
    let (j, end) = one_stored_segment().await;
    let g = fresh_generation();
    j.fixture(Mode::Primary, &cut_at(end.position.seq(), g))
        .await
        .report();
    assert!(
        j.lease_free().await,
        "the fixture gives the lease back, so no lease wait is due"
    );
    let epoch = j.epoch().await;
    let started = tokio::time::Instant::now();
    let mut x = j.exchange(Mode::Primary).await;
    x.serving().await;
    assert!(
        started.elapsed() < fbx_budget::MIN_LEASE,
        "the exchange serves before any lease could lapse: {:?}",
        started.elapsed()
    );
    assert_eq!(j.epoch().await, epoch + 1, "it took the next epoch");
    assert_eq!(
        j.record(end.position.seq() + 1).await.position.generation(),
        g
    );
    x.stop().await;
}

#[tokio::test]
async fn the_custody_lease_token_only_rises_across_a_recovery() {
    let j = journal().await;
    let mut x = j.exchange(Mode::Primary).await;
    x.serving().await;
    let holder1 = "00000000000000000000000000000001";
    let holder2 = "00000000000000000000000000000002";
    let (status, granted) = j
        .custody_post(
            &mut x,
            "/internal/v1/lease",
            serde_json::json!({"holder": holder1}),
        )
        .await;
    assert_eq!(status, 200, "{granted}");
    let before = granted["token"].as_i64().expect("a token");
    x.stop().await;
    j.fixture(
        Mode::Primary,
        &cut_at(j.stored_end().await, fresh_generation()),
    )
    .await
    .report();
    assert_eq!(
        custody_row(&j).await,
        (before, Some(holder1.to_owned())),
        "the recovery leaves the old holder and token on the row"
    );
    let mut x = j.exchange(Mode::Primary).await;
    x.serving().await;
    stale_write_is_refused(&j, &mut x, holder1, before).await;
    assert_eq!(
        custody_row(&j).await,
        (before, Some(holder1.to_owned())),
        "the old holder and token are still on the row when its write is refused"
    );
    x.stop().await;
    clear_custody_holder(&j).await;
    let mut x = j.exchange(Mode::Primary).await;
    x.serving().await;
    let (status, answer) = j
        .custody_post(
            &mut x,
            "/internal/v1/lease",
            serde_json::json!({"holder": holder2}),
        )
        .await;
    assert_eq!(
        status, 200,
        "the cleared lease is granted at once: {answer}"
    );
    let after = answer["token"].as_i64().expect("a token");
    assert!(after > before, "the token rose: {before} then {after}");
    stale_write_is_refused(&j, &mut x, holder1, before).await;
    x.stop().await;
}

/// The persisted custody lease row: its token and holder.
async fn custody_row(j: &Journal) -> (i64, Option<String>) {
    let row = j
        .owner()
        .await
        .query_one(
            "SELECT token, replace(holder::text, '-', '') FROM public.custody_lease WHERE id = 1",
            &[],
        )
        .await
        .expect("the custody lease row");
    (row.get(0), row.get(1))
}

async fn stale_write_is_refused(j: &Journal, x: &mut Exchange, holder: &str, token: i64) {
    let (status, stale) = j
        .custody_post(
            x,
            "/internal/v1/address",
            serde_json::json!({
                "holder": holder,
                "token": token,
                "account": "00000000000000000000000000000009",
                "rail": RAIL,
                "address": house(9),
            }),
        )
        .await;
    assert_eq!(
        (status, stale["code"].as_str()),
        (409, Some("lease")),
        "the old token's write is refused: {stale}"
    );
}

/// Ends the old custody holder's lease on the row, as its lapse would, without waiting out the
/// restart's custody grace; the token is left as it is.
async fn clear_custody_holder(j: &Journal) {
    let cleared = j
        .owner()
        .await
        .execute(
            "UPDATE public.custody_lease SET holder = NULL WHERE id = 1 AND holder IS NOT NULL",
            &[],
        )
        .await
        .expect("the custody lease row");
    assert_eq!(cleared, 1, "the old holder is on the row until cleared");
}

#[tokio::test]
async fn two_urls_naming_different_databases_are_refused() {
    let mainnet = journal_with(Some((MAINNET_LINES, 0, 28))).await;
    let (a, a_end) = one_stored_segment().await;
    let (b, _) = one_stored_segment().await;
    for (journal, admin) in [(&mainnet, &a), (&a, &b), (&b, &a)] {
        let before = (journal.contents().await, admin.contents().await);
        let epochs = (journal.epoch().await, admin.epoch().await);
        let mut settings = admin.fixture_settings(Some(Mode::Primary));
        settings.retain(|(k, _)| k != "FBX_JOURNAL_URL");
        settings.push(("FBX_JOURNAL_URL".to_owned(), journal.url.clone()));
        run(&settings, &cut_at(a_end.position.seq(), fresh_generation()))
            .await
            .refused("different databases");
        assert_eq!(
            (journal.contents().await, admin.contents().await),
            before,
            "neither database changes"
        );
        assert_eq!(
            (journal.epoch().await, admin.epoch().await),
            epochs,
            "neither lease epoch moves"
        );
    }
}

#[tokio::test]
async fn a_non_unicode_argument_exits_2() {
    use std::os::unix::ffi::OsStringExt as _;
    let out = tokio::time::timeout(
        Duration::from_mins(1),
        Command::new(env!("CARGO_BIN_EXE_fbx-recover-at"))
            .env_clear()
            .envs([
                ("FBX_JOURNAL_URL", "postgres://unused@127.0.0.1:1/unused"),
                ("FBX_ADMIN_URL", "postgres://unused@127.0.0.1:1/unused"),
                ("FBX_BUCKET", "unused"),
                ("FBX_ENVIRONMENT", "certification"),
                ("FBX_RETENTION_DAYS", "1"),
                ("FBX_ARCHIVE_EXPIRY_DAYS", "2"),
            ])
            .arg("--at")
            .arg(std::ffi::OsString::from_vec(vec![b'1', 0xff]))
            .args(["--generation", &"0".repeat(32)])
            .stdin(Stdio::null())
            .output(),
    )
    .await
    .expect("the fixture ends within 60 s")
    .expect("the fixture runs");
    let run = Run {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    };
    run.refused("not Unicode");
}

#[test]
fn the_production_build_has_no_fixture_binary() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let cargo = std::env::var("CARGO").expect("cargo runs the tests");
    let out = std::process::Command::new(cargo)
        .args([
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--offline",
        ])
        .current_dir(manifest)
        .output()
        .expect("cargo metadata runs");
    assert!(out.status.success(), "{out:?}");
    let metadata: serde_json::Value = serde_json::from_slice(&out.stdout).expect("metadata");
    let targets = metadata["packages"]
        .as_array()
        .expect("packages")
        .iter()
        .find(|p| p["name"] == "fbx-api")
        .expect("fbx-api")["targets"]
        .clone();
    let fixture = targets
        .as_array()
        .expect("targets")
        .iter()
        .find(|t| t["name"] == "fbx-recover-at")
        .expect("the fixture's target");
    assert_eq!(
        fixture["required-features"],
        serde_json::json!(["test-util"]),
        "the fixture is built only with test-util: {fixture}"
    );
    let dockerfile =
        std::fs::read_to_string(manifest.join("../../Dockerfile")).expect("the Dockerfile");
    let builds: Vec<&str> = dockerfile
        .lines()
        .filter(|line| line.contains("cargo build"))
        .collect();
    assert_eq!(builds.len(), 1, "one build in the image: {builds:?}");
    let words: Vec<&str> = builds[0].split_whitespace().collect();
    assert!(
        words.windows(2).any(|w| w == ["--bin", "fbx-exchange"])
            && !words
                .iter()
                .any(|w| w.starts_with("--features") || *w == "--all-features" || *w == "--bins"),
        "the image builds only the exchange, with no features: {}",
        builds[0]
    );
}

#[test]
fn the_runbook_says_a_primary_test_journal_ends_at_a_region_loss() {
    let runbook = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/pilot-runbook.md"),
    )
    .expect("the runbook");
    let words = runbook.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        words.contains(
            "A test journal that ran with `FBX_BACKUP_POSITION=primary` is never recovered from backup: a region loss ends it (spec 1c, 'The recovery cut')."
        ),
        "the runbook's Operating the pilot section holds the line"
    );
}
