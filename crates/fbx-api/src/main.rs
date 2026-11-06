//! The `fbx-exchange` server: the writer driven on chrony's clock, with Coinbase's ticker as the
//! reference and the signed API in front (spec 1 part 2, "The server loop").
//!
//! Its settings come from the environment, and it stops with a message if one it needs is
//! missing or wrong:
//!
//! - `FBX_JOURNAL_URL`: the journal database, as the writer role.
//! - `FBX_KEYS_URL`: the API key database, as a role that may create its tables.
//! - `FBX_MASTER_KEY_FILE`: a file holding the 32-byte key-wrapping key as 64 hex digits.
//! - `FBX_BUCKET`: the write-once bucket; the AWS SDK's own settings say where it is.
//! - `FBX_GENERATION`: the generation to launch a new journal as, 32 hex digits.
//! - `FBX_LISTEN`: the address to serve on. It must be a loopback address: the API is plain
//!   HTTP and a front on the same machine terminates TLS (spec 1 part 2, Transport).
//! - `FBX_SEAL_INTERVAL_MS`: the seal interval (spec 1 rule 1).
//! - Optional: `FBX_HOLDER` (lease holder name), `FBX_LEASE_MS` (default 15000),
//!   `FBX_RATE` (requests a second per account, default 20), `FBX_PEER_RATE` (signed requests
//!   a second per client address before the key lookup, default 100), `FBX_FEED_URL` (default
//!   Coinbase's ticker), `FBX_FEED_CA` (a PEM file to trust instead of the system's
//!   authorities), `FBX_CHRONYC` (default `chronyc`) and `FBX_S3_PATH_STYLE` (`1` for
//!   path-style bucket addresses, `0` otherwise).
//!
//! chrony is read every 200 ms, each read bounded by 300 ms. A reading older than 450 ms, which
//! is less than the shortest seal interval, is a clock fault. A new journal is launched only
//! once the clock is trusted. When the writer stops after a failure, the process exits with an
//! error so that its supervisor starts it again.

use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use aws_sdk_s3::config::BehaviorVersion;
use fbx_api::http::{App, AppConfig};
use fbx_api::keys::{Keys, MasterKey};
use fbx_api::{
    COINBASE_TICKER, Clock, Coinbase, FixedFeed, ServiceConfig, SystemClock, parse_tracking,
};
use fbx_io::{JournalDb, SegmentStore};
use fbx_journal::Generation;
use fbx_server::Writer;
use tokio_postgres::NoTls;

const READING_MAX_AGE: Duration = Duration::from_millis(450);
const CHRONY_EVERY: Duration = Duration::from_millis(200);
const CHRONY_TIMEOUT: Duration = Duration::from_millis(300);
const FEED_EVERY: Duration = Duration::from_secs(1);
const LAUNCH_WAIT_LOG: Duration = Duration::from_secs(10);

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("fbx-exchange: {e}");
            ExitCode::FAILURE
        }
    }
}

struct Settings {
    journal_url: String,
    keys_url: String,
    master: MasterKey,
    bucket: String,
    generation: Generation,
    listen: SocketAddr,
    seal_interval: Duration,
    holder: String,
    lease: Duration,
    rate: u32,
    peer_rate: u32,
    feed_url: String,
    feed_ca: Option<Vec<u8>>,
    chronyc: String,
    path_style: bool,
}

fn required(name: &str) -> Result<String, String> {
    std::env::var(name).map_err(|_e| format!("{name} must be set"))
}

fn optional(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_e| default.to_owned())
}

fn number<T: std::str::FromStr>(name: &str, value: &str) -> Result<T, String> {
    value
        .parse()
        .map_err(|_e| format!("{name} is not a number: {value:?}"))
}

fn positive(name: &str, value: &str) -> Result<u64, String> {
    let n: u64 = number(name, value)?;
    if n == 0 {
        return Err(format!("{name} must be above 0"));
    }
    Ok(n)
}

fn flag(name: &str) -> Result<bool, String> {
    match optional(name, "0").as_str() {
        "0" => Ok(false),
        "1" => Ok(true),
        other => Err(format!("{name} must be 0 or 1, not {other:?}")),
    }
}

