#![doc = "The `fbx-exchange` binary run as deployed: it reads its settings from the environment and fails without them, serves the API, reads chrony for its clock, takes Coinbase's level-1 book over verified TLS as the reference, and seals on its schedule (spec 1 part 2, \"The server loop\"). It writes nothing until its clock is trusted, at a launch or a restart, draws its own generation at a launch, refuses a chronyc that gives no line, a database that never answers and a setting that is empty or not Unicode, and serves the faucet only in certification (rule 16)."]

use std::net::SocketAddr;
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
use fbx_api::keys::Keys;
use fbx_api::parse_book;
use fbx_io::{JournalDb, install};
use fbx_journal::{Body, MAX_JSON_INT, Record, SkipReason};
use fbx_test_db::Dropped;
use rand::RngExt;
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio_postgres::{Client, NoTls};

/// The one list of internal calls the acceptance matrix runs (spec 1o Done when 15).
mod house_journey;
mod internal_calls;
/// A test journal launched with rails by `FBX_LAUNCH_TERMS` (spec 1z).
mod launch_terms;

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

fn book_at(time: OffsetDateTime) -> String {
    let time = time.format(&Rfc3339).expect("an RFC 3339 time");
    format!(
        "{{\"bids\":[[\"80617.64\",\"1\",1]],\"asks\":[[\"80665.16\",\"1\",1]],\"auction_mode\":false,\"time\":\"{time}\"}}"
    )
}

fn book_now() -> String {
    book_at(OffsetDateTime::now_utc())
}

fn book_a_minute_old() -> String {
    book_at(OffsetDateTime::now_utc() - Duration::from_mins(1))
}

async fn feed() -> (String, String) {
    feed_serving(book_now).await
}

async fn feed_serving(book: fn() -> String) -> (String, String) {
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
        get(move || async move { book() }),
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

fn write(dir: &Path, name: &str, contents: &str) -> PathBuf {
    let path = dir.join(name);
    let next = dir.join(format!(".{name}.next"));
    std::fs::write(&next, contents).expect("a file");
    std::fs::rename(&next, &path).expect("the file replaced whole");
    path
}

fn leap_line() -> String {
    SYNCED
        .replace("0.000000412", "0.000000999")
        .replace("Normal", "Insert second")
}

const LEASE_GONE: Duration = fbx_budget::MIN_LEASE.saturating_add(Duration::from_millis(500));

fn is_leap_fault(body: &Body) -> bool {
    matches!(body, Body::ClockSample { offset_ns, error_ns, .. } if *error_ns == MAX_JSON_INT && *offset_ns == -999)
}

fn chronyc(dir: &Path, line: &str) -> PathBuf {
    write(dir, "tracking", &format!("{line}\n"));
    write(dir, "mode", "answer\n");
    write(dir, "exit", "0\n");
    let program = dir.join("chronyc");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/chronyc");
    std::os::unix::fs::symlink(fixture, &program).expect("a link to the fixture");
    program
}

const LISTEN_SETTINGS: [&str; 4] = [
    "FBX_LISTEN",
    "FBX_CUSTODY_LISTEN",
    "FBX_OPERATOR_LISTEN",
    "FBX_VERIFIER_LISTEN",
];

struct Stdout {
    announced: Vec<(
        &'static str,
        tokio::sync::watch::Receiver<Option<SocketAddr>>,
    )>,
    lines: Option<tokio::task::JoinHandle<Vec<String>>>,
}

struct Exchange {
    child: Child,
    stdout: Stdout,
    journal_url: String,
    role: String,
    dir: tempfile::TempDir,
    settings: Vec<(String, String)>,
    _databases: [Dropped; 2],
}

async fn exchange(tracking: &str) -> Exchange {
    exchange_with(tracking, &[]).await
}

async fn exchange_with(tracking: &str, overrides: &[(&str, &str)]) -> Exchange {
    exchange_without(tracking, overrides, &[]).await
}

fn spawn(settings: &[(String, String)]) -> (Child, Stdout) {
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
    let lines = tokio::spawn(async move {
        let mut lines = tokio::io::BufReader::new(out).lines();
        let mut kept = Vec::new();
        while let Ok(Some(line)) = lines.next_line().await {
            let mut words = line.split(' ');
            if let (Some("listening"), Some(name), Some(address), None) =
                (words.next(), words.next(), words.next(), words.next())
                && let Some((_, sender)) = senders.iter().find(|(setting, _)| *setting == name)
                && let Ok(address) = address.parse()
            {
                sender.send_replace(Some(address));
            }
            kept.push(line);
        }
        kept
    });
    (
        child,
        Stdout {
            announced,
            lines: Some(lines),
        },
    )
}

async fn exchange_without(
    tracking: &str,
    overrides: &[(&str, &str)],
    removed: &[&str],
) -> Exchange {
    let tag: u64 = rand::rng().random();
    let (journal_admin, journal_db) = database(tag, "journal").await;
    let mut admin = connect(&journal_admin).await;
    let role = format!("fbx_writer_{tag:016x}");
    let password = format!("pw{tag:016x}");
    install(&mut admin, &role, &password)
        .await
        .expect("install");
    let journal_url = with_role(&journal_admin, &role, &password);
    let bucket = bucket(tag).await;
    let dir = tempfile::tempdir().expect("a directory");
    exchange_on(
        tracking,
        (journal_url, role),
        bucket,
        (tag, journal_db),
        dir,
        (overrides, removed),
    )
    .await
}

async fn exchange_on(
    tracking: &str,
    journal: (String, String),
    bucket: String,
    (tag, journal_db): (u64, Dropped),
    dir: tempfile::TempDir,
    changes: (&[(&str, &str)], &[&str]),
) -> Exchange {
    let keys = database(tag, "identity").await;
    exchange_with_keys(tracking, journal, bucket, (journal_db, keys), dir, changes).await
}

async fn exchange_with_keys(
    tracking: &str,
    (journal_url, role): (String, String),
    bucket: String,
    (journal_db, (keys_url, keys_db)): (Dropped, (String, Dropped)),
    dir: tempfile::TempDir,
    (overrides, removed): (&[(&str, &str)], &[&str]),
) -> Exchange {
    let (feed_url, ca) = feed().await;
    let master = write(dir.path(), "master.key", &"ab".repeat(32));
    let ca = write(dir.path(), "feed-ca.pem", &ca);
    let chronyc = chronyc(dir.path(), tracking);
    let path = |p: &Path| p.display().to_string();
    let mut settings: Vec<(String, String)> = [
        ("FBX_JOURNAL_URL", journal_url.clone()),
        ("FBX_KEYS_URL", keys_url),
        ("FBX_MASTER_KEY_FILE", path(&master)),
        ("FBX_BUCKET", bucket),
        ("FBX_ENVIRONMENT", "certification".to_owned()),
        ("FBX_RETENTION_DAYS", "1".to_owned()),
        ("FBX_ARCHIVE_EXPIRY_DAYS", "2".to_owned()),
        ("FBX_LISTEN", "127.0.0.1:0".to_owned()),
        ("FBX_SEAL_INTERVAL_MS", "1000".to_owned()),
        ("FBX_BACKUP_POSITION", "primary".to_owned()),
        ("FBX_FEED_URL", feed_url),
        ("FBX_FEED_CA", path(&ca)),
        ("FBX_CHRONYC", path(&chronyc)),
        ("FBX_S3_PATH_STYLE", "1".to_owned()),
        ("AWS_ENDPOINT_URL", env("FBX_TEST_S3_ENDPOINT")),
        ("AWS_ACCESS_KEY_ID", env("FBX_TEST_S3_ACCESS_KEY")),
        ("AWS_SECRET_ACCESS_KEY", env("FBX_TEST_S3_SECRET_KEY")),
        ("AWS_REGION", "us-east-1".to_owned()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect();
    for (name, value) in overrides {
        settings.retain(|(k, _)| k != name);
        settings.push(((*name).to_owned(), (*value).to_owned()));
    }
    let production = settings
        .iter()
        .any(|(k, v)| k == "FBX_ENVIRONMENT" && v == "production");
    if production
        && !overrides
            .iter()
            .any(|(k, _)| *k == "FBX_ARCHIVE_EXPIRY_DAYS")
    {
        settings.retain(|(k, _)| k != "FBX_ARCHIVE_EXPIRY_DAYS");
    }
    settings.retain(|(k, _)| !removed.contains(&k.as_str()));
    let (child, stdout) = spawn(&settings);
    Exchange {
        child,
        stdout,
        journal_url,
        role,
        dir,
        settings,
        _databases: [journal_db, keys_db],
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

async fn markets_answer(addr: SocketAddr) -> Option<(u16, String)> {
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

impl Exchange {
    async fn start_again(&mut self, tracking: &str) {
        fbx_test_db::advance_lease_clock(&self.journal_admin(), LEASE_GONE).await;
        self.set_tracking(tracking);
        self.respawn();
    }

    fn respawn(&mut self) {
        let (child, stdout) = spawn(&self.settings);
        self.child = child;
        self.stdout = stdout;
    }

    fn announced(&self, name: &str) -> Option<SocketAddr> {
        let (_, announced) = self
            .stdout
            .announced
            .iter()
            .find(|(setting, _)| *setting == name)
            .unwrap_or_else(|| panic!("{name} is not a listen setting"));
        *announced.borrow()
    }

    async fn listening(&mut self, name: &str) -> SocketAddr {
        for _ in 0..300 {
            if let Some(address) = self.announced(name) {
                return address;
            }
            if let Some(report) = self.died().await {
                panic!("{name}: {report}");
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "polls every 100 ms until the child prints the address or dies"
            )]
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let report = self.killed().await;
        panic!("never announced {name} {report}");
    }

    async fn addr(&mut self) -> SocketAddr {
        self.listening("FBX_LISTEN").await
    }

    async fn printed(&mut self) -> Vec<String> {
        let lines = self.stdout.lines.take().expect("stdout is read out once");
        tokio::time::timeout(Duration::from_secs(30), lines)
            .await
            .expect("stdout ends within 30 s of the exit")
            .expect("the stdout task")
    }

    async fn exit(&mut self) -> String {
        let exit = tokio::time::timeout(Duration::from_secs(30), self.child.wait())
            .await
            .expect("it exits within 30 s")
            .expect("an exit status");
        assert!(!exit.success());
        let mut stderr = String::new();
        self.child
            .stderr
            .take()
            .expect("stderr")
            .read_to_string(&mut stderr)
            .await
            .expect("stderr reads");
        stderr
    }

    async fn post_faucet(&self) -> Option<u16> {
        let addr = self.announced("FBX_LISTEN")?;
        let mut stream = tokio::net::TcpStream::connect(addr).await.ok()?;
        stream
            .write_all(
                b"POST /v1/faucet HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await
            .ok()?;
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).await.ok()?;
        let text = String::from_utf8_lossy(&answer);
        text.split_whitespace().nth(1)?.parse().ok()
    }

    async fn serving(&mut self) {
        self.serving_through(&[]).await;
    }

    async fn serving_after_a_killed_writer(&mut self) {
        self.serving_through(&["records_unavailable", "resuming"])
            .await;
    }

    async fn serving_through(&mut self, outages: &[&str]) {
        for _ in 0..300 {
            if let Some(addr) = self.announced("FBX_LISTEN")
                && let Some((status, code)) = markets_answer(addr).await
            {
                if status == 200 {
                    return;
                }
                assert!(
                    status == 503 && outages.contains(&code.as_str()),
                    "the markets route answers 200, or 503 {outages:?} while a start archives what a killed writer left or journals the seals it missed: {status} {code}"
                );
            }
            if let Ok(Some(exit)) = self.child.try_wait() {
                let mut stderr = String::new();
                if let Some(mut out) = self.child.stderr.take() {
                    out.read_to_string(&mut stderr).await.expect("stderr reads");
                }
                panic!("the binary exited: {exit}: {stderr}");
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "polls every 100 ms until the child serves or exits; 300 polls are the failure bound"
            )]
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the binary never served");
    }

    fn journal_admin(&self) -> String {
        let base = env("FBX_TEST_DATABASE_URL");
        let (prefix, _) = base.rsplit_once('/').expect("a URL with a database");
        let (_, name) = self
            .journal_url
            .rsplit_once('/')
            .expect("a URL with a database");
        format!("{prefix}/{name}")
    }

    fn signal(&self, name: &str) {
        let pid = self.child.id().expect("the process runs");
        let sent = std::process::Command::new("kill")
            .arg(format!("-{name}"))
            .arg(pid.to_string())
            .status()
            .expect("kill runs");
        assert!(sent.success(), "kill -{name} {pid}: {sent}");
    }

    async fn exits_cleanly(&mut self) {
        let exit = tokio::time::timeout(Duration::from_secs(30), self.child.wait())
            .await
            .expect("it exits within 30 s")
            .expect("an exit status");
        let mut stderr = String::new();
        self.child
            .stderr
            .take()
            .expect("stderr")
            .read_to_string(&mut stderr)
            .await
            .expect("stderr reads");
        assert!(exit.success(), "{exit}: {stderr}");
    }

    fn set_tracking(&self, line: &str) {
        write(self.dir.path(), "tracking", &format!("{line}\n"));
        write(self.dir.path(), "mode", "answer\n");
    }

    fn hang_chrony(&self) {
        write(self.dir.path(), "mode", "hang\n");
    }

    async fn died(&mut self) -> Option<String> {
        let exit = self.child.try_wait().expect("the child")?;
        let Some(mut out) = self.child.stderr.take() else {
            return Some(format!("the binary exited: {exit}"));
        };
        let mut stderr = String::new();
        out.read_to_string(&mut stderr).await.expect("stderr reads");
        Some(format!("the binary exited: {exit}: {stderr}"))
    }

    async fn wait_for<F: Fn(&[Record]) -> bool>(&mut self, what: &str, ok: F) -> Vec<Record> {
        for _ in 0..100 {
            let records = self.records().await;
            if ok(&records) {
                return records;
            }
            if let Some(report) = self.died().await {
                panic!("{what}: {report}");
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "polls the archive every 100 ms until the records match or the child dies"
            )]
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let report = self.killed().await;
        panic!("not within 10 s: {what} {report}");
    }

    async fn killed(&mut self) -> String {
        self.child.start_kill().expect("the kill");
        self.child.wait().await.expect("an exit status");
        self.died().await.expect("a killed child has exited")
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
    let records = x
        .wait_for("two seals", |records| {
            records
                .iter()
                .filter(|r| matches!(r.body, Body::Seal { .. }))
                .count()
                >= 2
        })
        .await;
    let mid = parse_book(book_now().as_bytes())
        .expect("the served book parses")
        .expect("a quote")
        .mid;
    let references: Vec<_> = records
        .iter()
        .filter_map(|r| match &r.body {
            Body::Seal { reference, .. } => Some(*reference),
            _ => None,
        })
        .collect();
    assert!(references.iter().all(|r| *r == Some(mid)), "{references:?}");
    let lateness: Vec<u64> = records
        .iter()
        .filter_map(|r| match &r.body {
            Body::Seal { scheduled, .. } => Some(r.time.get().checked_sub(scheduled.get())),
            _ => None,
        })
        .collect::<Option<_>>()
        .expect("no seal stamped before its scheduled time");
    assert!(
        lateness.iter().all(|l| *l < 2_000_000),
        "each seal stamped within its interval plus the lease check: {lateness:?}"
    );
    let scheduled: Vec<u64> = records
        .iter()
        .filter_map(|r| match &r.body {
            Body::Seal { scheduled, .. }
            | Body::SealSkipped {
                scheduled,
                reason: SkipReason::Late,
            } => Some(scheduled.get()),
            _ => None,
        })
        .collect();
    assert!(
        scheduled.windows(2).all(|w| w[1] == w[0] + 1_000_000),
        "a seal, or a late skip, each second: {scheduled:?}"
    );
    assert!(
        !records.iter().any(|r| matches!(
            r.body,
            Body::SealSkipped { reason, .. } if reason != SkipReason::Late
        )),
        "nothing skipped for the clock or records on a synced clock"
    );
}

#[tokio::test]
async fn the_deployed_settings_with_primary_backup_serve_markets() {
    let mut x = exchange(SYNCED).await;
    assert!(
        x.settings
            .iter()
            .any(|(name, value)| name.as_str() == "FBX_BACKUP_POSITION"
                && value.as_str() == "primary"),
        "the deployed settings name the primary backup position"
    );
    x.serving().await;
}

#[tokio::test]
async fn a_new_journal_is_launched_only_once_chrony_is_trusted() {
    let mut x = exchange(UNSYNCED).await;
    #[expect(
        clippy::disallowed_methods,
        reason = "gives the child on an unsynced clock 3 s in which it must launch nothing"
    )]
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(
        x.records().await.is_empty(),
        "no launch on an untrusted clock"
    );
    assert_eq!(x.announced("FBX_LISTEN"), None, "not serving yet");
    assert_eq!(x.died().await, None, "it waits, it does not exit");
    x.set_tracking(SYNCED);
    x.serving().await;
    let records = x
        .wait_for("a seal", |r| {
            r.iter().any(|rec| matches!(rec.body, Body::Seal { .. }))
        })
        .await;
    assert!(matches!(records[0].body, Body::Launch { .. }));
}

#[tokio::test]
async fn a_launch_while_chrony_announces_a_leap_second_waits_until_it_is_normal() {
    let mut x = exchange(&leap_line()).await;
    let stderr = x.child.stderr.take().expect("stderr");
    let mut lines = tokio::io::BufReader::new(stderr).lines();
    let waited = tokio::time::timeout(Duration::from_secs(40), async {
        while let Ok(Some(line)) = lines.next_line().await {
            if line.contains("launch_waits_for_trusted_clock") {
                return true;
            }
        }
        false
    })
    .await;
    assert_eq!(
        waited,
        Ok(true),
        "the binary says it waits for a trusted clock"
    );
    assert!(
        x.records().await.is_empty(),
        "no launch while a leap second is announced"
    );
    assert_eq!(x.announced("FBX_LISTEN"), None, "not serving yet");
    assert_eq!(x.died().await, None, "it waits, it does not exit");
    x.set_tracking(SYNCED);
    x.serving().await;
    let records = x
        .wait_for("a seal", |r| {
            r.iter().any(|rec| matches!(rec.body, Body::Seal { .. }))
        })
        .await;
    assert!(matches!(records[0].body, Body::Launch { .. }));
}

async fn panic_of(task: tokio::task::JoinHandle<()>) -> String {
    let Err(stopped) = task.await else {
        panic!("the helper returned instead of failing the test");
    };
    let panic = stopped.try_into_panic().expect("the helper panicked");
    panic
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| panic.downcast_ref::<&str>().map(|m| (*m).to_owned()))
        .expect("a panic message")
}

#[tokio::test]
async fn a_wait_on_an_exited_binary_shows_its_error_output() {
    let refused = [("FBX_LEASE_MS", "0")];
    let mut x = exchange_with(SYNCED, &refused).await;
    let waited = panic_of(tokio::spawn(async move {
        x.wait_for("a record", |r| !r.is_empty()).await;
    }))
    .await;
    assert!(
        waited.contains("exit status") && waited.contains("FBX_LEASE_MS"),
        "wait_for shows the exit and the refusal: {waited}"
    );
    let mut x = exchange_with(SYNCED, &refused).await;
    let archived = panic_of(tokio::spawn(async move {
        launch_archived(&mut x).await;
    }))
    .await;
    assert!(
        archived.contains("exit status") && archived.contains("FBX_LEASE_MS"),
        "launch_archived shows the exit and the refusal: {archived}"
    );
    let mut x = exchange_with(SYNCED, &refused).await;
    let announced = panic_of(tokio::spawn(async move {
        x.addr().await;
    }))
    .await;
    assert!(
        announced.contains("exit status")
            && announced.contains("FBX_LEASE_MS")
            && !announced.contains("never announced"),
        "addr shows the exit and the refusal, not a wait that ran out: {announced}"
    );
    let mut x = exchange_with(SYNCED, &refused).await;
    let asserted = panic_of(tokio::spawn(async move {
        tokio::time::timeout(Duration::from_secs(10), x.child.wait())
            .await
            .expect("it exits")
            .expect("an exit status");
        assert_eq!(x.died().await, None, "it waits, it does not exit");
    }))
    .await;
    assert!(
        asserted.contains("exit status") && asserted.contains("FBX_LEASE_MS"),
        "a died assert shows the exit and the refusal: {asserted}"
    );
    let mut x = exchange_with(SYNCED, &refused).await;
    let stderr = x.child.stderr.take().expect("stderr");
    let exit = tokio::time::timeout(Duration::from_secs(10), x.child.wait())
        .await
        .expect("it exits")
        .expect("an exit status");
    let died = x.died().await.expect("died reports an exited child");
    assert!(
        died.contains(&exit.to_string()) && !died.contains("FBX_LEASE_MS"),
        "with stderr taken, died gives the status alone: {died}"
    );
    drop(stderr);
}

#[tokio::test]
async fn a_wait_that_runs_out_on_a_live_binary_shows_its_error_output() {
    let mut x = exchange(SYNCED).await;
    let waited = panic_of(tokio::spawn(async move {
        x.wait_for("a condition that never holds", |_| false).await;
    }))
    .await;
    assert!(
        waited.contains("not within") && waited.contains("signal: 9 (SIGKILL)"),
        "a wait that runs out kills the binary and shows its exit: {waited}"
    );
}

#[tokio::test]
async fn a_hung_chrony_is_a_fault_the_journal_shows_and_sealing_resumes_after_it() {
    let mut x = exchange(SYNCED).await;
    x.serving().await;
    x.wait_for("a seal", |r| {
        r.iter().any(|rec| matches!(rec.body, Body::Seal { .. }))
    })
    .await;
    let hung_at = x
        .records()
        .await
        .last()
        .map(|rec| rec.position.seq())
        .expect("records");
    x.hang_chrony();
    let records = x
        .wait_for("a fault sample with no error bound after the hang", |r| {
            r.iter().any(|rec| {
                rec.position.seq() > hung_at
                    && matches!(rec.body, Body::ClockSample { error_ns, .. } if error_ns == MAX_JSON_INT)
            })
        })
        .await;
    let fault_at = records
        .iter()
        .find(|rec| {
            rec.position.seq() > hung_at
                && matches!(rec.body, Body::ClockSample { error_ns, .. } if error_ns == MAX_JSON_INT)
        })
        .map(|rec| rec.position.seq())
        .expect("the fault sample");
    x.wait_for("a time skipped for the clock during the hang", |r| {
        r.iter().any(|rec| {
            rec.position.seq() > fault_at
                && matches!(
                    rec.body,
                    Body::SealSkipped {
                        reason: SkipReason::Clock,
                        ..
                    }
                )
        })
    })
    .await;
    let skipped_at = x
        .records()
        .await
        .last()
        .map(|rec| rec.position.seq())
        .expect("records");
    x.set_tracking(SYNCED);
    x.wait_for("a seal after the fault", |r| {
        r.iter()
            .any(|rec| matches!(rec.body, Body::Seal { .. }) && rec.position.seq() > skipped_at)
    })
    .await;
}

#[tokio::test]
async fn a_leap_second_announced_while_serving_is_a_fault_and_sealing_resumes_after_it() {
    let mut x = exchange(SYNCED).await;
    x.serving().await;
    x.wait_for("a seal", |r| {
        r.iter().any(|rec| matches!(rec.body, Body::Seal { .. }))
    })
    .await;
    let announced_at = x
        .records()
        .await
        .last()
        .map(|rec| rec.position.seq())
        .expect("records");
    x.set_tracking(&leap_line());
    let fault_at = x
        .wait_for(
            "a fault sample with the leap line's offset and no bound",
            |r| {
                r.iter()
                    .any(|rec| rec.position.seq() > announced_at && is_leap_fault(&rec.body))
            },
        )
        .await
        .iter()
        .find(|rec| rec.position.seq() > announced_at && is_leap_fault(&rec.body))
        .map(|rec| rec.position.seq())
        .expect("the fault sample");
    let during = x
        .wait_for(
            "two times skipped for the clock while the leap is announced",
            |r| {
                r.iter()
                    .filter(|rec| {
                        rec.position.seq() > fault_at
                            && matches!(
                                rec.body,
                                Body::SealSkipped {
                                    reason: SkipReason::Clock,
                                    ..
                                }
                            )
                    })
                    .count()
                    >= 2
            },
        )
        .await;
    assert!(
        !during
            .iter()
            .any(|rec| rec.position.seq() > fault_at && matches!(rec.body, Body::Seal { .. })),
        "nothing seals while the leap is announced"
    );
    let skipped_at = during
        .last()
        .map(|rec| rec.position.seq())
        .expect("records");
    x.set_tracking(SYNCED);
    x.wait_for("a seal after the leap", |r| {
        r.iter()
            .any(|rec| matches!(rec.body, Body::Seal { .. }) && rec.position.seq() > skipped_at)
    })
    .await;
}

#[tokio::test]
async fn a_writer_that_loses_its_database_stops_the_process() {
    let mut x = exchange(SYNCED).await;
    x.serving().await;
    let base = env("FBX_TEST_DATABASE_URL");
    connect(&base)
        .await
        .execute(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE usename = $1",
            &[&x.role],
        )
        .await
        .expect("the writer's sessions end");
    let stderr = x.exit().await;
    assert!(
        stderr.contains("the writer stopped: ") || stderr.contains("FBX_JOURNAL_URL: "),
        "the process names the lost database: {stderr}"
    );
    assert!(
        !stderr.contains("its lease lapsed or the service task ended"),
        "the cause is the database's, not the fallback: {stderr}"
    );
}

#[tokio::test]
async fn plain_http_on_a_public_interface_is_refused() {
    let mut x = exchange_with(SYNCED, &[("FBX_LISTEN", "0.0.0.0:0")]).await;
    let exit = tokio::time::timeout(Duration::from_secs(10), x.child.wait())
        .await
        .expect("it exits")
        .expect("an exit status");
    assert!(!exit.success());
    let mut stderr = String::new();
    x.child
        .stderr
        .take()
        .expect("stderr")
        .read_to_string(&mut stderr)
        .await
        .expect("stderr reads");
    assert!(stderr.contains("loopback"), "{stderr}");
}

#[tokio::test]
async fn a_setting_that_cannot_work_is_refused_at_start() {
    let dir = tempfile::tempdir().expect("a directory");
    let not_pem = write(dir.path(), "not.pem", "not a certificate\n");
    let not_pem = not_pem.display().to_string();
    for (name, value) in [
        ("FBX_RATE", "0"),
        ("FBX_LEASE_MS", "0"),
        ("FBX_LEASE_MS", "9999"),
        ("FBX_LEASE_MS", "14999"),
        ("FBX_S3_PATH_STYLE", "true"),
        ("FBX_BUCKET", ""),
        ("FBX_HOLDER", " "),
        ("FBX_FEED_CA", not_pem.as_str()),
        ("FBX_GENERATION", GENERATION),
    ] {
        let mut x = exchange_with(SYNCED, &[(name, value)]).await;
        let exit = tokio::time::timeout(Duration::from_secs(10), x.child.wait())
            .await
            .expect("it exits")
            .expect("an exit status");
        assert!(!exit.success(), "{name}={value:?}");
        let mut stderr = String::new();
        x.child
            .stderr
            .take()
            .expect("stderr")
            .read_to_string(&mut stderr)
            .await
            .expect("stderr reads");
        assert!(stderr.contains(name), "{name}: {stderr}");
    }
}

#[tokio::test]
async fn bad_backup_settings_are_refused_before_the_lease() {
    for (overrides, named) in [
        (
            &[("FBX_BACKUP_POSITION", "nonsense")][..],
            "FBX_BACKUP_POSITION",
        ),
        (
            &[("FBX_BACKUP_POSITION", "verifier")][..],
            "FBX_BACKUP_BUCKET",
        ),
    ] {
        let mut x = exchange_with(SYNCED, overrides).await;
        let exit = tokio::time::timeout(Duration::from_secs(10), x.child.wait())
            .await
            .expect("it exits")
            .expect("an exit status");
        assert!(!exit.success(), "{named}");
        let mut stderr = String::new();
        x.child
            .stderr
            .take()
            .expect("stderr")
            .read_to_string(&mut stderr)
            .await
            .expect("stderr reads");
        assert!(stderr.contains(named), "{named}: {stderr}");
        let base = env("FBX_TEST_DATABASE_URL");
        let (prefix, _) = base.rsplit_once('/').expect("a URL with a database");
        let (_, name) = x
            .journal_url
            .rsplit_once('/')
            .expect("a URL with a database");
        let epoch: i64 = connect(&format!("{prefix}/{name}"))
            .await
            .query_one("SELECT epoch FROM public.lease WHERE id = 1", &[])
            .await
            .expect("the lease row")
            .get(0);
        assert_eq!(epoch, 0, "{named}: no lease is taken");
    }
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

#[tokio::test]
async fn a_launch_that_waits_longer_than_its_lease_for_a_trusted_clock_still_starts() {
    let mut x = exchange_with(UNSYNCED, &[("FBX_LEASE_MS", "15000")]).await;
    #[expect(
        clippy::disallowed_methods,
        reason = "lets the launch wait on an untrusted clock past the shortest lease (`LEASE_GONE`)"
    )]
    tokio::time::sleep(LEASE_GONE).await;
    let base = env("FBX_TEST_DATABASE_URL");
    let (prefix, _) = base.rsplit_once('/').expect("a URL with a database");
    let (_, name) = x
        .journal_url
        .rsplit_once('/')
        .expect("a URL with a database");
    let epoch: i64 = connect(&format!("{prefix}/{name}"))
        .await
        .query_one("SELECT epoch FROM public.lease WHERE id = 1", &[])
        .await
        .expect("the lease row")
        .get(0);
    assert_eq!(epoch, 0, "no lease is taken while the clock is untrusted");
    x.set_tracking(SYNCED);
    x.serving().await;
    x.wait_for("a seal", |r| {
        r.iter().any(|rec| matches!(rec.body, Body::Seal { .. }))
    })
    .await;
}

#[tokio::test]
async fn a_restart_on_an_untrusted_clock_writes_nothing_until_the_clock_is_trusted() {
    let mut x = exchange_with(SYNCED, &[("FBX_LEASE_MS", "15000")]).await;
    x.serving().await;
    x.wait_for("a seal", |r| {
        r.iter().any(|rec| matches!(rec.body, Body::Seal { .. }))
    })
    .await;
    x.child.kill().await.expect("the first process stops");
    let before = x.records().await.len();
    x.start_again(UNSYNCED).await;
    #[expect(
        clippy::disallowed_methods,
        reason = "gives the restarted child 3 s on an untrusted clock in which it must write nothing"
    )]
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(
        x.records().await.len(),
        before,
        "nothing journaled on an untrusted clock"
    );
    assert_eq!(x.announced("FBX_LISTEN"), None, "not serving yet");
    x.set_tracking(SYNCED);
    x.serving_after_a_killed_writer().await;
}

async fn released_on(signal: &str) {
    let mut x = exchange(SYNCED).await;
    x.serving().await;
    x.signal(signal);
    x.exits_cleanly().await;
    x.respawn();
    x.serving().await;
}

#[tokio::test]
async fn a_terminated_exchange_releases_its_lease_and_the_next_starts_at_once() {
    released_on("TERM").await;
}

#[tokio::test]
async fn an_interrupted_exchange_releases_its_lease_and_the_next_starts_at_once() {
    released_on("INT").await;
}

#[tokio::test]
async fn an_exchange_interrupted_as_soon_as_it_answers_releases_its_lease_and_the_next_starts_at_once()
 {
    let fifos = tempfile::tempdir().expect("a directory");
    let fifo = fifos.path().join("serving");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo")
            .success()
    );
    let pause = format!("serving:{}", fifo.display());
    let mut x = exchange_with(SYNCED, &[("FBX_TEST_PAUSE", pause.as_str())]).await;
    let held = holding(&fifo, fbx_budget::START_BOUND).await;
    x.serving().await;
    x.signal("INT");
    drop(held);
    x.exits_cleanly().await;
    x.settings.retain(|(k, _)| k != "FBX_TEST_PAUSE");
    x.respawn();
    x.serving().await;
}

/// One raw answer: its status, its `Retry-After` in whole seconds if it has one, and its JSON
/// body, or `None` when nothing answers.
async fn told(addr: SocketAddr, method: &str, path: &str) -> Option<(u16, Option<u64>, Value)> {
    let mut stream = tokio::net::TcpStream::connect(addr).await.ok()?;
    stream
        .write_all(
            format!(
                "{method} {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
            )
            .as_bytes(),
        )
        .await
        .ok()?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.ok()?;
    let text = String::from_utf8_lossy(&answer);
    let status = text.split_whitespace().nth(1)?.parse().ok()?;
    let (head, body) = text.split_once("\r\n\r\n")?;
    let retry_after = head.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("retry-after")
            .then(|| value.trim().parse().ok())?
    });
    Some((
        status,
        retry_after,
        serde_json::from_str(body).unwrap_or(Value::Null),
    ))
}

/// Asserts the answers of a process that waits for the lease (plan 1zg C3): `/v1/status` 503
/// `standby`, `/v1/live` 200 `standby`, and every other route 503 `standby`, not applied, each
/// 503 with `Retry-After`.
fn is_standby_refusal((status, retry_after, body): &(u16, Option<u64>, Value)) {
    assert_eq!(
        (
            *status,
            body["code"].as_str(),
            body["outcome"].as_str(),
            retry_after.is_some_and(|s| s >= 1)
        ),
        (503, Some("standby"), Some("not_applied"), true),
        "a standby refuses with 503 standby, not applied, and Retry-After: {status} {retry_after:?} {body}"
    );
}

async fn answers_standby(x: &mut Exchange) {
    let addr = x.addr().await;
    let mut status = None;
    for _ in 0..300 {
        status = told(addr, "GET", "/v1/status").await;
        if status.is_some() {
            break;
        }
        if let Some(report) = x.died().await {
            panic!("the standby must wait for the lease, not exit: {report}");
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "polls every 100 ms until the standby answers or dies; 300 polls are the failure bound"
        )]
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let status = status.expect("the standby answers /v1/status");
    is_standby_refusal(&status);
    assert_eq!(status.2["state"], "standby", "{}", status.2);
    let live = told(addr, "GET", "/v1/live").await.expect("live answers");
    assert_eq!(
        (live.0, live.2),
        (200, json!({"state": "standby"})),
        "live answers 200 standby"
    );
    for (method, path) in [
        ("GET", "/v1/markets"),
        ("POST", "/v1/orders"),
        ("GET", "/v1/backup-position"),
        ("GET", "/auth/sessions/whoami"),
    ] {
        is_standby_refusal(&told(addr, method, path).await.expect("an answer"));
    }
}

async fn lease_row(x: &Exchange) -> (i64, String) {
    let admin = connect(&x.journal_admin()).await;
    let row = admin
        .query_one("SELECT epoch, holder FROM lease WHERE id = 1", &[])
        .await
        .expect("the lease row");
    (row.get(0), row.get(1))
}

impl Exchange {
    /// Starts a second process on these settings under its own `FBX_HOLDER`; from then on this
    /// fixture drives the new process, and the first one's child and stdout come back.
    fn beside(&mut self, holder: &str) -> (Child, Stdout) {
        self.settings.retain(|(k, _)| k != "FBX_HOLDER");
        self.settings
            .push(("FBX_HOLDER".to_owned(), holder.to_owned()));
        let (child, stdout) = spawn(&self.settings);
        (
            std::mem::replace(&mut self.child, child),
            std::mem::replace(&mut self.stdout, stdout),
        )
    }

    async fn serving_after_standby(&mut self) {
        self.serving_through(&["standby", "records_unavailable", "resuming"])
            .await;
    }
}

#[tokio::test]
async fn a_successor_waits_for_a_killed_writers_lease_and_serves() {
    let mut x = exchange_with(SYNCED, &[("FBX_HOLDER", "writer-a")]).await;
    x.serving().await;
    let (key, _) = made_key(&x, &["create", "--account", "new", "--scope", "trade"]).await;
    let (status, v) = signed(x.addr().await, &key, 1, ("POST", "/v1/faucet", "")).await;
    assert_eq!(status, 200, "the first writer credits the account: {v}");
    let (epoch, holder) = lease_row(&x).await;
    assert_eq!(holder, "writer-a");
    let (mut writer, _writer_out) = x.beside("standby-b");
    answers_standby(&mut x).await;
    writer.kill().await.expect("the writer is killed");
    let killed = std::time::Instant::now();
    answers_standby(&mut x).await;
    assert_eq!(
        lease_row(&x).await,
        (epoch, "writer-a".to_owned()),
        "the standby does not take a live lease"
    );
    x.serving_after_standby().await;
    let (status, v) = signed(x.addr().await, &key, 2, ("POST", "/v1/orders", ORDER)).await;
    assert_eq!(status, 200, "the new writer accepts an order: {v}");
    let waited = killed.elapsed();
    assert!(
        waited < fbx_budget::MIN_LEASE.saturating_add(fbx_budget::TAKEOVER_BOUND),
        "an order is accepted within the lease and TAKEOVER_BOUND of the kill: {waited:?}"
    );
    assert_eq!(
        lease_row(&x).await,
        (epoch + 1, "standby-b".to_owned()),
        "the standby took the next epoch"
    );
    let report = x.killed().await;
    assert!(
        report.contains(&format!(
            "takeover: epoch {} from writer-a by standby-b",
            epoch + 1
        )),
        "the takeover line names the epoch and the holder it took from: {report}"
    );
}

#[tokio::test]
async fn each_process_takes_the_lease_under_its_own_default_holder() {
    let mut x = exchange(SYNCED).await;
    x.serving().await;
    let (_, first) = lease_row(&x).await;
    x.child.kill().await.expect("the first process stops");
    x.start_again(SYNCED).await;
    x.serving_after_a_killed_writer().await;
    let (_, second) = lease_row(&x).await;
    assert!(
        first.starts_with("fbx-exchange-") && second.starts_with("fbx-exchange-"),
        "with FBX_HOLDER unset, each holder is fbx-exchange-...: {first} {second}"
    );
    assert_ne!(first, second, "two processes never share a holder");
}

#[tokio::test]
async fn a_standby_answers_standby_on_every_listener() {
    let dir = tempfile::tempdir().expect("a directory");
    let setup = verifier_setup(dir.path());
    let overrides: Vec<(&str, &str)> = setup
        .settings
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let mut x = exchange_with(SYNCED, &overrides).await;
    x.serving().await;
    let (_writer, _writer_out) = x.beside("standby-b");
    answers_standby(&mut x).await;
    let public = x.addr().await;
    for path in ["/v1/status", "/v1/live", "/v1/markets"] {
        for method in ["POST", "PUT", "DELETE", "PATCH", "OPTIONS"] {
            let answer = told(public, method, path).await.expect("an answer");
            is_standby_refusal(&answer);
            assert_eq!(
                answer.2["state"], "standby",
                "{method} {path}: {}",
                answer.2
            );
        }
    }
    let head = told(public, "HEAD", "/v1/live").await.expect("an answer");
    assert_eq!(
        (head.0, head.2),
        (200, Value::Null),
        "HEAD /v1/live answers as GET does, with no body"
    );
    for path in ["/v1/status", "/v1/markets"] {
        let (status, retry_after, _) = told(public, "HEAD", path).await.expect("an answer");
        assert_eq!(
            (status, retry_after.is_some_and(|s| s >= 1)),
            (503, true),
            "HEAD {path} is refused with Retry-After"
        );
    }
    let at = internal_listeners(&mut x).await;
    for (client, port, route) in [
        (
            &setup.custody_client,
            at.custody.port(),
            "/internal/v1/lease",
        ),
        (
            &setup.operator_client,
            at.operator.port(),
            "/operator/v1/house_address",
        ),
        (
            &setup.verifier_client,
            at.verifier.port(),
            "/internal/v1/verified_run",
        ),
    ] {
        for (method, path, want) in [
            ("GET", "/v1/status", 503),
            ("GET", "/v1/live", 200),
            ("POST", route, 503),
            ("POST", "/v1/status", 503),
            ("DELETE", "/v1/live", 503),
            ("PUT", "/v1/live", 503),
            ("PATCH", route, 503),
        ] {
            let url = internal_url(port, path);
            let request = client
                .request(
                    reqwest::Method::from_bytes(method.as_bytes()).expect("a method"),
                    &url,
                )
                .header("content-type", "application/json")
                .body("{}");
            let answer = request.send().await.expect("the internal listener answers");
            let status = answer.status().as_u16();
            let retry_after = answer
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok());
            let body: Value =
                serde_json::from_str(&answer.text().await.expect("a body")).expect("a JSON body");
            assert_eq!(status, want, "{method} {path} on {port}: {body}");
            if want == 503 {
                is_standby_refusal(&(status, retry_after, body.clone()));
            }
            if path.starts_with("/v1/") {
                assert_eq!(body["state"], "standby", "{path} on {port}: {body}");
            }
        }
    }
}

#[tokio::test]
async fn a_standby_survives_dead_connections() {
    let mut x = exchange_with(SYNCED, &[("FBX_HOLDER", "writer-a")]).await;
    x.serving().await;
    let (epoch, _) = lease_row(&x).await;
    let (_writer, _writer_out) = x.beside("standby-b");
    answers_standby(&mut x).await;
    for url in [x.journal_admin(), setting(&x, "FBX_KEYS_URL")] {
        let admin = connect(&url).await;
        admin
            .execute(
                "SELECT pg_terminate_backend(pid) FROM pg_stat_activity \
                 WHERE datname = current_database() AND pid <> pg_backend_pid()",
                &[],
            )
            .await
            .expect("every other session of the database is ended");
    }
    answers_standby(&mut x).await;
    fbx_test_db::advance_lease_clock(&x.journal_admin(), LEASE_GONE).await;
    x.serving_after_standby().await;
    assert_eq!(
        lease_row(&x).await,
        (epoch + 1, "standby-b".to_owned()),
        "the standby reconnected and took the lease"
    );
}

const DATABASE_UP: u8 = 0;
const DATABASE_CUT: u8 = 1;
const DATABASE_STARTING: u8 = 2;

/// A database outage between a process and its `PostgreSQL`: forwarding while up; while cut, it
/// drops every connection, those it forwards and each new one at once; while starting, it
/// answers each new connection as `PostgreSQL` does before it accepts sessions, `FATAL 57P03`.
/// It counts the connections it refused.
struct Outage {
    mode: tokio::sync::watch::Sender<u8>,
    refused: std::sync::atomic::AtomicUsize,
}

async fn starting_up(inbound: &mut tokio::net::TcpStream) {
    loop {
        let mut length = [0_u8; 4];
        if inbound.read_exact(&mut length).await.is_err() {
            return;
        }
        let length = usize::try_from(u32::from_be_bytes(length)).expect("a length");
        let mut rest = vec![0_u8; length.saturating_sub(4)];
        if inbound.read_exact(&mut rest).await.is_err() {
            return;
        }
        if rest.get(..4) == Some(&80_877_103_u32.to_be_bytes()[..]) {
            if inbound.write_all(b"N").await.is_err() {
                return;
            }
            continue;
        }
        break;
    }
    let mut fields = Vec::new();
    for (tag, value) in [
        (b'S', "FATAL"),
        (b'V', "FATAL"),
        (b'C', "57P03"),
        (b'M', "the database system is starting up"),
    ] {
        fields.push(tag);
        fields.extend_from_slice(value.as_bytes());
        fields.push(0);
    }
    fields.push(0);
    let mut answer = vec![b'E'];
    answer.extend_from_slice(
        &u32::try_from(fields.len() + 4)
            .expect("a length")
            .to_be_bytes(),
    );
    answer.extend_from_slice(&fields);
    let _: Result<(), _> = inbound.write_all(&answer).await;
}

async fn outage_proxy(upstream: String) -> (SocketAddr, std::sync::Arc<Outage>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let addr = listener.local_addr().expect("an address");
    let outage = std::sync::Arc::new(Outage {
        mode: tokio::sync::watch::channel(DATABASE_UP).0,
        refused: std::sync::atomic::AtomicUsize::new(0),
    });
    let shared = std::sync::Arc::clone(&outage);
    tokio::spawn(async move {
        while let Ok((mut inbound, _)) = listener.accept().await {
            let outage = std::sync::Arc::clone(&shared);
            let upstream = upstream.clone();
            tokio::spawn(async move {
                let mut mode = outage.mode.subscribe();
                let now = *mode.borrow_and_update();
                if now == DATABASE_UP {
                    let Ok(mut out) = tokio::net::TcpStream::connect(upstream).await else {
                        return;
                    };
                    tokio::select! {
                        _ = tokio::io::copy_bidirectional(&mut inbound, &mut out) => {}
                        _ = mode.wait_for(|m| *m != DATABASE_UP) => {}
                    }
                    return;
                }
                if now == DATABASE_STARTING {
                    starting_up(&mut inbound).await;
                }
                outage
                    .refused
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            });
        }
    });
    (addr, outage)
}

/// Waits until the outage has refused two more connections than `than`, so at least one whole
/// try for the lease failed against it, while the process stays up.
async fn refused_twice_more(x: &mut Exchange, outage: &Outage, than: usize) {
    for _ in 0..300 {
        if outage.refused.load(std::sync::atomic::Ordering::SeqCst) >= than + 2 {
            return;
        }
        if let Some(report) = x.died().await {
            panic!("the standby must outlive a database outage: {report}");
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "polls every 100 ms until the outage refused two tries; 300 polls are the failure bound"
        )]
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the standby asked for the lease fewer than twice in the outage");
}

#[tokio::test]
async fn a_standby_survives_a_database_outage_and_takes_over() {
    let mut x = exchange_with(SYNCED, &[("FBX_HOLDER", "writer-a")]).await;
    x.serving().await;
    let (epoch, _) = lease_row(&x).await;
    let journal = setting(&x, "FBX_JOURNAL_URL");
    let (proxy, outage) = outage_proxy(host_port(&journal)).await;
    x.settings.retain(|(k, _)| k != "FBX_JOURNAL_URL");
    x.settings
        .push(("FBX_JOURNAL_URL".to_owned(), through(&journal, proxy)));
    let (mut writer, _writer_out) = x.beside("standby-b");
    answers_standby(&mut x).await;
    writer.kill().await.expect("the writer is killed");
    for mode in [DATABASE_CUT, DATABASE_STARTING] {
        let before = outage.refused.load(std::sync::atomic::Ordering::SeqCst);
        outage.mode.send_replace(mode);
        refused_twice_more(&mut x, &outage, before).await;
        answers_standby(&mut x).await;
    }
    fbx_test_db::advance_lease_clock(&x.journal_admin(), LEASE_GONE).await;
    let expired = outage.refused.load(std::sync::atomic::Ordering::SeqCst);
    refused_twice_more(&mut x, &outage, expired).await;
    assert_eq!(
        lease_row(&x).await,
        (epoch, "writer-a".to_owned()),
        "no one took the expired lease while the database was out"
    );
    outage.mode.send_replace(DATABASE_UP);
    x.serving_after_standby().await;
    assert_eq!(
        lease_row(&x).await,
        (epoch + 1, "standby-b".to_owned()),
        "the standby took the lease once the database was back"
    );
}

/// The writer role's sessions that wait on a lock: a standby's `fbx_acquire` held back by the
/// lease row.
async fn takes_waiting(admin: &Client, role: &str) -> Vec<i32> {
    admin
        .query(
            "SELECT pid FROM pg_stat_activity WHERE datname = current_database() \
             AND usename = $1 AND wait_event_type = 'Lock' AND query LIKE '%fbx_acquire%'",
            &[&role],
        )
        .await
        .expect("the waiting sessions")
        .iter()
        .map(|row| row.get(0))
        .collect()
}

#[tokio::test]
async fn a_standby_whose_take_times_out_asks_again() {
    let mut x = exchange_with(SYNCED, &[("FBX_HOLDER", "writer-a")]).await;
    x.serving().await;
    let (epoch, _) = lease_row(&x).await;
    let (mut writer, _writer_out) = x.beside("standby-b");
    answers_standby(&mut x).await;
    writer.kill().await.expect("the writer is killed");
    let holder = connect(&x.journal_admin()).await;
    holder
        .batch_execute("BEGIN; SELECT 1 FROM lease WHERE id = 1 FOR SHARE")
        .await
        .expect("a superuser session holds the lease row");
    fbx_test_db::advance_lease_clock(&x.journal_admin(), LEASE_GONE).await;
    let admin = connect(&x.journal_admin()).await;
    let mut seen: Vec<i32> = Vec::new();
    for _ in 0..600 {
        for pid in takes_waiting(&admin, &x.role).await {
            if !seen.contains(&pid) {
                seen.push(pid);
            }
        }
        if seen.len() >= 2 {
            break;
        }
        if let Some(report) = x.died().await {
            panic!("a take that runs out its acquire bound must be asked again: {report}");
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "polls every 100 ms until a second take waits on the held row; 600 polls are the failure bound"
        )]
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        seen.len() >= 2,
        "a second take after the first ran out its acquire bound: {seen:?}"
    );
    answers_standby(&mut x).await;
    holder
        .batch_execute("COMMIT")
        .await
        .expect("the row is let go");
    x.serving_after_standby().await;
    assert_eq!(
        lease_row(&x).await,
        (epoch + 1, "standby-b".to_owned()),
        "the standby took the next epoch after its timed-out take"
    );
}

#[tokio::test]
async fn a_standby_reruns_its_checks_after_the_take() {
    let mut x = exchange_with(SYNCED, &[("FBX_HOLDER", "writer-a")]).await;
    x.serving().await;
    let (mut writer, _writer_out) = x.beside("standby-b");
    answers_standby(&mut x).await;
    writer.kill().await.expect("the writer is killed");
    let admin = connect(&x.journal_admin()).await;
    admin
        .execute(
            "UPDATE archive_walk SET breach_first = 1, \
             breach_generation = decode(repeat('00', 16), 'hex'), \
             breach = 'segment 1 differs from the bucket' WHERE id = 1",
            &[],
        )
        .await
        .expect("a breach row written while the standby waits");
    fbx_test_db::advance_lease_clock(&x.journal_admin(), LEASE_GONE).await;
    let stderr = x.exit().await;
    assert!(
        stderr.contains("segment 1 differs from the bucket"),
        "the take refuses on the breach recorded while the standby waited: {stderr}"
    );
}

const PILOT_PRIMARY: &str = "fbx-pilot-primary";

/// Regions no AWS endpoint answers: the pilot's bucket checks reach only the stand-in.
const PILOT_REGIONS: [(&str, &str); 2] = [
    ("FBX_PRIMARY_REGION", "test-east-1"),
    ("FBX_BACKUP_REGION", "test-west-2"),
];

/// The one pilot bucket answer a case changes while the standby waits.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PilotChange {
    Kept,
    PrimaryOwner,
    BackupRegion,
    PrimaryVersioning,
    BackupLock,
    Replication,
}

/// The pilot's two buckets as AWS answers their configuration calls, the answers the real
/// checks in the binary read through the real S3 client; every call it gets is logged as
/// `<bucket> <call>` (plan 1zg C2b').
struct PilotStandIn {
    change: std::sync::Mutex<PilotChange>,
    calls: std::sync::Mutex<Vec<String>>,
}

/// Every call the pilot's bucket checks make, in their order: each bucket's identity, location,
/// versioning and object lock, then the primary's replication.
fn pilot_calls() -> Vec<String> {
    let mut calls = Vec::new();
    for bucket in [PILOT_PRIMARY, "fbx-pilot-backup"] {
        for call in ["head", "location", "versioning", "object-lock"] {
            calls.push(format!("{bucket} {call}"));
        }
    }
    calls.push(format!("{PILOT_PRIMARY} replication"));
    calls
}

const S3_XMLNS: &str = "http://s3.amazonaws.com/doc/2006-03-01/";

async fn pilot_answer(
    axum::extract::State(stand_in): axum::extract::State<std::sync::Arc<PilotStandIn>>,
    method: axum::http::Method,
    headers: axum::http::HeaderMap,
    uri: axum::http::Uri,
) -> (axum::http::StatusCode, String) {
    use axum::http::StatusCode;
    let bucket = uri.path().trim_matches('/').to_owned();
    let query: Vec<&str> = uri
        .query()
        .unwrap_or("")
        .split('&')
        .map(|pair| pair.split_once('=').map_or(pair, |(key, _)| key))
        .collect();
    let call = ["location", "versioning", "object-lock", "replication"]
        .into_iter()
        .find(|call| query.contains(call))
        .or((method == axum::http::Method::HEAD).then_some("head"));
    let Some(call) = call else {
        stand_in
            .calls
            .lock()
            .expect("the log")
            .push(format!("{bucket} other {method} {uri}"));
        return (StatusCode::NOT_IMPLEMENTED, String::new());
    };
    stand_in
        .calls
        .lock()
        .expect("the log")
        .push(format!("{bucket} {call}"));
    let change = *stand_in.change.lock().expect("the answer");
    let primary = bucket == PILOT_PRIMARY;
    let owner = headers
        .get("x-amz-expected-bucket-owner")
        .and_then(|v| v.to_str().ok());
    if owner != Some("123456789012")
        || (primary && change == PilotChange::PrimaryOwner && call == "head")
    {
        return (StatusCode::FORBIDDEN, String::new());
    }
    let body = match call {
        "head" => String::new(),
        "location" => {
            let region = match (primary, change) {
                (true, _) => "test-east-1",
                (false, PilotChange::BackupRegion) => "test-east-2",
                (false, _) => "test-west-2",
            };
            format!("<LocationConstraint xmlns=\"{S3_XMLNS}\">{region}</LocationConstraint>")
        }
        "versioning" => {
            let status = if primary && change == PilotChange::PrimaryVersioning {
                "Suspended"
            } else {
                "Enabled"
            };
            format!(
                "<VersioningConfiguration xmlns=\"{S3_XMLNS}\"><Status>{status}</Status></VersioningConfiguration>"
            )
        }
        "object-lock" => {
            let days = if !primary && change == PilotChange::BackupLock {
                1
            } else {
                fbx_api::retention::PRODUCTION_RETENTION_DAYS
            };
            format!(
                "<ObjectLockConfiguration xmlns=\"{S3_XMLNS}\"><ObjectLockEnabled>Enabled</ObjectLockEnabled>\
                 <Rule><DefaultRetention><Mode>COMPLIANCE</Mode><Days>{days}</Days></DefaultRetention></Rule>\
                 </ObjectLockConfiguration>"
            )
        }
        _ => {
            let status = if change == PilotChange::Replication {
                "Disabled"
            } else {
                "Enabled"
            };
            let minutes = fbx_budget::REPLICATION_TIME_MINUTES;
            format!(
                "<ReplicationConfiguration xmlns=\"{S3_XMLNS}\"><Role>arn:aws:iam::123456789012:role/fbx-replication</Role>\
                 <Rule><ID>all</ID><Priority>1</Priority><Status>{status}</Status><Filter><Prefix></Prefix></Filter>\
                 <DeleteMarkerReplication><Status>Disabled</Status></DeleteMarkerReplication>\
                 <Destination><Bucket>arn:aws:s3:::fbx-pilot-backup</Bucket>\
                 <ReplicationTime><Status>Enabled</Status><Time><Minutes>{minutes}</Minutes></Time></ReplicationTime>\
                 <Metrics><Status>Enabled</Status><EventThreshold><Minutes>{minutes}</Minutes></EventThreshold></Metrics>\
                 </Destination></Rule></ReplicationConfiguration>"
            )
        }
    };
    (StatusCode::OK, body)
}

async fn pilot_stand_in() -> (String, std::sync::Arc<PilotStandIn>) {
    let stand_in = std::sync::Arc::new(PilotStandIn {
        change: std::sync::Mutex::new(PilotChange::Kept),
        calls: std::sync::Mutex::new(Vec::new()),
    });
    let app = Router::new()
        .fallback(pilot_answer)
        .with_state(std::sync::Arc::clone(&stand_in));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let url = format!("http://{}", listener.local_addr().expect("an address"));
    tokio::spawn(async move {
        axum::serve(listener, app)
            .await
            .expect("the stand-in serves");
    });
    (url, stand_in)
}

/// A production standby on the pilot's buckets, whose answers come from `endpoint`, while a
/// test-side writer `writer-a` holds the lease, with the `more` settings; answers it with that
/// writer.
async fn pilot_standby(endpoint: &str, more: &[(&str, &str)]) -> (Exchange, JournalDb) {
    let tag: u64 = rand::rng().random();
    let (journal_admin, journal_db) = database(tag, "journal").await;
    let mut admin = connect(&journal_admin).await;
    let role = format!("fbx_writer_{tag:016x}");
    let password = format!("pw{tag:016x}");
    install(&mut admin, &role, &password)
        .await
        .expect("install");
    let journal_url = with_role(&journal_admin, &role, &password);
    let holder = JournalDb::connect(&journal_url, "writer-a", fbx_budget::MIN_LEASE)
        .await
        .expect("the writer takes the lease");
    let listen = fbx_test_db::own_loopback().to_string();
    let mut overrides = PILOT.to_vec();
    overrides.extend(PILOT_REGIONS);
    overrides.extend([
        ("FBX_LISTEN", listen.as_str()),
        ("FBX_S3_PATH_STYLE", "0"),
        ("FBX_HOLDER", "standby-b"),
        ("FBX_TEST_PILOT_S3_ENDPOINT", endpoint),
    ]);
    overrides.extend(more);
    let dir = tempfile::tempdir().expect("a directory");
    let x = exchange_on(
        SYNCED,
        (journal_url, role),
        PILOT_PRIMARY.to_owned(),
        (tag, journal_db),
        dir,
        (&overrides, &["AWS_ENDPOINT_URL"]),
    )
    .await;
    (x, holder)
}

#[tokio::test]
async fn a_standby_asks_each_pilot_bucket_check_again_after_the_take() {
    let all = pilot_calls();
    for (change, refusing, refusal) in [
        (
            PilotChange::PrimaryOwner,
            "fbx-pilot-primary head",
            "bucket fbx-pilot-primary: ",
        ),
        (
            PilotChange::BackupRegion,
            "fbx-pilot-backup location",
            "bucket fbx-pilot-backup is in test-east-2, expected test-west-2",
        ),
        (
            PilotChange::PrimaryVersioning,
            "fbx-pilot-primary versioning",
            "bucket fbx-pilot-primary versioning is not enabled",
        ),
        (
            PilotChange::BackupLock,
            "fbx-pilot-backup object-lock",
            "bucket fbx-pilot-backup has inadequate default retention",
        ),
        (
            PilotChange::Replication,
            "fbx-pilot-primary replication",
            "bucket fbx-pilot-primary has no complete replication rule for fbx-pilot-backup",
        ),
    ] {
        let (endpoint, stand_in) = pilot_stand_in().await;
        let (mut x, holder) = pilot_standby(&endpoint, &[]).await;
        let epoch = holder.epoch();
        answers_standby(&mut x).await;
        let before = stand_in.calls.lock().expect("the log").clone();
        assert_eq!(
            before, all,
            "{change:?}: every pilot bucket check runs before the lease"
        );
        *stand_in.change.lock().expect("the answer") = change;
        assert_eq!(
            lease_row(&x).await,
            (epoch, "writer-a".to_owned()),
            "{change:?}: the answer changes while the standby waits on a live lease"
        );
        drop(holder);
        fbx_test_db::advance_lease_clock(&x.journal_admin(), LEASE_GONE).await;
        let stderr = x.exit().await;
        assert!(
            stderr.contains(&format!("after the take: {refusal}")),
            "{change:?}: the take refuses on the bucket answer that changed while the standby waited: {stderr}"
        );
        let after = stand_in.calls.lock().expect("the log")[before.len()..].to_vec();
        let upto = all
            .iter()
            .position(|call| call == refusing)
            .expect("a pilot call");
        assert_eq!(
            after,
            all[..=upto].to_vec(),
            "{change:?}: each pilot bucket check up to the refusing one is asked again after the take, and none after it"
        );
        let released: bool = connect(&x.journal_admin())
            .await
            .query_one(
                "SELECT expires_at = '-infinity' FROM lease WHERE id = 1",
                &[],
            )
            .await
            .expect("the lease row")
            .get(0);
        assert_eq!(
            (lease_row(&x).await, released),
            ((epoch + 1, "standby-b".to_owned()), true),
            "{change:?}: the standby took the next epoch and released it at the refusal"
        );
        let written: i64 = connect(&x.journal_url)
            .await
            .query_one("SELECT count(*) FROM journal", &[])
            .await
            .expect("the journal")
            .get(0);
        assert_eq!(
            written, 0,
            "{change:?}: no writer started at the refused take"
        );
        x.respawn();
        let stderr = x.exit().await;
        assert!(
            stderr.contains(refusal) && !stderr.contains("after the take"),
            "{change:?}: the same check refuses before the lease: {stderr}"
        );
        assert_eq!(
            lease_row(&x).await.0,
            epoch + 1,
            "{change:?}: a start refused before the lease takes none"
        );
    }
}

/// A pilot standby, as [`pilot_standby`], held at the test stop points `points` (FIFOs made in
/// `fifos`), whose primary bucket refuses its owner once the standby waits; then the lease
/// clock passes the writer's lease, so the standby takes it. Answers the standby, the epoch
/// before the take and the stand-in.
async fn pilot_refusal_at_the_take(
    fifos: &Path,
    points: &[&str],
) -> (Exchange, i64, std::sync::Arc<PilotStandIn>) {
    let (endpoint, stand_in) = pilot_stand_in().await;
    let mut pause = Vec::new();
    for point in points {
        let fifo = fifos.join(point);
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .expect("mkfifo")
                .success()
        );
        pause.push(format!("{point}:{}", fifo.display()));
    }
    let pause = pause.join(",");
    let paused = [("FBX_TEST_PAUSE", pause.as_str())];
    let more: &[(&str, &str)] = if points.is_empty() { &[] } else { &paused };
    let (mut x, holder) = pilot_standby(&endpoint, more).await;
    let epoch = holder.epoch();
    answers_standby(&mut x).await;
    *stand_in.change.lock().expect("the answer") = PilotChange::PrimaryOwner;
    drop(holder);
    fbx_test_db::advance_lease_clock(&x.journal_admin(), LEASE_GONE).await;
    (x, epoch, stand_in)
}

/// The lease row's epoch and holder, and whether it was released (`expires_at` `-infinity`).
async fn lease_released(x: &Exchange) -> ((i64, String), bool) {
    let released: bool = connect(&x.journal_admin())
        .await
        .query_one(
            "SELECT expires_at = '-infinity' FROM lease WHERE id = 1",
            &[],
        )
        .await
        .expect("the lease row")
        .get(0);
    (lease_row(x).await, released)
}

#[tokio::test]
async fn an_archive_refusal_releases_the_lease_only_within_the_bound() {
    let bound = fbx_budget::TAKEOVER_CONNECT_BOUND;
    let at_the_bound = |ended: Duration| {
        ended >= bound.saturating_sub(bound / 4) && ended < bound.saturating_add(bound / 4)
    };
    let refusal = "after the take: bucket fbx-pilot-primary: ";
    let first_call = pilot_calls()[..1].to_vec();

    let fifos = tempfile::tempdir().expect("a directory");
    let (mut x, epoch, stand_in) = pilot_refusal_at_the_take(fifos.path(), &["take_connect"]).await;
    let before = stand_in.calls.lock().expect("the log").len();
    let _connections_held =
        holding(&fifos.path().join("take_connect"), fbx_budget::MIN_LEASE).await;
    let taken = std::time::Instant::now();
    let stderr = x.exit().await;
    let ended = taken.elapsed();
    assert_eq!(
        stand_in.calls.lock().expect("the log")[before..].to_vec(),
        first_call,
        "(a) the archive check refused at its first call after the take, before the deadline"
    );
    assert!(
        stderr.contains(&format!(
            "FBX_JOURNAL_URL and FBX_KEYS_URL: not done within {} ms of the take",
            bound.as_millis()
        )) && !stderr.contains(refusal),
        "(a) a refusal whose sibling step runs past the deadline ends the start as late: {stderr}"
    );
    assert!(
        at_the_bound(ended),
        "(a) the process exits at the deadline: {ended:?}"
    );
    assert_eq!(
        lease_released(&x).await,
        ((epoch + 1, "standby-b".to_owned()), false),
        "(a) no release is sent after the deadline; the lease is left to lapse"
    );

    let (mut x, epoch, _stand_in) = pilot_refusal_at_the_take(fifos.path(), &[]).await;
    let stderr = x.exit().await;
    assert!(
        stderr.contains(refusal),
        "(b) the refusal ends the start: {stderr}"
    );
    assert_eq!(
        lease_released(&x).await,
        ((epoch + 1, "standby-b".to_owned()), true),
        "(b) a refusal reached within the deadline releases the lease"
    );
    let next = JournalDb::connect(&x.journal_url, "writer-c", fbx_budget::MIN_LEASE)
        .await
        .expect("(b) another process takes the released lease at once, with no lease clock moved");
    assert_eq!(next.epoch(), epoch + 2);
    drop(next);

    let fifos = tempfile::tempdir().expect("a directory");
    let (mut x, epoch, _stand_in) =
        pilot_refusal_at_the_take(fifos.path(), &["take_connect", "take_release"]).await;
    drop(holding(&fifos.path().join("take_connect"), fbx_budget::MIN_LEASE).await);
    let taken = std::time::Instant::now();
    let _release_held = holding(&fifos.path().join("take_release"), bound).await;
    let stderr = x.exit().await;
    let ended = taken.elapsed();
    assert!(
        stderr.contains(&format!(
            "the lease release: not done within {} ms of the take",
            bound.as_millis()
        )),
        "(c) a release still running at the deadline is dropped: {stderr}"
    );
    assert!(
        at_the_bound(ended),
        "(c) the process exits at the deadline: {ended:?}"
    );
    assert_eq!(
        lease_released(&x).await,
        ((epoch + 1, "standby-b".to_owned()), false),
        "(c) the held release never ran; the lease is left to lapse"
    );
}

#[tokio::test]
async fn an_old_writer_is_fenced_at_commit() {
    let tag: u64 = rand::rng().random();
    let (journal_admin, journal_db) = database(tag, "journal").await;
    let mut admin = connect(&journal_admin).await;
    let role = format!("fbx_writer_{tag:016x}");
    let password = format!("pw{tag:016x}");
    install(&mut admin, &role, &password)
        .await
        .expect("install");
    let journal_url = with_role(&journal_admin, &role, &password);
    let mut old = JournalDb::connect_with(
        &journal_url,
        "old-a",
        fbx_budget::MIN_LEASE,
        fbx_io::JournalBounds::patient(),
    )
    .await
    .expect("the old writer takes the lease, with no transaction bound that ends its hold first");
    let first = old.epoch();
    let bucket = bucket(tag).await;
    let dir = tempfile::tempdir().expect("a directory");
    let mut x = exchange_on(
        SYNCED,
        (journal_url.clone(), role),
        bucket,
        (tag, journal_db),
        dir,
        (&[("FBX_HOLDER", "standby-b")], &[]),
    )
    .await;
    answers_standby(&mut x).await;
    let held = old
        .renewal_held_for_test()
        .await
        .expect("the old writer's renewal is held open");
    fbx_test_db::advance_lease_clock(&journal_admin, LEASE_GONE).await;
    x.serving_after_standby().await;
    assert_eq!(lease_row(&x).await, (first + 1, "standby-b".to_owned()));
    let ended = held
        .commit()
        .await
        .expect_err("the old writer's transaction, held across the takeover, does not commit");
    assert!(
        ended.is_connection(),
        "the take's blocker sweep ended the old writer's session (57P01), so its commit failed: {ended}"
    );
    assert_eq!(
        lease_row(&x).await,
        (first + 1, "standby-b".to_owned()),
        "the held renewal changed nothing"
    );
    x.child.kill().await.expect("the second writer is killed");
    fbx_test_db::advance_lease_clock(&journal_admin, LEASE_GONE).await;
    let mut stale = JournalDb::connect(&journal_url, "old-c", fbx_budget::MIN_LEASE)
        .await
        .expect("a third writer takes the lease");
    assert_eq!(stale.epoch(), first + 2);
    stale
        .renew()
        .await
        .expect("its lease check passes before the take");
    let (_killed, _killed_out) = x.beside("standby-d");
    answers_standby(&mut x).await;
    fbx_test_db::advance_lease_clock(&journal_admin, LEASE_GONE).await;
    x.serving_after_standby().await;
    let refused = stale.renew().await.expect_err("a write after the take");
    assert!(refused.is_fenced(), "refused FB002: {refused}");
    assert_eq!(
        lease_row(&x).await,
        (first + 3, "standby-d".to_owned()),
        "each take is the next epoch, by its own holder"
    );
}

/// The measurement C4m of plan 1zg (section 5.5): over plan 1j's old journal, the time from the
/// standby's take to an order accepted on its own listener. It prints the number; the failure
/// bound is `TAKEOVER_BOUND`.
#[tokio::test]
async fn a_takeover_over_an_old_journal_accepts_an_order_within_the_takeover_bound() {
    let tag: u64 = rand::rng().random();
    let (journal_admin, journal_db) = database(tag, "journal").await;
    let mut admin = connect(&journal_admin).await;
    let role = format!("fbx_writer_{tag:016x}");
    let password = format!("pw{tag:016x}");
    install(&mut admin, &role, &password)
        .await
        .expect("install");
    let journal_url = with_role(&journal_admin, &role, &password);
    let bucket = bucket(tag).await;
    old_journal(&journal_url, &bucket, OLD_JOURNAL_SEGMENTS).await;
    let dir = tempfile::tempdir().expect("a directory");
    let mut x = exchange_on(
        SYNCED,
        (journal_url, role),
        bucket,
        (tag, journal_db),
        dir,
        (&[("FBX_HOLDER", "writer-a")], &[]),
    )
    .await;
    first_markets_200(&mut x, std::time::Instant::now()).await;
    let (key, _) = made_key(&x, &["create", "--account", "new", "--scope", "trade"]).await;
    let (status, v) = signed(x.addr().await, &key, 1, ("POST", "/v1/faucet", "")).await;
    assert_eq!(status, 200, "the first writer credits the account: {v}");
    let (epoch, _) = lease_row(&x).await;
    let (mut writer, _writer_out) = x.beside("standby-b");
    answers_standby(&mut x).await;
    writer.kill().await.expect("the writer is killed");
    fbx_test_db::advance_lease_clock(&journal_admin, LEASE_GONE).await;
    let mut taken = None;
    for _ in 0..1_000 {
        if lease_row(&x).await.0 > epoch {
            taken = Some(std::time::Instant::now());
            break;
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "reads the lease row a tick at a time until the standby takes it"
        )]
        tokio::time::sleep(fbx_budget::TICK).await;
    }
    let taken = taken.expect("the standby takes the lease");
    x.serving_after_standby().await;
    let (status, v) = signed(x.addr().await, &key, 2, ("POST", "/v1/orders", ORDER)).await;
    let took = taken.elapsed();
    assert_eq!(status, 200, "the new writer accepts an order: {v}");
    println!(
        "C4m: the take to an order accepted took {} ms over {OLD_JOURNAL_SEGMENTS} segments",
        took.as_millis()
    );
    assert!(
        took < fbx_budget::TAKEOVER_BOUND,
        "the take to an order accepted is within TAKEOVER_BOUND ({} s): {took:?}",
        fbx_budget::TAKEOVER_BOUND.as_secs()
    );
}

#[tokio::test]
async fn a_launch_with_no_generation_given_draws_a_new_one() {
    let mut generations = Vec::new();
    for _ in 0..2 {
        let mut x = exchange(SYNCED).await;
        x.serving().await;
        let first = x
            .wait_for("the launch", |r| !r.is_empty())
            .await
            .first()
            .map(|rec| rec.position.generation())
            .expect("a record");
        generations.push(first);
    }
    assert_ne!(generations[0], generations[1], "{generations:?}");
}

#[tokio::test]
async fn a_chronyc_that_cannot_run_is_refused_at_start() {
    let mut x = exchange_with(SYNCED, &[("FBX_CHRONYC", "/nonexistent/chronyc")]).await;
    let stderr = x.exit().await;
    assert!(stderr.contains("FBX_CHRONYC"), "{stderr}");
}

#[tokio::test]
async fn an_internal_role_configured_in_part_is_refused_at_start() {
    for (name, value) in [
        ("FBX_CUSTODY_LISTEN", "127.0.0.1:0".to_owned()),
        ("FBX_CUSTODY_CA", "/nonexistent/custody-ca.pem".to_owned()),
        ("FBX_CUSTODY_LEAF_KEYS", "00".repeat(32)),
    ] {
        let mut x = exchange_with(SYNCED, &[(name, value.as_str())]).await;
        let stderr = x.exit().await;
        assert!(
            stderr.contains(
                "FBX_CUSTODY_LISTEN, FBX_CUSTODY_CA and FBX_CUSTODY_LEAF_KEYS must be set together"
            ),
            "{name}: {stderr}"
        );
    }
}

#[tokio::test]
async fn the_environment_must_be_named_and_certification_and_local_have_the_faucet() {
    for (removed, value) in [(true, ""), (false, "staging")] {
        let mut x = if removed {
            exchange_without(SYNCED, &[], &["FBX_ENVIRONMENT"]).await
        } else {
            exchange_with(SYNCED, &[("FBX_ENVIRONMENT", value)]).await
        };
        let stderr = x.exit().await;
        assert!(stderr.contains("FBX_ENVIRONMENT"), "{value:?}: {stderr}");
    }
    let mut certification = exchange(SYNCED).await;
    certification.serving().await;
    assert_eq!(certification.post_faucet().await, Some(401));
    let mut local = exchange_with(SYNCED, &[("FBX_ENVIRONMENT", "local")]).await;
    local.serving().await;
    assert_eq!(local.post_faucet().await, Some(401), "local has the faucet");
}

const PILOT: [(&str, &str); 7] = [
    ("FBX_ENVIRONMENT", "production"),
    ("FBX_RETENTION_DAYS", "2557"),
    ("FBX_BACKUP_BUCKET", "fbx-pilot-backup"),
    ("FBX_PRIMARY_REGION", "us-east-1"),
    ("FBX_BACKUP_REGION", "us-west-2"),
    ("FBX_PRIMARY_ACCOUNT_ID", "123456789012"),
    ("FBX_BACKUP_ACCOUNT_ID", "123456789012"),
];

#[tokio::test]
async fn production_stops_naming_each_missing_pilot_setting() {
    for (missing, _) in PILOT.iter().skip(1) {
        let mut x = exchange_without(SYNCED, &PILOT, &[missing]).await;
        let stderr = x.exit().await;
        assert!(
            stderr.contains(&format!("{missing} must be set")),
            "production without {missing}: {stderr}"
        );
    }
}

#[tokio::test]
async fn production_refuses_any_retention_but_2557_before_it_connects() {
    for days in ["1", "2555", "2556", "2558"] {
        let mut overrides = PILOT.to_vec();
        overrides.push(("FBX_RETENTION_DAYS", days));
        let mut x = exchange_with(SYNCED, &overrides).await;
        let stderr = x.exit().await;
        assert!(
            stderr.contains("FBX_RETENTION_DAYS must be 2557 in production"),
            "production with FBX_RETENTION_DAYS={days}: {stderr}"
        );
        assert!(
            !stderr.contains("pilot requires"),
            "production with FBX_RETENTION_DAYS={days} reached the bucket checks: {stderr}"
        );
    }
}

#[tokio::test]
async fn the_server_needs_a_retention_of_at_least_a_day() {
    let mut missing = exchange_without(SYNCED, &[], &["FBX_RETENTION_DAYS"]).await;
    let stderr = missing.exit().await;
    assert!(
        stderr.contains("FBX_RETENTION_DAYS must be set"),
        "{stderr}"
    );
    for (days, refusal) in [
        ("0", "FBX_RETENTION_DAYS must be at least 1"),
        ("a week", "FBX_RETENTION_DAYS is not a number"),
    ] {
        let mut x = exchange_with(SYNCED, &[("FBX_RETENTION_DAYS", days)]).await;
        let stderr = x.exit().await;
        assert!(stderr.contains(refusal), "{days:?}: {stderr}");
    }
}

#[tokio::test]
async fn production_refuses_an_archive_expiry_before_it_connects() {
    let mut overrides = PILOT.to_vec();
    overrides.push(("FBX_ARCHIVE_EXPIRY_DAYS", "2"));
    let mut x = exchange_with(SYNCED, &overrides).await;
    let stderr = x.exit().await;
    assert!(
        stderr.contains("FBX_ARCHIVE_EXPIRY_DAYS is refused in production"),
        "production with an archive expiry: {stderr}"
    );
    assert!(
        !stderr.contains("pilot requires"),
        "production with an archive expiry reached the bucket checks: {stderr}"
    );
}