fn hex_bytes<const N: usize>(name: &str, s: &str) -> Result<[u8; N], String> {
    let s = s.trim();
    let bad = || format!("{name} is not {} hex digits", N.saturating_mul(2));
    if s.len() != N.saturating_mul(2) || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(bad());
    }
    let mut out = [0; N];
    for (i, byte) in out.iter_mut().enumerate() {
        let at = i.saturating_mul(2);
        let pair = s.get(at..at.saturating_add(2)).ok_or_else(bad)?;
        *byte = u8::from_str_radix(pair, 16).map_err(|_e| bad())?;
    }
    Ok(out)
}

impl Settings {
    fn from_env() -> Result<Self, String> {
        let journal_url = required("FBX_JOURNAL_URL")?;
        let keys_url = required("FBX_KEYS_URL")?;
        let master_file = required("FBX_MASTER_KEY_FILE")?;
        let master_hex = std::fs::read_to_string(&master_file)
            .map_err(|e| format!("FBX_MASTER_KEY_FILE {master_file}: {e}"))?;
        let master = MasterKey::from_bytes(hex_bytes("the master key", &master_hex)?);
        let generation =
            u128::from_be_bytes(hex_bytes("FBX_GENERATION", &required("FBX_GENERATION")?)?);
        let listen = required("FBX_LISTEN")?;
        let interval = required("FBX_SEAL_INTERVAL_MS")?;
        let feed_ca = match std::env::var("FBX_FEED_CA") {
            Ok(path) => Some(std::fs::read(&path).map_err(|e| format!("FBX_FEED_CA {path}: {e}"))?),
            Err(_) => None,
        };
        Ok(Self {
            journal_url,
            keys_url,
            master,
            bucket: required("FBX_BUCKET")?,
            generation: Generation::new(generation),
            listen: listen
                .parse()
                .map_err(|_e| format!("FBX_LISTEN is not an address: {listen:?}"))?,
            seal_interval: Duration::from_millis(number("FBX_SEAL_INTERVAL_MS", &interval)?),
            holder: optional("FBX_HOLDER", "fbx-exchange"),
            lease: Duration::from_millis(positive(
                "FBX_LEASE_MS",
                &optional("FBX_LEASE_MS", "15000"),
            )?),
            rate: u32::try_from(positive("FBX_RATE", &optional("FBX_RATE", "20"))?)
                .map_err(|_e| "FBX_RATE is too large".to_owned())?,
            peer_rate: u32::try_from(positive(
                "FBX_PEER_RATE",
                &optional("FBX_PEER_RATE", "100"),
            )?)
            .map_err(|_e| "FBX_PEER_RATE is too large".to_owned())?,
            feed_url: optional("FBX_FEED_URL", COINBASE_TICKER),
            feed_ca,
            chronyc: optional("FBX_CHRONYC", "chronyc"),
            path_style: flag("FBX_S3_PATH_STYLE")?,
        })
    }
}

async fn read_chrony(chronyc: &str) -> Result<fbx_api::ClockHealth, String> {
    let run = tokio::process::Command::new(chronyc)
        .args(["-n", "-c", "tracking"])
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(CHRONY_TIMEOUT, run)
        .await
        .map_err(|_e| "chronyc took over 300 ms".to_owned())?
        .map_err(|e| format!("chronyc did not run: {e}"))?;
    if !out.status.success() {
        return Err(format!("chronyc exited with {}", out.status));
    }
    let line = std::str::from_utf8(&out.stdout).map_err(|e| format!("chronyc output: {e}"))?;
    parse_tracking(line).map_err(|e| e.to_string())
}

async fn follow_chrony(chronyc: String, clock: Arc<SystemClock>) {
    let mut every = tokio::time::interval(CHRONY_EVERY);
    every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut failing = false;
    loop {
        every.tick().await;
        match read_chrony(&chronyc).await {
            Ok(health) => {
                if failing {
                    eprintln!("fbx-exchange: chrony_read_ok");
                    failing = false;
                }
                clock.set_health(health);
            }
            Err(e) => {
                if !failing {
                    eprintln!("fbx-exchange: chrony_read_failed: {e}");
                    failing = true;
                }
            }
        }
    }
}