#[tokio::test]
async fn every_phase_but_production_refuses_a_start_without_an_archive_expiry_before_it_connects() {
    for environment in ["certification", "local"] {
        let mut x = exchange_without(
            SYNCED,
            &[
                ("FBX_ENVIRONMENT", environment),
                ("FBX_JOURNAL_URL", "postgres://unused@127.0.0.1:1/unused"),
                ("FBX_KEYS_URL", "postgres://unused@127.0.0.1:1/unused"),
            ],
            &["FBX_ARCHIVE_EXPIRY_DAYS"],
        )
        .await;
        let stderr = x.exit().await;
        assert!(
            stderr.contains("FBX_ARCHIVE_EXPIRY_DAYS must be set"),
            "{environment} without an archive expiry: {stderr}"
        );
        assert!(
            stderr.contains("bucket") && stderr.contains("expires"),
            "{environment}: the refusal says what the value is: {stderr}"
        );
    }
    let mut overrides = PILOT.to_vec();
    overrides.push(("FBX_ARCHIVE_EXPIRY_DAYS", ""));
    let mut x = exchange_with(SYNCED, &overrides).await;
    let stderr = x.exit().await;
    assert!(
        stderr.contains("FBX_ARCHIVE_EXPIRY_DAYS is set but empty"),
        "production with an empty archive expiry: {stderr}"
    );
}

#[tokio::test]
async fn the_archive_expiry_is_a_whole_number_of_days_of_at_least_one() {
    for (days, refusal) in [
        ("0", "FBX_ARCHIVE_EXPIRY_DAYS must be at least 1"),
        ("two", "FBX_ARCHIVE_EXPIRY_DAYS is not a number"),
        ("-1", "FBX_ARCHIVE_EXPIRY_DAYS must be at least 1"),
    ] {
        let mut x = exchange_with(SYNCED, &[("FBX_ARCHIVE_EXPIRY_DAYS", days)]).await;
        let stderr = x.exit().await;
        assert!(stderr.contains(refusal), "{days:?}: {stderr}");
    }
}

fn unix_now() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("a clock after the epoch")
            .as_secs(),
    )
    .expect("a time in range")
}

#[tokio::test]
async fn a_certification_server_locks_each_record_for_its_configured_days_and_starts_again_on_them()
{
    let before = unix_now();
    let mut x = exchange(SYNCED).await;
    x.serving().await;
    let acknowledged = launch_archived(&mut x).await;
    let after = unix_now();
    let (generation, _) = acknowledged.split_once(':').expect("gen:seq");
    let launch = format!("{generation}/{:020}", 1);
    let retention = s3()
        .get_object_retention()
        .bucket(bucket_of(&x))
        .key(&launch)
        .send()
        .await
        .expect("the launch segment's retention");
    let retention = retention.retention().expect("an object retention");
    assert_eq!(retention.mode(), Some(&ObjectLockRetentionMode::Compliance));
    let until = retention
        .retain_until_date()
        .expect("a retain-until date")
        .secs();
    let day = i64::try_from(fbx_budget::RETENTION_DAY.as_secs()).expect("a day in range");
    assert!(
        until >= before + day - 60 && until <= after + day + 60,
        "FBX_RETENTION_DAYS=1 in certification: {launch} is locked until {until}, not about a day after its put ({before}..{after})"
    );
    x.child.kill().await.expect("the first process stops");
    x.start_again(SYNCED).await;
    x.serving_after_a_killed_writer().await;
}

type Case<'a> = (&'a str, Vec<(&'a str, &'a str)>, &'a [&'a str]);

#[tokio::test]
async fn production_refuses_minio_and_any_custom_s3_endpoint() {
    let endpoint = env("FBX_TEST_S3_ENDPOINT");
    let cases: [Case<'_>; 4] = [
        ("path style and AWS_ENDPOINT_URL", vec![], &[]),
        ("path style alone", vec![], &["AWS_ENDPOINT_URL"]),
        (
            "AWS_ENDPOINT_URL alone",
            vec![("FBX_S3_PATH_STYLE", "0")],
            &[],
        ),
        (
            "AWS_ENDPOINT_URL_S3 alone",
            vec![
                ("FBX_S3_PATH_STYLE", "0"),
                ("AWS_ENDPOINT_URL_S3", endpoint.as_str()),
            ],
            &["AWS_ENDPOINT_URL"],
        ),
    ];
    for (case, extra, removed) in cases {
        let mut overrides = PILOT.to_vec();
        overrides.push(("FBX_LISTEN", "127.0.0.1:8080"));
        overrides.extend(extra);
        let mut x = exchange_without(SYNCED, &overrides, removed).await;
        let stderr = x.exit().await;
        assert!(
            stderr.contains("pilot requires distinct AWS buckets in distinct regions"),
            "production on MinIO, {case}: {stderr}"
        );
    }
}

#[tokio::test]
async fn production_refuses_a_listener_on_port_0() {
    let dir = tempfile::tempdir().expect("a directory");
    let custody = custody_settings(dir.path(), "127.0.0.1:0");
    let custody: Vec<(&str, &str)> = custody
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let mut custody_on_0 = custody.clone();
    custody_on_0.push(("FBX_LISTEN", "127.0.0.1:8080"));
    let public_on_0 = vec![("FBX_LISTEN", "127.0.0.1:0")];
    let roles_dir = tempfile::tempdir().expect("a directory");
    let roles = verifier_setup(roles_dir.path()).settings;
    let role_settings = roles.iter().filter(|(name, _)| {
        [
            "FBX_CUSTODY_",
            "FBX_OPERATOR_",
            "FBX_VERIFIER_",
            "FBX_INTERNAL_",
        ]
        .iter()
        .any(|prefix| name.starts_with(prefix))
    });
    let mut operator_on_0: Vec<(&str, &str)> = role_settings
        .clone()
        .map(|(name, value)| match name.as_str() {
            "FBX_CUSTODY_LISTEN" => (name.as_str(), "127.0.0.1:8081"),
            "FBX_VERIFIER_LISTEN" => (name.as_str(), "127.0.0.1:8082"),
            _ => (name.as_str(), value.as_str()),
        })
        .collect();
    operator_on_0.push(("FBX_LISTEN", "127.0.0.1:8080"));
    let mut verifier_on_0: Vec<(&str, &str)> = role_settings
        .filter(|(name, _)| !name.starts_with("FBX_CUSTODY_") && !name.starts_with("FBX_OPERATOR_"))
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    verifier_on_0.push(("FBX_LISTEN", "127.0.0.1:8080"));
    for (setting, extra) in [
        ("FBX_LISTEN", public_on_0),
        ("FBX_CUSTODY_LISTEN", custody_on_0),
        ("FBX_OPERATOR_LISTEN", operator_on_0),
        ("FBX_VERIFIER_LISTEN", verifier_on_0),
    ] {
        let mut overrides = PILOT.to_vec();
        overrides.extend(extra);
        let mut x = exchange_with(SYNCED, &overrides).await;
        tokio::time::timeout(Duration::from_secs(30), x.child.wait())
            .await
            .expect("it exits within 30 s")
            .expect("an exit status");
        let refused = x.died().await.expect("died reports the exit");
        assert!(
            refused.contains(&format!("{setting} 127.0.0.1:0")) && refused.contains("port 0"),
            "production with {setting} on port 0: {refused}"
        );
    }
    for environment in ["certification", "local"] {
        let mut overrides = PILOT.to_vec();
        overrides.extend(custody.iter().copied());
        overrides.push(("FBX_LISTEN", "127.0.0.1:0"));
        overrides.push(("FBX_ENVIRONMENT", environment));
        let mut x = exchange_with(SYNCED, &overrides).await;
        x.serving().await;
        let public = x.addr().await;
        let custody = x.listening("FBX_CUSTODY_LISTEN").await;
        assert!(
            public.port() != 0 && custody.port() != 0,
            "{environment} serves on port 0: {public} {custody}"
        );
    }
}

#[tokio::test]
async fn a_setting_that_is_not_unicode_is_refused_not_defaulted() {
    use std::os::unix::ffi::OsStrExt;
    let mut x = exchange(SYNCED).await;
    x.child.kill().await.expect("the first process stops");
    let mut child = Command::new(env!("CARGO_BIN_EXE_fbx-exchange"))
        .env_clear()
        .envs(x.settings.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .env("FBX_LEASE_MS", std::ffi::OsStr::from_bytes(b"\xff"))
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("the binary starts");
    let exit = tokio::time::timeout(Duration::from_secs(10), child.wait())
        .await
        .expect("it exits")
        .expect("an exit status");
    assert!(!exit.success());
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .expect("stderr")
        .read_to_string(&mut stderr)
        .await
        .expect("stderr reads");
    assert!(stderr.contains("FBX_LEASE_MS"), "{stderr}");
}

async fn silent_server() -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let addr = listener.local_addr().expect("an address");
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            held.push(stream);
        }
    });
    addr
}

#[tokio::test]
async fn a_database_that_never_answers_is_named_and_refused() {
    for name in ["FBX_KEYS_URL", "FBX_JOURNAL_URL"] {
        let addr = silent_server().await;
        let url = format!("postgres://u:p@{addr}/db");
        let mut x = exchange_with(SYNCED, &[(name, url.as_str())]).await;
        let stderr = x.exit().await;
        assert!(stderr.contains(name), "{name}: {stderr}");
    }
}

#[tokio::test]
async fn a_chronyc_that_never_answers_with_a_line_is_refused_at_start() {
    let mut x = exchange(SYNCED).await;
    x.child.kill().await.expect("the first process stops");
    write(x.dir.path(), "exit", "1\n");
    x.respawn();
    let stderr = x.exit().await;
    assert!(stderr.contains("FBX_CHRONYC"), "{stderr}");
}

fn setting(x: &Exchange, name: &str) -> String {
    x.settings
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.clone())
        .expect("the setting")
}

#[tokio::test]
async fn a_bucket_that_never_answers_is_a_records_outage_the_loop_journals() {
    let silent = silent_server().await;
    let endpoint = format!("http://{silent}");
    let mut x = exchange_with(SYNCED, &[("AWS_ENDPOINT_URL", endpoint.as_str())]).await;
    x.serving().await;
    for _ in 0..300 {
        if x.records().await.iter().any(|rec| {
            matches!(
                rec.body,
                Body::SealSkipped {
                    reason: SkipReason::Records,
                    ..
                }
            )
        }) {
            return;
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "polls every 100 ms until the loop journals the records outage"
        )]
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("no records outage journaled in 30 s: a stalled bucket call wedged the loop");
}

#[tokio::test]
async fn a_keys_database_that_holds_a_lock_is_named_and_refused() {
    let mut x = exchange(SYNCED).await;
    x.serving().await;
    x.child.kill().await.expect("the first process stops");
    let holder = connect(&setting(&x, "FBX_KEYS_URL")).await;
    holder
        .batch_execute("BEGIN; LOCK TABLE refinery_schema_history IN ACCESS EXCLUSIVE MODE")
        .await
        .expect("the lock is held");
    x.respawn();
    let stderr = x.exit().await;
    assert!(stderr.contains("FBX_KEYS_URL"), "{stderr}");
    drop(holder);
}

/// Waits until the lease row's epoch passes `epoch`, and answers when it saw it.
async fn taken_after(x: &Exchange, epoch: i64) -> std::time::Instant {
    for _ in 0..1_000 {
        if lease_row(x).await.0 > epoch {
            return std::time::Instant::now();
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "reads the lease row a tick at a time until the standby takes it"
        )]
        tokio::time::sleep(fbx_budget::TICK).await;
    }
    panic!("the standby never took the lease");
}

#[tokio::test]
async fn a_key_store_that_falls_silent_after_the_take_ends_the_start_inside_the_lease() {
    let mut x = exchange_with(SYNCED, &[("FBX_HOLDER", "writer-a")]).await;
    x.serving().await;
    let (epoch, _) = lease_row(&x).await;
    let keys = setting(&x, "FBX_KEYS_URL");
    let silent = through(
        &keys,
        falls_silent_after_the_first(host_port(&keys), 1, 2).await,
    );
    x.settings.retain(|(k, _)| k != "FBX_KEYS_URL");
    x.settings.push(("FBX_KEYS_URL".to_owned(), silent));
    let (mut writer, _writer_out) = x.beside("standby-b");
    answers_standby(&mut x).await;
    writer.kill().await.expect("the writer is killed");
    fbx_test_db::advance_lease_clock(&x.journal_admin(), LEASE_GONE).await;
    let taken = taken_after(&x, epoch).await;
    let stderr = x.exit().await;
    let ended = taken.elapsed();
    assert!(stderr.contains("FBX_KEYS_URL"), "{stderr}");
    assert!(
        ended < fbx_budget::MIN_LEASE,
        "the key store's wait after the take ends inside the lease it took: {ended:?}: {stderr}"
    );
}

/// Linux's `O_NONBLOCK`: a FIFO opened to write with it fails `ENXIO` while no reader has it open.
const O_NONBLOCK: i32 = 0o4000;
/// Linux's `ENXIO`.
const ENXIO: i32 = 6;

/// Opens `fifo` to write once a binary reaches the `FBX_TEST_PAUSE` stop point that names it,
/// asking a tick at a time for at most `within`, and answers the open end: the binary stays held
/// there until it is dropped. A binary that never reaches the point fails the test at `within`.
async fn holding(fifo: &Path, within: Duration) -> std::fs::File {
    use std::os::unix::fs::OpenOptionsExt;
    let from = std::time::Instant::now();
    loop {
        match std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(O_NONBLOCK)
            .open(fifo)
        {
            Ok(file) => return file,
            Err(e) if e.raw_os_error() == Some(ENXIO) => {
                assert!(
                    from.elapsed() < within,
                    "the binary never reached the stop point {} within {within:?}",
                    fifo.display()
                );
                #[expect(
                    clippy::disallowed_methods,
                    reason = "asks a tick at a time until the binary opens the stop point's FIFO"
                )]
                tokio::time::sleep(fbx_budget::TICK).await;
            }
            Err(e) => panic!("the stop point {}: {e}", fifo.display()),
        }
    }
}

#[tokio::test]
async fn a_take_whose_steps_run_late_ends_at_the_bound_from_the_acquisition() {
    let mut x = exchange_with(SYNCED, &[("FBX_HOLDER", "writer-a")]).await;
    x.serving().await;
    let (epoch, _) = lease_row(&x).await;
    let record = x.dir.path().join("take_record");
    let connections = x.dir.path().join("take_connect");
    for fifo in [&record, &connections] {
        assert!(
            std::process::Command::new("mkfifo")
                .arg(fifo)
                .status()
                .expect("mkfifo")
                .success()
        );
    }
    let pause = format!(
        "take_record:{},take_connect:{}",
        record.display(),
        connections.display()
    );
    x.settings.push(("FBX_TEST_PAUSE".to_owned(), pause));
    let (mut writer, _writer_out) = x.beside("standby-b");
    answers_standby(&mut x).await;
    writer.kill().await.expect("the writer is killed");
    fbx_test_db::advance_lease_clock(&x.journal_admin(), LEASE_GONE).await;
    let held = holding(&record, fbx_budget::MIN_LEASE).await;
    let acquired = std::time::Instant::now();
    assert_eq!(
        lease_row(&x).await,
        (epoch + 1, "standby-b".to_owned()),
        "the standby holds the lease while its launch record read is held"
    );
    #[expect(
        clippy::disallowed_methods,
        reason = "holds the launch record read for half the bound after the take"
    )]
    tokio::time::sleep(fbx_budget::TAKEOVER_CONNECT_BOUND / 2).await;
    drop(held);
    let _connections_held = holding(&connections, fbx_budget::TAKEOVER_CONNECT_BOUND).await;
    let stderr = x.exit().await;
    let ended = acquired.elapsed();
    let bound = fbx_budget::TAKEOVER_CONNECT_BOUND;
    assert!(
        stderr.contains(&format!(
            "FBX_JOURNAL_URL and FBX_KEYS_URL: not done within {} ms of the take",
            bound.as_millis()
        )),
        "the late step is named with the bound: {stderr}"
    );
    assert!(
        ended >= bound.saturating_sub(bound / 4) && ended < bound.saturating_add(bound / 4),
        "the start ends at the bound measured from the acquisition, not from a later step: {ended:?}"
    );
    let written: i64 = connect(&x.journal_url)
        .await
        .query_one(
            "SELECT count(*) FROM journal WHERE epoch = $1",
            &[&(epoch + 1)],
        )
        .await
        .expect("the journal")
        .get(0);
    assert_eq!(written, 0, "no writer started at the late take");
    let released: bool = connect(&x.journal_admin())
        .await
        .query_one(
            "SELECT expires_at = '-infinity' FROM lease WHERE id = 1",
            &[],
        )
        .await
        .expect("the lease row")
        .get(0);
    assert_eq!(
        (lease_row(&x).await, released),
        ((epoch + 1, "standby-b".to_owned()), false),
        "the late take leaves its lease to lapse, not released"
    );
    x.settings.retain(|(k, _)| k != "FBX_TEST_PAUSE");
    x.start_again(SYNCED).await;
    x.serving_after_a_killed_writer().await;
    assert_eq!(
        lease_row(&x).await,
        (epoch + 2, "standby-b".to_owned()),
        "the next start takes the next epoch once the late take's lease lapsed"
    );
}

#[tokio::test]
async fn a_take_whose_connect_answers_late_after_the_acquisition_ends_at_the_bound_from_the_acquisition()
 {
    let mut x = exchange_with(SYNCED, &[("FBX_HOLDER", "writer-a")]).await;
    x.serving().await;
    let (epoch, _) = lease_row(&x).await;
    let acquisition = x.dir.path().join("take_acquired");
    let record = x.dir.path().join("take_record");
    for fifo in [&acquisition, &record] {
        assert!(
            std::process::Command::new("mkfifo")
                .arg(fifo)
                .status()
                .expect("mkfifo")
                .success()
        );
    }
    let pause = format!(
        "take_acquired:{},take_record:{}",
        acquisition.display(),
        record.display()
    );
    x.settings.push(("FBX_TEST_PAUSE".to_owned(), pause));
    let (mut writer, _writer_out) = x.beside("standby-b");
    answers_standby(&mut x).await;
    writer.kill().await.expect("the writer is killed");
    fbx_test_db::advance_lease_clock(&x.journal_admin(), LEASE_GONE).await;
    let held = holding(&acquisition, fbx_budget::MIN_LEASE).await;
    let acquired = std::time::Instant::now();
    assert_eq!(
        lease_row(&x).await,
        (epoch + 1, "standby-b".to_owned()),
        "the standby holds the lease while its connect is held after the acquisition"
    );
    #[expect(
        clippy::disallowed_methods,
        reason = "holds the session statement after the acquisition for half the bound"
    )]
    tokio::time::sleep(fbx_budget::TAKEOVER_CONNECT_BOUND / 2).await;
    drop(held);
    let _record_held = holding(&record, fbx_budget::TAKEOVER_CONNECT_BOUND).await;
    let stderr = x.exit().await;
    let ended = acquired.elapsed();
    let bound = fbx_budget::TAKEOVER_CONNECT_BOUND;
    assert!(
        stderr.contains(&format!(
            "the launch record read: not done within {} ms of the take",
            bound.as_millis()
        )),
        "the late step is named with the bound: {stderr}"
    );
    assert!(
        ended >= bound.saturating_sub(bound / 4) && ended < bound.saturating_add(bound / 4),
        "the start ends at the bound measured from the acquisition, not from the connect's return: {ended:?}"
    );
    let written: i64 = connect(&x.journal_url)
        .await
        .query_one(
            "SELECT count(*) FROM journal WHERE epoch = $1",
            &[&(epoch + 1)],
        )
        .await
        .expect("the journal")
        .get(0);
    assert_eq!(written, 0, "no writer started at the late take");
    let released: bool = connect(&x.journal_admin())
        .await
        .query_one(
            "SELECT expires_at = '-infinity' FROM lease WHERE id = 1",
            &[],
        )
        .await
        .expect("the lease row")
        .get(0);
    assert_eq!(
        (lease_row(&x).await, released),
        ((epoch + 1, "standby-b".to_owned()), false),
        "the late take leaves its lease to lapse, not released"
    );
}

#[tokio::test]
async fn a_chronyc_that_answers_slowly_still_feeds_the_clock() {
    let mut x = exchange(SYNCED).await;
    x.serving().await;
    let from = x
        .wait_for("a seal", |r| {
            r.iter().any(|rec| matches!(rec.body, Body::Seal { .. }))
        })
        .await
        .last()
        .map(|rec| rec.position.seq())
        .expect("records");
    write(x.dir.path(), "mode", "slow\n");
    #[expect(
        clippy::disallowed_methods,
        reason = "gives the slow chronyc 6 s of feeding before the records are read again"
    )]
    tokio::time::sleep(Duration::from_secs(6)).await;
    let after: Vec<Body> = x
        .records()
        .await
        .into_iter()
        .filter(|rec| rec.position.seq() > from)
        .map(|rec| rec.body)
        .collect();
    assert!(
        after
            .iter()
            .filter(|b| matches!(b, Body::Seal { .. }))
            .count()
            >= 3,
        "a chronyc that answers after a pause still feeds the clock: {after:?}"
    );
}

#[tokio::test]
async fn a_clock_that_loses_trust_while_the_lease_is_taken_stops_the_start() {
    let mut x = exchange_with(SYNCED, &[("FBX_LEASE_MS", "15000")]).await;
    x.serving().await;
    x.child.kill().await.expect("the first process stops");
    fbx_test_db::advance_lease_clock(&x.journal_admin(), LEASE_GONE).await;
    let base = env("FBX_TEST_DATABASE_URL");
    let (prefix, _) = base.rsplit_once('/').expect("a URL with a database");
    let (_, name) = x
        .journal_url
        .rsplit_once('/')
        .expect("a URL with a database");
    let holder = connect(&format!("{prefix}/{name}")).await;
    holder
        .batch_execute("BEGIN; SELECT * FROM public.lease WHERE id = 1 FOR UPDATE")
        .await
        .expect("the lease row is locked, as an in-flight writer would");
    x.respawn();
    let watch = connect(&base).await;
    let mut waiting = false;
    for _ in 0..500 {
        let n: i64 = watch
            .query_one(
                "SELECT count(*) FROM pg_stat_activity WHERE usename = $1 AND query LIKE '%fbx_acquire%'",
                &[&x.role],
            )
            .await
            .expect("pg_stat_activity")
            .get(0);
        if n > 0 {
            waiting = true;
            break;
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "polls every 20 ms until the second process waits on the lease"
        )]
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(waiting, "the second process waits for the lease");
    x.set_tracking(UNSYNCED);
    #[expect(
        clippy::disallowed_methods,
        reason = "gives the waiting process 600 ms to read the clock gone untrusted before the holder lets go"
    )]
    tokio::time::sleep(Duration::from_millis(600)).await;
    holder
        .batch_execute("COMMIT")
        .await
        .expect("the lock is released");
    let stderr = x.exit().await;
    assert!(stderr.contains("lost its trust"), "{stderr}");
}

async fn trickling_bucket() -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let addr = listener.local_addr().expect("an address");
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = Vec::new();
            let mut buf = [0; 4096];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => request.extend_from_slice(buf.get(..n).unwrap_or_default()),
                }
            }
            tokio::spawn(async move {
                if stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 100000\r\n\r\n",
                    )
                    .await
                    .is_err()
                {
                    return;
                }
                loop {
                    #[expect(
                        clippy::disallowed_methods,
                        reason = "the trickling bucket stand-in sends one byte each 200 ms"
                    )]
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    if stream.write_all(b"x").await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    addr
}

#[tokio::test]
async fn a_bucket_whose_answer_trickles_after_its_headers_stops_the_start() {
    let mut x = exchange_with(SYNCED, &[("FBX_LEASE_MS", "15000")]).await;
    x.serving().await;
    x.wait_for("an archived seal", |r| {
        r.iter()
            .filter(|rec| matches!(rec.body, Body::Seal { .. }))
            .count()
            >= 2
    })
    .await;
    x.child.kill().await.expect("the first process stops");
    fbx_test_db::advance_lease_clock(&x.journal_admin(), LEASE_GONE).await;
    let trickling = format!("http://{}", trickling_bucket().await);
    x.settings.retain(|(k, _)| k != "AWS_ENDPOINT_URL");
    x.settings.push(("AWS_ENDPOINT_URL".to_owned(), trickling));
    x.respawn();
    let stderr = x.exit().await;
    assert!(stderr.contains("the writer"), "{stderr}");
}

#[tokio::test]
async fn a_lost_key_store_connection_stops_the_process_naming_it() {
    let mut x = exchange(SYNCED).await;
    x.serving().await;
    let keys = setting(&x, "FBX_KEYS_URL");
    let (_, database) = keys.rsplit_once('/').expect("a database");
    connect(&env("FBX_TEST_DATABASE_URL"))
        .await
        .execute(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = $1",
            &[&database],
        )
        .await
        .expect("the key store's sessions end");
    let stderr = x.exit().await;
    assert!(stderr.contains("FBX_KEYS_URL"), "{stderr}");
}

async fn falls_silent_after(upstream: String, answers: usize) -> SocketAddr {
    falls_silent_after_the_first(upstream, 0, answers).await
}

/// A proxy to `upstream` whose first `whole` connections pass every message, and whose later
/// ones fall silent after `answers` `ReadyForQuery` messages each.
async fn falls_silent_after_the_first(
    upstream: String,
    whole: usize,
    answers: usize,
) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let addr = listener.local_addr().expect("an address");
    tokio::spawn(async move {
        let mut accepted = 0_usize;
        while let Ok((inbound, _)) = listener.accept().await {
            let upstream = upstream.clone();
            let answers = if accepted < whole {
                usize::MAX
            } else {
                answers
            };
            accepted += 1;
            tokio::spawn(async move {
                let Ok(out) = tokio::net::TcpStream::connect(upstream).await else {
                    return;
                };
                let (mut from_client, mut to_client) = inbound.into_split();
                let (mut from_server, mut to_server) = out.into_split();
                let silent = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                let hushed = std::sync::Arc::clone(&silent);
                tokio::spawn(async move {
                    let mut buf = [0_u8; 8192];
                    while let Ok(n) = from_client.read(&mut buf).await {
                        if n == 0 {
                            break;
                        }
                        if !hushed.load(std::sync::atomic::Ordering::SeqCst)
                            && to_server.write_all(&buf[..n]).await.is_err()
                        {
                            break;
                        }
                    }
                    std::future::pending::<()>().await;
                });
                let (mut frames, mut ready, mut buf) = (Vec::new(), 0, [0_u8; 8192]);
                while let Ok(n) = from_server.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    frames.extend_from_slice(&buf[..n]);
                    while frames.len() >= 5 {
                        let len = u32::from_be_bytes([frames[1], frames[2], frames[3], frames[4]]);
                        let whole = usize::try_from(len).expect("a length") + 1;
                        if frames.len() < whole {
                            break;
                        }
                        if frames[0] == b'Z' {
                            ready += 1;
                            if ready >= answers {
                                silent.store(true, std::sync::atomic::Ordering::SeqCst);
                            }
                        }
                        frames.drain(..whole);
                    }
                    if to_client.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
                std::future::pending::<()>().await;
            });
        }
    });
    addr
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
async fn a_database_that_falls_silent_after_its_handshake_stops_the_start_naming_it() {
    for (name, answers) in [
        ("FBX_KEYS_URL", 1),
        ("FBX_KEYS_URL", 2),
        ("FBX_JOURNAL_URL", 1),
        ("FBX_JOURNAL_URL", 2),
    ] {
        let tag: u64 = rand::rng().random();
        let (real, _silent) = database(tag, "silent").await;
        let proxy = falls_silent_after(host_port(&real), answers).await;
        let url = through(&real, proxy);
        let started = std::time::Instant::now();
        let mut x = exchange_with(SYNCED, &[(name, url.as_str())]).await;
        let stderr = x.exit().await;
        assert!(stderr.contains(name), "{name} after {answers}: {stderr}");
        assert!(
            started.elapsed() < Duration::from_secs(25),
            "{name} after {answers}: {:?}",
            started.elapsed()
        );
    }
}

#[tokio::test]
async fn a_server_that_cannot_listen_takes_no_lease_and_writes_nothing() {
    let taken = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let at = taken.local_addr().expect("an address");
    let listen = at.to_string();
    let dir = tempfile::tempdir().expect("a directory");
    let custody = custody_settings(dir.path(), &listen);
    let mut custody_taken: Vec<(&str, &str)> = custody
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    custody_taken.push(("FBX_LISTEN", "127.0.0.1:0"));
    let public_taken = vec![("FBX_LISTEN", listen.as_str())];
    for (name, overrides) in [("FBX_LISTEN", public_taken), ("CUSTODY", custody_taken)] {
        let mut x = exchange_with(SYNCED, &overrides).await;
        let stderr = x.exit().await;
        assert!(stderr.contains(&format!("{name} {at}:")), "{stderr}");
        assert_eq!(
            x.printed().await,
            Vec::<String>::new(),
            "{name}: a failed bind prints no line"
        );
        nothing_taken_or_written(&x).await;
        if name == "CUSTODY" {
            x.settings.retain(|(k, _)| k != "FBX_CUSTODY_LISTEN");
            x.settings
                .push(("FBX_CUSTODY_LISTEN".to_owned(), "127.0.0.1:0".to_owned()));
            x.respawn();
            x.serving().await;
            let bound = x.listening("FBX_CUSTODY_LISTEN").await;
            assert_ne!(bound.port(), 0, "the same settings on a free port print it");
        }
    }
    drop(taken);
}

async fn nothing_taken_or_written(x: &Exchange) {
    let (_, rest) = x.journal_url.rsplit_once('@').expect("credentials");
    let (_, database) = rest.split_once('/').expect("a database");
    let (prefix, _) = env("FBX_TEST_DATABASE_URL")
        .rsplit_once('/')
        .map(|(p, d)| (p.to_owned(), d.to_owned()))
        .expect("a URL with a database");
    let admin = connect(&format!("{prefix}/{database}")).await;
    let lease = admin
        .query_one("SELECT epoch, holder FROM lease", &[])
        .await
        .expect("the lease row");
    assert_eq!(
        (lease.get::<_, i64>(0), lease.get::<_, String>(1)),
        (0, String::new()),
        "a process that cannot serve never takes the lease"
    );
    let records: i64 = admin
        .query_one("SELECT count(*) FROM journal", &[])
        .await
        .expect("a count")
        .get(0);
    assert_eq!(records, 0, "nor writes a launch");
}

#[tokio::test]
async fn a_binary_on_port_0_prints_each_address_it_bound() {
    let dir = tempfile::tempdir().expect("a directory");
    let custody = custody_settings(dir.path(), "127.0.0.1:0");
    let mut overrides: Vec<(&str, &str)> = custody
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    overrides.push(("FBX_LISTEN", "127.0.0.1:0"));
    let mut x = exchange_with(SYNCED, &overrides).await;
    x.serving().await;
    let public = x.addr().await;
    let custody = x.listening("FBX_CUSTODY_LISTEN").await;
    assert!(
        public.port() != 0 && custody.port() != 0 && public != custody,
        "{public} {custody}"
    );
    assert_eq!(get_markets(public).await, Some(200), "markets on {public}");
    x.child.kill().await.expect("the binary stops");
    assert_eq!(
        x.printed().await,
        [
            format!("listening FBX_LISTEN {public}"),
            format!("listening FBX_CUSTODY_LISTEN {custody}"),
        ],
        "one line per listener it bound"
    );
}

async fn install_command(
    admin_url: &str,
    role: &str,
    password_file: &Path,
    bucket: &str,
) -> std::process::Output {
    install_command_with(admin_url, role, password_file, bucket, &[]).await
}

async fn install_command_with(
    admin_url: &str,
    role: &str,
    password_file: &Path,
    bucket: &str,
    overrides: &[(&str, &str)],
) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_fbx-exchange"))
        .arg("install")
        .env_clear()
        .env("FBX_ADMIN_URL", admin_url)
        .env("FBX_WRITER_ROLE", role)
        .env("FBX_WRITER_PASSWORD_FILE", password_file)
        .env("FBX_BUCKET", bucket)
        .env("FBX_RETENTION_DAYS", "1")
        .env("FBX_S3_PATH_STYLE", "1")
        .env("AWS_ENDPOINT_URL", env("FBX_TEST_S3_ENDPOINT"))
        .env("AWS_ACCESS_KEY_ID", env("FBX_TEST_S3_ACCESS_KEY"))
        .env("AWS_SECRET_ACCESS_KEY", env("FBX_TEST_S3_SECRET_KEY"))
        .env("AWS_REGION", "us-east-1")
        .env("FBX_ENVIRONMENT", "local")
        .envs(overrides.iter().copied())
        .output()
        .await
        .expect("the binary runs")
}

async fn retention(bucket: &str) -> (Option<ObjectLockRetentionMode>, Option<i32>) {
    let lock = s3()
        .get_object_lock_configuration()
        .bucket(bucket)
        .send()
        .await
        .expect("the bucket's Object Lock configuration");
    let rule = lock
        .object_lock_configuration()
        .and_then(ObjectLockConfiguration::rule)
        .and_then(ObjectLockRule::default_retention);
    (
        rule.and_then(|r| r.mode().cloned()),
        rule.and_then(DefaultRetention::days),
    )
}

fn stderr(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[tokio::test]
async fn install_makes_the_journal_and_bucket_the_server_runs_on_and_a_second_install_changes_nothing()
 {
    let tag: u64 = rand::rng().random();
    let (admin_url, journal_db) = database(tag, "journal").await;
    let role = format!("fbx_writer_{tag:016x}");
    let bucket = format!("fbx-inst-{tag:016x}");
    let dir = tempfile::tempdir().expect("a directory");
    let password = write(dir.path(), "writer.password", &format!("pw{tag:016x}\n"));
    let first = install_command(&admin_url, &role, &password, &bucket).await;
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(
        retention(&bucket).await,
        (Some(ObjectLockRetentionMode::Compliance), Some(1)),
        "the bucket keeps every object in compliance mode for the days given"
    );
    let again = install_command(&admin_url, &role, &password, &bucket).await;
    assert!(
        again.status.success(),
        "{}",
        String::from_utf8_lossy(&again.stderr)
    );
    assert!(
        String::from_utf8_lossy(&again.stdout).contains("already installed"),
        "{}",
        String::from_utf8_lossy(&again.stdout)
    );
    let journal_url = with_role(&admin_url, &role, &format!("pw{tag:016x}"));
    let mut x = exchange_on(
        SYNCED,
        (journal_url, role.clone()),
        bucket,
        (tag, journal_db),
        dir,
        (&[], &[]),
    )
    .await;
    x.serving().await;
    x.wait_for("the server seals on what install made", |records| {
        records.iter().any(|r| matches!(r.body, Body::Seal { .. }))
    })
    .await;
}

#[tokio::test]
async fn install_refuses_a_writer_role_it_did_not_make() {
    let tag: u64 = rand::rng().random();
    let (admin_url, _journal) = database(tag, "journal").await;
    let role = format!("fbx_writer_{tag:016x}");
    connect(&admin_url)
        .await
        .batch_execute(&format!("CREATE ROLE {role} LOGIN"))
        .await
        .expect("a role install did not make");
    let bucket = format!("fbx-inst-{tag:016x}");
    let dir = tempfile::tempdir().expect("a directory");
    let password = write(dir.path(), "writer.password", "pw");
    let out = install_command(&admin_url, &role, &password, &bucket).await;
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("writer role"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[tokio::test]
async fn check_feed_prints_one_quote_from_a_trusted_feed_and_fails_on_an_untrusted_one() {
    let (feed_url, ca) = feed().await;
    let dir = tempfile::tempdir().expect("a directory");
    let ca = write(dir.path(), "feed-ca.pem", &ca);
    let ok = Command::new(env!("CARGO_BIN_EXE_fbx-exchange"))
        .arg("check-feed")
        .env_clear()
        .env("FBX_FEED_URL", &feed_url)
        .env("FBX_FEED_CA", &ca)
        .output()
        .await
        .expect("the binary runs");
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let mid = parse_book(book_now().as_bytes())
        .expect("the served book parses")
        .expect("a quote")
        .mid;
    let out = String::from_utf8_lossy(&ok.stdout);
    assert!(out.starts_with(&format!("mid {} ", mid.ticks())), "{out}");
    let untrusted = Command::new(env!("CARGO_BIN_EXE_fbx-exchange"))
        .arg("check-feed")
        .env_clear()
        .env("FBX_FEED_URL", &feed_url)
        .output()
        .await
        .expect("the binary runs");
    assert!(!untrusted.status.success());
    assert!(
        stderr(&untrusted).contains("certificate"),
        "refused for its certificate: {}",
        stderr(&untrusted)
    );
}

#[tokio::test]
async fn check_feed_refuses_a_quote_the_server_would_not_use() {
    let (feed_url, ca) = feed_serving(book_a_minute_old).await;
    let dir = tempfile::tempdir().expect("a directory");
    let ca = write(dir.path(), "feed-ca.pem", &ca);
    let out = Command::new(env!("CARGO_BIN_EXE_fbx-exchange"))
        .arg("check-feed")
        .env_clear()
        .env("FBX_FEED_URL", &feed_url)
        .env("FBX_FEED_CA", &ca)
        .output()
        .await
        .expect("the binary runs");
    assert_eq!(
        out.status.code(),
        Some(2),
        "a minute-old quote is read but not usable: {}",
        stderr(&out)
    );
    assert!(stderr(&out).contains("not usable"), "{}", stderr(&out));
}

fn book_in_an_auction() -> String {
    book_now().replace("\"auction_mode\":false", "\"auction_mode\":true")
}

#[tokio::test]
async fn check_feed_reports_a_book_that_gives_no_quote() {
    let (feed_url, ca) = feed_serving(book_in_an_auction).await;
    let dir = tempfile::tempdir().expect("a directory");
    let ca = write(dir.path(), "feed-ca.pem", &ca);
    let out = Command::new(env!("CARGO_BIN_EXE_fbx-exchange"))
        .arg("check-feed")
        .env_clear()
        .env("FBX_FEED_URL", &feed_url)
        .env("FBX_FEED_CA", &ca)
        .output()
        .await
        .expect("the binary runs");
    assert_eq!(
        out.status.code(),
        Some(3),
        "a book in an auction is read but gives no quote: {}",
        stderr(&out)
    );
    assert!(stderr(&out).contains("gives no quote"), "{}", stderr(&out));
}

const UNDO_JOURNAL_MIGRATIONS_AFTER_V12: &str = "DELETE FROM public.record_kind \
     WHERE kind IN ('key_created', 'key_scopes_changed', 'key_revoked', \
     'pilot_account_enrolled', 'owner_wallet_added', 'owner_wallet_removed', \
     'owner_wallet_confirmed', 'attempt_authorized', 'attempt_resolved', \
     'rail_paused', 'rail_resumed', 'rail_closing', 'funding_stop'); \
     DROP FUNCTION IF EXISTS public.fbx_append_format_3_s1(bigint, text[]); \
     DROP FUNCTION IF EXISTS public.fbx_check_option_s1(jsonb); \
     DROP FUNCTION IF EXISTS public.fbx_append_format_3_decimal(bigint, text[]); \
     DROP FUNCTION public.fbx_append_format_3(bigint, text[]); \
     DROP FUNCTION public.fbx_append_v21(bigint, text[]); \
     DROP FUNCTION IF EXISTS public.fbx_latch_archive_breach(bigint, bigint, bytea, text); \
     DROP FUNCTION IF EXISTS public.fbx_note_definition_attempt(bigint, bigint, bigint); \
     DROP TABLE IF EXISTS public.definition_attempt; \
     DROP FUNCTION public.fbx_note_walk(bigint, bigint, bytea, bigint, bytea, text); \
     DROP TABLE public.archive_walk; \
     ALTER TABLE public.segment DROP COLUMN defined_at; \
     DROP FUNCTION public.fbx_custody_lease(bigint, uuid, boolean); \
     DROP TABLE public.custody_lease; \
     DROP INDEX public.segment_last_idx; \
     DROP FUNCTION public.fbx_generation_end(bigint, bigint); \
     DROP FUNCTION public.fbx_release(bigint); \
     DROP FUNCTION public.fbx_now(); \
     DELETE FROM refinery_schema_history WHERE version >= 13";

#[tokio::test]
async fn a_second_install_applies_a_new_writer_password_and_a_missing_migration() {
    let tag: u64 = rand::rng().random();
    let (admin_url, _journal) = database(tag, "journal").await;
    let role = format!("fbx_writer_{tag:016x}");
    let bucket = format!("fbx-inst-{tag:016x}");
    let dir = tempfile::tempdir().expect("a directory");
    let first = write(dir.path(), "first.password", "first-password\n");
    let out = install_command(&admin_url, &role, &first, &bucket).await;
    assert!(out.status.success(), "{}", stderr(&out));
    let admin = connect(&admin_url).await;
    admin
        .batch_execute(UNDO_JOURNAL_MIGRATIONS_AFTER_V12)
        .await
        .expect("the newest migrations undone, as on a shard installed before them");
    let rotated = write(dir.path(), "rotated.password", "rotated-password\n");
    let out = install_command(&admin_url, &role, &rotated, &bucket).await;
    assert!(out.status.success(), "{}", stderr(&out));
    let kinds: i64 = admin
        .query_one(
            "SELECT count(*) FROM public.record_kind \
             WHERE kind IN ('key_created', 'key_scopes_changed', 'key_revoked')",
            &[],
        )
        .await
        .expect("a lookup")
        .get(0);
    assert_eq!(kinds, 3, "the second install ran the missing migration");
    let pilot_kinds: i64 = admin
        .query_one(
            "SELECT count(*) FROM public.record_kind \
             WHERE kind IN ('pilot_account_enrolled', 'owner_wallet_added', \
             'owner_wallet_removed', 'owner_wallet_confirmed', 'attempt_authorized', \
             'attempt_resolved', 'rail_paused', 'rail_resumed', 'rail_closing', 'funding_stop')",
            &[],
        )
        .await
        .expect("a lookup")
        .get(0);
    assert_eq!(
        pilot_kinds, 10,
        "the second install ran the newest migration"
    );
    let append: String = admin
        .query_one(
            "SELECT pg_get_functiondef('public.fbx_append(bigint, text[])'::regprocedure)",
            &[],
        )
        .await
        .expect("a lookup")
        .get(0);
    assert!(
        append.contains("PERFORM public.fbx_append_v21(p_epoch, p_lines)"),
        "the second install brought back the newest migration's set-based append"
    );
    let row_loop: String = admin
        .query_one(
            "SELECT pg_get_functiondef('public.fbx_append_v21(bigint, text[])'::regprocedure)",
            &[],
        )
        .await
        .expect("a lookup")
        .get(0);
    assert!(
        row_loop
            .contains("a format-2 launch or an upgrade needs rails as an array of rail objects"),
        "the second install brought back the newest migration's rails rule"
    );
    let option_append: bool = admin
        .query_one(
            "SELECT to_regprocedure('public.fbx_append_format_3_decimal(bigint,text[])') IS NOT NULL
                AND to_regprocedure('public.fbx_append_format_3_s1(bigint,text[])') IS NOT NULL",
            &[],
        )
        .await
        .expect("a lookup")
        .get(0);
    assert!(
        option_append,
        "the second install restored both private option append functions"
    );
    let writer =
        tokio_postgres::connect(&with_role(&admin_url, &role, "rotated-password"), NoTls).await;
    assert!(writer.is_ok(), "the writer signs in with the new password");
    let old = tokio_postgres::connect(&with_role(&admin_url, &role, "first-password"), NoTls).await;
    assert!(old.is_err(), "the old password no longer works");
}

#[tokio::test]
async fn install_refuses_an_existing_bucket_whose_retention_differs() {
    let tag: u64 = rand::rng().random();
    let (admin_url, _journal) = database(tag, "journal").await;
    let role = format!("fbx_writer_{tag:016x}");
    let bucket = format!("fbx-inst-{tag:016x}");
    let dir = tempfile::tempdir().expect("a directory");
    let password = write(dir.path(), "writer.password", "pw\n");
    let out = install_command(&admin_url, &role, &password, &bucket).await;
    assert!(out.status.success(), "{}", stderr(&out));
    let out = install_command_with(
        &admin_url,
        &role,
        &password,
        &bucket,
        &[("FBX_RETENTION_DAYS", "2")],
    )
    .await;
    assert!(!out.status.success(), "a bucket kept 1 day passed for 2");
    assert!(stderr(&out).contains("retention"), "{}", stderr(&out));
    assert_eq!(
        retention(&bucket).await,
        (Some(ObjectLockRetentionMode::Compliance), Some(1)),
        "the existing retention is left as it was"
    );
}

#[tokio::test]
async fn install_finishes_a_bucket_it_made_without_its_retention() {
    let tag: u64 = rand::rng().random();
    let (admin_url, _journal) = database(tag, "journal").await;
    let role = format!("fbx_writer_{tag:016x}");
    let bucket = format!("fbx-inst-{tag:016x}");
    s3().create_bucket()
        .bucket(&bucket)
        .object_lock_enabled_for_bucket(true)
        .send()
        .await
        .expect(
            "a bucket with Object Lock and no default retention, as a failed first install leaves",
        );
    let dir = tempfile::tempdir().expect("a directory");
    let password = write(dir.path(), "writer.password", "pw\n");
    let out = install_command(&admin_url, &role, &password, &bucket).await;
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        retention(&bucket).await,
        (Some(ObjectLockRetentionMode::Compliance), Some(1))
    );
}

#[tokio::test]
async fn install_refuses_a_production_retention_under_seven_years() {
    let tag: u64 = rand::rng().random();
    let (admin_url, _journal) = database(tag, "journal").await;
    let role = format!("fbx_writer_{tag:016x}");
    let bucket = format!("fbx-inst-{tag:016x}");
    let dir = tempfile::tempdir().expect("a directory");
    let password = write(dir.path(), "writer.password", "pw\n");
    let out = install_command_with(
        &admin_url,
        &role,
        &password,
        &bucket,
        &[
            ("FBX_ENVIRONMENT", "production"),
            ("FBX_RETENTION_DAYS", "2556"),
        ],
    )
    .await;
    assert!(!out.status.success(), "production kept for under 7 years");
    assert!(stderr(&out).contains("2557"), "{}", stderr(&out));
    let out = install_command_with(
        &admin_url,
        &role,
        &password,
        &bucket,
        &[
            ("FBX_ENVIRONMENT", "production"),
            ("FBX_RETENTION_DAYS", "2558"),
        ],
    )
    .await;
    assert!(
        stderr(&out).contains("FBX_RETENTION_DAYS must be 2557 in production"),
        "{}",
        stderr(&out)
    );
}

#[tokio::test]
async fn install_names_a_bucket_it_cannot_read_instead_of_creating_one() {
    let tag: u64 = rand::rng().random();
    let (admin_url, _journal) = database(tag, "journal").await;
    let role = format!("fbx_writer_{tag:016x}");
    let bucket = format!("fbx-inst-{tag:016x}");
    let dir = tempfile::tempdir().expect("a directory");
    let password = write(dir.path(), "writer.password", "pw\n");
    let out = install_command_with(
        &admin_url,
        &role,
        &password,
        &bucket,
        &[("AWS_SECRET_ACCESS_KEY", "not-the-secret")],
    )
    .await;
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("could not be read"),
        "{}",
        stderr(&out)
    );
}

#[tokio::test]
async fn install_refuses_a_path_style_setting_that_is_not_0_or_1() {
    let tag: u64 = rand::rng().random();
    let (admin_url, _journal) = database(tag, "journal").await;
    let role = format!("fbx_writer_{tag:016x}");
    let bucket = format!("fbx-inst-{tag:016x}");
    let dir = tempfile::tempdir().expect("a directory");
    let password = write(dir.path(), "writer.password", "pw\n");
    let out = install_command_with(
        &admin_url,
        &role,
        &password,
        &bucket,
        &[("FBX_S3_PATH_STYLE", "yes")],
    )
    .await;
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("FBX_S3_PATH_STYLE must be 0 or 1"),
        "{}",
        stderr(&out)
    );
}

async fn key_command(
    keys_url: &str,
    master: &str,
    environment: &str,
    args: &[&str],
) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_fbx-exchange"))
        .arg("key")
        .args(args)
        .env_clear()
        .env("FBX_KEYS_URL", keys_url)
        .env("FBX_MASTER_KEY_FILE", master)
        .env("FBX_ENVIRONMENT", environment)
        .output()
        .await
        .expect("the key command runs")
}

struct MadeKey {
    id: String,
    secret: [u8; 32],
}

async fn made_key(x: &Exchange, args: &[&str]) -> (MadeKey, std::process::Output) {
    let out = key_command(
        &setting(x, "FBX_KEYS_URL"),
        &setting(x, "FBX_MASTER_KEY_FILE"),
        "certification",
        args,
    )
    .await;
    assert!(out.status.success(), "{}", stderr(&out));
    let line: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("one JSON line on standard output");
    let secret_hex = line["secret"].as_str().expect("a secret");
    let mut secret = [0u8; 32];
    for (i, b) in secret.iter_mut().enumerate() {
        *b = u8::from_str_radix(&secret_hex[2 * i..2 * i + 2], 16).expect("hex");
    }
    (
        MadeKey {
            id: line["id"].as_str().expect("an id").to_owned(),
            secret,
        },
        out,
    )
}

async fn http(addr: SocketAddr, request: &str) -> (u16, serde_json::Value) {
    let mut stream = tokio::net::TcpStream::connect(addr)
        .await
        .expect("connects");
    stream.write_all(request.as_bytes()).await.expect("sends");
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.expect("reads");
    let text = String::from_utf8_lossy(&answer);
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let body = text
        .split_once("\r\n\r\n")
        .and_then(|(_, b)| serde_json::from_str(b).ok())
        .unwrap_or(serde_json::Value::Null);
    (status, body)
}

/// Whether `answer` is a 503 the writer gives while it catches up, for a request it did not take:
/// `resuming` (it journals the scheduled times it missed) or `records_unavailable` (the bucket is
/// behind), both `not_applied` (spec 1 part 2, Errors; plan 1zg section 5.4), so the client may
/// send the request again. `records_unavailable_pending` may have been recorded and is not one.
/// A loaded host makes a running writer fall into both for a while after it first served.
fn catching_up(answer: &(u16, serde_json::Value)) -> bool {
    answer.0 == 503
        && matches!(
            answer.1["code"].as_str(),
            Some("resuming" | "records_unavailable")
        )
}

async fn markets_served(addr: SocketAddr) -> Value {
    for _ in 0..RESUMING_TRIES {
        let answer = http(
            addr,
            "GET /v1/markets HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        )
        .await;
        if !catching_up(&answer) {
            let (status, v) = answer;
            assert_eq!(status, 200, "{v}");
            return v;
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "reads again every 100 ms while the writer catches up"
        )]
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("/v1/markets still answered 503 while catching up after {RESUMING_TRIES} tries");
}

async fn generation(addr: SocketAddr) -> String {
    markets_served(addr).await["watermark"]["gen"]
        .as_str()
        .expect("a generation")
        .to_owned()
}

const RESUMING_TRIES: u64 = 100;

/// Signs `request` as the key's `n`th request and sends it. A 503 `resuming` or
/// `records_unavailable` answer with `outcome` `not_applied` ([`catching_up`]) means the write
/// was not taken (spec 1 part 2, Errors), and spec 1h tells the client to try again. The
/// try may still have left traces: admission used up its nonce, and a faucet claim may have
/// opened its account before the credit was refused. Opening an open account records nothing,
/// so trying again is safe. The request is signed again with the next nonce, up to
/// `RESUMING_TRIES` times, and the test fails naming the request if the exchange is still
/// catching up. Any other answer is returned at once. Request `n` signs nonces from
/// `n * RESUMING_TRIES`, so every try of a later request carries a larger nonce than every try
/// of an earlier one.
async fn signed(
    addr: SocketAddr,
    key: &MadeKey,
    n: u64,
    request: (&str, &str, &str),
) -> (u16, serde_json::Value) {
    let first = n.checked_mul(RESUMING_TRIES).expect("a nonce in range");
    let last = first.checked_add(RESUMING_TRIES).expect("a nonce in range");
    let mut code = String::new();
    for nonce in first..last {
        let answer = signed_once(addr, key, nonce, request).await;
        if !catching_up(&answer) {
            return answer;
        }
        answer.1["code"]
            .as_str()
            .unwrap_or_default()
            .clone_into(&mut code);
        #[expect(
            clippy::disallowed_methods,
            reason = "retries every 100 ms while the server catches up"
        )]
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (method, target, _) = request;
    panic!("{method} {target} still answered 503 {code} after {RESUMING_TRIES} tries");
}

async fn signed_once(
    addr: SocketAddr,
    key: &MadeKey,
    nonce: u64,
    (method, target, body): (&str, &str, &str),
) -> (u16, serde_json::Value) {
    let generation = generation(addr).await;
    let ts = u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after 1970")
            .as_millis(),
    )
    .expect("fits");
    let sig = fbx_api::signing::sign(
        &key.secret,
        &generation,
        ts,
        nonce,
        method,
        target,
        body.as_bytes(),
    );
    http(
        addr,
        &format!(
            "{method} {target} HTTP/1.1\r\nHost: localhost\r\nfbx-key: {}\r\nfbx-generation: {generation}\r\nfbx-timestamp: {ts}\r\nfbx-nonce: {nonce}\r\nfbx-signature: {sig}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            key.id,
            body.len()
        ),
    )
    .await
}

const ORDER: &str = r#"{"client_id":1,"lots":1,"price":6000000,"side":"buy","tif":"gtc"}"#;

const RESUMING: &str =
    r#"{"code":"resuming","message":"journaling the scheduled times missed while down"}"#;

async fn stand_in(
    answer: fn(usize) -> (u16, &'static str),
) -> (SocketAddr, std::sync::Arc<std::sync::Mutex<Vec<u64>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let addr = listener.local_addr().expect("an address");
    let nonces = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = std::sync::Arc::clone(&nonces);
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.expect("a connection");
            let mut request = Vec::new();
            let mut buf = [0u8; 4096];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = stream.read(&mut buf).await.expect("reads");
                assert!(n > 0, "the request ends before its headers do");
                request.extend_from_slice(&buf[..n]);
            }
            let text = String::from_utf8_lossy(&request).into_owned();
            let (status, body) = if text.starts_with("GET /v1/markets ") {
                (
                    200,
                    format!(r#"{{"watermark":{{"gen":"{GENERATION}","seq":0}}}}"#),
                )
            } else {
                let nonce: u64 = text
                    .lines()
                    .find_map(|l| l.strip_prefix("fbx-nonce: "))
                    .expect("a nonce")
                    .parse()
                    .expect("a decimal nonce");
                let mut seen = seen.lock().expect("the nonces");
                let (status, body) = answer(seen.len());
                seen.push(nonce);
                (status, body.to_owned())
            };
            let reply = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(reply.as_bytes()).await.expect("answers");
            stream.shutdown().await.expect("closes");
        }
    });
    (addr, nonces)
}

fn stand_in_key() -> MadeKey {
    MadeKey {
        id: "00".repeat(16),
        secret: [7; 32],
    }
}

#[tokio::test]
async fn a_write_answered_resuming_is_signed_again_with_a_larger_nonce_and_any_other_answer_is_kept()
 {
    let (addr, nonces) = stand_in(|n| match n {
        0 | 1 => (503, RESUMING),
        2 => (200, r#"{"reply":"done"}"#),
        _ => (
            503,
            r#"{"code":"records_unavailable_pending","message":"the request may have been recorded"}"#,
        ),
    })
    .await;
    let key = stand_in_key();
    let (status, v) = signed(addr, &key, 1, ("POST", "/v1/faucet", "")).await;
    assert_eq!(
        (status, v["reply"].as_str()),
        (200, Some("done")),
        "a write refused twice with resuming, which the exchange did not take, is signed again until it is taken: {v}"
    );
    let (status, v) = signed(addr, &key, 2, ("POST", "/v1/faucet", "")).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (503, Some("records_unavailable_pending")),
        "an answer that may have been recorded is kept, never sent again: {v}"
    );
    let nonces = nonces.lock().expect("the nonces").clone();
    assert_eq!(
        nonces.len(),
        4,
        "three tries of the first write and one of the second: {nonces:?}"
    );
    assert!(
        nonces.windows(2).all(|w| w[0] < w[1]),
        "every try signs a larger nonce than the one before, as spec 1 signing item 4 asks: {nonces:?}"
    );
}

#[tokio::test]
async fn a_write_answered_records_unavailable_is_signed_again_and_a_pending_answer_is_kept() {
    let (addr, nonces) = stand_in(|n| match n {
        0 => (
            503,
            r#"{"code":"records_unavailable","message":"trading paused: records unavailable","outcome":"not_applied"}"#,
        ),
        1 => (503, RESUMING),
        2 => (200, r#"{"reply":"done"}"#),
        _ => (
            503,
            r#"{"code":"records_unavailable_pending","message":"the request may have been recorded"}"#,
        ),
    })
    .await;
    let key = stand_in_key();
    let (status, v) = signed(addr, &key, 1, ("POST", "/v1/orders", ORDER)).await;
    assert_eq!(
        (status, v["reply"].as_str()),
        (200, Some("done")),
        "a write refused while the writer catches up, paused then resuming, is signed again until it is taken: {v}"
    );
    let (status, v) = signed(addr, &key, 2, ("POST", "/v1/orders", ORDER)).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (503, Some("records_unavailable_pending")),
        "an answer that may have been recorded is kept, never sent again: {v}"
    );
    assert_eq!(
        nonces.lock().expect("the nonces").len(),
        4,
        "three tries of the first write and one of the second"
    );
}

#[tokio::test]
async fn a_write_still_answered_resuming_after_every_try_fails_the_test_naming_it() {
    let (addr, nonces) = stand_in(|_| (503, RESUMING)).await;
    let tried =
        tokio::spawn(
            async move { signed(addr, &stand_in_key(), 1, ("POST", "/v1/faucet", "")).await },
        )
        .await;
    let Err(stopped) = tried else {
        panic!("the helper returned instead of failing the test: {tried:?}");
    };
    let panic = stopped.try_into_panic().expect("the helper panicked");
    let message = panic
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| panic.downcast_ref::<&str>().map(|m| (*m).to_owned()))
        .expect("a panic message");
    assert!(
        message.contains("POST /v1/faucet") && message.contains("503 resuming"),
        "the failure names the method, the target and the answer: {message}"
    );
    assert_eq!(
        nonces.lock().expect("the nonces").len(),
        100,
        "the helper sent every one of its 100 tries before it failed"
    );
}

fn credits_follow_the_utc_day(
    mine: &[&Body],
    (first_before, first_after): (u64, u64),
    (before, after): (u64, u64),
    (second, v): (u16, &serde_json::Value),
) {
    let days: Vec<u64> = mine
        .iter()
        .filter_map(|b| match b {
            Body::FaucetCredit { day, .. } => Some(u64::from(*day)),
            _ => None,
        })
        .collect();
    let first = *days.first().expect("the first claim's credit");
    assert!(
        first == first_before || first == first_after,
        "the first credit's day {first} is the UTC day of its claim ({first_before} or {first_after})"
    );
    if let Some(&next) = days.get(1) {
        assert!(
            next == before || next == after,
            "the second credit's day {next} is the UTC day of its claim ({before} or {after})"
        );
    }
    let refused = (second, v["code"].as_str()) == (409, Some("faucet_used"));
    if first == before && before == after {
        assert!(
            refused && days.len() == 1,
            "a second claim the same UTC day is refused: {second} {v} {days:?}"
        );
    } else if first < before {
        assert!(
            second == 200 && days.len() == 2 && days[1] > first,
            "a claim on a later UTC day is credited: {second} {v} {days:?}"
        );
    } else {
        assert!(
            (refused && days.len() == 1) || (second == 200 && days.len() == 2 && days[1] > first),
            "a claim at midnight is refused with one credit or credited on the new day: {second} {v} {days:?}"
        );
    }
}

#[tokio::test]
async fn a_key_the_command_makes_claims_the_faucet_and_its_secret_is_shown_once_on_standard_output()
{
    let mut x = exchange(SYNCED).await;
    x.serving().await;
    let (key, out) = made_key(&x, &["create", "--account", "new", "--scope", "trade"]).await;
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(stdout.lines().count(), 1, "one line: {stdout}");
    let line: serde_json::Value = serde_json::from_str(&stdout).expect("JSON");
    let keys: Vec<&str> = line
        .as_object()
        .expect("an object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, ["account", "id", "scope", "secret"]);
    assert_eq!(line["scope"], "trade");
    let secret = line["secret"].as_str().expect("a secret");
    assert!(secret.len() == 64 && secret.bytes().all(|b| b.is_ascii_hexdigit()));
    assert!(
        !stderr(&out).contains(secret),
        "the secret is not on standard error"
    );
    let account = line["account"].as_str().expect("an account");
    assert!(account.len() == 32 && account.bytes().all(|b| b.is_ascii_hexdigit()));
    let utc_day = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after 1970")
            .as_secs()
            / 86_400
    };
    let first_before = utc_day();
    let (status, v) = signed(x.addr().await, &key, 1, ("POST", "/v1/faucet", "")).await;
    let first_after = utc_day();
    assert_eq!(
        status, 200,
        "the faucet answers a key the command made: {v}"
    );
    let (status, v) = signed(x.addr().await, &key, 2, ("POST", "/v1/orders", ORDER)).await;
    assert_eq!(status, 200, "a trade key places: {v}");
    let before = utc_day();
    let (second, v) = signed(x.addr().await, &key, 3, ("POST", "/v1/faucet", "")).await;
    let after = utc_day();
    let account_id = u128::from_str_radix(account, 16).expect("hex");
    let records = x.records().await;
    let mine: Vec<&Body> = records
        .iter()
        .filter(|r| r.account == Some(fbx_core::AccountId::new(account_id)))
        .map(|r| &r.body)
        .collect();
    assert!(
        matches!(mine.first(), Some(Body::AccountOpened)),
        "the first faucet claim opens the account before its credit: {mine:?}"
    );
    assert_eq!(
        mine.iter()
            .filter(|b| matches!(b, Body::AccountOpened))
            .count(),
        1,
        "a second claim opens nothing: {mine:?}"
    );
    credits_follow_the_utc_day(
        &mine,
        (first_before, first_after),
        (before, after),
        (second, &v),
    );
    let rows: i64 = connect(&setting(&x, "FBX_KEYS_URL"))
        .await
        .query_one("SELECT count(*) FROM api_key WHERE secret IS NOT NULL", &[])
        .await
        .expect("the key store")
        .get(0);
    assert_eq!(rows, 1, "the key store holds the key");
}

#[tokio::test]
async fn a_read_key_the_command_makes_cannot_trade() {
    let mut x = exchange(SYNCED).await;
    x.serving().await;
    let (key, _) = made_key(&x, &["create", "--account", "new", "--scope", "read"]).await;
    let (status, v) = signed(x.addr().await, &key, 1, ("GET", "/v1/balance", "")).await;
    assert_eq!(status, 200, "a read key reads: {v}");
    let (status, v) = signed(x.addr().await, &key, 2, ("POST", "/v1/orders", ORDER)).await;
    assert_eq!((status, v["code"].as_str()), (403, Some("scope")), "{v}");
}

#[tokio::test]
async fn a_key_the_command_limits_to_a_range_is_refused_from_another_address() {
    let mut x = exchange(SYNCED).await;
    x.serving().await;
    let (far, _) = made_key(
        &x,
        &[
            "create",
            "--account",
            "new",
            "--scope",
            "trade",
            "--range",
            "10.0.0.0/8",
        ],
    )
    .await;
    let (status, v) = signed(x.addr().await, &far, 1, ("GET", "/v1/balance", "")).await;
    assert_eq!((status, v["code"].as_str()), (403, Some("address")), "{v}");
    let (near, _) = made_key(
        &x,
        &[
            "create",
            "--account",
            "new",
            "--scope",
            "trade",
            "--range",
            "127.0.0.0/8",
            "--range",
            "::1/128",
        ],
    )
    .await;
    let mut answer = signed(x.addr().await, &near, 1, ("GET", "/v1/balance", "")).await;
    for nonce in 2..=100 {
        if answer.0 != 503 || answer.1["code"] != "records_unavailable" {
            break;
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "retries every 100 ms while the records are unavailable"
        )]
        tokio::time::sleep(Duration::from_millis(100)).await;
        answer = signed(x.addr().await, &near, nonce, ("GET", "/v1/balance", "")).await;
    }
    let (status, v) = answer;
    assert_eq!(status, 200, "{v}");
}

#[tokio::test]
async fn a_key_the_command_makes_for_an_account_works_for_that_account_and_a_revoked_one_is_refused()
 {
    let mut x = exchange(SYNCED).await;
    x.serving().await;
    let account = "0123456789abcdef0123456789abcdef";
    let (key, out) = made_key(&x, &["create", "--account", account, "--scope", "trade"]).await;
    let line: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON");
    assert_eq!(line["account"], account);
    let (status, v) = signed(x.addr().await, &key, 1, ("GET", "/v1/balance", "")).await;
    assert_eq!(status, 200, "{v}");
    let wrong = write(x.dir.path(), "wrong-master.key", &"cd".repeat(32));
    let out = key_command(
        &setting(&x, "FBX_KEYS_URL"),
        &wrong.display().to_string(),
        "certification",
        &["revoke", &key.id],
    )
    .await;
    assert!(out.status.success(), "{}", stderr(&out));
    let (status, v) = signed(x.addr().await, &key, 2, ("GET", "/v1/balance", "")).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (401, Some("nonce")),
        "a revoked key: {v}"
    );
}

async fn bare_key_store() -> (String, tempfile::TempDir, PathBuf, Dropped) {
    let tag: u64 = rand::rng().random();
    let (keys_url, keys_db) = database(tag, "identity").await;
    let dir = tempfile::tempdir().expect("a directory");
    let master = write(dir.path(), "master.key", &"ab".repeat(32));
    (keys_url, dir, master, keys_db)
}

async fn key_rows(keys_url: &str) -> i64 {
    let client = connect(keys_url).await;
    let exists: bool = client
        .query_one("SELECT to_regclass('api_key') IS NOT NULL", &[])
        .await
        .expect("the catalogue")
        .get(0);
    if !exists {
        return 0;
    }
    client
        .query_one("SELECT count(*) FROM api_key", &[])
        .await
        .expect("the key store")
        .get(0)
}

#[tokio::test]
async fn the_key_command_is_refused_in_production_before_it_connects() {
    let (keys_url, _dir, master, _keys) = bare_key_store().await;
    let master = master.display().to_string();
    for args in [
        &["create", "--account", "new", "--scope", "trade"][..],
        &["revoke", "0123456789abcdef0123456789abcdef"][..],
    ] {
        let out = key_command(UNREACHABLE, &master, "production", args).await;
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        assert!(
            stderr(&out).contains("production") && !stderr(&out).contains("FBX_KEYS_URL"),
            "refused for production, not for the database: {}",
            stderr(&out)
        );
    }
    let out = key_command(
        &keys_url,
        &master,
        "local",
        &["create", "--account", "new", "--scope", "trade"],
    )
    .await;
    assert!(out.status.success(), "a local stack does: {}", stderr(&out));
    assert_eq!(key_rows(&keys_url).await, 1);
    let state: String = connect(&keys_url)
        .await
        .query_one("SELECT state FROM api_key", &[])
        .await
        .expect("the key")
        .get(0);
    assert_eq!(state, "active");
}

const UNREACHABLE: &str = "postgres://fbx@127.0.0.1:1/nothing";

async fn feedback_command(keys_url: &str, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_fbx-exchange"))
        .arg("feedback")
        .args(args)
        .env_clear()
        .env("FBX_KEYS_URL", keys_url)
        .output()
        .await
        .expect("the feedback command runs")
}

#[tokio::test]
async fn the_feedback_command_prints_new_feedback_once_and_all_on_request_and_refuses_a_bad_argument()
 {
    let (keys_url, _dir, _master, _keys) = bare_key_store().await;
    let out = feedback_command(&keys_url, &[]).await;
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        out.stdout.is_empty(),
        "a store with no feedback prints nothing"
    );
    let keys = Keys::new(
        connect(&keys_url).await,
        fbx_api::keys::MasterKey::from_bytes([1; 32]),
    );
    keys.add_feedback(&fbx_api::support::NewFeedback {
        identity: None,
        view: "sign-in",
        agent: "Browser/1.0",
        message: "line one\nline two",
        may_reply: false,
    })
    .await
    .expect("stored");
    let out = feedback_command(&keys_url, &[]).await;
    assert!(out.status.success(), "{}", stderr(&out));
    let lines: Vec<Value> = String::from_utf8(out.stdout)
        .expect("text")
        .lines()
        .map(|l| serde_json::from_str(l).expect("one JSON line each"))
        .collect();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["message"], "line one\nline two");
    assert_eq!(lines[0]["view"], "sign-in");
    assert_eq!(lines[0]["agent"], "Browser/1.0");
    assert_eq!(lines[0]["may_reply"], false);
    assert_eq!(lines[0]["identity"], Value::Null);
    assert!(
        lines[0]["received_at"]
            .as_str()
            .is_some_and(|t| t.ends_with('Z'))
    );
    let again = feedback_command(&keys_url, &[]).await;
    assert!(
        again.status.success() && again.stdout.is_empty(),
        "listed once"
    );
    let all = feedback_command(&keys_url, &["--all"]).await;
    assert_eq!(
        String::from_utf8(all.stdout).expect("text").lines().count(),
        1
    );
    let bad = feedback_command(&keys_url, &["--everything"]).await;
    assert!(!bad.status.success() && bad.stdout.is_empty());
    assert!(stderr(&bad).contains("--everything"), "{}", stderr(&bad));
}

#[tokio::test]
async fn the_key_command_refuses_a_bad_argument_by_name_before_it_connects() {
    let (_keys_url, _dir, master, _keys) = bare_key_store().await;
    let master = master.display().to_string();
    let cases: [(&[&str], &str); 14] = [
        (&["create", "--account", "xyz", "--scope", "trade"], "xyz"),
        (
            &[
                "create",
                "--account",
                "0123456789ABCDEF0123456789ABCDEF",
                "--scope",
                "trade",
            ],
            "0123456789ABCDEF0123456789ABCDEF",
        ),
        (&["create", "--account", "new", "--scope", "admin"], "admin"),
        (
            &[
                "create",
                "--account",
                "new",
                "--scope",
                "trade",
                "--range",
                "10.0.0.0/33",
            ],
            "10.0.0.0/33",
        ),
        (&["create", "--scope", "trade"], "--account"),
        (&["create", "--account", "new"], "--scope"),
        (
            &[
                "create",
                "--account",
                "new",
                "--scope",
                "trade",
                "--colour",
                "red",
            ],
            "--colour",
        ),
        (
            &[
                "create",
                "--account",
                "new",
                "--account",
                "new",
                "--scope",
                "trade",
            ],
            "--account",
        ),
        (&["revoke", "nothex"], "nothex"),
        (&["revoke"], "key id"),
        (
            &[
                "create",
                "--account",
                " 0123456789abcdef0123456789abcdef",
                "--scope",
                "trade",
            ],
            " 0123456789abcdef0123456789abcdef",
        ),
        (
            &["revoke", "0123456789abcdef0123456789abcdef "],
            "0123456789abcdef0123456789abcdef ",
        ),
        (
            &["revoke", "0123456789abcdef0123456789abcdef", "extra"],
            "extra",
        ),
        (&["rotate"], "rotate"),
    ];
    for (args, named) in cases {
        let out = key_command(UNREACHABLE, &master, "certification", args).await;
        assert!(!out.status.success(), "{args:?} is refused");
        assert!(
            out.stdout.is_empty(),
            "{args:?} prints nothing on standard output"
        );
        assert!(
            stderr(&out).contains(named) && !stderr(&out).contains("FBX_KEYS_URL"),
            "{args:?} names {named}, not the database: {}",
            stderr(&out)
        );
    }
}

#[tokio::test]
async fn revoking_a_key_that_is_not_there_is_refused_by_name() {
    let (keys_url, _dir, master, _keys) = bare_key_store().await;
    let master = master.display().to_string();
    let made = key_command(
        &keys_url,
        &master,
        "local",
        &["create", "--account", "new", "--scope", "trade"],
    )
    .await;
    assert!(made.status.success(), "{}", stderr(&made));
    let absent = "0123456789abcdef0123456789abcdef";
    let out = key_command(&keys_url, &master, "local", &["revoke", absent]).await;
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains(&format!("no key {absent}")),
        "{}",
        stderr(&out)
    );
    let active: i64 = connect(&keys_url)
        .await
        .query_one("SELECT count(*) FROM api_key WHERE state = 'active'", &[])
        .await
        .expect("the key store")
        .get(0);
    assert_eq!(active, 1, "the other key is untouched");
}