async fn follow_feed(coinbase: Coinbase, feed: Arc<FixedFeed>) {
    let mut every = tokio::time::interval(FEED_EVERY);
    every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut failing = false;
    loop {
        every.tick().await;
        match coinbase.fetch().await {
            Ok(quote) => {
                if failing {
                    eprintln!("fbx-exchange: feed_read_ok");
                    failing = false;
                }
                feed.set(Some(quote));
            }
            Err(e) => {
                if !failing {
                    eprintln!("fbx-exchange: feed_read_failed: {e}");
                    failing = true;
                }
            }
        }
    }
}

async fn wait_for_trusted_clock(clock: &SystemClock) {
    let mut since = tokio::time::Instant::now();
    while clock.health().is_fault() {
        if since.elapsed() >= LAUNCH_WAIT_LOG {
            eprintln!("fbx-exchange: launch_waits_for_trusted_clock");
            since = tokio::time::Instant::now();
        }
        tokio::time::sleep(CHRONY_EVERY).await;
    }
}

async fn connect(url: &str, what: &str) -> Result<tokio_postgres::Client, String> {
    let (client, connection) = tokio_postgres::connect(url, NoTls)
        .await
        .map_err(|e| format!("{what}: {e}"))?;
    tokio::spawn(connection);
    Ok(client)
}

async fn run() -> Result<(), String> {
    let s = Settings::from_env()?;
    if !s.listen.ip().is_loopback() {
        return Err(format!(
            "FBX_LISTEN {} is not a loopback address: the API is plain HTTP, served only to a \
             front on the same machine",
            s.listen
        ));
    }
    let service = ServiceConfig {
        seal_interval: s.seal_interval,
    };
    service
        .check()
        .map_err(|e| format!("FBX_SEAL_INTERVAL_MS: {e}"))?;
    let coinbase = match &s.feed_ca {
        Some(pem) => Coinbase::with_roots(&s.feed_url, pem),
        None => Coinbase::new(&s.feed_url),
    }
    .map_err(|e| format!("FBX_FEED_URL: {e}"))?;
    let clock = Arc::new(SystemClock::fed(READING_MAX_AGE));
    tokio::spawn(follow_chrony(s.chronyc.clone(), Arc::clone(&clock)));
    let feed = Arc::new(FixedFeed::new(None));
    tokio::spawn(follow_feed(coinbase, Arc::clone(&feed)));
    let db = JournalDb::connect(&s.journal_url, &s.holder, s.lease)
        .await
        .map_err(|e| format!("the journal: {e}"))?;
    let sdk = aws_config::defaults(BehaviorVersion::latest()).load().await;
    let s3 = aws_sdk_s3::Client::from_conf(
        aws_sdk_s3::config::Builder::from(&sdk)
            .force_path_style(s.path_style)
            .build(),
    );
    let store = SegmentStore::new(s3, &s.bucket);
    if db
        .tail()
        .await
        .map_err(|e| format!("the journal: {e}"))?
        .is_none()
    {
        wait_for_trusted_clock(&clock).await;
    }
    let writer = Writer::start(db, store, s.generation, clock.now())
        .await
        .map_err(|e| format!("the writer: {e}"))?;
    let mut keys_db = connect(&s.keys_url, "the key database").await?;
    Keys::install(&mut keys_db)
        .await
        .map_err(|e| format!("the key database: {e}"))?;
    let app = App::start(
        writer,
        clock,
        feed,
        service,
        Keys::new(keys_db, s.master),
        connect(&s.journal_url, "the journal").await?,
        AppConfig {
            requests_per_second: s.rate,
            peer_requests_per_second: s.peer_rate,
        },
    );
    let listener = tokio::net::TcpListener::bind(s.listen)
        .await
        .map_err(|e| format!("FBX_LISTEN {}: {e}", s.listen))?;
    let serving = axum::serve(
        listener,
        app.router()
            .into_make_service_with_connect_info::<SocketAddr>(),
    );
    tokio::select! {
        served = serving => served.map_err(|e| format!("serving: {e}")),
        () = app.stopped() => Err("the writer stopped".to_owned()),
    }
}