async fn http_get(addr: SocketAddr, path: &str) -> Option<(u16, String)> {
    let mut stream = tokio::net::TcpStream::connect(addr).await.ok()?;
    stream
        .write_all(
            format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await
        .ok()?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.ok()?;
    let text = String::from_utf8_lossy(&answer).into_owned();
    let status = text.split_whitespace().nth(1)?.parse().ok()?;
    let body = text.split_once("\r\n\r\n").map(|(_, b)| b.to_owned())?;
    Some((status, body))
}

async fn kratos_stub() -> String {
    let app = Router::new().route(
        "/sessions/whoami",
        get(|| async {
            (
                axum::http::StatusCode::UNAUTHORIZED,
                [(axum::http::header::CONTENT_TYPE, "application/json")],
                "{\"error\":{\"id\":\"session_inactive\",\"code\":401}}",
            )
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let url = format!("http://{}/", listener.local_addr().expect("an address"));
    tokio::spawn(async move { axum::serve(listener, app).await.expect("the stub serves") });
    url
}

#[tokio::test]
async fn the_binary_serves_the_auth_proxy_only_when_kratos_is_set() {
    let kratos = kratos_stub().await;
    let keys = tempfile::tempdir().expect("a directory");
    let csrf = write(keys.path(), "csrf.key", &"cd".repeat(32));
    let csrf = csrf.display().to_string();
    let mut x = exchange_with(
        SYNCED,
        &[
            ("FBX_KRATOS_PUBLIC_URL", kratos.as_str()),
            ("FBX_KRATOS_ADMIN_URL", kratos.as_str()),
            ("FBX_CSRF_KEY_FILE", csrf.as_str()),
            ("FBX_PAGE_ORIGIN", "http://127.0.0.1:8080"),
        ],
    )
    .await;
    x.serving().await;
    let (status, body) = http_get(x.addr().await, "/auth/sessions/whoami")
        .await
        .expect("an answer");
    assert_eq!(status, 401, "{body}");
    assert!(
        body.contains("session_inactive"),
        "Kratos's own answer: {body}"
    );
    let mut bare = exchange(SYNCED).await;
    bare.serving().await;
    let (status, _) = http_get(bare.addr().await, "/auth/sessions/whoami")
        .await
        .expect("an answer");
    assert_eq!(status, 404, "without Kratos's URLs there is no /auth/");
}

#[tokio::test]
async fn an_expired_previous_csrf_key_does_not_stop_a_restart() {
    let kratos = kratos_stub().await;
    let keys = tempfile::tempdir().expect("a directory");
    let csrf = write(keys.path(), "csrf.key", &"cd".repeat(32));
    let old = write(keys.path(), "old.key", &"ef".repeat(32));
    let (csrf, old) = (csrf.display().to_string(), old.display().to_string());
    let past = (now_millis_for_test() - 1).to_string();
    let mut x = exchange_with(
        SYNCED,
        &[
            ("FBX_KRATOS_PUBLIC_URL", kratos.as_str()),
            ("FBX_KRATOS_ADMIN_URL", kratos.as_str()),
            ("FBX_CSRF_KEY_FILE", csrf.as_str()),
            ("FBX_PAGE_ORIGIN", "http://127.0.0.1:8080"),
            ("FBX_CSRF_PREVIOUS_KEY_FILE", old.as_str()),
            ("FBX_CSRF_PREVIOUS_UNTIL_MS", past.as_str()),
        ],
    )
    .await;
    x.serving().await;
    let gone = keys
        .path()
        .join("removed-after-the-day.key")
        .display()
        .to_string();
    let mut y = exchange_with(
        SYNCED,
        &[
            ("FBX_KRATOS_PUBLIC_URL", kratos.as_str()),
            ("FBX_KRATOS_ADMIN_URL", kratos.as_str()),
            ("FBX_CSRF_KEY_FILE", csrf.as_str()),
            ("FBX_PAGE_ORIGIN", "http://127.0.0.1:8080"),
            ("FBX_CSRF_PREVIOUS_KEY_FILE", gone.as_str()),
            ("FBX_CSRF_PREVIOUS_UNTIL_MS", past.as_str()),
        ],
    )
    .await;
    y.serving().await;
}

#[tokio::test]
async fn the_binary_needs_both_kratos_urls_and_each_must_be_a_url() {
    let keys = tempfile::tempdir().expect("a directory");
    let csrf = write(keys.path(), "csrf.key", &"cd".repeat(32));
    let short = write(keys.path(), "short.key", "cd");
    let (csrf, short) = (csrf.display().to_string(), short.display().to_string());
    for (overrides, named) in [
        (
            vec![
                ("FBX_KRATOS_PUBLIC_URL", "http://127.0.0.1:1/"),
                ("FBX_KRATOS_ADMIN_URL", "http://127.0.0.1:1/"),
                ("FBX_PAGE_ORIGIN", "http://127.0.0.1:8080"),
            ],
            "FBX_CSRF_KEY_FILE",
        ),
        (
            vec![
                ("FBX_KRATOS_PUBLIC_URL", "http://127.0.0.1:1/"),
                ("FBX_KRATOS_ADMIN_URL", "http://127.0.0.1:1/"),
                ("FBX_CSRF_KEY_FILE", short.as_str()),
                ("FBX_PAGE_ORIGIN", "http://127.0.0.1:8080"),
            ],
            "csrf",
        ),
        (
            vec![
                ("FBX_KRATOS_PUBLIC_URL", "http://127.0.0.1:1/"),
                ("FBX_KRATOS_ADMIN_URL", "http://127.0.0.1:1/"),
                ("FBX_CSRF_KEY_FILE", csrf.as_str()),
            ],
            "FBX_PAGE_ORIGIN",
        ),
        (
            vec![
                ("FBX_KRATOS_PUBLIC_URL", "http://127.0.0.1:1/"),
                ("FBX_KRATOS_ADMIN_URL", "http://127.0.0.1:1/"),
                ("FBX_CSRF_KEY_FILE", csrf.as_str()),
                ("FBX_PAGE_ORIGIN", "http://127.0.0.1:8080/path"),
            ],
            "FBX_PAGE_ORIGIN",
        ),
    ] {
        let mut x = exchange_with(SYNCED, &overrides).await;
        let stderr = x.exit().await;
        assert!(stderr.contains(named), "{overrides:?}: {stderr}");
    }
    let soon = (now_millis_for_test() + 3_600_000).to_string();
    let later = (now_millis_for_test() + 2 * 86_400_000).to_string();
    let old = write(keys.path(), "old.key", &"ef".repeat(32));
    let old = old.display().to_string();
    for (until, previous, named) in [
        (soon.as_str(), csrf.as_str(), "FBX_CSRF_PREVIOUS_KEY_FILE"),
        (later.as_str(), old.as_str(), "FBX_CSRF_PREVIOUS_UNTIL_MS"),
    ] {
        let overrides = vec![
            ("FBX_KRATOS_PUBLIC_URL", "http://127.0.0.1:1/"),
            ("FBX_KRATOS_ADMIN_URL", "http://127.0.0.1:1/"),
            ("FBX_CSRF_KEY_FILE", csrf.as_str()),
            ("FBX_PAGE_ORIGIN", "http://127.0.0.1:8080"),
            ("FBX_CSRF_PREVIOUS_KEY_FILE", previous),
            ("FBX_CSRF_PREVIOUS_UNTIL_MS", until),
        ];
        let mut x = exchange_with(SYNCED, &overrides).await;
        let stderr = x.exit().await;
        assert!(stderr.contains(named), "{overrides:?}: {stderr}");
    }
    for overrides in [
        vec![("FBX_KRATOS_PUBLIC_URL", "http://127.0.0.1:1/")],
        vec![("FBX_KRATOS_ADMIN_URL", "http://127.0.0.1:1/")],
        vec![
            ("FBX_KRATOS_PUBLIC_URL", "not a url"),
            ("FBX_KRATOS_ADMIN_URL", "http://127.0.0.1:1/"),
        ],
        vec![
            ("FBX_KRATOS_PUBLIC_URL", "http://127.0.0.1:1/"),
            ("FBX_KRATOS_ADMIN_URL", "ftp://127.0.0.1:1/"),
        ],
    ] {
        let mut x = exchange_with(SYNCED, &overrides).await;
        let stderr = x.exit().await;
        assert!(stderr.contains("FBX_KRATOS_"), "{overrides:?}: {stderr}");
    }
}

fn now_millis_for_test() -> u64 {
    u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after 1970")
            .as_millis(),
    )
    .expect("in range")
}

async fn watermark(addr: SocketAddr) -> Option<String> {
    let mut stream = tokio::net::TcpStream::connect(addr).await.ok()?;
    stream
        .write_all(b"GET /v1/markets HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .ok()?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.ok()?;
    let text = String::from_utf8_lossy(&answer);
    let body = text.split_once("\r\n\r\n").map_or("", |(_, b)| b);
    if body.is_empty() {
        return None;
    }
    let v: serde_json::Value = serde_json::from_str(body).expect("markets is JSON");
    Some(format!(
        "{}:{}",
        v["watermark"]["gen"].as_str().expect("a generation"),
        v["watermark"]["seq"].as_u64().expect("a seq")
    ))
}

async fn check_records(x: &Exchange, bucket: &str, positions: &[String]) -> (i32, String, String) {
    let keep = [
        "FBX_S3_PATH_STYLE",
        "AWS_ENDPOINT_URL",
        "AWS_ACCESS_KEY_ID",
        "AWS_SECRET_ACCESS_KEY",
        "AWS_REGION",
    ];
    let out = Command::new(env!("CARGO_BIN_EXE_fbx-exchange"))
        .env_clear()
        .envs(
            x.settings
                .iter()
                .filter(|(k, _)| keep.contains(&k.as_str()))
                .map(|(k, v)| (k.as_str(), v.as_str())),
        )
        .env("FBX_BUCKET", bucket)
        .arg("check-records")
        .args(positions)
        .output()
        .await
        .expect("check-records runs");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn bucket_of(x: &Exchange) -> String {
    x.settings
        .iter()
        .find(|(k, _)| k == "FBX_BUCKET")
        .map(|(_, v)| v.clone())
        .expect("a bucket")
}

async fn launch_archived(x: &mut Exchange) -> String {
    for _ in 0..300 {
        if let Some(addr) = x.announced("FBX_LISTEN")
            && let Some(acknowledged) = watermark(addr).await
        {
            let (generation, seq) = acknowledged.split_once(':').expect("gen:seq");
            if seq != "0" {
                let launch = format!("{generation}/{:020}", 1);
                s3().head_object()
                    .bucket(bucket_of(x))
                    .key(&launch)
                    .send()
                    .await
                    .unwrap_or_else(|e| {
                        panic!("watermark {acknowledged}, no launch segment {launch}: {e}")
                    });
                return acknowledged;
            }
        }
        if let Some(report) = x.died().await {
            panic!("the archive did not acknowledge the launch segment: {report}");
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "polls every 100 ms until the archive acknowledges the launch segment or the child dies"
        )]
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let report = x.killed().await;
    panic!("the archive did not acknowledge the launch segment within 30 s {report}");
}

#[tokio::test]
async fn check_records_walks_the_archive_to_every_acknowledged_position() {
    let mut x = exchange(SYNCED).await;
    x.serving().await;
    let acknowledged = launch_archived(&mut x).await;
    let (code, out, err) =
        check_records(&x, &bucket_of(&x), std::slice::from_ref(&acknowledged)).await;
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("stop: end"), "{out}");
    assert!(out.contains("records: "), "{out}");
    assert!(out.contains("end: "), "{out}");
    assert!(
        out.contains(&format!("at {acknowledged}: {{")),
        "the acknowledged record's line is printed: {out}"
    );
}

#[tokio::test]
async fn check_records_fails_when_a_position_is_not_in_the_archive() {
    let mut x = exchange(SYNCED).await;
    x.serving().await;
    let acknowledged = launch_archived(&mut x).await;
    let (generation, _) = acknowledged.split_once(':').expect("gen:seq");
    let beyond = format!("{generation}:{MAX_JSON_INT}");
    let (code, out, err) = check_records(&x, &bucket_of(&x), std::slice::from_ref(&beyond)).await;
    assert_eq!(code, 1, "{out}{err}");
    assert!(
        out.contains(&format!("at {beyond}: not in the archive")),
        "{out}"
    );
}

async fn archive_copy(x: &Exchange, suffix: &str) -> (String, Vec<String>) {
    let source = bucket_of(x);
    let s3 = s3();
    let listed = s3
        .list_objects_v2()
        .bucket(&source)
        .send()
        .await
        .expect("a listing");
    let mut keys: Vec<String> = listed
        .contents()
        .iter()
        .filter_map(|o| o.key().map(str::to_owned))
        .collect();
    keys.sort();
    let copy = format!("{source}-{suffix}");
    s3.create_bucket()
        .bucket(&copy)
        .send()
        .await
        .expect("an unlocked bucket");
    for key in &keys {
        s3.copy_object()
            .bucket(&copy)
            .key(key)
            .copy_source(format!("{source}/{key}"))
            .send()
            .await
            .expect("a copy");
    }
    (copy, keys)
}

fn segment_keys(keys: &[String]) -> Vec<String> {
    keys.iter()
        .filter(|k| {
            k.split_once('/').is_some_and(|(g, f)| {
                g.len() == 32 && f.len() == 20 && f.bytes().all(|b| b.is_ascii_digit())
            })
        })
        .cloned()
        .collect()
}

#[tokio::test]
async fn check_records_refuses_two_launch_segments() {
    let mut x = exchange(SYNCED).await;
    x.serving().await;
    #[expect(
        clippy::disallowed_methods,
        reason = "gives the serving child 2 s to archive before the bucket is copied"
    )]
    tokio::time::sleep(Duration::from_secs(2)).await;
    let (copy, keys) = archive_copy(&x, "twolaunch").await;
    let launch = segment_keys(&keys)
        .into_iter()
        .find(|k| k.ends_with(&format!("{:020}", 1)))
        .expect("a launch segment");
    s3().copy_object()
        .bucket(&copy)
        .key(format!("{}/{:020}", "f".repeat(32), 1))
        .copy_source(format!("{copy}/{launch}"))
        .send()
        .await
        .expect("a second launch");
    let (code, out, err) = check_records(&x, &copy, &[]).await;
    assert_eq!(code, 1, "{out}{err}");
    assert!(out.contains("several launch segments"), "{out}");
}

#[tokio::test]
async fn check_records_fails_when_a_segment_is_not_on_the_chain() {
    let mut x = exchange(SYNCED).await;
    x.serving().await;
    #[expect(
        clippy::disallowed_methods,
        reason = "gives the serving child 2 s to archive before the bucket is copied"
    )]
    tokio::time::sleep(Duration::from_secs(2)).await;
    let (copy, keys) = archive_copy(&x, "stray").await;
    let segments = segment_keys(&keys);
    s3().copy_object()
        .bucket(&copy)
        .key(format!("{}/{:020}", "e".repeat(32), 2))
        .copy_source(format!("{copy}/{}", segments[1]))
        .send()
        .await
        .expect("a stray segment");
    let (code, out, err) = check_records(&x, &copy, &[]).await;
    assert_eq!(code, 1, "{out}{err}");
    assert!(out.contains("not on the chain: "), "{out}");
}

#[tokio::test]
async fn check_records_without_a_bucket_setting_exits_2() {
    let x = exchange(SYNCED).await;
    let out = Command::new(env!("CARGO_BIN_EXE_fbx-exchange"))
        .env_clear()
        .envs(
            x.settings
                .iter()
                .filter(|(k, _)| k.starts_with("AWS_"))
                .map(|(k, v)| (k.as_str(), v.as_str())),
        )
        .arg("check-records")
        .output()
        .await
        .expect("check-records runs");
    assert_eq!(
        out.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[tokio::test]
async fn check_records_gives_back_its_error_output() {
    let x = exchange(SYNCED).await;
    let (code, out, err) = check_records(&x, "", &[]).await;
    assert_eq!(code, 2, "{out}{err}");
    assert!(
        err.contains("FBX_BUCKET"),
        "check_records gives back the refusal on stderr: {err}"
    );
}

#[tokio::test]
async fn check_records_fails_on_a_gap_in_the_archive() {
    let mut x = exchange(SYNCED).await;
    x.serving().await;
    #[expect(
        clippy::disallowed_methods,
        reason = "gives the serving child 3 s to archive before the bucket is read"
    )]
    tokio::time::sleep(Duration::from_secs(3)).await;
    let source = bucket_of(&x);
    let s3 = s3();
    let listed = s3
        .list_objects_v2()
        .bucket(&source)
        .send()
        .await
        .expect("a listing");
    let mut keys: Vec<String> = listed
        .contents()
        .iter()
        .filter_map(|o| o.key().map(str::to_owned))
        .collect();
    keys.sort();
    let segments: Vec<&String> = keys
        .iter()
        .filter(|k| {
            k.split_once('/').is_some_and(|(g, f)| {
                g.len() == 32 && f.len() == 20 && f.bytes().all(|b| b.is_ascii_digit())
            })
        })
        .collect();
    assert!(
        segments.len() >= 3,
        "enough segments to cut one: {segments:?}"
    );
    let cut = segments[1].clone();
    let copy = format!("{source}-gap");
    s3.create_bucket()
        .bucket(&copy)
        .send()
        .await
        .expect("an unlocked bucket");
    for key in keys.iter().filter(|k| **k != cut) {
        s3.copy_object()
            .bucket(&copy)
            .key(key)
            .copy_source(format!("{source}/{key}"))
            .send()
            .await
            .expect("a copy");
    }
    let (code, out, err) = check_records(&x, &copy, &[]).await;
    assert_eq!(code, 1, "{out}{err}");
    assert!(out.contains("stop: gap at "), "{out}");
}

fn owner_file(dir: &Path, name: &str, contents: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = write(dir, name, contents);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .expect("an owner-only file");
    path
}

#[tokio::test]
async fn the_custody_listener_answers_lease_and_verified_run_over_mutual_tls() {
    use rcgen::PublicKeyData;
    use sha2::{Digest, Sha256};
    let dir = tempfile::tempdir().expect("a directory");
    let ca_key = rcgen::KeyPair::generate().expect("a ca key");
    let mut ca_params = rcgen::CertificateParams::new(Vec::new()).expect("ca params");
    ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    ca_params
        .key_usages
        .push(rcgen::KeyUsagePurpose::KeyCertSign);
    let ca = ca_params.self_signed(&ca_key).expect("a ca");
    let issuer = rcgen::Issuer::new(ca_params, ca_key);
    let (client_cert, client_key) =
        leaf_with_eku(&issuer, rcgen::ExtendedKeyUsagePurpose::ClientAuth, None);
    let (other_cert, other_key) =
        leaf_with_eku(&issuer, rcgen::ExtendedKeyUsagePurpose::ClientAuth, None);
    let expired = (
        time::OffsetDateTime::now_utc() - time::Duration::days(2),
        time::OffsetDateTime::now_utc() - time::Duration::days(1),
    );
    let (expired_cert, expired_key) = leaf_with_eku(
        &issuer,
        rcgen::ExtendedKeyUsagePurpose::ClientAuth,
        Some(expired),
    );
    let (wrong_eku_cert, wrong_eku_key) =
        leaf_with_eku(&issuer, rcgen::ExtendedKeyUsagePurpose::ServerAuth, None);
    let server =
        rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).expect("a server cert");
    let ca_path = owner_file(dir.path(), "custody-ca.pem", &ca.pem());
    let cert_path = owner_file(dir.path(), "internal.pem", &server.cert.pem());
    let key_path = owner_file(
        dir.path(),
        "internal-key.pem",
        &server.signing_key.serialize_pem(),
    );
    let allowed = format!(
        "{},{},{}",
        hex::encode(Sha256::digest(client_key.subject_public_key_info())),
        hex::encode(Sha256::digest(expired_key.subject_public_key_info())),
        hex::encode(Sha256::digest(wrong_eku_key.subject_public_key_info())),
    );
    let settings = [
        ("FBX_CUSTODY_LISTEN".to_owned(), "127.0.0.1:0".to_owned()),
        ("FBX_CUSTODY_CA".to_owned(), ca_path.display().to_string()),
        ("FBX_CUSTODY_LEAF_KEYS".to_owned(), allowed),
        (
            "FBX_INTERNAL_CERT".to_owned(),
            cert_path.display().to_string(),
        ),
        (
            "FBX_INTERNAL_KEY".to_owned(),
            key_path.display().to_string(),
        ),
    ];
    let overrides: Vec<(&str, &str)> = settings
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let mut x = exchange_with(SYNCED, &overrides).await;
    x.serving().await;
    let custody = x.listening("FBX_CUSTODY_LISTEN").await;
    let client = mutual_tls_client(
        &server.cert.pem(),
        &client_cert.pem(),
        &client_key.serialize_pem(),
    );
    lease_over(&client, custody.port()).await;
    let url = format!(
        "https://localhost:{}/internal/v1/verified_run",
        custody.port()
    );
    verified_run_over(&client, &url, &setting(&x, "FBX_BUCKET")).await;
    address_requests_over(&client, custody.port()).await;
    clients_off_the_allowlist_are_refused(
        &server.cert.pem(),
        &other_cert.pem(),
        &other_key.serialize_pem(),
        &url,
    )
    .await;
    clients_failing_webpki_checks_are_refused(
        &server.cert.pem(),
        &expired_cert.pem(),
        &expired_key.serialize_pem(),
        &url,
    )
    .await;
    clients_failing_webpki_checks_are_refused(
        &server.cert.pem(),
        &wrong_eku_cert.pem(),
        &wrong_eku_key.serialize_pem(),
        &url,
    )
    .await;
}

async fn verified_run_over(client: &reqwest::Client, url: &str, bucket: &str) {
    let response = client
        .get(url)
        .send()
        .await
        .expect("a verified run over mutual tls");
    assert_eq!(response.status(), 200);
    let run: serde_json::Value =
        serde_json::from_str(&response.text().await.expect("a verified run answer"))
            .expect("a verified run answer");
    assert_eq!(run["bucket"].as_str(), Some(bucket));
    assert!(
        run["generation"]
            .as_str()
            .is_some_and(|g| g.len() == 32 && g.bytes().all(|b| b.is_ascii_hexdigit())),
        "{run}"
    );
    assert!(
        run["hash"]
            .as_str()
            .is_some_and(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())),
        "{run}"
    );
    assert!(run["seq"].as_u64().is_some(), "{run}");
    assert!(
        run["verified_at"]
            .as_str()
            .is_some_and(|t| t.ends_with('Z')),
        "{run}"
    );
}

async fn address_requests_over(client: &reqwest::Client, port: u16) {
    let response = client
        .get(format!(
            "https://localhost:{port}/internal/v1/address_requests?rail=BTC/bitcoin-regtest"
        ))
        .send()
        .await
        .expect("address requests over mutual tls");
    assert_eq!(response.status(), 200);
    let listed: serde_json::Value =
        serde_json::from_str(&response.text().await.expect("an address requests answer"))
            .expect("an address requests answer");
    assert_eq!(listed, serde_json::json!({"accounts": []}));
}

async fn clients_off_the_allowlist_are_refused(
    server_pem: &str,
    cert_pem: &str,
    key_pem: &str,
    url: &str,
) {
    let anonymous = reqwest::Client::builder()
        .no_proxy()
        .add_root_certificate(
            reqwest::Certificate::from_pem(server_pem.as_bytes()).expect("a root"),
        )
        .build()
        .expect("a client");
    assert!(
        anonymous.get(url).send().await.is_err(),
        "a client without a certificate is refused"
    );
    let unlisted_identity = reqwest::Identity::from_pem(format!("{cert_pem}{key_pem}").as_bytes())
        .expect("an identity");
    let unlisted = reqwest::Client::builder()
        .no_proxy()
        .add_root_certificate(
            reqwest::Certificate::from_pem(server_pem.as_bytes()).expect("a root"),
        )
        .identity(unlisted_identity)
        .build()
        .expect("a client");
    assert!(
        unlisted.get(url).send().await.is_err(),
        "a leaf outside the allowlist is refused"
    );
}

async fn clients_failing_webpki_checks_are_refused(
    server_pem: &str,
    cert_pem: &str,
    key_pem: &str,
    url: &str,
) {
    let identity = reqwest::Identity::from_pem(format!("{cert_pem}{key_pem}").as_bytes())
        .expect("an identity");
    let client = reqwest::Client::builder()
        .no_proxy()
        .add_root_certificate(
            reqwest::Certificate::from_pem(server_pem.as_bytes()).expect("a root"),
        )
        .identity(identity)
        .build()
        .expect("a client");
    assert!(
        client.get(url).send().await.is_err(),
        "an allowlisted leaf that fails the webpki checks is refused"
    );
}

fn leaf_with_eku(
    issuer: &rcgen::Issuer<'_, rcgen::KeyPair>,
    eku: rcgen::ExtendedKeyUsagePurpose,
    bounds: Option<(time::OffsetDateTime, time::OffsetDateTime)>,
) -> (rcgen::Certificate, rcgen::KeyPair) {
    let key = rcgen::KeyPair::generate().expect("a leaf key");
    let mut params =
        rcgen::CertificateParams::new(vec!["localhost".to_owned()]).expect("leaf params");
    params.extended_key_usages.push(eku);
    if let Some((not_before, not_after)) = bounds {
        params.not_before = not_before;
        params.not_after = not_after;
    }
    (params.signed_by(&key, issuer).expect("a leaf"), key)
}

async fn lease_over(client: &reqwest::Client, port: u16) {
    let response = client
        .post(format!("https://localhost:{port}/internal/v1/lease"))
        .header("content-type", "application/json")
        .body(r#"{"holder":"00000000000000000000000000000001"}"#)
        .send()
        .await
        .expect("a lease over mutual tls");
    assert_eq!(response.status(), 200);
    let lease: serde_json::Value =
        serde_json::from_str(&response.text().await.expect("a lease answer"))
            .expect("a lease answer");
    assert_eq!(
        lease["lease_ms"],
        serde_json::json!(fbx_budget::CUSTODY_LEASE.as_millis())
    );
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

fn custody_settings(dir: &Path, listen: &str) -> Vec<(String, String)> {
    use rcgen::PublicKeyData;
    use sha2::{Digest, Sha256};
    let (issuer, ca) = authority();
    let (_, client_key) = client_leaf(&issuer);
    let server =
        rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).expect("a server cert");
    let ca_path = owner_file(dir, "custody-ca.pem", &ca);
    let cert_path = owner_file(dir, "internal.pem", &server.cert.pem());
    let key_path = owner_file(dir, "internal-key.pem", &server.signing_key.serialize_pem());
    vec![
        ("FBX_CUSTODY_LISTEN".to_owned(), listen.to_owned()),
        ("FBX_CUSTODY_CA".to_owned(), ca_path.display().to_string()),
        (
            "FBX_CUSTODY_LEAF_KEYS".to_owned(),
            hex::encode(Sha256::digest(client_key.subject_public_key_info())),
        ),
        (
            "FBX_INTERNAL_CERT".to_owned(),
            cert_path.display().to_string(),
        ),
        (
            "FBX_INTERNAL_KEY".to_owned(),
            key_path.display().to_string(),
        ),
    ]
}

fn limits_change_with_blank_signatures() -> String {
    serde_json::json!({
        "limits": {
            "BTC": {"ceiling": "2100000000000000", "day": "5000000", "exchange_day": null, "net": null},
            "ETH": {"ceiling": "1000000000000000000000000000", "day": null, "exchange_day": null, "net": null},
            "TRX": {"ceiling": "1000000000000000000", "day": null, "exchange_day": null, "net": null},
            "USDT": {"ceiling": "1000000000000000000", "day": "5000000000", "exchange_day": null, "net": null},
        },
        "markets": {
            "BTC-USDT": {
                "max_lots": 100,
                "max_open": 50,
                "max_price": 11_000_000,
                "max_value": "500000000",
                "min_price": 9_000_000,
            },
        },
        "nonce": "05".repeat(16),
        "operators": [
            {"operator": "11".repeat(32), "signature": "00".repeat(64)},
            {"operator": "22".repeat(32), "signature": "00".repeat(64)},
        ],
    })
    .to_string()
}

fn internal_url(port: u16, path: &str) -> String {
    format!("https://localhost:{port}{path}")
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

async fn operator_post_is_refused(client: &reqwest::Client, url: String, body: String) {
    let response = client
        .post(url)
        .header("content-type", "application/json")
        .body(body)
        .send()
        .await
        .expect("the operator listener serves its writes");
    let status = response.status().as_u16();
    let answer: serde_json::Value =
        serde_json::from_str(&response.text().await.expect("an answer")).expect("an answer");
    assert_eq!(
        (status, answer["code"].as_str()),
        (409, Some("refused")),
        "{answer}"
    );
}

async fn listeners_serve_only_their_own_routes(
    operator_client: &reqwest::Client,
    custody_client: &reqwest::Client,
    operator_port: u16,
    custody_port: u16,
    public: SocketAddr,
    house: &str,
) {
    let response = operator_client
        .get(internal_url(operator_port, "/internal/v1/lease"))
        .send()
        .await
        .expect("the operator listener answers");
    assert_eq!(
        response.status().as_u16(),
        404,
        "the operator listener serves only operator routes"
    );
    let response = custody_client
        .post(internal_url(custody_port, "/operator/v1/house_address"))
        .header("content-type", "application/json")
        .body(house.to_owned())
        .send()
        .await
        .expect("the custody listener answers");
    assert_eq!(
        response.status().as_u16(),
        404,
        "the custody listener serves only custody routes"
    );
    let public_client = reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("a client");
    for path in ["/internal/v1/lease", "/operator/v1/house_address"] {
        let response = public_client
            .get(format!("http://{public}{path}"))
            .send()
            .await
            .expect("the public listener answers");
        assert_eq!(
            response.status().as_u16(),
            404,
            "the public listener serves no role route: {path}"
        );
    }
}

async fn cross_role_credentials_are_refused(
    operator_client: &reqwest::Client,
    custody_client: &reqwest::Client,
    operator_port: u16,
    custody_port: u16,
    server_pem: &str,
    house: &str,
) {
    assert!(
        custody_client
            .get(internal_url(operator_port, "/internal/v1/lease"))
            .send()
            .await
            .is_err(),
        "custody credentials are refused by the operator listener"
    );
    assert!(
        operator_client
            .get(internal_url(custody_port, "/internal/v1/lease"))
            .send()
            .await
            .is_err(),
        "operator credentials are refused by the custody listener"
    );
    let anonymous = reqwest::Client::builder()
        .no_proxy()
        .add_root_certificate(
            reqwest::Certificate::from_pem(server_pem.as_bytes()).expect("a root"),
        )
        .build()
        .expect("a client");
    assert!(
        anonymous
            .post(internal_url(operator_port, "/operator/v1/house_address"))
            .header("content-type", "application/json")
            .body(house.to_owned())
            .send()
            .await
            .is_err(),
        "a client without a certificate is refused by the operator listener"
    );
}

#[tokio::test]
async fn custody_credentials_cannot_reach_operator_writes() {
    use rcgen::PublicKeyData;
    use sha2::{Digest, Sha256};
    let dir = tempfile::tempdir().expect("a directory");
    let (custody_issuer, custody_ca) = authority();
    let (operator_issuer, operator_ca) = authority();
    let (custody_cert, custody_key) = client_leaf(&custody_issuer);
    let (operator_cert, operator_key) = client_leaf(&operator_issuer);
    let server =
        rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).expect("a server cert");
    let custody_ca_path = owner_file(dir.path(), "custody-ca.pem", &custody_ca);
    let operator_ca_path = owner_file(dir.path(), "operator-ca.pem", &operator_ca);
    let cert_path = owner_file(dir.path(), "internal.pem", &server.cert.pem());
    let key_path = owner_file(
        dir.path(),
        "internal-key.pem",
        &server.signing_key.serialize_pem(),
    );
    let settings = [
        ("FBX_CUSTODY_LISTEN".to_owned(), "127.0.0.1:0".to_owned()),
        (
            "FBX_CUSTODY_CA".to_owned(),
            custody_ca_path.display().to_string(),
        ),
        (
            "FBX_CUSTODY_LEAF_KEYS".to_owned(),
            hex::encode(Sha256::digest(custody_key.subject_public_key_info())),
        ),
        ("FBX_OPERATOR_LISTEN".to_owned(), "127.0.0.1:0".to_owned()),
        (
            "FBX_OPERATOR_CA".to_owned(),
            operator_ca_path.display().to_string(),
        ),
        (
            "FBX_OPERATOR_LEAF_KEYS".to_owned(),
            hex::encode(Sha256::digest(operator_key.subject_public_key_info())),
        ),
        (
            "FBX_INTERNAL_CERT".to_owned(),
            cert_path.display().to_string(),
        ),
        (
            "FBX_INTERNAL_KEY".to_owned(),
            key_path.display().to_string(),
        ),
    ];
    let overrides: Vec<(&str, &str)> = settings
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let mut x = exchange_with(SYNCED, &overrides).await;
    x.serving().await;
    let custody = x.listening("FBX_CUSTODY_LISTEN").await;
    let operator = x.listening("FBX_OPERATOR_LISTEN").await;
    let server_pem = server.cert.pem();
    let operator_client = mutual_tls_client(
        &server_pem,
        &operator_cert.pem(),
        &operator_key.serialize_pem(),
    );
    let custody_client = mutual_tls_client(
        &server_pem,
        &custody_cert.pem(),
        &custody_key.serialize_pem(),
    );
    let house = serde_json::json!({
        "rail": "BTC/bitcoin-regtest",
        "address": "bcrt1qhouseaddressforoperatoraaaaaaaaaaaa",
    })
    .to_string();
    operator_post_is_refused(
        &operator_client,
        internal_url(operator.port(), "/operator/v1/house_address"),
        house.clone(),
    )
    .await;
    operator_post_is_refused(
        &operator_client,
        internal_url(operator.port(), "/operator/v1/limits_change"),
        limits_change_with_blank_signatures(),
    )
    .await;
    listeners_serve_only_their_own_routes(
        &operator_client,
        &custody_client,
        operator.port(),
        custody.port(),
        x.addr().await,
        &house,
    )
    .await;
    cross_role_credentials_are_refused(
        &operator_client,
        &custody_client,
        operator.port(),
        custody.port(),
        &server_pem,
        &house,
    )
    .await;
}

struct Internal {
    verifier: SocketAddr,
    custody: SocketAddr,
    operator: SocketAddr,
}

async fn internal_listeners(x: &mut Exchange) -> Internal {
    Internal {
        verifier: x.listening("FBX_VERIFIER_LISTEN").await,
        custody: x.listening("FBX_CUSTODY_LISTEN").await,
        operator: x.listening("FBX_OPERATOR_LISTEN").await,
    }
}

struct VerifierSetup {
    settings: Vec<(String, String)>,
    server_pem: String,
    verifier_client: reqwest::Client,
    custody_client: reqwest::Client,
    operator_client: reqwest::Client,
}

fn verifier_setup(dir: &Path) -> VerifierSetup {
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
    let verifier_ca_path = owner_file(dir, "verifier-ca.pem", &verifier_ca);
    let custody_ca_path = owner_file(dir, "custody-ca.pem", &custody_ca);
    let operator_ca_path = owner_file(dir, "operator-ca.pem", &operator_ca);
    let cert_path = owner_file(dir, "internal.pem", &server.cert.pem());
    let key_path = owner_file(dir, "internal-key.pem", &server.signing_key.serialize_pem());
    let settings = vec![
        ("FBX_BACKUP_POSITION".to_owned(), "verifier".to_owned()),
        ("FBX_BACKUP_BUCKET".to_owned(), "backup".to_owned()),
        ("FBX_VERIFIER_LISTEN".to_owned(), "127.0.0.1:0".to_owned()),
        (
            "FBX_VERIFIER_CA".to_owned(),
            verifier_ca_path.display().to_string(),
        ),
        (
            "FBX_VERIFIER_LEAF_KEYS".to_owned(),
            hex::encode(Sha256::digest(verifier_key.subject_public_key_info())),
        ),
        ("FBX_CUSTODY_LISTEN".to_owned(), "127.0.0.1:0".to_owned()),
        (
            "FBX_CUSTODY_CA".to_owned(),
            custody_ca_path.display().to_string(),
        ),
        (
            "FBX_CUSTODY_LEAF_KEYS".to_owned(),
            hex::encode(Sha256::digest(custody_key.subject_public_key_info())),
        ),
        ("FBX_OPERATOR_LISTEN".to_owned(), "127.0.0.1:0".to_owned()),
        (
            "FBX_OPERATOR_CA".to_owned(),
            operator_ca_path.display().to_string(),
        ),
        (
            "FBX_OPERATOR_LEAF_KEYS".to_owned(),
            hex::encode(Sha256::digest(operator_key.subject_public_key_info())),
        ),
        (
            "FBX_INTERNAL_CERT".to_owned(),
            cert_path.display().to_string(),
        ),
        (
            "FBX_INTERNAL_KEY".to_owned(),
            key_path.display().to_string(),
        ),
    ];
    let server_pem = server.cert.pem();
    let verifier_client = mutual_tls_client(
        &server_pem,
        &verifier_cert.pem(),
        &verifier_key.serialize_pem(),
    );
    let custody_client = mutual_tls_client(
        &server_pem,
        &custody_cert.pem(),
        &custody_key.serialize_pem(),
    );
    let operator_client = mutual_tls_client(
        &server_pem,
        &operator_cert.pem(),
        &operator_key.serialize_pem(),
    );
    VerifierSetup {
        settings,
        server_pem,
        verifier_client,
        custody_client,
        operator_client,
    }
}

async fn verifier_publication_writes_no_record(
    x: &Exchange,
    client: &reqwest::Client,
    url: &str,
    body: &str,
) {
    let before = x.records().await;
    for _ in 0..2 {
        let response = client
            .post(url)
            .header("content-type", "application/json")
            .body(body.to_owned())
            .send()
            .await
            .expect("the verifier listener serves publication");
        assert_eq!(response.status().as_u16(), 200);
        let answer: serde_json::Value =
            serde_json::from_str(&response.text().await.expect("an answer")).expect("an answer");
        assert_eq!(answer, serde_json::json!({}), "{answer}");
    }
    let after = x.records().await;
    assert!(
        after.starts_with(&before),
        "the verifier publication appends nothing but the records the writer writes on its own"
    );
    let interval = setting(x, "FBX_SEAL_INTERVAL_MS")
        .parse::<u64>()
        .expect("a seal interval in milliseconds")
        .checked_mul(1_000)
        .expect("an interval in microseconds");
    let unexpected = not_on_the_writer_schedule(&after, before.len(), interval);
    assert!(
        unexpected.is_empty(),
        "the verifier publication is not a journal write: {unexpected:?}"
    );
}

fn kind_at(record: &Record) -> String {
    let line: serde_json::Value =
        serde_json::from_str(&record.to_line().expect("a line")).expect("json");
    format!("{} at {}", line["kind"], record.position)
}

/// When the loop journals each record it writes on its own (spec 1 server loop): seals and
/// skips on the seal interval, a clock sample a minute after the last or when the clock's
/// state changes, a snapshot of the head once an hour, and a segment's confirmation in
/// record format 2.
struct Schedule {
    interval: u64,
    minute: u64,
    hour: u64,
    bound_ns: u64,
    format_2: bool,
}

impl Schedule {
    fn of(journal: &[Record], interval: u64) -> Self {
        Self {
            interval,
            minute: u64::try_from(fbx_budget::SAMPLE_EVERY.as_micros()).expect("fits"),
            hour: u64::try_from(fbx_budget::SNAPSHOT_EVERY.as_micros()).expect("fits"),
            bound_ns: u64::try_from(fbx_budget::CLOCK_BOUND.as_nanos()).expect("fits"),
            format_2: matches!(
                journal.first().map(|r| &r.body),
                Some(Body::Launch {
                    custody: Some(_),
                    ..
                })
            ),
        }
    }

    fn timed(&self, record: &Record, prior: &[Record], scheduled: u64) -> bool {
        let last = prior.iter().rev().find_map(|r| match &r.body {
            Body::Seal { scheduled, .. } | Body::SealSkipped { scheduled, .. } => {
                Some(scheduled.get())
            }
            _ => None,
        });
        scheduled.checked_rem(self.interval) == Some(0)
            && scheduled <= record.time.get()
            && last.is_none_or(|at| scheduled > at)
    }

    fn sampled(&self, record: &Record, prior: &[Record], error_ns: u64) -> bool {
        let fault = error_ns > self.bound_ns;
        let last = prior.iter().rev().find_map(|r| match &r.body {
            Body::ClockSample { error_ns, .. } => Some((r.time.get(), *error_ns > self.bound_ns)),
            _ => None,
        });
        last.is_none_or(|(at, was)| {
            fault != was
                || at
                    .checked_add(self.minute)
                    .is_some_and(|due| record.time.get() >= due)
        })
    }

    fn snapshotted(
        &self,
        record: &Record,
        prior: &[Record],
        covers: fbx_journal::Position,
    ) -> bool {
        let hour_of = |at: u64| at.checked_div(self.hour).expect("an hour");
        let last = prior
            .iter()
            .rev()
            .find_map(|r| matches!(r.body, Body::Snapshot { .. }).then_some(r.time.get()));
        prior.last().map(|r| r.position) == Some(covers)
            && last.is_none_or(|at| hour_of(record.time.get()) > hour_of(at))
    }

    fn own(&self, record: &Record, prior: &[Record]) -> bool {
        match &record.body {
            Body::Seal { scheduled, .. } | Body::SealSkipped { scheduled, .. } => {
                self.timed(record, prior, scheduled.get())
            }
            Body::Outcome { batch, .. } => {
                prior
                    .iter()
                    .any(|r| r.position == *batch && matches!(r.body, Body::Seal { .. }))
                    && !prior
                        .iter()
                        .any(|r| matches!(&r.body, Body::Outcome { batch: b, .. } if b == batch))
            }
            Body::ClockSample { error_ns, .. } => self.sampled(record, prior, *error_ns),
            Body::Snapshot { covers, .. } => self.snapshotted(record, prior, *covers),
            Body::SegmentConfirmed { last, .. } => {
                self.format_2
                    && prior.iter().any(|r| r.position == *last)
                    && prior.iter().any(|r| {
                        matches!(r.body, Body::Outcome { .. }) && r.position.seq() <= last.seq()
                    })
            }
            _ => false,
        }
    }
}

/// Each record of `journal` from index `from` on that the exchange's loop would not have
/// journaled on its own schedule, matched by kind and by the cause the loop writes it for, as
/// `"<kind>" at <position>`. A record of any other kind is always named.
fn not_on_the_writer_schedule(journal: &[Record], from: usize, interval: u64) -> Vec<String> {
    let schedule = Schedule::of(journal, interval);
    journal
        .iter()
        .enumerate()
        .skip(from)
        .filter(|(i, record)| !schedule.own(record, &journal[..*i]))
        .map(|(_, record)| kind_at(record))
        .collect()
}

const T0: u64 = 1_794_000_000_000_000;
const SECOND: u64 = 1_000_000;

fn healthy_sample() -> Body {
    Body::ClockSample {
        offset_ns: 412,
        error_ns: 900,
    }
}

fn seal_at(scheduled: u64) -> Body {
    Body::Seal {
        scheduled: fbx_journal::UtcMicros::new(scheduled),
        rule_version: 1,
        reference: None,
        commitment: fbx_journal::Commitment::from_bytes([7; 32]),
    }
}

fn outcome_of(batch: fbx_journal::Position) -> Body {
    Body::Outcome {
        batch,
        outcome: fbx_journal::RecordedOutcome::NoTrade,
        curves: Vec::new(),
        clock_error_ns: 900,
    }
}

/// A journal as a fresh exchange starts one: launch, listing, its first clock sample, the
/// seal for `T0 + 1 s` and that seal's outcome. Answers the chain, the records and the seal's
/// position.
fn started_journal() -> (fbx_journal::Chain, Vec<Record>, fbx_journal::Position) {
    let (mut chain, launch) = fbx_journal::Chain::launch(
        fbx_journal::Generation::new(1),
        fbx_journal::UtcMicros::new(T0),
        1,
    )
    .expect("a launch");
    let mut records = vec![launch];
    let mut add = |chain: &mut fbx_journal::Chain, at: u64, body: Body| {
        let record = chain
            .append(fbx_journal::UtcMicros::new(at), None, body)
            .expect("a record");
        let position = record.position;
        records.push(record);
        position
    };
    add(&mut chain, T0 + 1, Body::BookListed);
    add(&mut chain, T0 + 2, healthy_sample());
    let seal = add(&mut chain, T0 + SECOND + 100, seal_at(T0 + SECOND));
    add(&mut chain, T0 + SECOND + 200, outcome_of(seal));
    (chain, records, seal)
}

fn appended(
    (mut chain, mut records, _): (fbx_journal::Chain, Vec<Record>, fbx_journal::Position),
    window: impl FnOnce(&[Record]) -> Vec<(u64, Body)>,
) -> (Vec<Record>, usize) {
    let from = records.len();
    for (at, body) in window(&records) {
        records.push(
            chain
                .append(fbx_journal::UtcMicros::new(at), None, body)
                .expect("a record"),
        );
    }
    (records, from)
}

/// Records of the loop's kinds, and one of another kind, that the loop would not write right
/// after [`started_journal`]: each named by what is wrong with it.
fn records_the_loop_would_not_write(
    first_seal: fbx_journal::Position,
    hour: u64,
) -> Vec<(&'static str, Vec<(u64, Body)>)> {
    vec![
        (
            "an account opened",
            vec![(T0 + 2 * SECOND, Body::AccountOpened)],
        ),
        (
            "an outcome of no seal",
            vec![(
                T0 + 2 * SECOND,
                outcome_of(fbx_journal::Position::new(first_seal.generation(), 3)),
            )],
        ),
        (
            "a second outcome of one seal",
            vec![(T0 + 2 * SECOND, outcome_of(first_seal))],
        ),
        (
            "a seal off the interval",
            vec![(T0 + 2 * SECOND, seal_at(T0 + SECOND + SECOND / 2))],
        ),
        (
            "a seal for a time already sealed",
            vec![(T0 + 2 * SECOND, seal_at(T0 + SECOND))],
        ),
        (
            "a seal for a time not yet come",
            vec![(T0 + 2 * SECOND, seal_at(T0 + 3 * SECOND))],
        ),
        (
            "a sample a second after the last, the clock unchanged",
            vec![(T0 + 2 + SECOND, healthy_sample())],
        ),
        (
            "a snapshot that does not cover the head",
            vec![(
                T0 + hour + 5,
                Body::Snapshot {
                    covers: first_seal,
                    digest: [3; 32],
                    format: 1,
                },
            )],
        ),
    ]
}

#[test]
fn a_record_the_loop_journals_on_its_own_schedule_is_told_from_one_it_would_not() {
    let minute = u64::try_from(fbx_budget::SAMPLE_EVERY.as_micros()).expect("fits");
    let hour = u64::try_from(fbx_budget::SNAPSHOT_EVERY.as_micros()).expect("fits");
    let (_, _, first_seal) = started_journal();
    let scheduled = appended(started_journal(), |records| {
        let head = records.last().expect("a record").position;
        vec![
            (T0 + 2 * SECOND + 100, seal_at(T0 + 2 * SECOND)),
            (
                T0 + 3 * SECOND + 50,
                Body::SealSkipped {
                    scheduled: fbx_journal::UtcMicros::new(T0 + 3 * SECOND),
                    reason: SkipReason::Late,
                },
            ),
            (T0 + 2 + minute, healthy_sample()),
            (
                T0 + 2 + minute + 10,
                Body::ClockSample {
                    offset_ns: 412,
                    error_ns: MAX_JSON_INT,
                },
            ),
            (T0 + 2 + minute + 20, healthy_sample()),
            (
                T0 + hour + 5,
                Body::Snapshot {
                    covers: fbx_journal::Position::new(head.generation(), head.seq() + 5),
                    digest: [3; 32],
                    format: 1,
                },
            ),
        ]
    });
    let (records, from) = &scheduled;
    let second_seal = records[*from].position;
    let (outcome, outcome_from) = appended(started_journal(), |_| {
        vec![
            (T0 + 2 * SECOND + 100, seal_at(T0 + 2 * SECOND)),
            (T0 + 2 * SECOND + 200, outcome_of(second_seal)),
        ]
    });
    assert_eq!(
        not_on_the_writer_schedule(records, *from, SECOND),
        Vec::<String>::new(),
        "a seal and a skip on the interval, a sample a minute on, a fault and its end, and an hourly snapshot of the head are the loop's own"
    );
    assert_eq!(
        not_on_the_writer_schedule(&outcome, outcome_from, SECOND),
        Vec::<String>::new(),
        "an outcome of a journaled seal is the loop's own"
    );
    for (what, window) in records_the_loop_would_not_write(first_seal, hour) {
        let (records, from) = appended(started_journal(), |_| window);
        let found = not_on_the_writer_schedule(&records, from, SECOND);
        assert_eq!(
            found.len(),
            1,
            "{what} is not the loop's own and is named: {found:?}"
        );
    }
}

async fn only_the_verifier_listener_serves_publication(
    setup: &VerifierSetup,
    at: &Internal,
    public: SocketAddr,
    body: &str,
) {
    let url = internal_url(at.verifier.port(), "/internal/v1/verified_run");
    let response = setup
        .verifier_client
        .get(url)
        .send()
        .await
        .expect("the verifier listener answers");
    assert_eq!(
        response.status().as_u16(),
        405,
        "the verifier listener serves publication only by POST"
    );
    let response = setup
        .custody_client
        .post(internal_url(at.custody.port(), "/internal/v1/verified_run"))
        .header("content-type", "application/json")
        .body(body.to_owned())
        .send()
        .await
        .expect("the custody listener answers");
    assert_eq!(
        response.status().as_u16(),
        405,
        "the custody listener's verified_run read does not publish"
    );
    let response = setup
        .operator_client
        .post(internal_url(
            at.operator.port(),
            "/internal/v1/verified_run",
        ))
        .header("content-type", "application/json")
        .body(body.to_owned())
        .send()
        .await
        .expect("the operator listener answers");
    assert_eq!(
        response.status().as_u16(),
        404,
        "the operator listener serves only operator routes"
    );
    let response = reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("a client")
        .post(format!("http://{public}/internal/v1/verified_run"))
        .header("content-type", "application/json")
        .body(body.to_owned())
        .send()
        .await
        .expect("the public listener answers");
    assert_eq!(
        response.status().as_u16(),
        404,
        "the public listener is not the verifier"
    );
}

async fn credentials_are_refused_across_the_listeners(
    setup: &VerifierSetup,
    at: &Internal,
    body: &str,
) {
    let url = internal_url(at.verifier.port(), "/internal/v1/verified_run");
    assert!(
        reqwest::Client::builder()
            .no_proxy()
            .add_root_certificate(
                reqwest::Certificate::from_pem(setup.server_pem.as_bytes()).expect("a root")
            )
            .build()
            .expect("a client")
            .post(url.clone())
            .header("content-type", "application/json")
            .body(body.to_owned())
            .send()
            .await
            .is_err(),
        "a client without a certificate is refused by the verifier listener"
    );
    for (what, client) in [
        ("custody", &setup.custody_client),
        ("operator", &setup.operator_client),
    ] {
        assert!(
            client
                .post(url.clone())
                .header("content-type", "application/json")
                .body(body.to_owned())
                .send()
                .await
                .is_err(),
            "{what} credentials are refused by the verifier listener"
        );
    }
    assert!(
        setup
            .verifier_client
            .post(internal_url(at.custody.port(), "/internal/v1/lease"))
            .header("content-type", "application/json")
            .body(r#"{"holder":"00000000000000000000000000000001"}"#)
            .send()
            .await
            .is_err(),
        "verifier credentials are refused by the custody listener"
    );
    assert!(
        setup
            .verifier_client
            .post(internal_url(
                at.operator.port(),
                "/operator/v1/house_address"
            ))
            .header("content-type", "application/json")
            .body(
                serde_json::json!({
                    "rail": "BTC/bitcoin-regtest",
                    "address": "bcrt1qhouseaddressforoperatoraaaaaaaaaaaa",
                })
                .to_string()
            )
            .send()
            .await
            .is_err(),
        "verifier credentials are refused by the operator listener"
    );
}

#[tokio::test]
async fn verifier_publication_is_not_a_journal_write_and_is_isolated() {
    let dir = tempfile::tempdir().expect("a directory");
    let setup = verifier_setup(dir.path());
    let overrides: Vec<(&str, &str)> = setup
        .settings
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let mut x = exchange_with(SYNCED, &overrides).await;
    x.serving().await;
    let at = internal_listeners(&mut x).await;
    let records = x.wait_for("a record", |records| !records.is_empty()).await;
    let record = records.last().expect("a record").clone();
    let body = serde_json::json!({
        "bucket": "backup",
        "generation": format!("{:032x}", record.position.generation().get()),
        "seq": record.position.seq(),
        "hash": record.hash().expect("hash").to_string(),
        "verified_at": "2026-01-01T00:00:00.000000Z",
    })
    .to_string();
    let url = internal_url(at.verifier.port(), "/internal/v1/verified_run");
    verifier_publication_writes_no_record(&x, &setup.verifier_client, &url, &body).await;
    only_the_verifier_listener_serves_publication(&setup, &at, x.addr().await, &body).await;
    credentials_are_refused_across_the_listeners(&setup, &at, &body).await;
}

async fn status_on(client: &reqwest::Client, method: &str, url: &str) -> Result<u16, String> {
    let request = if method == "POST" {
        client
            .post(url)
            .header("content-type", "application/json")
            .body("{}")
    } else {
        client.get(url)
    };
    request
        .send()
        .await
        .map(|response| response.status().as_u16())
        .map_err(|error| error.to_string())
}

fn served_as_listed(
    on: Option<internal_calls::Listener>,
    call: &internal_calls::Call,
    answer: &Result<u16, String>,
) -> bool {
    let &(listener, method, path, ..) = call;
    let Ok(status) = *answer else {
        return false;
    };
    if on == Some(listener) {
        return status != 404 && status != 405;
    }
    let other_method = internal_calls::CALLS
        .iter()
        .any(|&(l, m, p, ..)| Some(l) == on && p == path && m != method);
    status == if other_method { 405 } else { 404 }
}

#[tokio::test]
async fn every_internal_call_is_registered_only_on_its_listener() {
    internal_calls::the_list_is_the_routers();
    let dir = tempfile::tempdir().expect("a directory");
    let setup = verifier_setup(dir.path());
    let overrides: Vec<(&str, &str)> = setup
        .settings
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let mut x = exchange_with(SYNCED, &overrides).await;
    x.serving().await;
    let at = internal_listeners(&mut x).await;
    let public = reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("a client");
    let listeners = [
        (
            "public",
            None,
            &public,
            format!("http://{}", x.addr().await),
        ),
        (
            "custody",
            Some(internal_calls::Listener::Custody),
            &setup.custody_client,
            format!("https://localhost:{}", at.custody.port()),
        ),
        (
            "operator",
            Some(internal_calls::Listener::Operator),
            &setup.operator_client,
            format!("https://localhost:{}", at.operator.port()),
        ),
        (
            "verifier",
            Some(internal_calls::Listener::Verifier),
            &setup.verifier_client,
            format!("https://localhost:{}", at.verifier.port()),
        ),
    ];
    let mut wrong = Vec::new();
    for call in &internal_calls::CALLS {
        let &(listener, method, path, ..) = call;
        for (name, on, client, base) in &listeners {
            let answer = status_on(client, method, &format!("{base}{path}")).await;
            if !served_as_listed(*on, call, &answer) {
                wrong.push(format!(
                    "{method} {path}, listed on {listener:?}, on the {name} listener: {answer:?}"
                ));
            }
        }
    }
    if !wrong.is_empty() {
        x.child.start_kill().expect("the binary is stopped");
        let stderr = x.exit().await;
        panic!("calls served off their listener: {wrong:#?}\nthe binary's stderr:\n{stderr}");
    }
}

#[tokio::test]
async fn an_invite_file_that_cannot_work_refuses_the_start_naming_the_setting() {
    let dir = tempfile::tempdir().expect("a directory");
    let csrf = write(dir.path(), "csrf.key", &"cd".repeat(32));
    let csrf = csrf.display().to_string();
    let missing = dir.path().join("missing").display().to_string();
    let malformed = write(dir.path(), "malformed", "not-an-address\n");
    let malformed = malformed.display().to_string();
    let cutoff = write(
        dir.path(),
        "cutoff",
        "other@example.test\nlisted@example.test",
    );
    let cutoff = cutoff.display().to_string();
    let listed = write(dir.path(), "listed", "listed@example.test\n");
    let listed = listed.display().to_string();
    let kratos = [
        ("FBX_KRATOS_PUBLIC_URL", "http://127.0.0.1:1/"),
        ("FBX_KRATOS_ADMIN_URL", "http://127.0.0.1:1/"),
        ("FBX_CSRF_KEY_FILE", csrf.as_str()),
        ("FBX_PAGE_ORIGIN", "http://127.0.0.1:8080"),
    ];
    for (invites, with_kratos) in [
        (missing.as_str(), true),
        (malformed.as_str(), true),
        (cutoff.as_str(), true),
        (listed.as_str(), false),
    ] {
        let mut overrides = vec![("FBX_REGISTRATION_INVITES", invites)];
        if with_kratos {
            overrides.extend(kratos);
        }
        let mut x = exchange_with(SYNCED, &overrides).await;
        let stderr = x.exit().await;
        assert!(stderr.contains("FBX_REGISTRATION_INVITES"), "{stderr}");
        assert!(!stderr.contains("not-an-address"), "{stderr}");
    }
}

#[tokio::test]
async fn an_account_open_max_outside_1_to_200_stops_the_start_naming_it() {
    for (value, said) in [
        ("0", "from 1 to 200"),
        ("201", "from 1 to 200"),
        ("-1", "not a number"),
        ("twenty", "not a number"),
        ("", "set but empty"),
    ] {
        let mut x = exchange_with(SYNCED, &[("FBX_ACCOUNT_OPEN_MAX", value)]).await;
        let stderr = x.exit().await;
        assert!(
            stderr.contains("FBX_ACCOUNT_OPEN_MAX") && stderr.contains(said),
            "{value:?}: {stderr}"
        );
    }
    let mut x = exchange_with(SYNCED, &[("FBX_ACCOUNT_OPEN_MAX", "20")]).await;
    x.serving().await;
}

#[tokio::test]
async fn a_book_open_max_outside_1_to_10000_stops_the_start_and_1_refuses_a_second_order() {
    let range = format!("from 1 to {}", fbx_budget::BOOK_OPEN_MAX);
    let past = (fbx_budget::BOOK_OPEN_MAX + 1).to_string();
    for (value, said) in [
        ("0", range.as_str()),
        (past.as_str(), range.as_str()),
        ("-1", "not a number"),
        ("ten", "not a number"),
        ("", "set but empty"),
    ] {
        let mut x = exchange_with(SYNCED, &[("FBX_BOOK_OPEN_MAX", value)]).await;
        let stderr = x.exit().await;
        assert!(
            stderr.contains("FBX_BOOK_OPEN_MAX") && stderr.contains(said),
            "{value:?}: {stderr}"
        );
    }
    let mut x = exchange_with(SYNCED, &[("FBX_BOOK_OPEN_MAX", "1")]).await;
    x.serving().await;
    let (key, _) = made_key(&x, &["create", "--account", "new", "--scope", "trade"]).await;
    let addr = x.addr().await;
    let (status, v) = signed(addr, &key, 1, ("POST", "/v1/faucet", "")).await;
    assert_eq!(status, 200, "the faucet: {v}");
    let (status, v) = signed(addr, &key, 2, ("POST", "/v1/orders", ORDER)).await;
    assert_eq!(
        (status, v["reply"].as_str()),
        (200, Some("accepted")),
        "the first order fills the book of 1: {v}"
    );
    let second = ORDER.replace(r#""client_id":1"#, r#""client_id":2"#);
    let (status, v) = signed(addr, &key, 3, ("POST", "/v1/orders", &second)).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (409, Some("book_full")),
        "the order past FBX_BOOK_OPEN_MAX is refused: {v}"
    );
}

#[tokio::test]
async fn a_compressed_snapshots_setting_other_than_true_or_false_stops_the_start() {
    for (value, said) in [
        ("yes", "true or false"),
        ("1", "true or false"),
        ("", "set but empty"),
    ] {
        let mut x = exchange_with(SYNCED, &[("FBX_COMPRESSED_SNAPSHOTS", value)]).await;
        let stderr = x.exit().await;
        assert!(
            stderr.contains("FBX_COMPRESSED_SNAPSHOTS") && stderr.contains(said),
            "{value:?}: {stderr}"
        );
    }
}

#[tokio::test]
async fn a_pruned_snapshots_setting_other_than_true_or_false_stops_the_start() {
    for (value, said) in [
        ("yes", "true or false"),
        ("1", "true or false"),
        ("", "set but empty"),
    ] {
        let mut x = exchange_with(SYNCED, &[("FBX_PRUNED_SNAPSHOTS", value)]).await;
        let stderr = x.exit().await;
        assert!(
            stderr.contains("FBX_PRUNED_SNAPSHOTS") && stderr.contains(said),
            "{value:?}: {stderr}"
        );
    }
}

#[tokio::test]
async fn the_binary_says_whether_it_prunes_snapshots() {
    for (value, said) in [(None, "off"), (Some("false"), "off"), (Some("true"), "on")] {
        let overrides: Vec<(&str, &str)> = value
            .map(|v| vec![("FBX_PRUNED_SNAPSHOTS", v)])
            .unwrap_or_default();
        let mut x = exchange_with(SYNCED, &overrides).await;
        x.serving().await;
        let report = x.killed().await;
        let line = format!("snapshots: pruned {said}");
        assert!(
            report.lines().any(|l| l == line),
            "{value:?} prints {line:?}: {report}"
        );
    }
}

#[tokio::test]
async fn a_format3_switch_setting_other_than_true_or_false_stops_the_start() {
    for (value, said) in [
        ("yes", "true or false"),
        ("1", "true or false"),
        ("", "set but empty"),
    ] {
        let mut x = exchange_with(SYNCED, &[("FBX_FORMAT3_SWITCH", value)]).await;
        let stderr = x.exit().await;
        assert!(
            stderr.contains("FBX_FORMAT3_SWITCH") && stderr.contains(said),
            "{value:?}: {stderr}"
        );
    }
}

#[tokio::test]
async fn the_binary_says_why_a_format3_switch_was_refused_and_serves_on_format_1() {
    let mut x = exchange_with(SYNCED, &[("FBX_FORMAT3_SWITCH", "true")]).await;
    x.serving().await;
    let report = x.killed().await;
    let said = "format switch refused: head-format: the head generation is record format 1; starting on record format 2";
    assert!(report.contains(said), "{report}");
}

#[tokio::test]
async fn a_start_with_the_format3_switch_off_prints_no_switch_line() {
    for value in [None, Some("false")] {
        let overrides: Vec<(&str, &str)> = value
            .map(|v| vec![("FBX_FORMAT3_SWITCH", v)])
            .unwrap_or_default();
        let mut x = exchange_with(SYNCED, &overrides).await;
        x.serving().await;
        let report = x.killed().await;
        assert!(!report.contains("format switch"), "{value:?}: {report}");
    }
}

#[tokio::test]
async fn a_format2_step_setting_other_than_a_sha256_stops_the_start() {
    let upper = "A1".repeat(32);
    let short = "a1".repeat(31);
    for (value, said) in [
        ("true", "64 lower-case hex"),
        ("false", "64 lower-case hex"),
        ("yes", "64 lower-case hex"),
        (upper.as_str(), "64 lower-case hex"),
        (short.as_str(), "64 lower-case hex"),
        ("", "set but empty"),
    ] {
        let mut x = exchange_with(SYNCED, &[("FBX_FORMAT2_STEP", value)]).await;
        let stderr = x.exit().await;
        assert!(
            stderr.contains("FBX_FORMAT2_STEP") && stderr.contains(said),
            "{value:?}: {stderr}"
        );
    }
}

#[tokio::test]
async fn the_binary_says_why_a_format2_step_without_its_file_was_refused_and_serves_on_format_1() {
    let hash = "a1".repeat(32);
    let mut x = exchange_with(SYNCED, &[("FBX_FORMAT2_STEP", hash.as_str())]).await;
    x.serving().await;
    let head = x.records().await.pop().expect("a head");
    let report = x.killed().await;
    assert!(
        report.contains("format-2 step refused: step-file: no file at ")
            && report.contains("format2-step.json; starting on record format 1"),
        "{report}"
    );
    assert_eq!(head.format, fbx_journal::RecordFormat::One);
}

#[tokio::test]
async fn a_start_with_the_format2_step_off_prints_no_step_line() {
    let mut x = exchange_with(SYNCED, &[]).await;
    x.serving().await;
    let report = x.killed().await;
    assert!(!report.contains("format-2 step"), "{report}");
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn step_seed(asset: fbx_journal::Asset, amount: i128, nonce: u128) -> Value {
    use ed25519_dalek::Signer;
    let evidence = "format-2 step: the faucet's float".to_owned();
    let unsigned = fbx_journal::CustodyEvent::HouseAdjusted {
        asset,
        amount,
        reason: fbx_journal::AdjustReason::Seed,
        nonce,
        evidence: evidence.clone(),
        operators: [fbx_journal::OperatorSignature {
            operator: fbx_journal::OperatorKey::from_bytes([0; 32]),
            signature: [0; 64],
        }; 2],
    };
    let message = unsigned.signed_message().expect("a house_adjusted");
    let mut operators =
        [vector_operator(0), vector_operator(1)].map(|key| fbx_journal::OperatorSignature {
            operator: fbx_journal::OperatorKey::from_bytes(key.verifying_key().to_bytes()),
            signature: key.sign(&message).to_bytes(),
        });
    operators.sort_by_key(|s| s.operator);
    fbx_journal::CustodyEvent::HouseAdjusted {
        asset,
        amount,
        reason: fbx_journal::AdjustReason::Seed,
        nonce,
        evidence,
        operators,
    }
    .body_value()
    .expect("a body")
}

fn step_file(dir: &Path, mode: u32) -> (PathBuf, String) {
    use std::os::unix::fs::PermissionsExt;
    let mut operators: Vec<String> = [vector_operator(0), vector_operator(1)]
        .iter()
        .map(|key| fbx_journal::OperatorKey::from_bytes(key.verifying_key().to_bytes()).to_string())
        .collect();
    operators.sort();
    let file = json!({
        "funding": [
            step_seed(fbx_journal::Asset::Btc, 210_000_000_000, 0x0f2a),
            step_seed(fbx_journal::Asset::Usdt, 210_000_000_000_000, 0x0f2b),
        ],
        "terms": {
            "faucet_assets": ["BTC", "USDT"],
            "limits": {
                "BTC": {"ceiling": "2100000000000000", "day": "5000000", "exchange_day": null, "net": null},
                "ETH": {"ceiling": "1000000000000000000000000000", "day": null, "exchange_day": null, "net": null},
                "TRX": {"ceiling": "1000000000000000000", "day": null, "exchange_day": null, "net": null},
                "USDT": {"ceiling": "1000000000000000000", "day": "5000000000", "exchange_day": null, "net": null}
            },
            "markets": {"BTC-USDT": {"max_lots": 10_000_000, "max_open": 200, "max_price": 10_000_000_000_u64, "max_value": "100000000000000", "min_price": 1}},
            "operators": operators,
            "rails": []
        }
    });
    let text = file.to_string();
    let path = write(dir, "format2-step.json", &text);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).expect("the mode");
    (path, sha256_hex(text.as_bytes()))
}

#[tokio::test]
async fn the_binary_steps_a_format_1_journal_to_format_2_from_a_signed_file_in_its_data_directory()
{
    let data = tempfile::tempdir().expect("a data directory");
    let (_, hash) = step_file(data.path(), 0o600);
    let dir = data.path().display().to_string();
    let mut x = exchange_with(
        SYNCED,
        &[
            ("FBX_FORMAT2_STEP", hash.as_str()),
            ("FBX_DATA_DIR", dir.as_str()),
        ],
    )
    .await;
    x.serving().await;
    let launched = x.killed().await;
    assert!(
        launched.contains(
            "format-2 step refused: new-journal: this start launched the journal at record format 1; the step waits for the next start; starting on record format 1"
        ),
        "{launched}"
    );
    x.start_again(SYNCED).await;
    x.serving_after_standby().await;
    let records = x.records().await;
    let report = x.killed().await;
    assert!(
        report.contains(
            "format-2 step: record format 2 started, 2 house funding records applied, snapshot written"
        ),
        "{report}"
    );
    assert!(
        matches!(records[0].body, Body::Launch { custody: None, .. }),
        "launched at format 1"
    );
    let upgrade = records
        .iter()
        .position(|r| matches!(r.body, Body::FormatUpgrade { .. }))
        .expect("the upgrade");
    assert_eq!(records[upgrade].format, fbx_journal::RecordFormat::Two);
    assert!(
        records[upgrade..]
            .iter()
            .any(|r| matches!(r.body, Body::Snapshot { .. })),
        "the step's snapshot"
    );
}

#[tokio::test]
async fn a_step_file_others_may_read_is_refused_and_the_start_serves_on_format_1() {
    let data = tempfile::tempdir().expect("a data directory");
    let (_, hash) = step_file(data.path(), 0o644);
    let dir = data.path().display().to_string();
    let mut x = exchange_with(
        SYNCED,
        &[
            ("FBX_FORMAT2_STEP", hash.as_str()),
            ("FBX_DATA_DIR", dir.as_str()),
        ],
    )
    .await;
    x.serving().await;
    let head = x.records().await.pop().expect("a head");
    let report = x.killed().await;
    assert!(
        report.contains("format-2 step refused: step-file: ")
            && report.contains("group or other access is refused"),
        "{report}"
    );
    assert_eq!(head.format, fbx_journal::RecordFormat::One);
}

#[tokio::test]
async fn a_step_file_that_does_not_hash_to_the_setting_is_refused_and_the_start_serves_on_format_1()
{
    use std::os::unix::fs::PermissionsExt;
    let data = tempfile::tempdir().expect("a data directory");
    let (path, hash) = step_file(data.path(), 0o600);
    let wrong = "0f".repeat(32);
    let changed = std::fs::read_to_string(&path)
        .expect("the file")
        .replace("the faucet's float", "the faucet's float, changed");
    for (setting, text) in [
        (wrong.as_str(), None),
        (hash.as_str(), Some(changed.as_str())),
    ] {
        if let Some(text) = text {
            write(data.path(), "format2-step.json", text);
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
                .expect("the mode");
        }
        let dir = data.path().display().to_string();
        let mut x = exchange_with(
            SYNCED,
            &[
                ("FBX_FORMAT2_STEP", setting),
                ("FBX_DATA_DIR", dir.as_str()),
            ],
        )
        .await;
        x.serving().await;
        let head = x.records().await.pop().expect("a head");
        let report = x.killed().await;
        assert!(
            report.contains("format-2 step refused: step-hash: ")
                && report.contains(&format!("not the FBX_FORMAT2_STEP value {setting}")),
            "{report}"
        );
        assert_eq!(head.format, fbx_journal::RecordFormat::One);
    }
}

/// A journal launched a few seconds ago, two seals and their outcomes, each put to `bucket`, and
/// a snapshot of the head written at the old key, as the release before plan 1zz S1 writes it.
async fn journal_with_a_snapshot(journal_url: &str, bucket: &str) -> fbx_journal::Position {
    let db = JournalDb::connect(journal_url, "seed", fbx_budget::DEFAULT_LEASE)
        .await
        .expect("the lease is free");
    let store = fbx_io::SegmentStore::new(s3(), bucket).with_retention(fbx_budget::RETENTION_DAY);
    let second = u64::try_from(fbx_budget::MIN_SEAL_INTERVAL.as_micros())
        .expect("micros")
        .saturating_mul(2);
    let now = u64::try_from(unix_now()).expect("after the epoch");
    let launch = now
        .saturating_mul(SECOND)
        .saturating_sub(second.saturating_mul(3));
    let mut writer = fbx_server::Writer::start(
        db,
        store,
        fbx_journal::Generation::new(rand::rng().random()),
        fbx_journal::UtcMicros::new(launch),
        900,
    )
    .await
    .expect("a launch");
    writer.archive().await.expect("the launch is put");
    let mut covers = None;
    for n in 1..3 {
        let scheduled = launch.saturating_add(second.saturating_mul(n));
        writer
            .seal(
                fbx_journal::UtcMicros::new(scheduled),
                fbx_journal::UtcMicros::new(scheduled.saturating_add(100)),
                None,
            )
            .await
            .expect("a seal");
        writer
            .outcome(
                fbx_journal::UtcMicros::new(scheduled.saturating_add(200)),
                900,
            )
            .await
            .expect("its outcome");
        covers = Some(
            writer
                .snapshot(fbx_journal::UtcMicros::new(scheduled.saturating_add(300)))
                .await
                .expect("a snapshot"),
        );
        writer.archive().await.expect("its segment is put");
    }
    writer.release().await.expect("the seed lets the lease go");
    covers.expect("a snapshot")
}

#[tokio::test]
async fn the_binary_says_which_snapshot_it_started_from() {
    let tag: u64 = rand::rng().random();
    let (journal_admin, journal_db) = database(tag, "journal").await;
    let mut admin = connect(&journal_admin).await;
    let role = format!("fbx_writer_{tag:016x}");
    let password = format!("pw{tag:016x}");
    install(&mut admin, &role, &password)
        .await
        .expect("install");
    let journal_url = with_role(&journal_admin, &role, &password);
    let bucket = bucket(tag).await;
    let covers = journal_with_a_snapshot(&journal_url, &bucket).await;
    let dir = tempfile::tempdir().expect("a directory");
    let mut x = exchange_on(
        SYNCED,
        (journal_url, role),
        bucket,
        (tag, journal_db),
        dir,
        (&[("FBX_COMPRESSED_SNAPSHOTS", "true")], &[]),
    )
    .await;
    x.serving().await;
    let report = x.killed().await;
    assert!(
        report.contains(&format!(
            "start: from the snapshot at {covers}, 0 passed over; compressed snapshots on"
        )),
        "{report}"
    );
}

#[tokio::test]
async fn an_open_registration_setting_that_cannot_work_refuses_the_start_naming_the_setting() {
    let dir = tempfile::tempdir().expect("a directory");
    let csrf = write(dir.path(), "csrf.key", &"cd".repeat(32));
    let csrf = csrf.display().to_string();
    let kratos = [
        ("FBX_KRATOS_PUBLIC_URL", "http://127.0.0.1:1/"),
        ("FBX_KRATOS_ADMIN_URL", "http://127.0.0.1:1/"),
        ("FBX_CSRF_KEY_FILE", csrf.as_str()),
        ("FBX_PAGE_ORIGIN", "http://127.0.0.1:8080"),
    ];
    for (value, with_kratos) in [("yes", true), ("TRUE", true), ("", true), ("true", false)] {
        let mut overrides = vec![("FBX_OPEN_REGISTRATION", value)];
        if with_kratos {
            overrides.extend(kratos);
        }
        let mut x = exchange_with(SYNCED, &overrides).await;
        let stderr = x.exit().await;
        assert!(
            stderr.contains("FBX_OPEN_REGISTRATION"),
            "{value:?}: {stderr}"
        );
    }
}

#[tokio::test]
async fn open_registration_starts_without_reading_an_invite_list_and_false_or_unset_keeps_the_list()
{
    let dir = tempfile::tempdir().expect("a directory");
    let csrf = write(dir.path(), "csrf.key", &"cd".repeat(32));
    let csrf = csrf.display().to_string();
    let missing = dir.path().join("missing").display().to_string();
    let kratos = [
        ("FBX_KRATOS_PUBLIC_URL", "http://127.0.0.1:1/"),
        ("FBX_KRATOS_ADMIN_URL", "http://127.0.0.1:1/"),
        ("FBX_CSRF_KEY_FILE", csrf.as_str()),
        ("FBX_PAGE_ORIGIN", "http://127.0.0.1:8080"),
    ];
    let mut open = vec![
        ("FBX_OPEN_REGISTRATION", "true"),
        ("FBX_REGISTRATION_INVITES", missing.as_str()),
    ];
    open.extend(kratos);
    let mut x = exchange_with(SYNCED, &open).await;
    x.serving().await;
    let unset = vec![("FBX_REGISTRATION_INVITES", missing.as_str())];
    for setting in [Some("false"), None] {
        let mut closed = unset.clone();
        if let Some(value) = setting {
            closed.push(("FBX_OPEN_REGISTRATION", value));
        }
        closed.extend(kratos);
        let mut x = exchange_with(SYNCED, &closed).await;
        let stderr = x.exit().await;
        assert!(
            stderr.contains("FBX_REGISTRATION_INVITES"),
            "{setting:?}: {stderr}"
        );
    }
}

#[tokio::test]
async fn the_running_binary_says_invited_with_a_list_and_open_with_the_setting() {
    let dir = tempfile::tempdir().expect("a directory");
    let csrf = write(dir.path(), "csrf.key", &"cd".repeat(32));
    let csrf = csrf.display().to_string();
    let listed = write(dir.path(), "invites", "tester@example.test\n");
    let listed = ("FBX_REGISTRATION_INVITES", listed.to_str().expect("UTF-8"));
    let (open, closed) = (
        ("FBX_OPEN_REGISTRATION", "true"),
        ("FBX_OPEN_REGISTRATION", "false"),
    );
    for (settings, want) in [
        (vec![listed], "invited"),
        (vec![listed, closed], "invited"),
        (vec![open], "open"),
        (vec![listed, open], "open"),
        (vec![], "open"),
    ] {
        let mut overrides = settings.clone();
        overrides.extend([
            ("FBX_KRATOS_PUBLIC_URL", "http://127.0.0.1:1/"),
            ("FBX_KRATOS_ADMIN_URL", "http://127.0.0.1:1/"),
            ("FBX_CSRF_KEY_FILE", csrf.as_str()),
            ("FBX_PAGE_ORIGIN", "http://127.0.0.1:8080"),
        ]);
        let mut x = exchange_with(SYNCED, &overrides).await;
        x.serving().await;
        let addr = x.addr().await;
        let markets = markets_served(addr).await;
        assert_eq!(markets["sign_up"], want, "{settings:?}: {markets}");
        assert!(
            !markets.to_string().contains("example.test"),
            "no address: {markets}"
        );
    }
}

#[tokio::test]
async fn a_fifo_invite_file_refuses_the_start() {
    let dir = tempfile::tempdir().expect("a directory");
    let csrf = write(dir.path(), "csrf.key", &"cd".repeat(32));
    let csrf = csrf.display().to_string();
    let fifo = dir.path().join("invites");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo")
            .success()
    );
    let fifo = fifo.display().to_string();
    let mut x = exchange_with(
        SYNCED,
        &[
            ("FBX_REGISTRATION_INVITES", fifo.as_str()),
            ("FBX_KRATOS_PUBLIC_URL", "http://127.0.0.1:1/"),
            ("FBX_KRATOS_ADMIN_URL", "http://127.0.0.1:1/"),
            ("FBX_CSRF_KEY_FILE", csrf.as_str()),
            ("FBX_PAGE_ORIGIN", "http://127.0.0.1:8080"),
        ],
    )
    .await;
    let stderr = x.exit().await;
    assert!(stderr.contains("FBX_REGISTRATION_INVITES"), "{stderr}");
}

const MAINNET_LINES: &str = include_str!("../../fbx-journal/tests/record_lines_mainnet.json");
const FORMAT_2_LINES: &str = include_str!("../../fbx-journal/tests/record_lines_format2.json");

/// What a refused start must leave as it was, each row as the database's JSON of it: the
/// journal's rows, the writer's lease row, the custody lease row and the key store's fence.
async fn written_state(journal_admin: &str, keys_url: &str) -> Vec<(&'static str, Vec<String>)> {
    let journal = connect(journal_admin).await;
    let keys = connect(keys_url).await;
    let mut state = Vec::new();
    for (name, client, sql) in [
        (
            "journal",
            &journal,
            "SELECT row_to_json(j)::text FROM journal j ORDER BY seq",
        ),
        (
            "lease",
            &journal,
            "SELECT row_to_json(l)::text FROM lease l",
        ),
        (
            "custody_lease",
            &journal,
            "SELECT row_to_json(c)::text FROM custody_lease c",
        ),
        (
            "key_fence",
            &keys,
            "SELECT row_to_json(k)::text FROM key_fence k",
        ),
    ] {
        let rows: Vec<String> = client
            .query(sql, &[])
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"))
            .iter()
            .map(|row| row.get(0))
            .collect();
        assert!(!rows.is_empty(), "{name} holds a row to compare");
        state.push((name, rows));
    }
    state
}

/// Waits until the journal's writer lease has lapsed by the database's own clock.
async fn until_the_writer_lease_is_free(journal_admin: &str) {
    let admin = connect(journal_admin).await;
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
            reason = "polls each tick until the writer lease row is free"
        )]
        tokio::time::sleep(fbx_budget::TICK).await;
    }
    panic!("the fixture's writer lease was still held after 200 reads");
}

/// Whether the key store at `keys_url` holds no key fence table, as before its first install.
async fn no_key_store(keys_url: &str) -> bool {
    connect(keys_url)
        .await
        .query_one("SELECT to_regclass('key_fence') IS NULL", &[])
        .await
        .expect("the key store's catalogue")
        .get(0)
}

/// The deployed settings, `FBX_BACKUP_POSITION=primary` among them, changed by `overrides`, on a
/// journal holding the first `lines` records of `fixture`'s journal at `index`, appended under a
/// short fixture lease that has lapsed before the binary starts and archived nowhere, as a
/// killed writer leaves them. With `installed_keys` the key store's schema and fence are in
/// place, as a deployed exchange's are; without it the key store is an empty database. Answers
/// the state [`written_state`] reads, taken before the binary starts on an installed key store,
/// the journal's admin URL, the key store's URL and the exchange.
async fn exchange_on_fixture(
    (fixture, index, lines): (&str, usize, usize),
    installed_keys: bool,
    overrides: &[(&str, &str)],
) -> (
    Option<Vec<(&'static str, Vec<String>)>>,
    String,
    String,
    Exchange,
) {
    let doc: serde_json::Value = serde_json::from_str(fixture).expect("the fixture");
    let records: Vec<Record> = doc["journals"][index]["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .take(lines)
        .map(|line| Record::parse_line(line["line"].as_str().expect("a line")).expect("a record"))
        .collect();
    assert_eq!(records.len(), lines, "the fixture holds the lines");
    Box::pin(exchange_on_records(&records, installed_keys, overrides)).await
}

/// As [`exchange_on_fixture`], on a journal holding `records`.
async fn exchange_on_records(
    records: &[Record],
    installed_keys: bool,
    overrides: &[(&str, &str)],
) -> (
    Option<Vec<(&'static str, Vec<String>)>>,
    String,
    String,
    Exchange,
) {
    Box::pin(exchange_on_records_without(
        records,
        installed_keys,
        overrides,
        &[],
    ))
    .await
}

/// As [`exchange_on_fixture`], without the settings `removed` names.
async fn exchange_on_fixture_without(
    (fixture, index, lines): (&str, usize, usize),
    installed_keys: bool,
    overrides: &[(&str, &str)],
    removed: &[&str],
) -> (
    Option<Vec<(&'static str, Vec<String>)>>,
    String,
    String,
    Exchange,
) {
    let doc: serde_json::Value = serde_json::from_str(fixture).expect("the fixture");
    let records: Vec<Record> = doc["journals"][index]["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .take(lines)
        .map(|line| Record::parse_line(line["line"].as_str().expect("a line")).expect("a record"))
        .collect();
    Box::pin(exchange_on_records_without(
        &records,
        installed_keys,
        overrides,
        removed,
    ))
    .await
}

/// As [`exchange_on_records`], without the settings `removed` names. `FBX_DATA_DIR` is the
/// directory that holds the master key, as the deployed stack names its data volume, unless
/// `overrides` names another.
async fn exchange_on_records_without(
    records: &[Record],
    installed_keys: bool,
    overrides: &[(&str, &str)],
    removed: &[&str],
) -> (
    Option<Vec<(&'static str, Vec<String>)>>,
    String,
    String,
    Exchange,
) {
    let tag: u64 = rand::rng().random();
    let (journal_admin, journal_db) = database(tag, "journal").await;
    let mut admin = connect(&journal_admin).await;
    let role = format!("fbx_writer_{tag:016x}");
    let password = format!("pw{tag:016x}");
    install(&mut admin, &role, &password)
        .await
        .expect("install");
    let journal_url = with_role(&journal_admin, &role, &password);
    let mut db = JournalDb::connect(&journal_url, "fixture", fbx_budget::TICK * 20)
        .await
        .expect("the lease is free");
    db.append(records).await.expect("the fixture journal");
    drop(db);
    until_the_writer_lease_is_free(&journal_admin).await;
    let (keys_url, keys_db) = database(tag, "identity").await;
    let before = if installed_keys {
        Keys::install(&mut connect(&keys_url).await)
            .await
            .expect("the key store");
        Some(written_state(&journal_admin, &keys_url).await)
    } else {
        assert!(no_key_store(&keys_url).await, "an empty key store");
        None
    };
    let bucket = bucket(tag).await;
    let dir = tempfile::tempdir().expect("a directory");
    let data_dir = dir.path().display().to_string();
    let mut settings: Vec<(&str, &str)> = Vec::new();
    if !overrides.iter().any(|(name, _)| *name == "FBX_DATA_DIR") {
        settings.push(("FBX_DATA_DIR", data_dir.as_str()));
    }
    settings.extend_from_slice(overrides);
    let x = exchange_with_keys(
        SYNCED,
        (journal_url, role),
        bucket,
        (journal_db, (keys_url.clone(), keys_db)),
        dir,
        (&settings, removed),
    )
    .await;
    (before, journal_admin, keys_url, x)
}

fn refused_for_its_backup_position(stderr: &str) {
    assert!(
        stderr.contains("FBX_BACKUP_POSITION") && stderr.contains("mainnet"),
        "the refusal names the setting and the journal: {stderr}"
    );
}

/// Panics, naming each part, unless the state [`written_state`] reads is still `before`.
async fn left_as_it_was(
    before: Option<Vec<(&'static str, Vec<String>)>>,
    journal_admin: &str,
    keys_url: &str,
) {
    let before = before.expect("the state before the start");
    let after = written_state(journal_admin, keys_url).await;
    for ((name, now), (_, was)) in after.iter().zip(&before) {
        assert_eq!(now, was, "{name}: a refused start leaves it as it was");
    }
    assert_eq!(after.len(), before.len(), "the same state is read");
}

#[tokio::test]
async fn the_binary_refuses_primary_on_a_mainnet_journal_before_it_writes() {
    let (before, journal_admin, keys_url, mut x) =
        Box::pin(exchange_on_fixture((MAINNET_LINES, 0, 28), true, &[])).await;
    assert!(
        x.settings
            .iter()
            .any(|(name, value)| name == "FBX_BACKUP_POSITION" && value == "primary"),
        "the start names the primary backup position"
    );
    refused_for_its_backup_position(&x.exit().await);
    left_as_it_was(before, &journal_admin, &keys_url).await;
    let (_, _, keys_url, mut fresh) =
        Box::pin(exchange_on_fixture((MAINNET_LINES, 0, 28), false, &[])).await;
    refused_for_its_backup_position(&fresh.exit().await);
    assert!(
        no_key_store(&keys_url).await,
        "a refused start installs no key store"
    );
    let (_, _, _, mut verifier) = Box::pin(exchange_on_fixture(
        (MAINNET_LINES, 0, 28),
        true,
        &[
            ("FBX_BACKUP_POSITION", "verifier"),
            ("FBX_BACKUP_BUCKET", "backup"),
        ],
    ))
    .await;
    verifier.serving_after_a_killed_writer().await;
    let (_, _, _, mut control) =
        Box::pin(exchange_on_fixture((FORMAT_2_LINES, 1, 2), true, &[])).await;
    control.serving_after_a_killed_writer().await;
    let (before, journal_admin, keys_url, mut bucketed) = Box::pin(exchange_on_fixture(
        (MAINNET_LINES, 0, 28),
        true,
        &[("FBX_BACKUP_BUCKET", "backup")],
    ))
    .await;
    refused_for_its_backup_position(&bucketed.exit().await);
    left_as_it_was(before, &journal_admin, &keys_url).await;
}

const OLD_JOURNAL_SEGMENTS: u64 = 5_000;
const SEALS_AFTER_THE_SNAPSHOT: u64 = 3_600;

/// The length of one segment key, `<generation as 32 hex>/<first as 20 digits>`.
const SEGMENT_KEY_LEN: usize = 53;

/// A proxy to the test bucket at `to` that counts the `GET`s of segment keys in `bucket` its
/// clients send, as path-style requests.
async fn segment_get_counter(
    to: &str,
    bucket: &str,
) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    let upstream = to.trim_start_matches("http://").to_owned();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let addr = listener.local_addr().expect("an address");
    let gets = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let needle = format!("GET /{bucket}/").into_bytes();
    let counter = std::sync::Arc::clone(&gets);
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let Ok(server) = tokio::net::TcpStream::connect(&upstream).await else {
                continue;
            };
            let (mut client_read, mut client_write) = client.into_split();
            let (mut server_read, mut server_write) = server.into_split();
            let counter = std::sync::Arc::clone(&counter);
            let needle = needle.clone();
            tokio::spawn(async move {
                let whole = needle.len().saturating_add(SEGMENT_KEY_LEN);
                let mut carry: Vec<u8> = Vec::new();
                let mut chunk = vec![0u8; 1 << 16];
                while let Ok(n) = client_read.read(&mut chunk).await {
                    if n == 0 {
                        break;
                    }
                    carry.extend_from_slice(&chunk[..n]);
                    let found = segment_gets_in(&carry, &needle);
                    counter.fetch_add(found, std::sync::atomic::Ordering::SeqCst);
                    let keep = carry.len().saturating_sub(whole.saturating_sub(1));
                    carry.drain(..keep);
                    if server_write.write_all(&chunk[..n]).await.is_err() {
                        break;
                    }
                }
                let _ = server_write.shutdown().await;
            });
            tokio::spawn(async move {
                let _ = tokio::io::copy(&mut server_read, &mut client_write).await;
            });
        }
    });
    (format!("http://{addr}"), gets)
}

/// The `GET /<bucket>/<segment key>` requests wholly inside `bytes`.
fn segment_gets_in(bytes: &[u8], needle: &[u8]) -> usize {
    let whole = needle.len().saturating_add(SEGMENT_KEY_LEN);
    bytes
        .windows(whole)
        .filter(|w| {
            let (head, key) = w.split_at(needle.len());
            let (generation, rest) = key.split_at(32);
            let (slash, first) = rest.split_at(1);
            head == needle
                && generation
                    .iter()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                && slash == b"/"
                && first.iter().all(u8::is_ascii_digit)
        })
        .count()
}

/// A journal of `segments` segments as a server running a second seal interval leaves it: one
/// seal and its outcome to a segment, each put to `bucket` before the next, with a snapshot
/// [`SEALS_AFTER_THE_SNAPSHOT`] seals before the end. The last seal is about now.
async fn old_journal(journal_url: &str, bucket: &str, segments: u64) {
    let db = JournalDb::connect(journal_url, "seed", fbx_budget::DEFAULT_LEASE)
        .await
        .expect("the lease is free");
    let store = fbx_io::SegmentStore::new(s3(), bucket).with_retention(fbx_budget::RETENTION_DAY);
    let second = u64::try_from(fbx_budget::MIN_SEAL_INTERVAL.as_micros())
        .expect("micros")
        .saturating_mul(2);
    let now = u64::try_from(unix_now()).expect("after the epoch");
    let last = now.saturating_mul(SECOND);
    let launch = last.saturating_sub(second.saturating_mul(segments.saturating_add(1)));
    let mut writer = fbx_server::Writer::start(
        db,
        store,
        fbx_journal::Generation::new(rand::rng().random()),
        fbx_journal::UtcMicros::new(launch),
        900,
    )
    .await
    .expect("a launch");
    writer.archive().await.expect("the launch is put");
    let snapshot_at = segments.saturating_sub(SEALS_AFTER_THE_SNAPSHOT);
    for n in 1..segments {
        let scheduled = launch.saturating_add(second.saturating_mul(n));
        writer
            .seal(
                fbx_journal::UtcMicros::new(scheduled),
                fbx_journal::UtcMicros::new(scheduled.saturating_add(100)),
                None,
            )
            .await
            .expect("a seal");
        writer
            .outcome(
                fbx_journal::UtcMicros::new(scheduled.saturating_add(200)),
                900,
            )
            .await
            .expect("its outcome");
        writer.archive().await.expect("its segment is put");
        if n == snapshot_at {
            writer
                .snapshot(fbx_journal::UtcMicros::new(scheduled.saturating_add(300)))
                .await
                .expect("a snapshot");
            writer.archive().await.expect("the snapshot record is put");
        }
    }
    writer.release().await.expect("the seed lets the lease go");
}

/// Opens `fifo` to write and closes it, which lets a binary held there by `FBX_TEST_PAUSE` go on.
async fn release(fifo: PathBuf) {
    tokio::task::spawn_blocking(move || std::fs::OpenOptions::new().write(true).open(fifo))
        .await
        .expect("the release task")
        .expect("the held binary opened the FIFO");
}

async fn first_markets_200(x: &mut Exchange, from: std::time::Instant) -> Duration {
    loop {
        let left = fbx_budget::START_BOUND.saturating_sub(from.elapsed());
        if let Some(addr) = x.announced("FBX_LISTEN")
            && tokio::time::timeout(left, get_markets(addr)).await == Ok(Some(200))
        {
            return from.elapsed();
        }
        if let Some(report) = x.died().await {
            panic!("the start over an old journal died: {report}");
        }
        assert!(
            from.elapsed() < fbx_budget::START_BOUND,
            "no /v1/markets 200 within START_BOUND ({} s) of the spawn",
            fbx_budget::START_BOUND.as_secs()
        );
        #[expect(
            clippy::disallowed_methods,
            reason = "polls a tick at a time until the start answers or the bound passes"
        )]
        tokio::time::sleep(fbx_budget::TICK).await;
    }
}

#[tokio::test]
async fn the_binary_serves_within_the_start_bound_over_an_old_journal() {
    let tag: u64 = rand::rng().random();
    let (journal_admin, journal_db) = database(tag, "journal").await;
    let mut admin = connect(&journal_admin).await;
    let role = format!("fbx_writer_{tag:016x}");
    let password = format!("pw{tag:016x}");
    install(&mut admin, &role, &password)
        .await
        .expect("install");
    let journal_url = with_role(&journal_admin, &role, &password);
    let bucket = bucket(tag).await;
    let seeding = std::time::Instant::now();
    old_journal(&journal_url, &bucket, OLD_JOURNAL_SEGMENTS).await;
    let seed_ms = seeding.elapsed().as_millis();
    let defined: i64 = admin
        .query_one("SELECT count(*) FROM segment", &[])
        .await
        .expect("the segment count")
        .get(0);
    assert!(
        u64::try_from(defined).expect("a count") >= OLD_JOURNAL_SEGMENTS,
        "{defined} segments seeded, not {OLD_JOURNAL_SEGMENTS}"
    );
    let (endpoint, gets) = segment_get_counter(&env("FBX_TEST_S3_ENDPOINT"), &bucket).await;
    let dir = tempfile::tempdir().expect("a directory");
    let fifo = dir.path().join("walk");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo")
            .success()
    );
    let pause = format!("archive_walk:{}", fifo.display());
    let spawned = std::time::Instant::now();
    let mut x = exchange_on(
        SYNCED,
        (journal_url, role),
        bucket,
        (tag, journal_db),
        dir,
        (
            &[
                ("AWS_ENDPOINT_URL", endpoint.as_str()),
                ("FBX_TEST_PAUSE", pause.as_str()),
            ],
            &[],
        ),
    )
    .await;
    let took = first_markets_200(&mut x, spawned).await;
    let start_gets = gets.load(std::sync::atomic::Ordering::SeqCst);
    println!(
        "START segments={OLD_JOURNAL_SEGMENTS} seed_ms={seed_ms} first_200_ms={} segment_gets={start_gets}",
        took.as_millis()
    );
    assert!(
        start_gets <= 2,
        "the start over {OLD_JOURNAL_SEGMENTS} segments made {start_gets} segment GETs at the bucket, not at most 2"
    );
    release(fifo).await;
    let addr = x.addr().await;
    assert_eq!(
        get_markets(addr).await,
        Some(200),
        "the exchange still serves while the walk runs"
    );
    x.killed().await;
}

/// The newest key-store migration this build carries, read from its migrations directory.
fn release_keys_version() -> u32 {
    std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations"))
        .expect("the migrations directory")
        .filter_map(|entry| {
            let name = entry.expect("an entry").file_name().into_string().ok()?;
            name.strip_prefix('V')?.split_once("__")?.0.parse().ok()
        })
        .max()
        .expect("a migration")
}

/// An exchange whose key store this release installed and `sql` then changed, as another
/// release's migrations or a damaged history would (plan 1zn).
async fn exchange_on_changed_keys(sql: &str) -> Exchange {
    exchange_holding_keys(sql, "").await.0
}

/// Starts on a key store `sql` changed, with `hold` run first on a connection the caller keeps,
/// so a lock it takes is held while the exchange starts.
async fn exchange_holding_keys(sql: &str, hold: &str) -> (Exchange, Client) {
    let tag: u64 = rand::rng().random();
    let (journal_admin, journal_db) = database(tag, "journal").await;
    let mut admin = connect(&journal_admin).await;
    let role = format!("fbx_writer_{tag:016x}");
    let password = format!("pw{tag:016x}");
    install(&mut admin, &role, &password)
        .await
        .expect("install");
    let journal_url = with_role(&journal_admin, &role, &password);
    let bucket = bucket(tag).await;
    let dir = tempfile::tempdir().expect("a directory");
    let (keys_url, keys_db) = database(tag, "identity").await;
    let mut keys = connect(&keys_url).await;
    Keys::install(&mut keys)
        .await
        .expect("this release's key store");
    keys.batch_execute(sql)
        .await
        .expect("the key store changed");
    let holder = connect(&keys_url).await;
    holder.batch_execute(hold).await.expect("the hold");
    let x = exchange_with_keys(
        SYNCED,
        (journal_url, role),
        bucket,
        (journal_db, (keys_url, keys_db)),
        dir,
        (&[], &[]),
    )
    .await;
    (x, holder)
}

const AGED_FEEDBACK: &str = "INSERT INTO feedback (received_at, view, agent, message, may_reply) VALUES \
     (now() - interval '91 days', 'account', 'Browser/1.0', 'an old message', false), \
     (now() - interval '89 days', 'account', 'Browser/1.0', 'a younger message', false)";

/// The first line the exchange writes to its log about the feedback expiry, read as it comes.
async fn expiry_line(x: &mut Exchange) -> String {
    let err = x.child.stderr.take().expect("stderr is read once");
    let mut lines = tokio::io::BufReader::new(err).lines();
    tokio::time::timeout(Duration::from_secs(30), async {
        while let Some(line) = lines.next_line().await.expect("stderr reads") {
            if line.starts_with("feedback expiry: ") {
                return line;
            }
        }
        panic!("the exchange ended before a feedback expiry line");
    })
    .await
    .expect("a feedback expiry line within 30 s of the start")
}

async fn feedback_messages(x: &Exchange) -> Vec<String> {
    connect(&setting(x, "FBX_KEYS_URL"))
        .await
        .query("SELECT message FROM feedback ORDER BY id", &[])
        .await
        .expect("the feedback")
        .iter()
        .map(|row| row.get(0))
        .collect()
}

#[tokio::test]
async fn the_feedback_expiry_deletes_feedback_past_ninety_days_at_start_and_logs_the_count() {
    let (mut x, _holder) = exchange_holding_keys(AGED_FEEDBACK, "").await;
    x.serving().await;
    assert_eq!(expiry_line(&mut x).await, "feedback expiry: 1 deleted");
    assert_eq!(feedback_messages(&x).await, ["a younger message"]);
}

#[tokio::test]
async fn a_failed_feedback_expiry_is_logged_with_its_code_and_the_exchange_keeps_serving_keyed_requests()
 {
    let (mut x, holder) = exchange_holding_keys(
        AGED_FEEDBACK,
        "BEGIN; LOCK TABLE feedback IN ACCESS EXCLUSIVE MODE",
    )
    .await;
    x.serving().await;
    let (key, _) = made_key(&x, &["create", "--account", "new", "--scope", "trade"]).await;
    let addr = x.addr().await;
    let (status, v) = signed(addr, &key, 1, ("POST", "/v1/faucet", "")).await;
    assert_eq!(status, 200, "a keyed request beside the locked expiry: {v}");
    assert_eq!(
        expiry_line(&mut x).await,
        "feedback expiry: failed: SQLSTATE 55P03"
    );
    holder.batch_execute("ROLLBACK").await.expect("released");
    let (status, v) = signed(addr, &key, 2, ("GET", "/v1/balance", "")).await;
    assert_eq!(status, 200, "a keyed request after the failed run: {v}");
    assert!(
        x.child.try_wait().expect("the child").is_none(),
        "the exchange is still running"
    );
    assert_eq!(
        feedback_messages(&x).await,
        ["an old message", "a younger message"],
        "the failed run deleted nothing"
    );
}

#[tokio::test]
async fn a_refused_request_logs_one_structured_answer_line_with_no_address_or_body() {
    let mut x = exchange(SYNCED).await;
    x.serving().await;
    let addr = x.addr().await;
    let err = x.child.stderr.take().expect("stderr");
    let mut lines = tokio::io::BufReader::new(err).lines();
    let body = "{\"message\":\"secret-body-marker@example.test\",\"view\":\"trade\"}";
    let mut stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    stream
        .write_all(
            format!(
                "POST /v1/feedback HTTP/1.1\r\nHost: localhost\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
            .as_bytes(),
        )
        .await
        .expect("write");
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.expect("read");
    let text = String::from_utf8_lossy(&answer);
    let status: u16 = text
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    assert_eq!(status, 415, "{}", text.lines().next().unwrap_or(""));
    let line = tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(line) = lines.next_line().await.expect("stderr reads") {
            if let Ok(v) = serde_json::from_str::<Value>(&line)
                && v["kind"] == "answer"
            {
                return line;
            }
        }
        panic!("the exchange ended before logging its answer");
    })
    .await
    .expect("an answer line within 10 s");
    let v: Value = serde_json::from_str(&line).expect("a JSON line");
    assert_eq!(v["kind"], "answer");
    assert_eq!(v["route"], "/v1/feedback");
    assert_eq!(v["method"], "POST");
    assert_eq!(v["status"], 415);
    assert_eq!(v["code"], "feedback");
    assert!(v.get("account").is_none_or(Value::is_null));
    for banned in ["example.test", "secret-body-marker", "@"] {
        assert!(!line.contains(banned), "{banned} in {line}");
    }
    x.killed().await;
}

const NEXT_RELEASE_KEYS: &str = "ALTER TABLE api_key ADD COLUMN future_note text; \
     INSERT INTO refinery_schema_history (version, name, applied_on, checksum) \
     VALUES (1000, 'future_note', '2026-12-04T00:00:00Z', '1')";

#[tokio::test]
async fn an_exchange_starts_on_a_key_store_the_next_release_migrated_and_says_so() {
    let mut x = exchange_on_changed_keys(NEXT_RELEASE_KEYS).await;
    x.serving().await;
    let (key, _) = made_key(&x, &["create", "--account", "new", "--scope", "trade"]).await;
    let addr = x.addr().await;
    let (status, v) = signed(addr, &key, 1, ("POST", "/v1/faucet", "")).await;
    assert_eq!(status, 200, "the faucet: {v}");
    let (status, v) = signed(addr, &key, 2, ("POST", "/v1/orders", ORDER)).await;
    assert_eq!(
        (status, v["reply"].as_str()),
        (200, Some("accepted")),
        "a place: {v}"
    );
    let order = v["order"].as_u64().expect("an order id");
    let (status, v) = signed(
        addr,
        &key,
        3,
        ("DELETE", &format!("/v1/orders/{order}"), "{}"),
    )
    .await;
    assert_eq!(
        (status, v["reply"].as_str()),
        (200, Some("cancelled")),
        "a cancel: {v}"
    );
    x.killed().await;
    let said = format!(
        "key store schema is at V1000; this release knows up to V{}; continuing",
        release_keys_version()
    );
    let printed = x.printed().await;
    assert!(
        printed.iter().any(|line| line == &said),
        "the start says the key store is ahead: {printed:?}"
    );
}

/// Starts on a key store `sql` damaged, and answers the refusal's standard error once the
/// process has exited, asserting the lease was never taken.
async fn refused_on_keys(sql: &str) -> String {
    let mut x = exchange_on_changed_keys(sql).await;
    let stderr = x.exit().await;
    assert_eq!(
        lease_row(&x).await,
        (0, String::new()),
        "a start refused for its key store's schema never took the lease: {stderr}"
    );
    stderr
}

#[tokio::test]
async fn a_key_store_whose_known_migration_changed_is_refused_before_the_lease() {
    let stderr =
        refused_on_keys("UPDATE refinery_schema_history SET checksum = '1' WHERE version = 1")
            .await;
    assert!(
        stderr.contains("FBX_KEYS_URL") && stderr.contains("V1") && stderr.contains("divergent"),
        "{stderr}"
    );
}

#[tokio::test]
async fn a_key_store_missing_an_older_migration_is_refused_before_the_lease() {
    let stderr = refused_on_keys("DELETE FROM refinery_schema_history WHERE version = 2").await;
    assert!(
        stderr.contains("FBX_KEYS_URL") && stderr.contains("V2") && stderr.contains("hole"),
        "{stderr}"
    );
}

#[tokio::test]
async fn a_key_store_whose_floor_is_above_this_release_is_refused_before_the_lease() {
    let stderr = refused_on_keys(
        "CREATE TABLE public.schema_floor (release integer NOT NULL); \
         INSERT INTO public.schema_floor (release) VALUES (1000); \
         INSERT INTO refinery_schema_history (version, name, applied_on, checksum) \
         VALUES (1000, 'contract', '2026-12-04T00:00:00Z', '1')",
    )
    .await;
    assert!(
        stderr.contains("FBX_KEYS_URL") && stderr.contains("floor") && stderr.contains("V1000"),
        "{stderr}"
    );
}

#[tokio::test]
async fn production_refuses_a_launch_beside_other_journals_before_it_connects() {
    let mut overrides = PILOT.to_vec();
    overrides.push(("FBX_LAUNCH_BESIDE", "5a0e7c2193b44d188e6f0a2b3c4d5e6f"));
    let mut x = exchange_with(SYNCED, &overrides).await;
    let stderr = x.exit().await;
    assert!(
        stderr.contains("FBX_LAUNCH_BESIDE is refused in production"),
        "production with a launch beside: {stderr}"
    );
    assert!(
        !stderr.contains("pilot requires"),
        "production with a launch beside reached the bucket checks: {stderr}"
    );
}

#[tokio::test]
async fn a_launch_beside_names_only_generations() {
    for value in [
        "5a0e7c21",
        "5a0e7c2193b44d188e6f0a2b3c4d5e6g",
        "5a0e7c2193b44d188e6f0a2b3c4d5e6f,",
    ] {
        let mut x = exchange_with(SYNCED, &[("FBX_LAUNCH_BESIDE", value)]).await;
        let stderr = x.exit().await;
        assert!(
            stderr.contains("FBX_LAUNCH_BESIDE") && stderr.contains("32 hex digits"),
            "{value:?}: {stderr}"
        );
    }
}

#[tokio::test]
async fn every_restore_step_marks_the_data_directory_before_it_reads_anything() {
    for args in [
        vec!["restore", "check"],
        vec!["restore", "catch-up"],
        vec!["restore", "verify"],
        vec!["restore", "audit"],
        vec!["restore", "suspend-keys"],
        vec!["restore", "rewind"],
        vec!["restore"],
    ] {
        let dir = tempfile::tempdir().expect("a directory");
        let output = Command::new(env!("CARGO_BIN_EXE_fbx-exchange"))
            .args(&args)
            .env_clear()
            .env("FBX_JOURNAL_URL", "postgres://unused@127.0.0.1:1/unused")
            .env("FBX_BUCKET", "unused")
            .env("FBX_ENVIRONMENT", "certification")
            .env("FBX_DATA_DIR", dir.path())
            .output()
            .await
            .expect("the binary runs");
        assert!(!output.status.success(), "{args:?}: no database answers");
        let marked = dir.path().join("recovery-pending").exists();
        assert_eq!(
            marked,
            !matches!(args[..], ["restore"] | ["restore", "rewind"]),
            "{args:?}: the marker is written by a valid restore step and by no malformed one: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[tokio::test]
async fn a_restore_step_without_fbx_data_dir_is_refused_and_marks_nothing() {
    for args in [
        vec!["restore", "check"],
        vec!["restore", "catch-up"],
        vec!["restore", "verify"],
        vec!["restore", "audit"],
        vec!["restore", "suspend-keys"],
        vec!["restore", "mark"],
    ] {
        let dir = tempfile::tempdir().expect("a directory");
        let master = write(dir.path(), "master.key", &"ab".repeat(32));
        let output = Command::new(env!("CARGO_BIN_EXE_fbx-exchange"))
            .args(&args)
            .env_clear()
            .env("FBX_JOURNAL_URL", "postgres://unused@127.0.0.1:1/unused")
            .env("FBX_KEYS_URL", "postgres://unused@127.0.0.1:1/unused")
            .env("FBX_BUCKET", "unused")
            .env("FBX_ENVIRONMENT", "certification")
            .env("FBX_MASTER_KEY_FILE", &master)
            .output()
            .await
            .expect("the binary runs");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {stderr}");
        assert!(stderr.contains("FBX_DATA_DIR"), "{args:?}: {stderr}");
        assert!(
            !dir.path().join("recovery-pending").exists(),
            "{args:?}: no marker beside the master key"
        );
    }
}

#[tokio::test]
async fn restore_mark_writes_the_marker_and_needs_no_database() {
    let dir = tempfile::tempdir().expect("a directory");
    let output = Command::new(env!("CARGO_BIN_EXE_fbx-exchange"))
        .args(["restore", "mark"])
        .env_clear()
        .env("FBX_DATA_DIR", dir.path())
        .output()
        .await
        .expect("the binary runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{stdout} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(dir.path().join("recovery-pending").exists(), "{stdout}");
    let said: serde_json::Value = serde_json::from_str(stdout.trim()).expect("one JSON line");
    assert_eq!(
        said["marked"],
        dir.path().join("recovery-pending").display().to_string(),
        "{stdout}"
    );
}

#[tokio::test]
async fn a_pilot_rules_journal_refuses_to_start_without_fbx_data_dir_and_a_certification_one_falls_back()
 {
    let (before, journal_admin, keys_url, mut x) = Box::pin(exchange_on_fixture_without(
        (MAINNET_LINES, 0, 28),
        true,
        &[
            ("FBX_BACKUP_POSITION", "verifier"),
            ("FBX_BACKUP_BUCKET", "backup"),
        ],
        &["FBX_DATA_DIR"],
    ))
    .await;
    assert!(
        !x.settings.iter().any(|(name, _)| name == "FBX_DATA_DIR"),
        "the start names no data directory"
    );
    let stderr = x.exit().await;
    assert!(
        stderr.contains("FBX_DATA_DIR") && stderr.contains("pilot-rules"),
        "{stderr}"
    );
    left_as_it_was(before, &journal_admin, &keys_url).await;
    let mut certification = exchange_with(SYNCED, &[]).await;
    assert!(
        !certification
            .settings
            .iter()
            .any(|(name, _)| name == "FBX_DATA_DIR"),
        "the certification start names no data directory"
    );
    certification.serving().await;
}

const VECTOR_OPERATORS: [&str; 2] = [
    "14fccbaaa7255c078b5b5e2f9a5ec60c07203b626d43ca0f45b981142b9b00d8",
    "490f5dbe7691ae36109623d12506fbbd4582b1603ac948d012cd15dbac16104d",
];

fn vector_operator(n: usize) -> ed25519_dalek::SigningKey {
    let bytes: Vec<u8> = (0..32)
        .map(|i| u8::from_str_radix(&VECTOR_OPERATORS[n][2 * i..2 * i + 2], 16).expect("hex"))
        .collect();
    ed25519_dalek::SigningKey::from_bytes(&bytes.try_into().expect("32 bytes"))
}

async fn one_key_pause(
    client: &reqwest::Client,
    port: u16,
    pin: &fbx_operator::Pin,
    rail: &str,
    nonce: u128,
) -> u16 {
    use ed25519_dalek::Signer;
    let fields = vec![("rail".to_owned(), rail.to_owned())];
    let mut request =
        fbx_operator::draft("rail_paused", &fields, pin, nonce).expect("the tool drafts a pause");
    let message = fbx_operator::message(&request).expect("the signed message");
    let key = vector_operator(1);
    fbx_operator::add_signature(
        &mut request,
        fbx_journal::OperatorKey::from_bytes(key.verifying_key().to_bytes()),
        key.sign(&message).to_bytes(),
    )
    .expect("a signature the tool takes");
    client
        .post(internal_url(port, "/operator/v1/pilot/rail_paused"))
        .header("content-type", "application/json")
        .body(request.body.to_string())
        .send()
        .await
        .expect("the operator listener answers")
        .status()
        .as_u16()
}

async fn recovering_or_open(x: &mut Exchange, wanted: (u16, &str)) {
    for _ in 0..300 {
        if let Some(addr) = x.announced("FBX_LISTEN")
            && let Some((status, code)) = markets_answer(addr).await
            && (status, code.as_str()) == wanted
        {
            return;
        }
        if let Some(report) = x.died().await {
            panic!("the binary exited before it answered {wanted:?}: {report}");
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "polls every 100 ms until the markets route answers; 300 polls are the failure bound"
        )]
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the markets route never answered {wanted:?}");
}

const RECOVERY_WITHDRAWALS: &str = "/internal/v1/withdrawals?rail=BTC/bitcoin";

async fn recovery_get(client: &reqwest::Client, port: u16, path: &str) -> (u16, Value) {
    let answer = client
        .get(internal_url(port, path))
        .send()
        .await
        .expect("the listener answers");
    let status = answer.status().as_u16();
    let body = serde_json::from_str(&answer.text().await.expect("an answer")).expect("JSON");
    (status, body)
}

async fn recovery_pin(client: &reqwest::Client, port: u16) -> fbx_operator::Pin {
    let identity = client
        .get(internal_url(port, "/operator/v1/identity"))
        .send()
        .await
        .expect("the operator listener answers identity");
    assert_eq!(identity.status().as_u16(), 200);
    fbx_operator::Pin::parse(&identity.text().await.expect("an answer"))
        .expect("the identity is a pin")
}

async fn assert_authorize_recovers(client: &reqwest::Client, custody: u16) {
    let authorize = client
        .post(internal_url(custody, "/internal/v1/authorize"))
        .header("content-type", "application/json")
        .body(
            json!({
                "holder": "00000000000000000000000000000001",
                "token": 1,
                "id": 27,
                "attempt": 1,
                "kind": "send",
                "destination": "bc1qjs22q3axflnc3p46jayf92vp7ejtr4mr0yyxme",
                "amount": "20000",
                "inputs_or_nonce": [{"txid": "276af67889ad6bca21a584cf9795bff67f58e383ab06bc2c06b1f58f6f068ad3", "vout": 0}],
            })
            .to_string(),
        )
        .send()
        .await
        .expect("the custody listener answers authorize");
    let status = authorize.status().as_u16();
    let body: serde_json::Value =
        serde_json::from_str(&authorize.text().await.expect("the authorize answer"))
            .expect("a JSON answer");
    assert_eq!(
        (status, body["code"].as_str(), body["outcome"].as_str()),
        (503, Some("recovering"), Some("not_applied")),
        "custody authorize is closed while a rail runs: {body}"
    );
}

async fn pause_running_rails(
    x: &mut Exchange,
    setup: &VerifierSetup,
    marker: &Path,
    rails: &[&str],
) {
    recovering_or_open(x, (503, "recovering")).await;
    let custody = x.listening("FBX_CUSTODY_LISTEN").await.port();
    assert_authorize_recovers(&setup.custody_client, custody).await;
    let (status, body) = recovery_get(&setup.custody_client, custody, RECOVERY_WITHDRAWALS).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (503, Some("recovering")),
        "custody withdrawals are closed while a rail runs: {body}"
    );
    let (status, body) = recovery_get(&setup.custody_client, custody, "/v1/live").await;
    assert_eq!(
        (status, body["state"].as_str()),
        (200, Some("recovering")),
        "the custody listener's live says the process answers: {body}"
    );
    let port = x.listening("FBX_OPERATOR_LISTEN").await.port();
    let pin = recovery_pin(&setup.operator_client, port).await;
    for (nonce, rail) in (0x5000_u128..).zip(rails.iter().copied()) {
        recovering_or_open(x, (503, "recovering")).await;
        assert!(
            marker.exists(),
            "{rail}: the marker stays while a rail is not paused"
        );
        assert_eq!(
            one_key_pause(&setup.operator_client, port, &pin, rail, nonce).await,
            200,
            "{rail}: one key pauses it"
        );
    }
    recovering_or_open(x, (200, "")).await;
    assert!(
        !marker.exists(),
        "the marker is removed when the exchange opens"
    );
    let (status, body) = recovery_get(&setup.custody_client, custody, RECOVERY_WITHDRAWALS).await;
    assert_eq!(status, 200, "custody is served after the pauses: {body}");
}

async fn assert_recovery_listeners(
    x: &mut Exchange,
    setup: &VerifierSetup,
    wanted: (u16, &str),
    why: &str,
) {
    let public = x.addr().await;
    let markets = markets_answer(public).await.expect("markets answers");
    let custody = x.listening("FBX_CUSTODY_LISTEN").await.port();
    let (status, body) = recovery_get(&setup.custody_client, custody, RECOVERY_WITHDRAWALS).await;
    let custody = (status, body["code"].as_str().unwrap_or_default());
    let operator = x.listening("FBX_OPERATOR_LISTEN").await.port();
    let head = setup
        .operator_client
        .head(internal_url(operator, "/operator/v1/identity"))
        .send()
        .await
        .expect("the operator listener answers HEAD");
    assert_eq!(
        (
            (markets.0, markets.1.as_str()),
            custody,
            head.status().as_u16()
        ),
        (wanted, wanted, wanted.0),
        "{why}"
    );
    if wanted.0 == 503 {
        let (status, body) = recovery_get(&setup.operator_client, operator, "/v1/status").await;
        assert_eq!((status, body["code"].as_str()), (503, Some("recovering")));
    }
}

#[tokio::test]
async fn a_restored_mainnet_journal_requires_fresh_operator_pauses() {
    let dir = tempfile::tempdir().expect("a directory");
    let data = dir.path().join("data");
    std::fs::create_dir(&data).expect("the data directory");
    fbx_api::recovery::mark(&data).expect("the marker");
    let setup = verifier_setup(dir.path());
    let data_dir = data.display().to_string();
    let mut settings: Vec<(&str, &str)> = setup
        .settings
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    settings.extend([
        ("FBX_DATA_DIR", data_dir.as_str()),
        ("FBX_BACKUP_POSITION", "verifier"),
        ("FBX_BACKUP_BUCKET", "backup"),
    ]);
    let (_, _, _, mut x) =
        Box::pin(exchange_on_fixture((MAINNET_LINES, 0, 28), true, &settings)).await;
    let marker = data.join("recovery-pending");
    let rails = ["BTC/bitcoin", "ETH/ethereum", "USDT/ethereum"];
    pause_running_rails(&mut x, &setup, &marker, &rails).await;
    x.killed().await;

    fbx_api::recovery::mark(&data).expect("mark a restore of the already-paused journal");
    x.start_again(SYNCED).await;
    let operator = &setup.operator_client;
    let operator_port = x.listening("FBX_OPERATOR_LISTEN").await.port();
    let pin = recovery_pin(operator, operator_port).await;
    let closed = (503, "recovering");
    assert_recovery_listeners(
        &mut x,
        &setup,
        closed,
        "the pauses from before recovery cannot open any listener",
    )
    .await;
    assert!(marker.exists());
    assert_eq!(
        one_key_pause(operator, operator_port, &pin, rails[0], 0x5100).await,
        200
    );
    x.killed().await;

    x.start_again(SYNCED).await;
    let operator_port = x.listening("FBX_OPERATOR_LISTEN").await.port();
    let pin = recovery_pin(operator, operator_port).await;
    for (nonce, rail) in (0x5200_u128..).zip(&rails[1..]) {
        assert_eq!(
            one_key_pause(operator, operator_port, &pin, rail, nonce).await,
            200,
            "{rail}: the operator re-pauses it"
        );
    }
    assert_recovery_listeners(
        &mut x,
        &setup,
        closed,
        "the earlier pause for the first rail cannot open this restart",
    )
    .await;
    std::fs::write(&marker, "corrupt").expect("damage the marker");
    assert_eq!(
        one_key_pause(operator, operator_port, &pin, rails[0], 0x5300).await,
        200
    );
    assert_recovery_listeners(
        &mut x,
        &setup,
        closed,
        "an invalid marker holds even after every rail has a fresh pause",
    )
    .await;
    std::fs::write(&marker, "").expect("restore the empty marker");
    assert_recovery_listeners(
        &mut x,
        &setup,
        (200, ""),
        "fresh signed pauses open every listener",
    )
    .await;
    assert!(
        !marker.exists(),
        "the marker is removed when the exchange opens"
    );
    x.killed().await;
    x.start_again(SYNCED).await;
    recovering_or_open(&mut x, (200, "")).await;
}

#[tokio::test]
async fn a_restored_journal_without_rails_serves_and_loses_the_marker() {
    let dir = tempfile::tempdir().expect("a directory");
    fbx_api::recovery::mark(dir.path()).expect("the marker");
    let data = dir.path().display().to_string();
    let mut x = exchange_with(SYNCED, &[("FBX_DATA_DIR", data.as_str())]).await;
    x.serving().await;
    assert!(
        !dir.path().join("recovery-pending").exists(),
        "a certification journal has no rail to pause: it serves and removes the marker"
    );
}

#[tokio::test]
async fn a_restored_mainnet_journal_without_an_operator_listener_refuses_to_start() {
    let dir = tempfile::tempdir().expect("a directory");
    fbx_api::recovery::mark(dir.path()).expect("the marker");
    let data = dir.path().display().to_string();
    let setup = verifier_setup(dir.path());
    let mut settings: Vec<(&str, &str)> = setup
        .settings
        .iter()
        .filter(|(k, _)| !k.starts_with("FBX_OPERATOR_"))
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    settings.extend([
        ("FBX_DATA_DIR", data.as_str()),
        ("FBX_BACKUP_POSITION", "verifier"),
        ("FBX_BACKUP_BUCKET", "backup"),
    ]);
    let (_, _, _, mut x) =
        Box::pin(exchange_on_fixture((MAINNET_LINES, 0, 28), true, &settings)).await;
    let stderr = x.exit().await;
    assert!(
        stderr.contains("FBX_OPERATOR_LISTEN") && stderr.contains("recovery marker"),
        "{stderr}"
    );
}

#[tokio::test]
async fn restore_refuses_a_malformed_command_before_it_connects() {
    for args in [
        vec!["restore"],
        vec!["restore", "rewind"],
        vec!["restore", "catch-up", "--generation", "5a0e7c21"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_fbx-exchange"))
            .args(&args)
            .env_clear()
            .env("FBX_JOURNAL_URL", "postgres://unused@127.0.0.1:1/unused")
            .env("FBX_BUCKET", "unused")
            .output()
            .await
            .expect("the binary runs");
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("restore check") && stderr.contains("restore catch-up"),
            "{args:?}: {stderr}"
        );
        assert!(
            !stderr.contains("no answer"),
            "{args:?} connected: {stderr}"
        );
    }
}

/// An installed journal database holding `records`, appended under a lease that is then
/// released: its admin URL, its writer role's URL and its drop guard.
async fn journal_holding(records: &[Record]) -> (String, String, Dropped) {
    let tag: u64 = rand::rng().random();
    let (journal_admin, journal_db) = database(tag, "journal").await;
    let mut admin = connect(&journal_admin).await;
    let role = format!("fbx_writer_{tag:016x}");
    let password = format!("pw{tag:016x}");
    install(&mut admin, &role, &password)
        .await
        .expect("install");
    let journal_url = with_role(&journal_admin, &role, &password);
    if !records.is_empty() {
        let mut db = JournalDb::connect(&journal_url, "fixture", fbx_budget::TICK * 20)
            .await
            .expect("the lease is free");
        db.append(records).await.expect("the fixture journal");
        db.release().await.expect("the fixture's lease released");
    }
    (journal_admin, journal_url, journal_db)
}

/// Every row a full replay must leave as it was, each as the database's JSON of it: the
/// journal, the writer's lease, the custody lease, the segments, the archive walk and the
/// definition attempt.
async fn replay_state(journal_admin: &str) -> Vec<(&'static str, Vec<String>)> {
    let journal = connect(journal_admin).await;
    let mut state = Vec::new();
    for (name, sql) in [
        (
            "journal",
            "SELECT row_to_json(j)::text FROM journal j ORDER BY seq",
        ),
        ("lease", "SELECT row_to_json(l)::text FROM lease l"),
        (
            "custody_lease",
            "SELECT row_to_json(c)::text FROM custody_lease c",
        ),
        (
            "segment",
            "SELECT row_to_json(s)::text FROM segment s ORDER BY first",
        ),
        (
            "archive_walk",
            "SELECT row_to_json(w)::text FROM archive_walk w",
        ),
        (
            "definition_attempt",
            "SELECT row_to_json(d)::text FROM definition_attempt d",
        ),
    ] {
        let rows: Vec<String> = journal
            .query(sql, &[])
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"))
            .iter()
            .map(|row| row.get(0))
            .collect();
        state.push((name, rows));
    }
    state
}

async fn bucket_keys(bucket: &str) -> Vec<String> {
    let listed = s3()
        .list_objects_v2()
        .bucket(bucket)
        .send()
        .await
        .expect("a listing");
    let mut keys: Vec<String> = listed
        .contents()
        .iter()
        .filter_map(|o| o.key().map(str::to_owned))
        .collect();
    keys.sort();
    keys
}

/// Runs `fbx-exchange restore replay` against `journal_url` with a bucket, its store settings
/// and a data directory set, none of which a full replay may touch.
async fn restore_replay(journal_url: &str, bucket: &str, data: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_fbx-exchange"))
        .args(["restore", "replay"])
        .env_clear()
        .env("FBX_JOURNAL_URL", journal_url)
        .env("FBX_BUCKET", bucket)
        .env("FBX_S3_PATH_STYLE", "1")
        .env("AWS_ENDPOINT_URL", env("FBX_TEST_S3_ENDPOINT"))
        .env("AWS_ACCESS_KEY_ID", env("FBX_TEST_S3_ACCESS_KEY"))
        .env("AWS_SECRET_ACCESS_KEY", env("FBX_TEST_S3_SECRET_KEY"))
        .env("AWS_REGION", "us-east-1")
        .env("FBX_ENVIRONMENT", "certification")
        .env("FBX_DATA_DIR", data)
        .output()
        .await
        .expect("the binary runs")
}

async fn replay_changes_nothing(records: &[Record]) -> (std::process::Output, bool) {
    let (journal_admin, journal_url, _journal_db) = journal_holding(records).await;
    let tag: u64 = rand::rng().random();
    let bucket = bucket(tag).await;
    let dir = tempfile::tempdir().expect("a directory");
    let before = (
        replay_state(&journal_admin).await,
        bucket_keys(&bucket).await,
    );
    let output = restore_replay(&journal_url, &bucket, dir.path()).await;
    let after = (
        replay_state(&journal_admin).await,
        bucket_keys(&bucket).await,
    );
    assert_eq!(
        before,
        after,
        "a full replay wrote to the journal or the bucket: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let untouched = std::fs::read_dir(dir.path())
        .expect("the data directory")
        .next()
        .is_none();
    (output, untouched)
}

#[tokio::test]
async fn restore_replay_replays_a_pilot_rules_journal_from_its_launch_and_writes_nothing() {
    let doc: Value = serde_json::from_str(MAINNET_LINES).expect("the fixture");
    let records: Vec<Record> = doc["journals"][0]["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .take(28)
        .map(|line| Record::parse_line(line["line"].as_str().expect("a line")).expect("a record"))
        .collect();
    let (output, untouched) = replay_changes_nothing(&records).await;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stdout} {stderr}");
    assert_eq!(
        stdout.trim(),
        "REPLAY ok records=28 generations=1",
        "{stderr}"
    );
    assert!(untouched, "a full replay wrote into the data directory");
}

#[tokio::test]
async fn restore_replay_refuses_a_journal_this_release_cannot_replay_and_writes_nothing() {
    let unknown = fbx_server::RULE_VERSION + 1;
    let time = fbx_journal::UtcMicros::new(1_796_000_000_000_000);
    let (mut chain, launch) = fbx_journal::Chain::launch(
        fbx_journal::Generation::new(u128::from_str_radix(GENERATION, 16).expect("hex")),
        time,
        unknown,
    )
    .expect("a launch");
    let listed = chain.append(time, None, Body::BookListed).expect("listed");
    let (output, untouched) = replay_changes_nothing(&[launch, listed]).await;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stdout} {stderr}");
    assert!(
        stderr.contains(&format!("rule version {unknown}")),
        "the refusal names what it cannot replay: {stderr}"
    );
    assert!(!stdout.contains("REPLAY ok"), "{stdout}");
    assert!(untouched, "a refused replay wrote into the data directory");
}

#[tokio::test]
async fn restore_replay_refuses_an_empty_journal_and_writes_nothing() {
    let (output, untouched) = replay_changes_nothing(&[]).await;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stdout} {stderr}");
    assert!(stderr.contains("empty journal"), "{stderr}");
    assert!(!stdout.contains("REPLAY ok"), "{stdout}");
    assert!(untouched, "a refused replay wrote into the data directory");
}

const RECOVERING_RAILS: [&str; 3] = ["BTC/bitcoin", "ETH/ethereum", "USDT/ethereum"];

/// The seal interval of a recovery test's runs after the fixture's first: a divisor of
/// [`fbx_budget::MAX_SEAL_INTERVAL`], so the seals owed when the gate opens are at most one
/// first-run interval of them whatever the fixture's age, and short enough that a scheduled seal
/// falls inside the wait after the gate opens.
const RECOVERY_SEAL_INTERVAL_MS: &str = "10000";

/// A killed exchange on the mainnet fixture whose first run journaled the seals the fixture's age
/// missed, at the longest interval, and put them in the bucket; later runs seal every
/// [`RECOVERY_SEAL_INTERVAL_MS`].
async fn recovery_fixture(data: &Path, setup: &VerifierSetup) -> (String, String, Exchange) {
    let settings: Vec<_> = setup
        .settings
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let data = data.display().to_string();
    let catch_up = fbx_budget::MAX_SEAL_INTERVAL.as_millis().to_string();
    let settings = [
        settings.as_slice(),
        &[
            ("FBX_DATA_DIR", data.as_str()),
            ("FBX_BACKUP_POSITION", "verifier"),
            ("FBX_BACKUP_BUCKET", "backup"),
            ("FBX_SEAL_INTERVAL_MS", catch_up.as_str()),
        ],
    ]
    .concat();
    let (_, journal, keys, mut x) =
        Box::pin(exchange_on_fixture((MAINNET_LINES, 0, 28), true, &settings)).await;
    x.serving_after_a_killed_writer().await;
    caught_up_and_acknowledged(&mut x, &connect(&journal).await).await;
    x.killed().await;
    for (name, value) in &mut x.settings {
        if name == "FBX_SEAL_INTERVAL_MS" {
            RECOVERY_SEAL_INTERVAL_MS.clone_into(value);
        }
    }
    (journal, keys, x)
}

async fn caught_up_and_acknowledged(x: &mut Exchange, journal: &Client) {
    let caught_up = format!(
        "SELECT EXISTS (SELECT 1 FROM journal WHERE kind = 'seal_skipped' \
         AND (line::jsonb #>> '{{body,scheduled}}')::timestamptz >= now() - make_interval(secs => {}))",
        2 * fbx_budget::MAX_SEAL_INTERVAL.as_secs()
    );
    if !recovery_write_seen(journal, &caught_up, Duration::from_secs(30)).await {
        let report = x.killed().await;
        panic!("the first run did not journal the seals the fixture missed: {report}");
    }
    let head = u64::try_from(journal_head(journal).await).expect("a sequence number");
    let addr = x.addr().await;
    let acknowledged = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let (status, v) = http(
                addr,
                "GET /v1/markets HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
            )
            .await;
            if status == 200
                && v["watermark"]["seq"]
                    .as_u64()
                    .is_some_and(|seq| seq >= head)
            {
                return;
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "polls the watermark until the bucket holds the first run's records"
            )]
            tokio::time::sleep(fbx_budget::TICK).await;
        }
    })
    .await;
    if acknowledged.is_err() {
        let report = x.killed().await;
        panic!("the bucket did not acknowledge the first run's head {head}: {report}");
    }
}

async fn journal_head(journal: &Client) -> i64 {
    journal
        .query_one("SELECT max(seq) FROM journal", &[])
        .await
        .expect("the journal head")
        .get(0)
}

async fn recovery_write_seen(db: &Client, sql: &str, bound: Duration) -> bool {
    tokio::time::timeout(bound, async {
        loop {
            if db
                .query_one(sql, &[])
                .await
                .expect("read the planted state")
                .get(0)
            {
                return;
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "polls the actual database until the existing expiry or startup bound"
            )]
            tokio::time::sleep(fbx_budget::TICK).await;
        }
    })
    .await
    .is_ok()
}

async fn waits_for_recovery_to_open(
    x: &mut Exchange,
    setup: &VerifierSetup,
    data: &Path,
    db: &Client,
    sql: &str,
    task: &str,
) {
    recovering_or_open(x, (503, "recovering")).await;
    assert!(
        !recovery_write_seen(db, sql, fbx_budget::FEEDBACK_EXPIRY_WAIT).await,
        "{task} wrote before the recovery gate opened"
    );
    let marker = data.join(fbx_api::recovery::MARKER);
    assert!(marker.exists());
    pause_running_rails(x, setup, &marker, &RECOVERING_RAILS).await;
    if !recovery_write_seen(db, sql, Duration::from_secs(30)).await {
        let report = x.killed().await;
        panic!("{task} did not write after the recovery gate opened: {report}");
    }
}

#[tokio::test]
async fn recovery_holds_feedback_expiry_until_the_gate_opens() {
    let dir = tempfile::tempdir().expect("the data directory");
    let setup = verifier_setup(dir.path());
    let (_, url, mut x) = Box::pin(recovery_fixture(dir.path(), &setup)).await;
    let keys = connect(&url).await;
    keys.batch_execute(AGED_FEEDBACK)
        .await
        .expect("plant old feedback");
    fbx_api::recovery::mark(dir.path()).expect("mark recovery");
    x.start_again(SYNCED).await;
    waits_for_recovery_to_open(
        &mut x,
        &setup,
        dir.path(),
        &keys,
        "SELECT NOT EXISTS (SELECT 1 FROM feedback WHERE message = 'an old message')",
        "feedback expiry",
    )
    .await;
    assert_eq!(feedback_messages(&x).await, ["a younger message"]);
}

#[tokio::test]
async fn recovery_holds_archive_walk_writes_until_the_gate_opens() {
    let dir = tempfile::tempdir().expect("the data directory");
    let setup = verifier_setup(dir.path());
    let (url, _, mut x) = Box::pin(recovery_fixture(dir.path(), &setup)).await;
    let journal = connect(&url).await;
    let through: i64 = journal
        .query_one("SELECT through FROM archive_walk WHERE id = 1", &[])
        .await
        .expect("the walk's mark")
        .get(0);
    fbx_api::recovery::mark(dir.path()).expect("mark recovery");
    x.start_again(SYNCED).await;
    waits_for_recovery_to_open(
        &mut x,
        &setup,
        dir.path(),
        &journal,
        &format!("SELECT through > {through} FROM archive_walk WHERE id = 1"),
        "archive walk",
    )
    .await;
}

#[tokio::test]
async fn recovery_holds_the_feedback_schema_upgrade_until_the_gate_opens() {
    let dir = tempfile::tempdir().expect("the data directory");
    let setup = verifier_setup(dir.path());
    let (_, url, mut x) = Box::pin(recovery_fixture(dir.path(), &setup)).await;
    let keys = connect(&url).await;
    keys.batch_execute(&format!(
        "DROP TABLE {}; DELETE FROM refinery_schema_history WHERE version >= 10",
        tables_made_since(10).join(", ")
    ))
    .await
    .expect("restore the key schema from before feedback retention");
    fbx_api::recovery::mark(dir.path()).expect("mark recovery");
    x.start_again(SYNCED).await;
    waits_for_recovery_to_open(
        &mut x,
        &setup,
        dir.path(),
        &keys,
        "SELECT to_regclass('public.feedback') IS NOT NULL",
        "feedback schema upgrade",
    )
    .await;
    let newest = newest_migration();
    assert!(
        recovery_write_seen(
            &keys,
            &format!("SELECT max(version) = {newest} FROM refinery_schema_history"),
            Duration::from_secs(30)
        )
        .await,
        "the key store upgrade stopped before migration {newest}: {}",
        x.died().await.unwrap_or_default()
    );
}

fn tables_made_since(version: u32) -> Vec<String> {
    let mut tables = Vec::new();
    for entry in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/migrations"))
        .expect("the migrations directory")
    {
        let path = entry.expect("an entry").path();
        let named = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        let Some(number) = named
            .strip_prefix('V')
            .and_then(|rest| rest.split("__").next())
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        if number < version {
            continue;
        }
        let sql = std::fs::read_to_string(&path).expect("a migration");
        tables.extend(sql.lines().filter_map(|line| {
            let rest = line.strip_prefix("CREATE TABLE public.")?;
            Some(rest.split([' ', '(']).next()?.to_owned())
        }));
    }
    tables
}

fn newest_migration() -> u32 {
    std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/migrations"))
        .expect("the migrations directory")
        .filter_map(|entry| {
            let name = entry.expect("an entry").file_name().into_string().ok()?;
            name.strip_prefix('V')?
                .split("__")
                .next()?
                .parse::<u32>()
                .ok()
        })
        .max()
        .expect("a migration")
}

async fn recovery_holds_key_job(kind: &str) {
    use fbx_api::keys::{Fence, MasterKey, Scope};
    let dir = tempfile::tempdir().expect("the data directory");
    let setup = verifier_setup(dir.path());
    let (_, url, mut x) = Box::pin(recovery_fixture(dir.path(), &setup)).await;
    let admin = connect(&url).await;
    let key_store = async || {
        let row = admin
            .query_one("SELECT generation, epoch FROM key_fence", &[])
            .await
            .expect("the exchange took the fence");
        let bytes: Vec<u8> = row.get(0);
        let generation = u128::from_be_bytes(bytes.try_into().expect("the generation"));
        Keys::with_fence(
            connect(&url).await,
            MasterKey::from_bytes([0xab; 32]),
            Fence {
                generation,
                epoch: row.get(1),
            },
        )
    };
    let account = fbx_core::AccountId::new(0xa001);
    let key = key_store()
        .await
        .create_production(account, [42; 16], Scope::Trade.into(), &[])
        .await
        .expect("plant the production creation");
    let active = "SELECT EXISTS (SELECT 1 FROM api_key WHERE state = 'active')";
    let sql = match kind {
        "creation" => active,
        "revoke" | "scopes" => {
            x.start_again(SYNCED).await;
            assert!(recovery_write_seen(&admin, active, Duration::from_secs(30)).await);
            x.killed().await;
            let keys = key_store().await;
            if kind == "revoke" {
                assert_eq!(
                    keys.begin_revoke(key.id, account)
                        .await
                        .expect("plant revocation"),
                    Some(true)
                );
            } else {
                assert!(
                    keys.begin_scopes(key.id, account, Scope::Read.into(), &[])
                        .await
                        .expect("plant scope change")
                );
            }
            "SELECT NOT EXISTS (SELECT 1 FROM api_key WHERE pending_kind IS NOT NULL)"
        }
        _ => panic!("unknown key job {kind}"),
    };
    fbx_api::recovery::mark(dir.path()).expect("mark recovery");
    x.start_again(SYNCED).await;
    waits_for_recovery_to_open(&mut x, &setup, dir.path(), &admin, sql, kind).await;
}

#[tokio::test]
async fn recovery_holds_pending_key_creation_until_the_gate_opens() {
    Box::pin(recovery_holds_key_job("creation")).await;
}

#[tokio::test]
async fn recovery_holds_pending_key_revocation_until_the_gate_opens() {
    Box::pin(recovery_holds_key_job("revoke")).await;
}

#[tokio::test]
async fn recovery_holds_pending_key_scope_change_until_the_gate_opens() {
    Box::pin(recovery_holds_key_job("scopes")).await;
}

#[tokio::test]
async fn recovery_holds_scheduled_seals_and_clock_samples_until_the_gate_opens() {
    let dir = tempfile::tempdir().expect("the data directory");
    let setup = verifier_setup(dir.path());
    let (url, _, mut x) = Box::pin(recovery_fixture(dir.path(), &setup)).await;
    let journal = connect(&url).await;
    let head = journal_head(&journal).await;
    fbx_api::recovery::mark(dir.path()).expect("mark recovery");
    x.start_again(SYNCED).await;
    waits_for_recovery_to_open(
        &mut x, &setup, dir.path(), &journal,
        &format!("SELECT EXISTS (SELECT 1 FROM journal WHERE seq > {head} AND kind IN ('clock_sample', 'seal', 'seal_skipped'))"),
        "scheduled clock and seal work",
    ).await;
    for sql in [
        format!(
            "SELECT EXISTS (SELECT 1 FROM journal WHERE seq > {head} AND kind = 'clock_sample')"
        ),
        format!(
            "SELECT EXISTS (SELECT 1 FROM journal WHERE seq > {head} AND kind IN ('seal', 'seal_skipped'))"
        ),
    ] {
        assert!(
            recovery_write_seen(&journal, &sql, Duration::from_secs(30)).await,
            "scheduled work did not resume: {sql}"
        );
    }
}

/// The binary's custody and operator listeners over mutual TLS, and its journal.
struct Tls<'a> {
    setup: &'a VerifierSetup,
    custody: u16,
    operator: u16,
    journal_url: String,
}

impl house_journey::Custody for Tls<'_> {
    async fn call(&self, method: &str, path: &str, body: Option<&Value>) -> (u16, Value) {
        let (client, port) = if path.starts_with("/operator/") {
            (&self.setup.operator_client, self.operator)
        } else {
            (&self.setup.custody_client, self.custody)
        };
        let url = internal_url(port, path);
        let request = match (method, body) {
            ("POST", Some(body)) => client
                .post(url)
                .header("content-type", "application/json")
                .body(body.to_string()),
            ("POST", None) => client.post(url),
            _ => client.get(url),
        };
        let answer = request.send().await.expect("the listener answers");
        let status = answer.status().as_u16();
        let text = answer.text().await.expect("an answer");
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn line_at(&self, seq: u64) -> Value {
        let row = connect(&self.journal_url)
            .await
            .query_one(
                "SELECT line FROM journal WHERE seq = $1",
                &[&i64::try_from(seq).expect("a seq")],
            )
            .await
            .expect("the record");
        serde_json::from_str(row.get(0)).expect("json")
    }

    async fn head(&self) -> u64 {
        let head: i64 = connect(&self.journal_url)
            .await
            .query_one(house_journey::HEAD_SQL, &[])
            .await
            .expect("the head")
            .get(0);
        u64::try_from(head).expect("a head")
    }
}

async fn tls<'a>(x: &mut Exchange, setup: &'a VerifierSetup) -> Tls<'a> {
    Tls {
        setup,
        custody: x.listening("FBX_CUSTODY_LISTEN").await.port(),
        operator: x.listening("FBX_OPERATOR_LISTEN").await.port(),
        journal_url: x.journal_url.clone(),
    }
}

async fn tls_lease(t: &Tls<'_>, holder: &str) -> (u16, Value) {
    use house_journey::Custody;
    t.call(
        "POST",
        "/internal/v1/lease",
        Some(&json!({"holder": holder})),
    )
    .await
}

/// Takes the custody lease as the journeys' holder at a token above 1, the vectors' fence, by a
/// takeover from another holder once its lease length has passed.
async fn tls_lease_at_fence_2(t: &Tls<'_>) -> i64 {
    let (status, first) = tls_lease(t, "00000000000000000000000000000009").await;
    assert_eq!(status, 200, "{first}");
    for _ in 0..80 {
        let (status, lease) = tls_lease(t, house_journey::HOLDER).await;
        if status == 200 {
            let token = lease["token"].as_i64().expect("a token");
            assert!(token >= 2, "{lease}");
            return token;
        }
        assert_eq!(lease["code"], json!("held"), "{lease}");
        #[expect(
            clippy::disallowed_methods,
            reason = "polls every 500 ms until the other holder's 30 s custody lease ends; 80 polls are the failure bound"
        )]
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    panic!("the other holder's lease never ended");
}

fn setup_settings(setup: &VerifierSetup) -> Vec<(&str, &str)> {
    setup
        .settings
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect()
}

fn fenced(mut body: Value, token: i64) -> Value {
    body["holder"] = json!(house_journey::HOLDER);
    body["token"] = json!(token);
    body
}

/// Sends `body` to `path` after renewing the journeys' custody lease, which lasts 30 s on the
/// binary.
async fn tls_post(t: &Tls<'_>, path: &str, body: &Value) -> (u16, Value) {
    use house_journey::Custody;
    let (status, lease) = tls_lease(t, house_journey::HOLDER).await;
    assert_eq!(status, 200, "the holder renews its lease: {lease}");
    t.call("POST", path, Some(body)).await
}

async fn tls_taken(t: &Tls<'_>, path: &str, body: &Value) -> Value {
    let (status, answer) = tls_post(t, path, body).await;
    assert_eq!(
        (status, answer["first"].as_bool()),
        (200, Some(true)),
        "{path}: {answer}"
    );
    answer
}

async fn tls_refused(t: &Tls<'_>, path: &str, body: &Value, code: &str) {
    use house_journey::Custody;
    let head = t.head().await;
    let (status, answer) = tls_post(t, path, body).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (409, Some(code)),
        "{path}: {answer}"
    );
    assert_eq!(t.head().await, head, "{path}: nothing is written");
}

const S6_PATHS: [&str; 3] = [
    "/internal/v1/sweep",
    "/internal/v1/top_up",
    "/internal/v1/execution_failed",
];

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "two journeys over the real listeners: records 19 to 31, then 82 to 92 and a second payment"
)]
async fn the_custody_listener_routes_sweeps_top_ups_and_failed_executions() {
    use house_journey::{self as hj, Ids, REHEARSAL};
    let dir = tempfile::tempdir().expect("a directory");
    let setup = verifier_setup(dir.path());
    let settings = setup_settings(&setup);
    let (_, _, _, mut x) = Box::pin(exchange_on_records(
        &hj::records(REHEARSAL, 18),
        true,
        &settings,
    ))
    .await;
    let t = tls(&mut x, &setup).await;
    let (status, lease) = tls_lease(&t, hj::HOLDER).await;
    assert_eq!(status, 200, "{lease}");
    let token = lease["token"].as_i64().expect("a token");
    let mut ids = Ids::default();
    hj::drive(&t, REHEARSAL, 19, 31, &mut ids, token).await;
    let (path, sweep) = hj::call_at(REHEARSAL, 19, &ids, token);
    hj::collides(&t, path, &sweep, "amount", json!("1")).await;
    hj::collides(&t, path, &sweep, "source", json!(hj::SEAT_B)).await;
    let (path, top_up) = hj::call_at(REHEARSAL, 20, &ids, token);
    hj::collides(&t, path, &top_up, "destination", json!(hj::SEAT_B)).await;
    hj::collides(&t, path, &top_up, "amount", json!("1")).await;
    hj::collides(&t, path, &top_up, "client_id", sweep["client_id"].clone()).await;
    let (_, completion) = hj::call_at(REHEARSAL, 25, &ids, token);
    let failed_execution = json!({
        "holder": hj::HOLDER, "token": token, "id": ids.of(20), "attempt": 1,
        "txid": completion["txid"], "block": completion["block"], "gas": completion["gas"],
    });
    for (path, body) in S6_PATHS.iter().zip([&sweep, &top_up, &failed_execution]) {
        tls_refused(&t, path, &with_token(body, token + 5), "lease").await;
        let on_operator = status_on(
            &setup.operator_client,
            "POST",
            &internal_url(t.operator, path),
        )
        .await;
        assert_eq!(on_operator, Ok(404), "{path} on the operator listener");
        let public = format!("http://{}{path}", x.addr().await);
        assert_eq!(
            status_on(&setup.custody_client, "POST", &public).await,
            Ok(404),
            "{path} on the public listener"
        );
    }
    let mut seat = hj::line(REHEARSAL, 13)["body"].clone();
    seat["account"] = hj::line(REHEARSAL, 13)["account"].clone();
    let seat = fenced(seat, token);
    let (status, answer) = tls_post(&t, "/internal/v1/address", &seat).await;
    assert_eq!(
        (
            status,
            answer["first"].as_bool(),
            answer["position"]["seq"].as_u64()
        ),
        (200, Some(false), Some(13)),
        "a seat address's signed body answers its record: {answer}"
    );
    let mut renonced = seat.clone();
    renonced["nonce"] = json!("ab".repeat(16));
    tls_refused(&t, "/internal/v1/address", &renonced, "refused").await;
    let mut on_eth = seat;
    on_eth["rail"] = json!("ETH/ethereum-sepolia");
    let (status, answer) = tls_post(&t, "/internal/v1/address", &on_eth).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (400, Some("malformed")),
        "the ETH rail takes no deposit address by the record's grammar: {answer}"
    );
    x.killed().await;

    let (_, _, _, mut x) = Box::pin(exchange_on_records(
        &hj::records(REHEARSAL, 81),
        true,
        &settings,
    ))
    .await;
    let t = tls(&mut x, &setup).await;
    let token = tls_lease_at_fence_2(&t).await;
    let mut ids = Ids::default();
    hj::drive(&t, REHEARSAL, 82, 92, &mut ids, token).await;
    let (tx, txid) = hj::signed_tx(
        hj::SEAT_B_KEY,
        2,
        hj::TOKEN,
        0,
        &hj::transfer_data(hj::HOUSE, 5_000_000),
        hj::SWEEP_GAS,
    );
    for (path, body) in [
        (
            "/internal/v1/authorize",
            json!({"id": 68, "attempt": 2, "kind": "send", "destination": hj::HOUSE, "amount": "5000000", "inputs_or_nonce": 2}),
        ),
        (
            "/internal/v1/prepared",
            json!({"id": 68, "attempt": 2, "kind": "send", "tx": tx, "txid": txid, "network_fee": (hj::SWEEP_GAS * hj::MAX_FEE).to_string(), "change": null, "expiry": null}),
        ),
        (
            "/internal/v1/broadcast",
            json!({"id": 68, "attempt": 2, "result": "broadcast", "reason": null}),
        ),
        (
            "/internal/v1/sent",
            json!({"id": 68, "attempt": 2, "txid": txid}),
        ),
        (
            "/internal/v1/rail_pause",
            json!({"rail": "USDT/ethereum-sepolia", "cause": "uncertain_send"}),
        ),
    ] {
        tls_taken(&t, path, &fenced(body, token)).await;
    }
    let receipt = json!({"hash": "21".repeat(32), "height": 26_404_320});
    let used_gas = json!({"effective_price": "30000000000", "used": "50000"});
    tls_refused(
        &t,
        "/internal/v1/execution_failed",
        &fenced(
            json!({"id": 68, "attempt": 2, "txid": txid, "block": receipt, "gas": used_gas}),
            token,
        ),
        "refused",
    )
    .await;
    tls_taken(
        &t,
        "/internal/v1/completed",
        &fenced(json!({"id": 68, "attempt": 2, "txid": txid, "block": receipt, "network_fee": "1500000000000000", "gas": used_gas}), token),
    )
    .await;
    tls_taken(
        &t,
        "/internal/v1/reopened",
        &fenced(json!({"id": 68, "attempt": 1, "occurrence": 2}), token),
    )
    .await;
    let first = hj::line(REHEARSAL, 85)["body"]["txid"].clone();
    tls_taken(
        &t,
        "/internal/v1/paid_twice",
        &fenced(json!({"id": 68, "attempt": 1, "txid": first, "block": {"hash": "22".repeat(32), "height": 26_404_321}, "amount": "5000000", "network_fee": "1380000000000000", "gas": {"effective_price": "30000000000", "used": "46000"}}), token),
    )
    .await;
}

fn with_token(body: &Value, token: i64) -> Value {
    let mut body = body.clone();
    body["token"] = json!(token);
    body
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "every spelling of the resolution route on the custody listener, then the operators' resolution"
)]
async fn a_custody_credential_cannot_resolve_its_own_uncertain_attempt() {
    use house_journey::{self as hj, REHEARSAL};
    let dir = tempfile::tempdir().expect("a directory");
    let setup = verifier_setup(dir.path());
    let settings = setup_settings(&setup);
    let (_, _, _, mut x) = Box::pin(exchange_on_records(
        &hj::records(REHEARSAL, 63),
        true,
        &settings,
    ))
    .await;
    let t = tls(&mut x, &setup).await;
    let (status, lease) = tls_lease(&t, hj::HOLDER).await;
    assert_eq!(status, 200, "{lease}");
    let token = lease["token"].as_i64().expect("a token");
    tls_taken(
        &t,
        "/internal/v1/rail_pause",
        &fenced(
            json!({"rail": "USDT/ethereum-sepolia", "cause": "uncertain_send"}),
            token,
        ),
    )
    .await;
    let route = "/operator/v1/pilot/attempt_resolved";
    let resolved = hj::line(REHEARSAL, 65)["body"].clone();
    let by_custody = setup
        .custody_client
        .post(internal_url(t.operator, route))
        .header("content-type", "application/json")
        .body(resolved.to_string())
        .send()
        .await;
    assert!(
        by_custody.is_err(),
        "the operator listener refuses the custody certificate: {by_custody:?}"
    );
    assert_eq!(
        status_on(
            &setup.custody_client,
            "POST",
            &internal_url(t.custody, route)
        )
        .await,
        Ok(404),
        "the custody listener routes no resolution"
    );
    let resolving = |path: &str| path.contains("resol");
    let custody_paths = fbx_api::internal::custody_calls();
    assert!(
        !custody_paths.iter().any(|(_, path)| resolving(path)),
        "the custody router builds no resolution route: {custody_paths:?}"
    );
    for (_, path) in fbx_api::internal::operator_calls()
        .into_iter()
        .filter(|(_, path)| resolving(path))
    {
        let last = path.rsplit('/').next().expect("a segment");
        for spelling in [
            path.to_owned(),
            format!("/internal/v1/{last}"),
            format!("/internal/v1/pilot/{last}"),
        ] {
            assert_eq!(
                status_on(
                    &setup.custody_client,
                    "POST",
                    &internal_url(t.custody, &spelling)
                )
                .await,
                Ok(404),
                "{spelling} is not served on the custody listener"
            );
        }
    }
    let sent = hj::line(REHEARSAL, 61)["body"].clone();
    tls_refused(
        &t,
        "/internal/v1/execution_failed",
        &fenced(json!({"id": 59, "attempt": 1, "txid": sent["txid"], "block": resolved["block"], "gas": resolved["gas"]}), token),
        "refused",
    )
    .await;
    let pin = recovery_pin(&setup.operator_client, t.operator).await;
    let gas_used = resolved["gas"]["used"].as_str().expect("used").to_owned();
    let price = resolved["gas"]["effective_price"]
        .as_str()
        .expect("price")
        .to_owned();
    let hash = resolved["block"]["hash"].as_str().expect("hash").to_owned();
    let fee = resolved["network_fee"].as_str().expect("fee").to_owned();
    let signed = hj::operator_body(
        &pin,
        "attempt_resolved",
        &[
            ("id", "59"),
            ("attempt", "1"),
            ("occurrence", "1"),
            ("outcome", "paid"),
            ("block.hash", &hash),
            ("block.height", "26404200"),
            ("gas.used", &gas_used),
            ("gas.effective_price", &price),
            ("network_fee", &fee),
            ("evidence", "receipt status 1 on both providers"),
        ],
        0x5301,
        &hj::operators(),
    );
    let (status, answer) = tls_post(&t, route, &signed).await;
    assert_eq!(status, 200, "both operators resolve the attempt: {answer}");
}
