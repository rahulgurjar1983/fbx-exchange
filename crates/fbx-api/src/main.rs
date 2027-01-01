//! The `fbx-exchange` server: the writer driven on chrony's clock, with Coinbase's level-1 book as the
//! reference and the signed API in front (spec 1 part 2, "The server loop").
//!
//! Its settings come from the environment, and it stops with a message if one it needs is
//! missing or wrong:
//!
//! - `FBX_JOURNAL_URL`: the journal database, as the writer role.
//! - `FBX_KEYS_URL`: the API key database, as a role that may create its tables.
//! - `FBX_MASTER_KEY_FILE`: a file holding the 32-byte key-wrapping key as 64 hex digits.
//! - `FBX_BUCKET`: the write-once bucket; the AWS SDK's own settings say where it is.
//! - `FBX_BACKUP_POSITION`: `verifier` (the default) or `primary`, where the verified run's
//!   position comes from (spec 1o section 1). `verifier` needs `FBX_BACKUP_BUCKET`; `primary`
//!   reads the archive's acknowledged checkpoint and needs no bucket. Certification, CI and
//!   local runs name `primary`; production names `verifier`, and a mainnet journal refuses
//!   `primary` at start.
//! - `FBX_BACKUP_BUCKET`: the bucket a verifier's checkpoint must name, required with
//!   `FBX_BACKUP_POSITION=verifier`.
//! - `FBX_ENVIRONMENT`: `local` (a developer's or a PR's stack), `certification` or
//!   `production`. Only production lacks the faucet (spec 1 rule 16).
//! - `FBX_RETENTION_DAYS`: the records retention in days, the one `install` gives the bucket.
//!   In production it must be 2557 and each segment and snapshot is locked for
//!   `RECORD_RETENTION` (2555 days); any other value stops the start before anything connects.
//!   Elsewhere each one is locked for these days after the later of its last record and the put
//!   (spec 1n, "Retention per phase").
//! - `FBX_ARCHIVE_EXPIRY_DAYS`, the days after which the bucket's lifecycle expires an object
//!   (certification: `test_expiry_days` in `deploy/aws/terraform/pilot/stack.tf`; the local stacks
//!   pass 2). A segment missing past them, counted to the next 00:00 UTC, is expired, not a
//!   breach (plan 1j section 4.2). Every phase but production needs it, and production refuses
//!   it, both before anything connects; in production every missing segment is a breach.
//! - Optional: `FBX_LAUNCH_BESIDE`, comma-separated generations (32 hex digits each) a journal
//!   that has archived nothing may find in its bucket: earlier journals an operator chose to
//!   launch beside, after a certification wipe. Without it such a journal refuses a bucket that
//!   holds any segment, so empty volumes never launch a second journal into a used bucket (plan
//!   1zp); a journal whose database is behind the bucket refuses too, naming
//!   `fbx-exchange restore catch-up`. Production refuses the setting.
//! - `FBX_LISTEN`: the address to serve on. It must be a loopback address: the API is plain
//!   HTTP and a front on the same machine terminates TLS (spec 1 part 2, Transport). Serve
//!   mode prints one `listening <SETTING> <address>` line per listener once every bind has
//!   succeeded; port 0 picks a free port and is refused in production.
//! - `FBX_SEAL_INTERVAL_MS`: the seal interval (spec 1 rule 1).
//! - Optional: `FBX_HOLDER` (lease holder name), `FBX_LEASE_MS` (default 15000, from 15000 to 3600000),
//!   `FBX_KEY_MANAGEMENT_BURST` (default 5), `FBX_KEY_MANAGEMENT_PER_MINUTE` (default 5),
//!   `FBX_WITHDRAWAL_BURST` (default 5), `FBX_WITHDRAWAL_PER_MINUTE` (default 5),
//!   `FBX_RATE` (requests a second per account, default 20), `FBX_PEER_RATE` (signed requests
//!   a second per client address before the key lookup, default 100), `FBX_FEED_URL` (default
//!   Coinbase's level-1 book), `FBX_FEED_CA` (a PEM file to trust instead of the system's
//!   authorities), `FBX_CHRONYC` (default `chronyc`) and `FBX_S3_PATH_STYLE` (`1` for
//!   path-style bucket addresses, `0` otherwise).
//! - Optional: `FBX_REGISTRATION_INVITES`, the path to the registration invite file; requires Kratos.
//! - Optional: `FBX_OPEN_REGISTRATION`, `true` or `false` (default `false`); requires Kratos.
//!   `true` lets any address register, under the per-network, per-address and daily limits of
//!   `fbx_api::sign_up`, and then the invite file is not read. `false` keeps the invite file as
//!   it is.
//! - Optional: `FBX_ACCOUNT_OPEN_MAX`, a whole number from 1 to 200: the most open orders the
//!   live writer lets one account hold, when it is below the limit in force (plan 1zu section
//!   10). A new order past it is refused `too_many_open` and nothing is written; replay never
//!   applies it, so changing or removing it never changes what the journal replays to. Unset,
//!   the limit in force alone applies.
//! - Optional: `FBX_BOOK_OPEN_MAX`, a whole number from 1 to 10,000 (`fbx_budget::BOOK_OPEN_MAX`):
//!   the most open orders the live writer lets the whole book hold (plan 1zu section 13). A new
//!   order past it is refused `book_full` and nothing is written; replay never applies it.
//!   Unset, the book holds up to `BOOK_OPEN_MAX`.
//! - Optional: `FBX_ACCOUNT_ORDER_MAX`, a whole number from 1 to 2,000
//!   (`fbx_budget::ACCOUNT_ORDER_MAX`): the most accepted places one account may have within
//!   `FBX_ORDER_WINDOW` records (plan 1zz R). A new order past it with a fresh client id is
//!   refused `too_many_orders` and nothing is written; the count is book state, so a restart
//!   gives the same count. Unset, 2,000 applies.
//! - Optional: `FBX_ORDER_WINDOW`, a whole number of journal records from 1 to 345,600
//!   (`fbx_budget::ORDER_WINDOW`): how far back an accepted place counts against
//!   `FBX_ACCOUNT_ORDER_MAX` (plan 1zz R). Unset, 345,600 applies.
//! - Optional: `FBX_COMPRESSED_SNAPSHOTS`, `true` or `false` (default `false`): `true` writes each
//!   hourly snapshot compressed with zstd at `snapshots/<generation>/<seq>.z`, `false` at the
//!   old key (plan 1zz S1b). The journal's records are the same either way and a start reads
//!   both forms, so it can change at any restart; a release before plan 1zz S1a reads only the
//!   old key. The start prints `start: from the snapshot at <position>, <n> passed over` (with
//!   each one passed over and why), or `start: from the launch, ...`, and the setting.
//! - Optional: `FBX_FORMAT3_SWITCH`, `true` or `false` (default `false`): `true` lets a start that
//!   finds a record format 2 head start the first record format 3 generation when the preflight
//!   passes, and says why when it does not (spec 1zzk section 12). Off or unset, a start is what
//!   it was. The switch is one way; `false` on a format 3 head starts it as it is.
//! - Optional: `FBX_FORMAT2_STEP`, the SHA-256 in 64 lower-case hex of the one step file the
//!   start may apply: it lets a start that finds a record format 1 head begin the first record
//!   format 2 generation from the owner-only file `format2-step.json` in `FBX_DATA_DIR`, its
//!   rail-free terms and operator-signed faucet funding, when the file hashes to the value and
//!   the preflight passes, and says why when it does not (spec 1zzk section 13). On a format 2
//!   head it writes the file's funding records not yet written. Any other value refuses the
//!   start; unset, a start is what it was.
//! - Optional: `FBX_LAUNCH_TERMS`, the path to a test journal's custody terms, or a Money v0
//!   mainnet journal's (plan 1zzh V18) (spec 1z): an owner-only JSON file of `operators`,
//!   `rails`, and `money_v0` on a Money v0 launch. An empty journal is launched at record format
//!   2 with them; a journal launched with equal terms replays; any other journal, a mainnet rail
//!   outside Money v0, and a file that fails a check are refused with exit 2, before the lease
//!   and again under it, before anything is written.
//! - Optional: `OTEL_EXPORTER_OTLP_ENDPOINT`, an OpenTelemetry collector's OTLP/HTTP base URL;
//!   with it set the exchange exports its answer metrics and request traces as OTLP/HTTP JSON
//!   every `OTEL_EXPORT_EVERY` (60 s), and without it no export runs.
//! - Optional, both or neither: `FBX_KRATOS_PUBLIC_URL` and `FBX_KRATOS_ADMIN_URL`, Kratos's
//!   public and admin APIs (`http` or `https`). With them the server serves the `/auth/` proxy
//!   in front of Kratos and takes Kratos sessions on `/v1` (spec 1 part 2, "Identity: Ory
//!   Kratos"); without them it has no `/auth/` routes and takes keys alone. With them it also
//!   needs `FBX_CSRF_KEY_FILE`, a file holding the CSRF key as 64 hex digits, and
//!   `FBX_PAGE_ORIGIN`, the page's origin (`scheme://host` or `scheme://host:port`); after a
//!   key rotation, `FBX_CSRF_PREVIOUS_KEY_FILE` and `FBX_CSRF_PREVIOUS_UNTIL_MS` (Unix
//!   milliseconds, at most a day ahead) keep the old key, both or neither; once that time has
//!   passed the old key is ignored, so a restart after it still starts.
//!
//! A setting that is set but empty, or not Unicode, is refused. `FBX_GENERATION` is refused:
//! a launch draws its own random generation (spec 1 Records 2). A database that does not answer
//! in 5 seconds (15 for the lease, which may wait out a takeover), or holds a statement or a
//! lock for 5 seconds, is refused with its setting named. Each journal statement gives up after
//! 2.5 seconds. Each bucket call is bounded too: an attempt, each read and each object's body by
//! the lower of 3 seconds and an eighth of the lease, the call by a quarter of it, so a silent
//! bucket is a records outage and never stops the loop. Every statement, bucket call and chrony
//! read on the writer's paths is preceded by a lease check, and `fbx-budget` proves the worst gap
//! between two renewals fits in every lease from 15 seconds to an hour (fbx-exchange spec 2).
//!
//! chronyc must give a tracking line within 10 seconds of the start, synchronised or not, or the
//! process stops with `FBX_CHRONYC` named. chrony is then read every 200 ms, each read bounded
//! by 500 ms, and again before every seal, which decides on that read. A failed read is a clock
//! fault at once, and a reading older than 1.5 seconds from the start of its read is one too: a
//! slow chronyc's reads can run back to back, so a reading can age by two reads of 500 ms. A reading never
//! replaces one from a read that began later. Nothing is journaled, and the lease
//! is not taken, until the clock is trusted, at a launch or a restart; if trust is lost while the
//! lease is being taken, the process stops so that it starts again. A fetched quote replaces the
//! held one only if it passes the reference's checks; a book that gives no quote leaves the held
//! one to age out. When the writer stops after a failure, the
//! process exits with an error so that its supervisor starts it again, and so does it when the
//! chrony or feed follower stops or the key store's or API journal's connection is lost, naming it.
//!
//! The start reads only the archive's last two segments (plan 1j section 4.1). Once it serves,
//! the background archive walk compares the older segments with the bucket on a read-only
//! journal connection of its own, after every start and at each UTC hour, and prints
//! `archive walk: <n> checked, <e> expired, done in <ms> ms` to stderr. A breach it finds is
//! recorded under the lease, the writer stops, the process exits naming the key, and every
//! later start refuses on it.
//!
//! A process started while another holds a live writer lease is a standby (plan 1zg slice 2):
//! once its pre-lease checks pass it answers on every listener `GET /v1/live` 200 and every
//! other request 503 `standby`, asks for the lease every `ACQUIRE_POLL`, and takes over once
//! the lease is free. A database that stops answering meanwhile is asked again, not a reason to
//! exit. After the take it opens its journal and key store connections again and re-runs its
//! checks under the lease, all within `TAKEOVER_CONNECT_BOUND` of the lease's acquisition; a
//! step still running then ends the start and leaves the lease to lapse. It prints
//! `standby: holder <holder> waits for the writer lease` and
//! `takeover: epoch <n> from <old holder> by <holder> after <ms> ms` to stderr, the old holder
//! being the one the last refused try named. With `FBX_HOLDER` unset each process draws its own
//! holder, `fbx-exchange-<pid>-<8 hex digits>`.
//!
//! `fbx-exchange check-feed` fetches the reference feed once, from `FBX_FEED_URL` and
//! `FBX_FEED_CA` as above, and prints the mid in ticks and the feed's time. It exits 2 when the
//! quote fails spec 1 rule 3's age checks on this host's system clock, 3 when the book gives no
//! quote (an auction, a missing side, a crossed book), and 1, naming the cause, when it could not
//! read the book. It does not read chrony: whether the server trusts its clock is
//! the server's own check.
//!
//! `fbx-exchange install` sets up a shard, and can run again: each run applies the journal
//! migrations not yet applied, makes the writer role or brings the one it made before up to date
//! (its password included), and makes the bucket with S3 Object Lock in compliance mode. It
//! refuses a writer role it did not make, an existing bucket whose default retention is not
//! compliance for the days given, a production retention other than 2557 days, and a bucket it
//! cannot read. It reads `FBX_ADMIN_URL` (the journal database as its owner),
//! `FBX_WRITER_ROLE`, `FBX_WRITER_PASSWORD_FILE`, `FBX_BUCKET` and `FBX_RETENTION_DAYS`, with
//! `FBX_S3_PATH_STYLE` and the AWS SDK's own settings as above.
//!
//! `fbx-exchange restore check|catch-up [--generation <32 hex>]` compares the journal database
//! (`FBX_JOURNAL_URL`, as the writer, while no exchange holds the lease) with the archive
//! (`FBX_BUCKET`, `FBX_S3_PATH_STYLE`) and prints one JSON line: `state` `level`, `behind`
//! (segments archived after the database's last defined one) or `ahead` (records not yet in a
//! segment, never acknowledged), the head as `<generation>:<seq>:<hash>` and the keys. `catch-up`
//! first appends every archived segment past the database's last one, from the archive alone
//! with `--generation` on an empty journal (plan 1zp section 3.7); it never deletes a row. Exit 0
//! level, 3 behind, 4 ahead, 2 refused. `restore suspend-keys` (`FBX_JOURNAL_URL`,
//! `FBX_KEYS_URL`, `FBX_MASTER_KEY_FILE`) suspends every live API key for the journal's
//! generation, so none authenticates until its owner confirms it, and prints `{"suspended": n}`.
//! Every `restore` step but `replay` first writes the recovery marker into `FBX_DATA_DIR`, which
//! it requires (plan 1zp section 18); `restore mark` writes only the marker, reads nothing else,
//! and prints `{"marked": <path>}`. `restore replay` (`FBX_JOURNAL_URL`) replays the whole
//! journal from its launch, as a writer's start from the launch does, in a read-only session
//! that takes no lease; it writes nothing, marks nothing and reads no bucket, and prints `REPLAY
//! ok records=<n> generations=<n>` and exits 0, or prints the refusal and exits 2 (plan 1zzc
//! section 8, condition 2).
//!
//! `fbx-exchange key create --account new|<32 hex> --scope trade|read [--range <CIDR>]...` makes
//! an active API key and prints one JSON line, `{"account","id","scope","secret"}`, with the
//! secret shown this once; `new` draws a random account and no `--range` means any address.
//! `fbx-exchange key revoke <32 hex>` revokes one. Both read `FBX_KEYS_URL`,
//! `FBX_MASTER_KEY_FILE` and `FBX_ENVIRONMENT`, install the key store's schema if it is missing,
//! and are refused in production before they connect: production keys come from the page, which
//! journals a key's creation first (spec 1b, section 1).

//! `fbx-exchange feedback [--all]` prints the feedback testers sent, one JSON line each, oldest
//! first, `{"id","received_at","identity","account","view","agent","may_reply","message"}`: only
//! what no earlier run printed, which it marks printed, or all of it with `--all`, which marks
//! nothing. It reads `FBX_KEYS_URL`, installs the key store's schema if it is missing, and
//! touches no journal.

mod internal_tls;
mod listeners;

use std::io::Write;
use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use aws_sdk_s3::config::BehaviorVersion;
use fbx_api::auth::{Kratos, Proxy};
use fbx_api::http::{
    App, AppConfig, CsrfKeys, SessionConfig, Startup, TrustedHop, check_backup_position,
};
use fbx_api::keys::{Fence, Keys, MasterKey, Scope};
use fbx_api::launch_terms;
#[cfg(test)]
use fbx_api::retention::{PRODUCTION_RETENTION_DAYS, RetentionRefused};
use fbx_api::retention::{Retention, archive_expiry_for, environment_named, retention_for};
use fbx_api::signing::hex;
use fbx_api::unavailable::{self, State};
use fbx_api::{
    BackupSource, COINBASE_BOOK, ChronyError, Clock, ClockHealth, Coinbase, FeedError, FixedFeed,
    Quote, ServiceConfig, SystemClock, check_trust, read_chronyc,
};
use fbx_core::AccountId;
use fbx_io::{JournalDb, SegmentStore};
use fbx_journal::{Checkpoint, Generation, Position, Stop, UtcMicros, walk};
use fbx_server::{AccountOpenMax, BookOpenMax, Writer};
use ipnet::IpNet;
use rand::RngExt;
use tokio_postgres::NoTls;

const READING_MAX_AGE: Duration = fbx_budget::READING_MAX_AGE;
const INSTALL_LEASE: Duration = fbx_budget::INSTALL_LEASE;
const CHRONY_EVERY: Duration = fbx_budget::CHRONY_EVERY;
const CHRONY_PROBE_FOR: Duration = fbx_budget::CHRONY_PROBE_FOR;
const CONNECT_TIMEOUT: Duration = fbx_budget::CONNECT_BOUND;
const LEASE_CONNECT_TIMEOUT: Duration = fbx_budget::LEASE_CONNECT_BOUND;
const INSTALL_TIMEOUT: Duration = fbx_budget::INSTALL_BOUND;
const TAKEOVER_CONNECT_TIMEOUT: Duration = fbx_budget::TAKEOVER_CONNECT_BOUND;
const FEED_EVERY: Duration = fbx_budget::FEED_EVERY;
const LAUNCH_WAIT_LOG: Duration = fbx_budget::TRUST_WAIT_LOG;
const CHECK_FEED_NOT_USABLE: u8 = 2;
const CHECK_FEED_NO_QUOTE: u8 = 3;
const CHECK_RECORDS_SETUP: u8 = 2;
const LAUNCH_TERMS_REFUSED: u8 = 2;
const RESTORE_REFUSED: u8 = 2;
const RESTORE_BEHIND: u8 = 3;
const RESTORE_AHEAD: u8 = 4;
const RESTORE_USAGE: &str = "usage: fbx-exchange restore check [--generation <32 hex>] | fbx-exchange restore catch-up [--generation <32 hex>] | fbx-exchange restore verify | fbx-exchange restore audit | fbx-exchange restore suspend-keys | fbx-exchange restore mark | fbx-exchange restore replay";

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        [] => Box::pin(run()).await,
        ["install"] => install().await.map(|()| ExitCode::SUCCESS),
        ["check-feed"] => check_feed().await,
        ["key", rest @ ..] => key(rest).await.map(|()| ExitCode::SUCCESS),
        ["agent-clusters"] => agent_clusters().await.map(|()| ExitCode::SUCCESS),
        ["feedback", rest @ ..] => feedback(rest).await.map(|()| ExitCode::SUCCESS),
        ["check-records", rest @ ..] => check_records(rest).await,
        ["restore", rest @ ..] => restore(rest).await,
        _ => Err(
            "usage: fbx-exchange [install | check-feed | key create | key revoke | agent-clusters | feedback [--all] | check-records [<generation>:<seq> ...] | restore check|catch-up|verify|audit|suspend-keys|mark|replay]"
                .to_owned(),
        ),
    };
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("fbx-exchange: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Internal listeners use `FBX_CUSTODY_LISTEN`, `FBX_OPERATOR_LISTEN` and `FBX_VERIFIER_LISTEN`.
/// Each configured listener requires its corresponding `FBX_<ROLE>_CA` and
/// `FBX_<ROLE>_LEAF_KEYS`, a comma-separated list of SHA-256 SPKI hex digests.
/// `FBX_INTERNAL_CERT` and `FBX_INTERNAL_KEY` name the shared server certificate and key.
///
/// `FBX_DATA_DIR` is the writable directory for the archive breach marker and the recovery
/// marker (`fbx-exchange restore` writes it; see `fbx_api::recovery`). On a certification
/// journal it defaults to the directory holding `FBX_MASTER_KEY_FILE`; a pilot-rules journal
/// refuses to start without it (plan 1zp section 18).
#[expect(clippy::struct_excessive_bools, reason = "one flag for each setting")]
struct Settings {
    journal_url: String,
    keys_url: String,
    master: MasterKey,
    data_dir: std::path::PathBuf,
    data_dir_from: DataDirFrom,
    bucket: String,
    retention: Retention,
    archive_expiry: Option<Duration>,
    beside: std::collections::BTreeSet<fbx_journal::Generation>,
    faucet: bool,
    make_keys: bool,
    listen: SocketAddr,
    listeners: ListenerSettings,
    seal_interval: Duration,
    holder: String,
    lease: Duration,
    rate: u32,
    key_management_burst: u32,
    key_management_per_minute: u32,
    withdrawal_burst: u32,
    withdrawal_per_minute: u32,
    peer_rate: u32,
    feed_url: String,
    feed_ca: Option<Vec<u8>>,
    chronyc: String,
    path_style: bool,
    pilot: Option<(String, String, String, String, String)>,
    kratos: Option<(Kratos, SessionConfig)>,
    registration_invites: Option<std::path::PathBuf>,
    open_registration: bool,
    leaderboard_rules: fbx_api::leaderboard::Rules,
    account_open_max: Option<AccountOpenMax>,
    book_open_max: Option<BookOpenMax>,
    account_order_max: usize,
    order_window: u64,
    compressed_snapshots: bool,
    pruned_snapshots: bool,
    format3_switch: bool,
    format2_step: Option<String>,
}

fn launch_beside(
    production: bool,
) -> Result<std::collections::BTreeSet<fbx_journal::Generation>, String> {
    let Some(value) = setting("FBX_LAUNCH_BESIDE")? else {
        return Ok(std::collections::BTreeSet::new());
    };
    if production {
        return Err(
            "FBX_LAUNCH_BESIDE is refused in production: a production bucket holds one \
                    journal"
                .to_owned(),
        );
    }
    value
        .split(',')
        .map(|hex| {
            let hex = hex.trim();
            if hex.len() == 32
                && hex
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                && let Ok(value) = u128::from_str_radix(hex, 16)
            {
                Ok(fbx_journal::Generation::new(value))
            } else {
                Err(format!(
                    "FBX_LAUNCH_BESIDE takes generations, each 32 hex digits, comma-separated: \
                     {hex:?}"
                ))
            }
        })
        .collect()
}

fn setting(name: &str) -> Result<Option<String>, String> {
    match std::env::var(name) {
        Ok(value) if value.trim().is_empty() => Err(format!("{name} is set but empty")),
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(format!("{name} is not Unicode")),
    }
}

fn required(name: &str) -> Result<String, String> {
    setting(name)?.ok_or_else(|| format!("{name} must be set"))
}

fn optional(name: &str, default: &str) -> Result<String, String> {
    Ok(setting(name)?.unwrap_or_else(|| default.to_owned()))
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

fn account_open_max(value: &str) -> Result<AccountOpenMax, String> {
    AccountOpenMax::new(number("FBX_ACCOUNT_OPEN_MAX", value)?).ok_or_else(|| {
        format!(
            "FBX_ACCOUNT_OPEN_MAX must be a whole number from 1 to {}, not {value:?}",
            AccountOpenMax::MOST
        )
    })
}

fn book_open_max(value: &str) -> Result<BookOpenMax, String> {
    BookOpenMax::new(number("FBX_BOOK_OPEN_MAX", value)?).ok_or_else(|| {
        format!(
            "FBX_BOOK_OPEN_MAX must be a whole number from 1 to {}, not {value:?}",
            fbx_budget::BOOK_OPEN_MAX
        )
    })
}

fn account_order_max(value: &str) -> Result<usize, String> {
    let max: usize = number("FBX_ACCOUNT_ORDER_MAX", value)?;
    if (1..=fbx_budget::ACCOUNT_ORDER_MAX).contains(&max) {
        Ok(max)
    } else {
        Err(format!(
            "FBX_ACCOUNT_ORDER_MAX must be a whole number from 1 to {}, not {value:?}",
            fbx_budget::ACCOUNT_ORDER_MAX
        ))
    }
}

fn order_window(value: &str) -> Result<u64, String> {
    let window: u64 = number("FBX_ORDER_WINDOW", value)?;
    if (1..=fbx_budget::ORDER_WINDOW).contains(&window) {
        Ok(window)
    } else {
        Err(format!(
            "FBX_ORDER_WINDOW must be a whole number from 1 to {}, not {value:?}",
            fbx_budget::ORDER_WINDOW
        ))
    }
}

fn lease_ms(value: &str) -> Result<u64, String> {
    let ms = positive("FBX_LEASE_MS", value)?;
    let lease = Duration::from_millis(ms);
    if lease < fbx_budget::MIN_LEASE || lease > fbx_budget::MAX_LEASE {
        return Err(format!(
            "FBX_LEASE_MS must be from {} to {}: fbx-budget proves every path's worst gap between \
             two renewals fits in a lease in that range",
            fbx_budget::MIN_LEASE.as_millis(),
            fbx_budget::MAX_LEASE.as_millis()
        ));
    }
    Ok(ms)
}

fn kratos_url(name: &str, value: &str) -> Result<reqwest::Url, String> {
    let with_slash = if value.ends_with('/') {
        value.to_owned()
    } else {
        format!("{value}/")
    };
    let url =
        reqwest::Url::parse(&with_slash).map_err(|_e| format!("{name} is not a URL: {value:?}"))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(format!("{name} must be an http or https URL: {value:?}"));
    }
    Ok(url)
}

fn csrf_key(name: &str) -> Result<[u8; 32], String> {
    let file = required(name)?;
    let text = std::fs::read_to_string(&file).map_err(|e| format!("{name} {file}: {e}"))?;
    hex_bytes("the csrf key", &text)
}

fn now_unix_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn page_origin() -> Result<String, String> {
    let value = required("FBX_PAGE_ORIGIN")?;
    let bad = || format!("FBX_PAGE_ORIGIN must be scheme://host or scheme://host:port: {value:?}");
    let url = reqwest::Url::parse(&value).map_err(|_e| bad())?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || url.origin().ascii_serialization() != value
    {
        return Err(bad());
    }
    Ok(value)
}

fn sessions(public: reqwest::Url) -> Result<SessionConfig, String> {
    let previous = match (
        setting("FBX_CSRF_PREVIOUS_KEY_FILE")?,
        setting("FBX_CSRF_PREVIOUS_UNTIL_MS")?,
    ) {
        (None, None) => None,
        (Some(_), Some(until)) => {
            let until: u64 = number("FBX_CSRF_PREVIOUS_UNTIL_MS", &until)?;
            let now = now_unix_millis();
            let day = u64::try_from(fbx_budget::CSRF_PREVIOUS_FOR.as_millis()).unwrap_or(u64::MAX);
            if until > now.saturating_add(day) {
                return Err(
                    "FBX_CSRF_PREVIOUS_UNTIL_MS must be within a day: the old CSRF key holds a day after a rotation"
                        .to_owned(),
                );
            }
            if until <= now {
                None
            } else {
                Some((csrf_key("FBX_CSRF_PREVIOUS_KEY_FILE")?, until))
            }
        }
        _ => {
            return Err(
                "FBX_CSRF_PREVIOUS_KEY_FILE and FBX_CSRF_PREVIOUS_UNTIL_MS are set together or not at all"
                    .to_owned(),
            );
        }
    };
    let current = csrf_key("FBX_CSRF_KEY_FILE")?;
    if previous.is_some_and(|(key, _)| key == current) {
        return Err(
            "FBX_CSRF_PREVIOUS_KEY_FILE holds the current key; a rotation keeps the old one"
                .to_owned(),
        );
    }
    Ok(SessionConfig {
        kratos_public: public,
        csrf: CsrfKeys { current, previous },
        origin: page_origin()?,
        sign_in_bound: fbx_budget::SIGN_IN_BOUND,
        open_wait: fbx_budget::ANSWER_WAIT,
    })
}

fn kratos() -> Result<Option<(Kratos, SessionConfig)>, String> {
    match (
        setting("FBX_KRATOS_PUBLIC_URL")?,
        setting("FBX_KRATOS_ADMIN_URL")?,
    ) {
        (None, None) => Ok(None),
        (Some(public), Some(admin)) => {
            let kratos = Kratos {
                public: kratos_url("FBX_KRATOS_PUBLIC_URL", &public)?,
                admin: kratos_url("FBX_KRATOS_ADMIN_URL", &admin)?,
            };
            let sessions = sessions(kratos.public.clone())?;
            Ok(Some((kratos, sessions)))
        }
        _ => Err(
            "FBX_KRATOS_PUBLIC_URL and FBX_KRATOS_ADMIN_URL are set together or not at all"
                .to_owned(),
        ),
    }
}

fn environment() -> Result<String, String> {
    environment_named(required("FBX_ENVIRONMENT")?)
}

fn retention(environment: &str) -> Result<Retention, String> {
    retention_for(environment, &required("FBX_RETENTION_DAYS")?).map_err(|e| e.to_string())
}

fn flag(name: &str) -> Result<bool, String> {
    match optional(name, "0")?.as_str() {
        "0" => Ok(false),
        "1" => Ok(true),
        other => Err(format!("{name} must be 0 or 1, not {other:?}")),
    }
}

fn hex_bytes<const N: usize>(name: &str, s: &str) -> Result<[u8; N], String> {
    let mut out = [0; N];
    hex::decode_to_slice(s.trim(), &mut out)
        .map_err(|_e| format!("{name} is not {} hex digits", N.saturating_mul(2)))?;
    Ok(out)
}

struct ListenerSettings {
    roles: Vec<internal_tls::Listener>,
    tls: Vec<std::sync::Arc<rustls::ServerConfig>>,
}

fn listener_settings(public: SocketAddr) -> Result<ListenerSettings, String> {
    let mut roles = Vec::new();
    for (name, address_name, ca_name, keys_name) in [
        (
            "CUSTODY",
            "FBX_CUSTODY_LISTEN",
            "FBX_CUSTODY_CA",
            "FBX_CUSTODY_LEAF_KEYS",
        ),
        (
            "OPERATOR",
            "FBX_OPERATOR_LISTEN",
            "FBX_OPERATOR_CA",
            "FBX_OPERATOR_LEAF_KEYS",
        ),
        (
            "VERIFIER",
            "FBX_VERIFIER_LISTEN",
            "FBX_VERIFIER_CA",
            "FBX_VERIFIER_LEAF_KEYS",
        ),
    ] {
        let address = setting(address_name)?;
        let ca = setting(ca_name)?;
        let keys = setting(keys_name)?;
        match (address, ca, keys) {
            (None, None, None) => (),
            (Some(address), Some(ca), Some(leaf_keys)) => {
                roles.push(internal_tls::Listener {
                    name,
                    address: address
                        .parse()
                        .map_err(|_e| format!("{address_name} is not an address: {address:?}"))?,
                    ca,
                    leaf_keys,
                });
            }
            _ => {
                return Err(format!(
                    "{address_name}, {ca_name} and {keys_name} must be set together"
                ));
            }
        }
    }
    let cert = setting("FBX_INTERNAL_CERT")?;
    let key = setting("FBX_INTERNAL_KEY")?;
    internal_tls::validate(public, &roles, cert.as_deref(), key.as_deref())?;
    let tls = roles
        .iter()
        .map(|role| {
            internal_tls::server_config(
                role,
                cert.as_deref().expect("validated certificate"),
                key.as_deref().expect("validated key"),
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ListenerSettings { roles, tls })
}

/// Where the data directory came from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DataDirFrom {
    /// `FBX_DATA_DIR` named it.
    Setting,
    /// The fallback: the directory holding `FBX_MASTER_KEY_FILE`.
    MasterKey,
}

/// The data directory, and where it came from.
fn data_dir() -> Result<(std::path::PathBuf, DataDirFrom), String> {
    if let Some(dir) = setting("FBX_DATA_DIR")? {
        return Ok((std::path::PathBuf::from(dir), DataDirFrom::Setting));
    }
    let master_file = required("FBX_MASTER_KEY_FILE")?;
    Ok((
        std::path::Path::new(&master_file)
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."))
            .to_path_buf(),
        DataDirFrom::MasterKey,
    ))
}

/// Refuses a pilot-rules journal's start when `FBX_DATA_DIR` is unset: its recovery and archive
/// breach markers must be where the restore wrote them, never in a fallback (plan 1zp section 18).
fn check_data_dir(pilot_rules: bool, from: DataDirFrom) -> Result<(), String> {
    if pilot_rules && from == DataDirFrom::MasterKey {
        return Err(
            "FBX_DATA_DIR is not set: a pilot-rules journal keeps its recovery and archive breach markers in its own data volume and does not fall back to the master key's directory; set FBX_DATA_DIR (the stack sets /var/lib/fbx)"
                .to_owned(),
        );
    }
    Ok(())
}

fn launches_pilot_rules(launch: &fbx_journal::Record) -> bool {
    matches!(
        launch.body,
        fbx_journal::Body::Launch {
            custody: Some(ref terms),
            ..
        } if terms.is_pilot_rules()
    )
}

/// Whether a start is mainnet: its existing launch record's, or the launch terms' of the
/// launch it is about to make.
fn start_launches_mainnet(
    launch: Option<&fbx_journal::Record>,
    start: &launch_terms::Start,
) -> bool {
    launch.map_or_else(
        || {
            matches!(
                start,
                launch_terms::Start::Launch(terms)
                    if terms.is_pilot_rules() && !terms.is_rehearsal()
            )
        },
        fbx_io::launches_mainnet,
    )
}

/// Whether a start runs under pilot rules: its existing launch record's, or the launch terms'
/// of the launch it is about to make.
fn start_launches_pilot_rules(
    launch: Option<&fbx_journal::Record>,
    start: &launch_terms::Start,
) -> bool {
    launch.map_or_else(
        || matches!(start, launch_terms::Start::Launch(terms) if terms.is_pilot_rules()),
        launches_pilot_rules,
    )
}

fn mark_recovering() -> Result<std::path::PathBuf, String> {
    let dir = setting("FBX_DATA_DIR")?.ok_or_else(|| {
        "FBX_DATA_DIR must name the exchange's data directory: a restore marks it for the restored exchange to read (plan 1zp section 18)".to_owned()
    })?;
    let dir = std::path::PathBuf::from(dir);
    fbx_api::recovery::mark(&dir)
        .map_err(|e| format!("the recovery marker in {}: {e}", dir.display()))?;
    Ok(dir.join(fbx_api::recovery::MARKER))
}

fn report_line(line: &str) {
    eprintln!("{line}");
}

impl Settings {
    #[expect(clippy::too_many_lines, reason = "one statement for each setting")]
    fn from_env() -> Result<Self, String> {
        let journal_url = required("FBX_JOURNAL_URL")?;
        let keys_url = required("FBX_KEYS_URL")?;
        let master_file = required("FBX_MASTER_KEY_FILE")?;
        let master_hex = std::fs::read_to_string(&master_file)
            .map_err(|e| format!("FBX_MASTER_KEY_FILE {master_file}: {e}"))?;
        let master = MasterKey::from_bytes(hex_bytes("the master key", &master_hex)?);
        let (data_dir, data_dir_from) = data_dir()?;
        if setting("FBX_GENERATION")?.is_some() {
            return Err(
                "FBX_GENERATION is not read: a launch draws its own generation (spec 1 Records 2)"
                    .to_owned(),
            );
        }
        let environment = environment()?;
        let production = environment == "production";
        let retention = retention(&environment)?;
        let archive_expiry =
            archive_expiry_for(&environment, setting("FBX_ARCHIVE_EXPIRY_DAYS")?.as_deref())
                .map_err(|e| e.to_string())?;
        let beside = launch_beside(production)?;
        let listen = required("FBX_LISTEN")?;
        let public: SocketAddr = listen
            .parse()
            .map_err(|_e| format!("FBX_LISTEN is not an address: {listen:?}"))?;
        let listeners = listener_settings(public)?;
        let interval = required("FBX_SEAL_INTERVAL_MS")?;
        let feed_ca = match setting("FBX_FEED_CA")? {
            Some(path) => {
                Some(std::fs::read(&path).map_err(|e| format!("FBX_FEED_CA {path}: {e}"))?)
            }
            None => None,
        };
        let mut leaderboard_rules = fbx_api::leaderboard::Rules::default();
        if let Some(value) =
            setting("FBX_LEADERBOARD_PAIR_SHARE_BPS")?.filter(|text| !text.is_empty())
        {
            leaderboard_rules.pair_share_bps = positive("FBX_LEADERBOARD_PAIR_SHARE_BPS", &value)?;
            if leaderboard_rules.pair_share_bps >= 10_000 {
                return Err("FBX_LEADERBOARD_PAIR_SHARE_BPS must be below 10000".to_owned());
            }
        }
        if let Some(value) = setting("FBX_LEADERBOARD_MIN_DAYS")? {
            leaderboard_rules.min_days = positive("FBX_LEADERBOARD_MIN_DAYS", &value)?;
        }
        let settings = Self {
            journal_url,
            keys_url,
            master,
            data_dir,
            data_dir_from,
            bucket: required("FBX_BUCKET")?,
            retention,
            archive_expiry,
            beside,
            faucet: !production,
            leaderboard_rules,
            make_keys: !production,
            listen: public,
            listeners,
            seal_interval: Duration::from_millis(number("FBX_SEAL_INTERVAL_MS", &interval)?),
            holder: optional(
                "FBX_HOLDER",
                &format!(
                    "fbx-exchange-{}-{:08x}",
                    std::process::id(),
                    rand::rng().random::<u32>()
                ),
            )?,
            lease: Duration::from_millis(lease_ms(&optional(
                "FBX_LEASE_MS",
                &fbx_budget::DEFAULT_LEASE.as_millis().to_string(),
            )?)?),
            rate: u32::try_from(positive("FBX_RATE", &optional("FBX_RATE", "20")?)?)
                .map_err(|_e| "FBX_RATE is too large".to_owned())?,
            key_management_burst: u32::try_from(positive(
                "FBX_KEY_MANAGEMENT_BURST",
                &optional("FBX_KEY_MANAGEMENT_BURST", "5")?,
            )?)
            .map_err(|_e| "FBX_KEY_MANAGEMENT_BURST is too large".to_owned())?,
            key_management_per_minute: u32::try_from(positive(
                "FBX_KEY_MANAGEMENT_PER_MINUTE",
                &optional("FBX_KEY_MANAGEMENT_PER_MINUTE", "5")?,
            )?)
            .map_err(|_e| "FBX_KEY_MANAGEMENT_PER_MINUTE is too large".to_owned())?,
            withdrawal_burst: u32::try_from(positive(
                "FBX_WITHDRAWAL_BURST",
                &optional("FBX_WITHDRAWAL_BURST", "5")?,
            )?)
            .map_err(|_e| "FBX_WITHDRAWAL_BURST is too large".to_owned())?,
            withdrawal_per_minute: u32::try_from(positive(
                "FBX_WITHDRAWAL_PER_MINUTE",
                &optional("FBX_WITHDRAWAL_PER_MINUTE", "5")?,
            )?)
            .map_err(|_e| "FBX_WITHDRAWAL_PER_MINUTE is too large".to_owned())?,
            peer_rate: u32::try_from(positive(
                "FBX_PEER_RATE",
                &optional("FBX_PEER_RATE", "100")?,
            )?)
            .map_err(|_e| "FBX_PEER_RATE is too large".to_owned())?,
            feed_url: optional("FBX_FEED_URL", COINBASE_BOOK)?,
            feed_ca,
            chronyc: optional("FBX_CHRONYC", "chronyc")?,
            path_style: flag("FBX_S3_PATH_STYLE")?,
            pilot: if production {
                Some((
                    required("FBX_BACKUP_BUCKET")?,
                    required("FBX_PRIMARY_REGION")?,
                    required("FBX_BACKUP_REGION")?,
                    required("FBX_PRIMARY_ACCOUNT_ID")?,
                    required("FBX_BACKUP_ACCOUNT_ID")?,
                ))
            } else {
                None
            },
            kratos: kratos()?,
            registration_invites: setting("FBX_REGISTRATION_INVITES")?
                .map(std::path::PathBuf::from),
            open_registration: match setting("FBX_OPEN_REGISTRATION")?.as_deref() {
                None | Some("false") => false,
                Some("true") => true,
                Some(other) => {
                    return Err(format!(
                        "FBX_OPEN_REGISTRATION must be true or false, not {other:?}"
                    ));
                }
            },
            account_open_max: setting("FBX_ACCOUNT_OPEN_MAX")?
                .as_deref()
                .map(account_open_max)
                .transpose()?,
            book_open_max: setting("FBX_BOOK_OPEN_MAX")?
                .as_deref()
                .map(book_open_max)
                .transpose()?,
            account_order_max: setting("FBX_ACCOUNT_ORDER_MAX")?
                .as_deref()
                .map(account_order_max)
                .transpose()?
                .unwrap_or(fbx_budget::ACCOUNT_ORDER_MAX),
            order_window: setting("FBX_ORDER_WINDOW")?
                .as_deref()
                .map(order_window)
                .transpose()?
                .unwrap_or(fbx_budget::ORDER_WINDOW),
            compressed_snapshots: match setting("FBX_COMPRESSED_SNAPSHOTS")?.as_deref() {
                None | Some("false") => false,
                Some("true") => true,
                Some(other) => {
                    return Err(format!(
                        "FBX_COMPRESSED_SNAPSHOTS must be true or false, not {other:?}"
                    ));
                }
            },
            pruned_snapshots: match setting("FBX_PRUNED_SNAPSHOTS")?.as_deref() {
                None | Some("false") => false,
                Some("true") => true,
                Some(other) => {
                    return Err(format!(
                        "FBX_PRUNED_SNAPSHOTS must be true or false, not {other:?}"
                    ));
                }
            },
            format3_switch: match setting("FBX_FORMAT3_SWITCH")?.as_deref() {
                None | Some("false") => false,
                Some("true") => true,
                Some(other) => {
                    return Err(format!(
                        "FBX_FORMAT3_SWITCH must be true or false, not {other:?}"
                    ));
                }
            },
            format2_step: match setting("FBX_FORMAT2_STEP")? {
                None => None,
                Some(hash)
                    if hash.len() == 64
                        && hash
                            .bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) =>
                {
                    Some(hash)
                }
                Some(other) => {
                    return Err(format!(
                        "FBX_FORMAT2_STEP must be 64 lower-case hex, the SHA-256 of the step file, not {other:?}"
                    ));
                }
            },
        };
        if settings.open_registration && settings.kratos.is_none() {
            return Err(
                "FBX_OPEN_REGISTRATION needs FBX_KRATOS_PUBLIC_URL and FBX_KRATOS_ADMIN_URL"
                    .to_owned(),
            );
        }
        if let Some(path) = settings
            .registration_invites
            .as_ref()
            .filter(|_| !settings.open_registration)
        {
            if settings.kratos.is_none() {
                return Err(
                    "FBX_REGISTRATION_INVITES needs FBX_KRATOS_PUBLIC_URL and FBX_KRATOS_ADMIN_URL"
                        .to_owned(),
                );
            }
            fbx_api::auth::validate_invites(path)
                .map_err(|e| format!("FBX_REGISTRATION_INVITES: {e}"))?;
        }
        Ok(settings)
    }
}

fn coinbase() -> Result<Coinbase, String> {
    let url = optional("FBX_FEED_URL", COINBASE_BOOK)?;
    let mut coinbase = Coinbase::new(&url).map_err(|e| format!("FBX_FEED_URL: {e}"))?;
    if let Some(path) = setting("FBX_FEED_CA")? {
        let pem = std::fs::read(&path).map_err(|e| format!("FBX_FEED_CA {path}: {e}"))?;
        coinbase = Coinbase::with_roots(&url, &pem).map_err(|e| format!("FBX_FEED_CA: {e}"))?;
    }
    Ok(coinbase)
}

async fn check_feed() -> Result<ExitCode, String> {
    let Some(quote) = coinbase()?.fetch().await.map_err(|e| e.to_string())? else {
        eprintln!(
            "fbx-exchange: the book gives no quote: it is in an auction, missing a side, crossed \
             or at zero (spec 1 rule 3)"
        );
        return Ok(ExitCode::from(CHECK_FEED_NO_QUOTE));
    };
    let now = SystemClock::with_health(ClockHealth {
        offset_ns: 0,
        error_ns: 0,
        synced: true,
    })
    .now();
    if !FixedFeed::new(None).offer(quote, now) {
        eprintln!(
            "fbx-exchange: the feed's quote is not usable: mid {} at {}, read at {} on this host's \
             system clock; spec 1 rule 3 takes a quote under 10 s old and at most 1 s ahead",
            quote.mid.ticks(),
            quote.time.get(),
            now.get()
        );
        return Ok(ExitCode::from(CHECK_FEED_NOT_USABLE));
    }
    println!("mid {} at {}", quote.mid.ticks(), quote.time.get());
    Ok(ExitCode::SUCCESS)
}

fn position_arg(arg: &str) -> Result<Position, String> {
    let bad = || format!("{arg} is not <generation>:<seq>, 32 hex digits, a colon and a number");
    let (generation, seq) = arg.split_once(':').ok_or_else(bad)?;
    if generation.len() != 32 || !generation.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(bad());
    }
    let id = u128::from_str_radix(generation, 16).map_err(|_e| bad())?;
    let seq = seq.parse::<u64>().map_err(|_e| bad())?;
    Ok(Position::new(Generation::new(id), seq))
}

async fn check_records(args: &[&str]) -> Result<ExitCode, String> {
    let wanted = args
        .iter()
        .map(|a| position_arg(a))
        .collect::<Result<Vec<_>, _>>()?;
    let setup = |e: String| {
        eprintln!("fbx-exchange: {e}");
        Ok(ExitCode::from(CHECK_RECORDS_SETUP))
    };
    let bucket = match required("FBX_BUCKET") {
        Ok(b) => b,
        Err(e) => return setup(e),
    };
    let path_style = match flag("FBX_S3_PATH_STYLE") {
        Ok(p) => p,
        Err(e) => return setup(e),
    };
    let store = SegmentStore::new(s3_client(path_style, INSTALL_LEASE).await, &bucket)
        .with_body_limit(bucket_attempt(INSTALL_LEASE));
    let segments = match store.list().await {
        Ok(s) => s,
        Err(e) => return setup(format!("bucket {bucket}: {e}")),
    };
    let launches: Vec<_> = segments.keys().filter(|k| k.first() == 1).collect();
    let launch = match launches.as_slice() {
        [one] => one.generation(),
        [] => {
            println!("no launch segment");
            return Ok(ExitCode::FAILURE);
        }
        several => {
            let names: Vec<String> = several.iter().map(ToString::to_string).collect();
            println!("several launch segments: {}", names.join(" "));
            return Ok(ExitCode::FAILURE);
        }
    };
    let w = walk(&segments, Checkpoint::before_launch(launch), None);
    println!(
        "segments: {} read, {} not on the chain",
        w.active.len(),
        w.unreached.len()
    );
    println!("records: {}", w.records.len());
    println!("end: {} {}", w.end.position, w.end.hash);
    let stop = match &w.stop {
        Stop::End => "end".to_owned(),
        Stop::Gap(at) => format!("gap at {at}"),
        Stop::Mismatch(key) => format!("mismatch at {key}"),
        Stop::Overlap(a, b) => format!("overlap {a} {b}"),
        Stop::BadBranch(generation) => format!("bad branch {:032x}", generation.get()),
    };
    println!("stop: {stop}");
    for key in &w.unreached {
        println!("not on the chain: {key}");
    }
    if w.ambiguous {
        println!("ambiguous: several recoveries branch at one point and none names the others");
    }
    let mut found = true;
    for at in &wanted {
        if let Some(record) = w.records.iter().find(|r| r.position == *at) {
            let line = record
                .to_line()
                .map_err(|e| format!("the record at {at}: {e}"))?;
            println!("at {at}: {line}");
        } else {
            found = false;
            println!("at {at}: not in the archive");
        }
    }
    Ok(
        if w.stop == Stop::End && !w.ambiguous && w.unreached.is_empty() && found {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        },
    )
}

fn restore_args(args: &[&str]) -> Result<(bool, Option<fbx_journal::Generation>), String> {
    let (catch_up, rest) = match args {
        ["check", rest @ ..] => (false, rest),
        ["catch-up", rest @ ..] => (true, rest),
        _ => return Err(RESTORE_USAGE.to_owned()),
    };
    let generation = match rest {
        [] => None,
        ["--generation", hex] => Some(fbx_journal::Generation::new(u128::from_be_bytes(
            lower_hex_16("--generation", hex).map_err(|e| format!("{e}; {RESTORE_USAGE}"))?,
        ))),
        _ => return Err(RESTORE_USAGE.to_owned()),
    };
    Ok((catch_up, generation))
}

async fn restore(args: &[&str]) -> Result<ExitCode, String> {
    let refused = |e: String| {
        eprintln!("fbx-exchange: {e}");
        Ok(ExitCode::from(RESTORE_REFUSED))
    };
    if args == ["replay"] {
        return replay_journal().await.or_else(refused);
    }
    if args == ["mark"] {
        return match mark_recovering() {
            Ok(marker) => {
                println!(
                    "{}",
                    serde_json::json!({"marked": marker.display().to_string()})
                );
                Ok(ExitCode::SUCCESS)
            }
            Err(e) => refused(e),
        };
    }
    if args == ["suspend-keys"] {
        if let Err(e) = mark_recovering() {
            return refused(e);
        }
        return suspend_keys().await.or_else(refused);
    }
    if args == ["verify"] || args == ["audit"] {
        if let Err(e) = mark_recovering() {
            return refused(e);
        }
        return verify_recovery(args == ["audit"]).await.or_else(refused);
    }
    let (catch_up, generation) = match restore_args(args) {
        Ok(parsed) => parsed,
        Err(e) => return refused(e),
    };
    if let Err(e) = mark_recovering() {
        return refused(e);
    }
    let (url, bucket, path_style) = match (
        required("FBX_JOURNAL_URL"),
        required("FBX_BUCKET"),
        flag("FBX_S3_PATH_STYLE"),
    ) {
        (Ok(url), Ok(bucket), Ok(path_style)) => (url, bucket, path_style),
        (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => return refused(e),
    };
    let store = SegmentStore::new(s3_client(path_style, INSTALL_LEASE).await, &bucket)
        .with_body_limit(bucket_attempt(INSTALL_LEASE));
    let mut db = match JournalDb::connect(&url, "fbx-exchange-restore", INSTALL_LEASE).await {
        Ok(db) => db,
        Err(e) => return refused(format!("FBX_JOURNAL_URL: {e}; stop the exchange first")),
    };
    let added = if catch_up {
        match fbx_io::restore::catch_up(&mut db, &store, generation).await {
            Ok(added) => added,
            Err(e) => return refused(format!("catch-up stopped: {e}")),
        }
    } else {
        Vec::new()
    };
    let compared = match fbx_io::restore::compare(&db, &store, generation).await {
        Ok(c) => c,
        Err(e) => return refused(format!("compare: {e}")),
    };
    let tail = db.tail().await.map_err(|e| e.to_string())?;
    let defined_through = db.last_defined().await.map_err(|e| e.to_string())?;
    db.release().await.map_err(|e| e.to_string())?;
    let state = if !compared.archived_after.is_empty() {
        "behind"
    } else if tail.is_some_and(|t| t.position.seq() > defined_through) {
        "ahead"
    } else {
        "level"
    };
    println!(
        "{}",
        serde_json::json!({
            "state": state,
            "added": added.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "last_defined": compared.last_defined.map(|k| k.to_string()),
            "defined_through": defined_through,
            "archived_after": compared.archived_after.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "head": tail.map(restore_checkpoint),
        })
    );
    Ok(match state {
        "behind" => ExitCode::from(RESTORE_BEHIND),
        "ahead" => ExitCode::from(RESTORE_AHEAD),
        _ => ExitCode::SUCCESS,
    })
}

/// Replays the whole journal at `FBX_JOURNAL_URL` from its launch and says what it read.
///
/// It replays as a writer's start from the launch does, in a read-only session that takes no
/// lease: a rollout's full replay of a copy of a host's journal (plan 1zzc section 8, condition
/// 2). It writes no recovery marker and reads no bucket.
async fn replay_journal() -> Result<ExitCode, String> {
    let url = required("FBX_JOURNAL_URL")?;
    let mut db = JournalDb::connect_read_only(&url)
        .await
        .map_err(|e| format!("FBX_JOURNAL_URL: {e}"))?;
    let replayed = Box::pin(fbx_server::replay_from_launch(&mut db))
        .await
        .map_err(|e| format!("the full replay refused the journal: {e}"))?;
    println!(
        "REPLAY ok records={} generations={}",
        replayed.records, replayed.generations
    );
    Ok(ExitCode::SUCCESS)
}

fn restore_checkpoint(checkpoint: Checkpoint) -> String {
    format!(
        "{:032x}:{}:{}",
        checkpoint.position.generation().get(),
        checkpoint.position.seq(),
        checkpoint.hash
    )
}

/// Verifies the archived suffix, or audits from genesis with the exchange stopped.
async fn verify_recovery(full: bool) -> Result<ExitCode, String> {
    const MAX_RECORDS: u64 = 350_000;
    let url = required("FBX_JOURNAL_URL")?;
    let bucket = required("FBX_BUCKET")?;
    let path_style = flag("FBX_S3_PATH_STYLE")?;
    let keep = retention(&required("FBX_ENVIRONMENT")?)?;
    let store = SegmentStore::new(s3_client(path_style, INSTALL_LEASE).await, &bucket)
        .with_body_limit(bucket_attempt(INSTALL_LEASE))
        .with_retention(keep.record);
    let mut db = JournalDb::connect(&url, "fbx-exchange-restore", INSTALL_LEASE)
        .await
        .map_err(|e| format!("FBX_JOURNAL_URL: {e}; stop the exchange first"))?;
    let verify = async {
        let reader = fbx_io::ArchiveReader::connect(&url).await?;
        let now = UtcMicros::new(now_unix_millis().saturating_mul(1_000));
        if full {
            Box::pin(fbx_io::restore::audit(&mut db, &reader, &store, now)).await
        } else {
            Box::pin(fbx_io::restore::verify(
                &mut db,
                &reader,
                &store,
                now,
                MAX_RECORDS,
            ))
            .await
        }
    };
    let verified = if full {
        verify.await.map_err(|e| e.to_string())
    } else {
        match tokio::time::timeout(fbx_budget::RECOVERY_VERIFY_BOUND, verify).await {
            Ok(result) => result.map_err(|e| e.to_string()),
            Err(_) => Err("recovery verification exceeded 20 minutes".to_owned()),
        }
    };
    let released = db.release().await;
    let verified = verified?;
    released.map_err(|e| e.to_string())?;
    let records =
        verified.head.position.seq() - verified.from.map_or(0, |mark| mark.position.seq());
    println!(
        "{}",
        serde_json::json!({
            "checkpoint": verified.from.map(restore_checkpoint), "head": restore_checkpoint(verified.head),
            "records": records, "segments": verified.segments, "limit": (!full).then_some(MAX_RECORDS),
        })
    );
    Ok(ExitCode::SUCCESS)
}

async fn suspend_keys() -> Result<ExitCode, String> {
    let url = required("FBX_JOURNAL_URL")?;
    let keys_url = required("FBX_KEYS_URL")?;
    let master_file = required("FBX_MASTER_KEY_FILE")?;
    let master_hex = std::fs::read_to_string(&master_file)
        .map_err(|e| format!("FBX_MASTER_KEY_FILE {master_file}: {e}"))?;
    let master = MasterKey::from_bytes(hex_bytes("the master key", &master_hex)?);
    let db = JournalDb::connect(&url, "fbx-exchange-restore", INSTALL_LEASE)
        .await
        .map_err(|e| format!("FBX_JOURNAL_URL: {e}; stop the exchange first"))?;
    let generation = db
        .tail()
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "the journal is empty: nothing to recover".to_owned())?
        .position
        .generation()
        .get();
    db.release().await.map_err(|e| e.to_string())?;
    let (client, connection) =
        tokio::time::timeout(CONNECT_TIMEOUT, tokio_postgres::connect(&keys_url, NoTls))
            .await
            .map_err(|_e| "FBX_KEYS_URL: no answer in 5 s".to_owned())?
            .map_err(|e| format!("FBX_KEYS_URL: {e}"))?;
    tokio::spawn(connection);
    let suspended = Keys::new(client, master)
        .suspend_for_recovery(generation)
        .await
        .map_err(|e| format!("suspending the keys: {e}"))?;
    println!(
        "{}",
        serde_json::json!({"suspended": suspended, "generation": format!("{generation:032x}")})
    );
    Ok(ExitCode::SUCCESS)
}

enum KeyCommand {
    Create {
        account: Option<[u8; 16]>,
        scope: Scope,
        ranges: Vec<IpNet>,
    },
    Revoke([u8; 16]),
}

fn lower_hex_16(name: &str, value: &str) -> Result<[u8; 16], String> {
    if value.bytes().any(|b| b.is_ascii_uppercase()) || value.trim() != value {
        return Err(format!(
            "{name} must be 32 lower-case hex digits, not {value:?}"
        ));
    }
    hex_bytes(name, value)
        .map_err(|_e| format!("{name} must be 32 lower-case hex digits, not {value:?}"))
}

fn key_command(args: &[&str]) -> Result<KeyCommand, String> {
    match args {
        ["create", rest @ ..] => {
            let (mut account, mut scope, mut ranges) = (None, None, Vec::new());
            let mut rest = rest.iter();
            while let Some(&flag) = rest.next() {
                let &value = rest.next().ok_or_else(|| format!("{flag} needs a value"))?;
                match flag {
                    "--account" if account.is_none() => {
                        account = Some(if value == "new" {
                            None
                        } else {
                            Some(lower_hex_16("--account", value)?)
                        });
                    }
                    "--scope" if scope.is_none() => {
                        scope = Some(match value {
                            "trade" => Scope::Trade,
                            "read" => Scope::Read,
                            other => {
                                return Err(format!(
                                    "--scope must be trade or read, not {other:?}"
                                ));
                            }
                        });
                    }
                    "--range" => ranges.push(
                        value
                            .parse()
                            .map_err(|_e| format!("--range is not a CIDR range: {value:?}"))?,
                    ),
                    "--account" | "--scope" => return Err(format!("{flag} is given twice")),
                    other => {
                        return Err(format!(
                            "key create takes --account, --scope and --range, not {other:?}"
                        ));
                    }
                }
            }
            Ok(KeyCommand::Create {
                account: account.ok_or("key create needs --account new or --account <32 hex>")?,
                scope: scope.ok_or("key create needs --scope trade or --scope read")?,
                ranges,
            })
        }
        ["revoke", id] => Ok(KeyCommand::Revoke(lower_hex_16("the key id", id)?)),
        ["revoke"] => Err("key revoke needs a key id, 32 lower-case hex digits".to_owned()),
        ["revoke", _, extra, ..] => Err(format!("key revoke takes one key id, not {extra:?} too")),
        other => Err(format!(
            "key takes create or revoke, not {:?}",
            other.first().copied().unwrap_or("")
        )),
    }
}

async fn agent_clusters() -> Result<(), String> {
    if environment()? == "production" {
        return Err("the agent league is for test-money exchanges".to_owned());
    }
    let keys_url = required("FBX_KEYS_URL")?;
    let mut watched = tokio::task::JoinSet::new();
    let keys = Keys::new(
        connect(&keys_url, "FBX_KEYS_URL", &mut watched).await?,
        MasterKey::from_bytes([0; 32]),
    );
    for row in keys
        .agent_clusters()
        .await
        .map_err(|e| format!("FBX_KEYS_URL: {e}"))?
    {
        println!("{row}");
    }
    Ok(())
}

async fn feedback(args: &[&str]) -> Result<(), String> {
    let unlisted = match args {
        [] => true,
        ["--all"] => false,
        [other, ..] => {
            return Err(format!("feedback takes --all or nothing, not {other:?}"));
        }
    };
    let keys_url = required("FBX_KEYS_URL")?;
    let mut watched = tokio::task::JoinSet::new();
    let keys = Keys::new(
        key_store(&keys_url, &mut watched, false).await?.0,
        MasterKey::from_bytes([0; 32]),
    );
    let listed = keys
        .feedback(unlisted)
        .await
        .map_err(|e| format!("FBX_KEYS_URL: {e}"))?;
    for f in listed {
        println!(
            "{}",
            serde_json::json!({
                "id": f.id,
                "received_at": f.received_at,
                "identity": f.identity,
                "account": f.account,
                "view": f.view,
                "agent": f.agent,
                "may_reply": f.may_reply,
                "message": f.message,
            })
        );
    }
    Ok(())
}

async fn key(args: &[&str]) -> Result<(), String> {
    let environment = environment()?;
    if environment == "production" {
        return Err(
            "key is refused in production: production keys come from the page, which journals a \
             key's creation first (spec 1b, section 1)"
                .to_owned(),
        );
    }
    let command = key_command(args)?;
    let keys_url = required("FBX_KEYS_URL")?;
    let master_file = required("FBX_MASTER_KEY_FILE")?;
    let master_hex = std::fs::read_to_string(&master_file)
        .map_err(|e| format!("FBX_MASTER_KEY_FILE {master_file}: {e}"))?;
    let master = MasterKey::from_bytes(hex_bytes("the master key", &master_hex)?);
    let mut watched = tokio::task::JoinSet::new();
    let keys = Keys::new(key_store(&keys_url, &mut watched, false).await?.0, master);
    match command {
        KeyCommand::Create {
            account,
            scope,
            ranges,
        } => {
            let account = account_or_new(account, || rand::rng().random());
            let (id, secret) = keys
                .create_active(AccountId::new(u128::from_be_bytes(account)), scope, &ranges)
                .await
                .map_err(|e| format!("FBX_KEYS_URL: {e}"))?;
            println!(
                "{}",
                serde_json::json!({
                    "account": hex(&account),
                    "id": hex(&id),
                    "scope": if scope == Scope::Trade { "trade" } else { "read" },
                    "secret": hex(&secret),
                })
            );
        }
        KeyCommand::Revoke(id) => {
            let revoked = keys
                .revoke(id)
                .await
                .map_err(|e| format!("FBX_KEYS_URL: {e}"))?;
            if !revoked {
                return Err(format!("no key {}", hex(&id)));
            }
        }
    }
    Ok(())
}

/// The account a created key belongs to: `account` if given, else a new random id outside
/// `ff`, the ledgers' prefix (spec 1b section 1).
fn account_or_new(account: Option<[u8; 16]>, draw: impl FnMut() -> u128) -> [u8; 16] {
    account.unwrap_or_else(|| fbx_api::keys::outside_ledgers(draw).to_be_bytes())
}

async fn install() -> Result<(), String> {
    let admin_url = required("FBX_ADMIN_URL")?;
    let role = required("FBX_WRITER_ROLE")?;
    let password_file = required("FBX_WRITER_PASSWORD_FILE")?;
    let password = std::fs::read_to_string(&password_file)
        .map_err(|e| format!("FBX_WRITER_PASSWORD_FILE {password_file}: {e}"))?
        .trim()
        .to_owned();
    if password.is_empty() {
        return Err("FBX_WRITER_PASSWORD_FILE is empty".to_owned());
    }
    let bucket = required("FBX_BUCKET")?;
    let days = retention(&environment()?)?.bucket_days;
    let path_style = flag("FBX_S3_PATH_STYLE")?;
    let mut watched = tokio::task::JoinSet::new();
    let mut admin = connect(&admin_url, "FBX_ADMIN_URL", &mut watched).await?;
    let installed = admin
        .query_one(
            "SELECT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = $1), \
                    to_regclass('public.journal') IS NOT NULL",
            &[&role],
        )
        .await
        .map_err(|e| format!("the journal database: {e}"))?;
    let schema = fbx_io::install(&mut admin, &role, &password)
        .await
        .map_err(|e| format!("the journal database: {e}"))?;
    if let Some(line) = schema.ahead_line("journal") {
        println!("{line}");
    }
    if installed.get::<_, bool>(0) && installed.get::<_, bool>(1) {
        println!(
            "journal: already installed; migrations applied, writer role {role} brought up to date"
        );
    } else {
        println!("journal: installed, writer role {role}");
    }
    let s3 = s3_client(path_style, INSTALL_LEASE).await;
    make_bucket(&s3, &bucket, days).await
}

async fn make_bucket(s3: &aws_sdk_s3::Client, bucket: &str, days: i32) -> Result<(), String> {
    match s3.head_bucket().bucket(bucket).send().await {
        Ok(_) if has_retention(s3, bucket).await? => {
            check_retention(s3, bucket, days).await?;
            println!("bucket: already installed");
            return Ok(());
        }
        Ok(_) => {
            put_retention(s3, bucket, days).await?;
            check_retention(s3, bucket, days).await?;
            println!("bucket: finished, compliance retention {days} days");
            return Ok(());
        }
        Err(e) if e.raw_response().map(|r| r.status().as_u16()) == Some(404) => {}
        Err(e) => {
            return Err(format!(
                "bucket {bucket} could not be read: {}",
                aws_sdk_s3::error::DisplayErrorContext(&e)
            ));
        }
    }
    s3.create_bucket()
        .bucket(bucket)
        .object_lock_enabled_for_bucket(true)
        .send()
        .await
        .map_err(|e| format!("bucket {bucket}: {e}"))?;
    put_retention(s3, bucket, days).await?;
    check_retention(s3, bucket, days).await?;
    println!("bucket: installed, compliance retention {days} days");
    Ok(())
}

async fn put_retention(s3: &aws_sdk_s3::Client, bucket: &str, days: i32) -> Result<(), String> {
    use aws_sdk_s3::types::{
        DefaultRetention, ObjectLockConfiguration, ObjectLockEnabled, ObjectLockRetentionMode,
        ObjectLockRule,
    };
    s3.put_object_lock_configuration()
        .bucket(bucket)
        .object_lock_configuration(
            ObjectLockConfiguration::builder()
                .object_lock_enabled(ObjectLockEnabled::Enabled)
                .rule(
                    ObjectLockRule::builder()
                        .default_retention(
                            DefaultRetention::builder()
                                .mode(ObjectLockRetentionMode::Compliance)
                                .days(days)
                                .build(),
                        )
                        .build(),
                )
                .build(),
        )
        .send()
        .await
        .map_err(|e| format!("bucket {bucket} retention: {e}"))?;
    Ok(())
}

async fn has_retention(s3: &aws_sdk_s3::Client, bucket: &str) -> Result<bool, String> {
    use aws_sdk_s3::types::{ObjectLockConfiguration, ObjectLockEnabled, ObjectLockRule};
    let lock = s3
        .get_object_lock_configuration()
        .bucket(bucket)
        .send()
        .await
        .map_err(|e| format!("bucket {bucket}: {e}"))?;
    let lock = lock.object_lock_configuration();
    if lock.and_then(ObjectLockConfiguration::object_lock_enabled)
        != Some(&ObjectLockEnabled::Enabled)
    {
        return Err(format!("bucket {bucket} exists without Object Lock"));
    }
    Ok(lock
        .and_then(ObjectLockConfiguration::rule)
        .and_then(ObjectLockRule::default_retention)
        .is_some())
}

async fn check_retention(s3: &aws_sdk_s3::Client, bucket: &str, days: i32) -> Result<(), String> {
    use aws_sdk_s3::types::{
        DefaultRetention, ObjectLockConfiguration, ObjectLockEnabled, ObjectLockRetentionMode,
        ObjectLockRule,
    };
    let lock = s3
        .get_object_lock_configuration()
        .bucket(bucket)
        .send()
        .await
        .map_err(|e| format!("bucket {bucket}: {e}"))?;
    let lock = lock.object_lock_configuration();
    if lock.and_then(ObjectLockConfiguration::object_lock_enabled)
        != Some(&ObjectLockEnabled::Enabled)
    {
        return Err(format!("bucket {bucket} exists without Object Lock"));
    }
    let rule = lock
        .and_then(ObjectLockConfiguration::rule)
        .and_then(ObjectLockRule::default_retention);
    let mode = rule.and_then(DefaultRetention::mode);
    let held = rule.and_then(DefaultRetention::days);
    if mode != Some(&ObjectLockRetentionMode::Compliance) || held != Some(days) {
        return Err(format!(
            "bucket {bucket} has default retention {mode:?} for {held:?} days, not compliance for \
             {days}; install leaves an existing bucket's retention as it is"
        ));
    }
    Ok(())
}

async fn probe_chronyc(chronyc: &str) -> Result<(), String> {
    let deadline = tokio::time::Instant::now() + CHRONY_PROBE_FOR;
    loop {
        match read_chronyc(chronyc).await {
            Ok(_) => return Ok(()),
            Err(ChronyError::Broken(e)) => return Err(format!("FBX_CHRONYC {chronyc}: {e}")),
            Err(ChronyError::Unavailable(e)) => {
                if tokio::time::Instant::now() >= deadline {
                    return Err(format!(
                        "FBX_CHRONYC {chronyc}: no tracking line in 10 s: {e}"
                    ));
                }
                #[expect(
                    clippy::disallowed_methods,
                    reason = "retries chronyc every `CHRONY_EVERY` until it gives a tracking line or the 10 s bound ends"
                )]
                tokio::time::sleep(CHRONY_EVERY).await;
            }
        }
    }
}

fn watch_feedback_expiry(
    keys_url: &str,
    clock: Arc<SystemClock>,
    app: &App,
    finish_schema: bool,
    watched: &mut tokio::task::JoinSet<String>,
) {
    let keys_url = keys_url.to_owned();
    let handle = app.service_handle();
    watched.spawn(async move {
        handle.wait_until_recovered().await;
        if finish_schema {
            let mut opening = tokio::task::JoinSet::new();
            if let Err(why) = key_store(&keys_url, &mut opening, false).await {
                return format!("the key store upgrade after recovery: {why}");
            }
        }
        fbx_api::support::feedback_expiry(keys_url, clock, report_line).await;
        "the feedback expiry stopped".to_owned()
    });
}

async fn follow_chrony(clock: Arc<SystemClock>) {
    let mut every = tokio::time::interval(CHRONY_EVERY);
    every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut failing = false;
    loop {
        every.tick().await;
        match clock.refresh().await {
            Ok(()) => {
                if failing {
                    eprintln!("fbx-exchange: chrony_read_ok");
                    failing = false;
                }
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

async fn follow_feed(coinbase: Coinbase, feed: Arc<FixedFeed>, clock: Arc<SystemClock>) {
    let mut every = tokio::time::interval(FEED_EVERY);
    every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut state = "feed_read_ok";
    loop {
        every.tick().await;
        let (now, why) = take_fetch(coinbase.fetch().await, &feed, clock.now());
        if now != state {
            eprintln!("fbx-exchange: {now}{why}");
            state = now;
        }
    }
}

fn take_fetch(
    fetched: Result<Option<Quote>, FeedError>,
    feed: &FixedFeed,
    now: UtcMicros,
) -> (&'static str, String) {
    match fetched {
        Ok(Some(quote)) if feed.offer(quote, now) => ("feed_read_ok", String::new()),
        Ok(Some(quote)) => (
            "feed_read_failed",
            format!(": a quote that fails the reference checks: {quote:?}"),
        ),
        Ok(None) => (
            "feed_no_quote",
            ": the book is in an auction, missing a side, crossed or at zero".to_owned(),
        ),
        Err(e) => ("feed_read_failed", format!(": {e}")),
    }
}

async fn bind_and_announce(s: &Settings) -> Result<Vec<listeners::Bound>, String> {
    let mut addresses = vec![("FBX_LISTEN", s.listen, None)];
    for (role, tls) in s.listeners.roles.iter().zip(&s.listeners.tls) {
        addresses.push((role.name, role.address, Some(Arc::clone(tls))));
    }
    let listeners = listeners::bind(addresses).await?;
    let mut out = std::io::stdout().lock();
    for listener in &listeners {
        let _ = writeln!(
            out,
            "listening {} {}",
            listener.setting(),
            listener.address()
        );
    }
    Ok(listeners)
}

async fn wait_for_trusted_clock(clock: &SystemClock) {
    let mut since = tokio::time::Instant::now();
    while clock.health().is_fault() {
        if since.elapsed() >= LAUNCH_WAIT_LOG {
            eprintln!("fbx-exchange: launch_waits_for_trusted_clock");
            since = tokio::time::Instant::now();
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "the launch reads the clock every `CHRONY_EVERY` until chrony is trusted"
        )]
        tokio::time::sleep(CHRONY_EVERY).await;
    }
}

async fn connect(
    url: &str,
    what: &'static str,
    watched: &mut tokio::task::JoinSet<String>,
) -> Result<tokio_postgres::Client, String> {
    let (client, connection) =
        tokio::time::timeout(CONNECT_TIMEOUT, tokio_postgres::connect(url, NoTls))
            .await
            .map_err(|_e| format!("{what}: no answer in 5 s"))?
            .map_err(|e| format!("{what}: {e}"))?;
    watched.spawn(async move {
        match connection.await {
            Ok(()) => format!("{what}: the connection closed"),
            Err(e) => format!("{what}: the connection failed: {e}"),
        }
    });
    tokio::time::timeout(CONNECT_TIMEOUT, client.batch_execute(&database_limits()))
        .await
        .map_err(|_e| format!("{what}: no answer in 5 s"))?
        .map_err(|e| format!("{what}: {e}"))?;
    Ok(client)
}

async fn key_store(
    url: &str,
    watched: &mut tokio::task::JoinSet<String>,
    recovering: bool,
) -> Result<(tokio_postgres::Client, fbx_io::Schema), String> {
    let mut client = connect(url, "FBX_KEYS_URL", watched).await?;
    let install = async {
        if recovering {
            Keys::install_for_recovery(&mut client).await
        } else {
            Keys::install(&mut client).await
        }
    };
    let schema = tokio::time::timeout(INSTALL_TIMEOUT, install)
        .await
        .map_err(|_e| "FBX_KEYS_URL: the key store's schema was not installed in 15 s".to_owned())?
        .map_err(|e| format!("FBX_KEYS_URL: {e}"))?;
    Ok((client, schema))
}

fn app_config(s: &Settings) -> AppConfig {
    AppConfig {
        trusted_hop: TrustedHop::Loopback,
        requests_per_second: s.rate,
        key_management_burst: s.key_management_burst,
        key_management_per_minute: s.key_management_per_minute,
        withdrawal_burst: s.withdrawal_burst,
        withdrawal_per_minute: s.withdrawal_per_minute,
        peer_requests_per_second: s.peer_rate,
        faucet: s.faucet,
        make_keys: s.make_keys,
        sessions: s.kratos.as_ref().map(|(_, sessions)| sessions.clone()),
        daily: fbx_api::sign_up::Daily::default(),
        open_registration: s.open_registration,
        invites_enforced: s.registration_invites.is_some() && !s.open_registration,
        lookup_bound: fbx_budget::LOOKUP_BOUND,
        request_queue: fbx_budget::REQUEST_QUEUE,
    }
}

fn backup_source() -> Result<BackupSource, String> {
    match optional("FBX_BACKUP_POSITION", "verifier")?.as_str() {
        "primary" => Ok(BackupSource::Primary),
        "verifier" => Ok(BackupSource::Verifier(required("FBX_BACKUP_BUCKET")?)),
        _ => Err("FBX_BACKUP_POSITION must be primary or verifier".to_owned()),
    }
}

fn auth_proxy(
    kratos: Kratos,
    app: &App,
    invites: Option<std::path::PathBuf>,
    open: bool,
) -> Result<Proxy, String> {
    let proxy = Proxy::new(kratos, Arc::new(app.clone()))
        .map_err(|e| format!("FBX_KRATOS_PUBLIC_URL: {e}"))?;
    if open {
        proxy
            .with_open_registration(fbx_api::sign_up::Open::new(Arc::new(app.clone())))
            .map_err(|e| format!("FBX_OPEN_REGISTRATION: {e}"))
    } else if let Some(path) = invites {
        proxy
            .with_invites(path)
            .map_err(|e| format!("FBX_REGISTRATION_INVITES: {e}"))
    } else {
        Ok(proxy)
    }
}

/// The pilot's two bucket clients, kept so the take can ask the archive checks again.
struct PilotBuckets {
    primary: aws_sdk_s3::Client,
    replica: aws_sdk_s3::Client,
}

async fn archive_store(s: &Settings) -> Result<(SegmentStore, Option<PilotBuckets>), String> {
    let (s3, pilot) = if let Some((backup, primary_region, backup_region, _, _)) = &s.pilot {
        pilot_identity(
            &s.bucket,
            backup,
            primary_region,
            backup_region,
            s.path_style
                || setting("AWS_ENDPOINT_URL")?.is_some()
                || setting("AWS_ENDPOINT_URL_S3")?.is_some(),
        )?;
        let primary = pilot_s3_client(primary_region, s.lease).await?;
        let replica = pilot_s3_client(backup_region, s.lease).await?;
        (primary.clone(), Some(PilotBuckets { primary, replica }))
    } else {
        (s3_client(s.path_style, s.lease).await, None)
    };
    let store = SegmentStore::new(s3, &s.bucket)
        .with_body_limit(bucket_attempt(s.lease))
        .with_retention(s.retention.record)
        .with_beside(s.beside.clone());
    let store = match s.archive_expiry {
        Some(expiry) => store.with_expiry(expiry),
        None => store,
    };
    Ok((store, pilot))
}

/// The archive checks whose answer can change while a standby waits (plan 1zg section 5.1):
/// in the pilot, each bucket's identity, location, versioning and object lock, and the
/// primary's replication to the backup. They run before the lease and again after the take.
async fn check_archive(s: &Settings, pilot: Option<&PilotBuckets>) -> Result<(), String> {
    if let (
        Some(buckets),
        Some((backup, primary_region, backup_region, primary_account, backup_account)),
    ) = (pilot, &s.pilot)
    {
        check_pilot_bucket(&buckets.primary, &s.bucket, primary_region, primary_account).await?;
        check_pilot_bucket(&buckets.replica, backup, backup_region, backup_account).await?;
        check_pilot_replication(&buckets.primary, &s.bucket, backup, primary_account).await?;
    }
    Ok(())
}

fn pilot_identity(
    primary: &str,
    backup: &str,
    primary_region: &str,
    backup_region: &str,
    custom_endpoint: bool,
) -> Result<(), String> {
    if primary.is_empty()
        || backup.is_empty()
        || primary == backup
        || primary_region.is_empty()
        || backup_region.is_empty()
        || primary_region == backup_region
        || custom_endpoint
    {
        return Err("pilot requires distinct AWS buckets in distinct regions".to_owned());
    }
    Ok(())
}

fn check_listen(s: &Settings) -> Result<(), String> {
    if !s.listen.ip().is_loopback() {
        return Err(format!(
            "FBX_LISTEN {} is not a loopback address: the API is plain HTTP, served only to a \
             front on the same machine",
            s.listen
        ));
    }
    if environment()? == "production" {
        let roles = s
            .listeners
            .roles
            .iter()
            .map(|role| (format!("FBX_{}_LISTEN", role.name), role.address));
        for (setting, address) in std::iter::once(("FBX_LISTEN".to_owned(), s.listen)).chain(roles)
        {
            if address.port() == 0 {
                return Err(format!(
                    "{setting} {address} is on port 0, which production refuses: a free port is \
                     one the front, the firewall and the peers cannot reach"
                ));
            }
        }
    }
    Ok(())
}

fn launch_terms_refused(why: &str) -> ExitCode {
    eprintln!("fbx-exchange: {why}");
    ExitCode::from(LAUNCH_TERMS_REFUSED)
}

/// Runs one step of the terms read on a thread of its own, bounded by
/// `LAUNCH_TERMS_READ_BOUND`. The thread is not the runtime's, so a step still blocked in the
/// kernel when the bound runs out cannot hold the process's exit open (spec 1z section 2).
async fn bounded_read<T: Send + 'static>(
    step: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (done, answer) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("launch-terms".to_owned())
        .spawn(move || {
            let _ = done.send(step());
        })
        .map_err(|e| format!("{}: {e}", launch_terms::SETTING))?;
    tokio::time::timeout(fbx_budget::LAUNCH_TERMS_READ_BOUND, answer)
        .await
        .map_err(|_e| {
            format!(
                "{} was not read within {} ms",
                launch_terms::SETTING,
                fbx_budget::LAUNCH_TERMS_READ_BOUND.as_millis()
            )
        })?
        .map_err(|e| format!("{}: {e}", launch_terms::SETTING))?
}

async fn launch_terms_setting() -> Result<Option<fbx_journal::Custody>, String> {
    let Some(path) = setting(launch_terms::SETTING)? else {
        return Ok(None);
    };
    let path = std::path::PathBuf::from(path);
    let opened = bounded_read(move || launch_terms::open(&path)).await?;
    #[cfg(feature = "test-util")]
    pause_for_test("terms_read").await?;
    bounded_read(move || {
        #[cfg(feature = "test-util")]
        pause_here_for_test("terms_blocked")?;
        launch_terms::read(opened)
    })
    .await
    .map(Some)
}

/// The checks a start makes before it asks for the lease: the launch record and `terms`, the
/// backup position, and that the key store answers with a schema this release can run on (plan
/// 1zn: read only, so a refused start never takes the lease); its schema is installed only after the take,
/// so a standby never changes the live writer's key store. Their connections close after them, so a standby that
/// waits keeps none that can die; the take opens them again. Answers why `FBX_LAUNCH_TERMS` is
/// refused, if it is.
async fn checked_before_the_lease(
    s: &Settings,
    terms: Option<&fbx_journal::Custody>,
    backup: &BackupSource,
) -> Result<Result<(), String>, String> {
    let mut checking = tokio::task::JoinSet::new();
    let mut api_journal = connect(&s.journal_url, "FBX_JOURNAL_URL", &mut checking).await?;
    let launched = fbx_io::launch_record(&mut api_journal)
        .await
        .map_err(|e| format!("FBX_JOURNAL_URL: {e}"))?;
    let start = match launch_terms::judge(terms, launched.as_ref()) {
        Ok(start) => start,
        Err(why) => return Ok(Err(why)),
    };
    check_backup_position(start_launches_mainnet(launched.as_ref(), &start), backup)?;
    check_data_dir(
        start_launches_pilot_rules(launched.as_ref(), &start),
        s.data_dir_from,
    )?;
    let keys = connect(&s.keys_url, "FBX_KEYS_URL", &mut checking).await?;
    tokio::time::timeout(INSTALL_TIMEOUT, Keys::schema(&keys))
        .await
        .map_err(|_e| "FBX_KEYS_URL: the key store's schema was not read in 15 s".to_owned())?
        .map_err(|e| format!("FBX_KEYS_URL: {e}"))?;
    drop(keys);
    drop(api_journal);
    checking.shutdown().await;
    Ok(Ok(()))
}

/// One try for the writer lease: the leased journal, or `None` so a standby asks again (plan
/// 1zg section 5.1) while another process holds a live lease, when the take ran out its acquire
/// bound waiting on the lease row (`25P04`, C2d), or when the database connection failed (C2c).
/// A refused password, a missing schema or any other error ends the start. `seen` keeps the
/// holder the last `FB001` named for the takeover line. The leased journal comes with the
/// deadline of the steps after the take ([`take_deadline`]).
async fn try_lease(
    s: &Settings,
    seen: &mut Option<String>,
) -> Result<Option<(JournalDb, tokio::time::Instant)>, String> {
    #[cfg(feature = "test-util")]
    let taking = JournalDb::connect_held_for_test(
        &s.journal_url,
        &s.holder,
        s.lease,
        pause_for_test("take_acquired"),
    );
    #[cfg(not(feature = "test-util"))]
    let taking = JournalDb::connect_asked(&s.journal_url, &s.holder, s.lease);
    match tokio::time::timeout(LEASE_CONNECT_TIMEOUT, taking).await {
        Ok(Ok((db, asked))) => Ok(Some((db, take_deadline(asked)))),
        Ok(Err(e)) if e.is_held() => {
            *seen = e.held_by().map(str::to_owned);
            Ok(None)
        }
        Ok(Err(e)) if e.is_transaction_timeout() || e.is_connection() => Ok(None),
        Ok(Err(e)) => Err(format!("FBX_JOURNAL_URL: {e}")),
        Err(_elapsed) => Ok(None),
    }
}

/// Takes the writer lease. While another process holds it, this process is a standby (plan 1zg
/// slice 2): every listener answers [`unavailable::holding`] in [`State::Standby`], and it asks
/// again every [`fbx_budget::ACQUIRE_POLL`] until the lease is free. At the take the listeners
/// stop answering; requests then wait in the sockets' queues until the writer serves them.
/// Answers the leased journal and the deadline of every step after the take:
/// `TAKEOVER_CONNECT_BOUND` from the moment just before the lease was asked for, so the
/// connect's own statements after the acquisition count against it.
async fn standby(
    s: &Settings,
    bound: &[listeners::Bound],
) -> Result<(JournalDb, tokio::time::Instant), StartEnded> {
    let mut seen = None;
    if let Some(taken) = try_lease(s, &mut seen).await? {
        return Ok(taken);
    }
    eprintln!("standby: holder {} waits for the writer lease", s.holder);
    let waited = tokio::time::Instant::now();
    let held = bound
        .iter()
        .map(listeners::Bound::try_clone)
        .collect::<Result<Vec<_>, _>>()?;
    let routers = vec![unavailable::holding(State::Standby); held.len()];
    let (taken, take) = tokio::sync::oneshot::channel::<()>();
    let holding = listeners::serve(held, routers, async move {
        let _: Result<(), _> = take.await;
        Ok(())
    });
    tokio::pin!(holding);
    let asking = async {
        loop {
            #[expect(
                clippy::disallowed_methods,
                reason = "a standby asks for the lease every `ACQUIRE_POLL`"
            )]
            tokio::time::sleep(fbx_budget::ACQUIRE_POLL).await;
            if let Some(taken) = try_lease(s, &mut seen).await? {
                return Ok::<_, String>(taken);
            }
        }
    };
    let (db, deadline) = tokio::select! {
        served = &mut holding => {
            return Err(StartEnded::Failed(
                served.err().unwrap_or_else(|| "the standby listeners stopped".to_owned()),
            ));
        }
        db = asking => db?,
    };
    let _: Result<(), ()> = taken.send(());
    by(deadline, "the standby listeners' stop", holding).await?;
    eprintln!(
        "takeover: epoch {} from {} by {} after {} ms",
        db.epoch(),
        seen.as_deref().unwrap_or("an unknown holder"),
        s.holder,
        waited.elapsed().as_millis()
    );
    Ok((db, deadline))
}

/// The deadline of the steps after the take: `TAKEOVER_CONNECT_BOUND` from `asked`, the moment
/// just before the lease was asked for ([`JournalDb::connect_asked`]). The lease cannot have
/// been acquired earlier, so the deadline never overstates the time left; the database's own
/// acquisition time is read on another clock and could (plan 1zg section 5.1).
fn take_deadline(asked: tokio::time::Instant) -> tokio::time::Instant {
    asked + TAKEOVER_CONNECT_TIMEOUT
}

/// Why a start ended after it asked for the writer lease (plan 1zg section 5.1).
enum StartEnded {
    /// A step after the take was not done within `TAKEOVER_CONNECT_BOUND` of the lease's
    /// acquisition. The lease is left to lapse, not released: the release is a call on the same
    /// journal connection whose step may be the one that is late, so it could not be bounded
    /// inside the deadline. That keeps the property: this process started no writer and wrote
    /// nothing under its epoch, it exits at once and its sessions close with it, a successor
    /// takes only once the lease has expired and under the next epoch, and any write still
    /// sent under this epoch is fenced at commit.
    Late(&'static str),
    /// A step failed or a check refused, as the text says.
    Failed(String),
}

impl From<String> for StartEnded {
    fn from(why: String) -> Self {
        Self::Failed(why)
    }
}

impl From<StartEnded> for String {
    fn from(ended: StartEnded) -> Self {
        match ended {
            StartEnded::Late(step) => format!(
                "after the take: {step}: not done within {} ms of the take; the lease is left \
                 to lapse",
                TAKEOVER_CONNECT_TIMEOUT.as_millis()
            ),
            StartEnded::Failed(why) => why,
        }
    }
}

/// Runs `step`, one of the steps after the take, in the time left before `deadline`.
async fn by<T>(
    deadline: tokio::time::Instant,
    step: &'static str,
    work: impl Future<Output = Result<T, String>>,
) -> Result<T, StartEnded> {
    tokio::time::timeout_at(deadline, work)
        .await
        .map_err(|_elapsed| StartEnded::Late(step))?
        .map_err(StartEnded::Failed)
}

/// Takes the writer lease, as a standby while another holds it, and judges `terms` again on
/// what the journal holds under it, before anything is written (spec 1z section 3). Answers the
/// leased journal, how the writer starts and the deadline of the steps after the take, or, with
/// the lease released, why `FBX_LAUNCH_TERMS` is refused.
async fn leased(
    s: &Settings,
    terms: Option<&fbx_journal::Custody>,
    backup: &BackupSource,
    bound: &[listeners::Bound],
) -> Result<Result<(JournalDb, launch_terms::Start, tokio::time::Instant), String>, StartEnded> {
    let (db, deadline) = standby(s, bound).await?;
    let launched = by(deadline, "the launch record read", async {
        #[cfg(feature = "test-util")]
        pause_for_test("take_record").await?;
        let launched = db
            .record_at(1)
            .await
            .map_err(|e| format!("FBX_JOURNAL_URL: {e}"))?;
        Ok::<_, String>(launched)
    })
    .await?;
    let start = match launch_terms::judge(terms, launched.as_ref()) {
        Ok(start) => start,
        Err(why) => {
            released_by(db, deadline).await?;
            return Ok(Err(why));
        }
    };
    check_backup_position(start_launches_mainnet(launched.as_ref(), &start), backup)?;
    check_data_dir(
        start_launches_pilot_rules(launched.as_ref(), &start),
        s.data_dir_from,
    )?;
    Ok(Ok((db, start, deadline)))
}

/// Releases the lease at a refusal reached within `deadline`, in the time left before it: a
/// release still running at the deadline is dropped and the lease is left to lapse (plan 1zg
/// section 5.1).
async fn released_by(db: JournalDb, deadline: tokio::time::Instant) -> Result<(), StartEnded> {
    by(deadline, "the lease release", async {
        #[cfg(feature = "test-util")]
        pause_for_test("take_release").await?;
        db.release()
            .await
            .map_err(|e| format!("FBX_JOURNAL_URL: {e}"))
    })
    .await
}

/// After the take, opens the API journal and key store connections, installs the key store's
/// schema and asks the archive checks again, each in the time left before `deadline` (plan 1zg
/// section 5.1). Either step late ends the start as late, an archive refusal included, so no
/// release is sent after the deadline; a refusal of either with both steps ended in time, a
/// key store that cannot be installed included (plan 1zn), releases the lease in the time left.
async fn opened_after_the_take(
    s: &Settings,
    pilot: Option<&PilotBuckets>,
    (db, deadline): (JournalDb, tokio::time::Instant),
    watched: &mut tokio::task::JoinSet<String>,
    recovering: bool,
) -> Result<
    (
        JournalDb,
        tokio_postgres::Client,
        tokio_postgres::Client,
        bool,
    ),
    StartEnded,
> {
    let (opened, archive) = tokio::join!(
        by(deadline, "FBX_JOURNAL_URL and FBX_KEYS_URL", async {
            #[cfg(feature = "test-util")]
            pause_for_test("take_connect").await?;
            let api_journal = connect(&s.journal_url, "FBX_JOURNAL_URL", watched).await?;
            let (keys_db, schema) = key_store(&s.keys_url, watched, recovering).await?;
            if let Some(line) = schema.ahead_line("key store") {
                println!("{line}");
            }
            let finish_schema = recovering && schema.database.is_none_or(|v| v < schema.release);
            Ok::<_, String>((api_journal, keys_db, finish_schema))
        }),
        by(deadline, "the archive checks", check_archive(s, pilot))
    );
    match (archive, opened) {
        (Err(late @ StartEnded::Late(_)), _) | (_, Err(late @ StartEnded::Late(_))) => Err(late),
        (Err(StartEnded::Failed(why)), _) | (Ok(()), Err(StartEnded::Failed(why))) => {
            released_by(db, deadline)
                .await
                .map_err(|ended| match ended {
                    StartEnded::Failed(e) => {
                        StartEnded::Failed(format!("after the take: {why}; {e}"))
                    }
                    late @ StartEnded::Late(_) => late,
                })?;
            Err(StartEnded::Failed(format!("after the take: {why}")))
        }
        (Ok(()), Ok((api_journal, keys_db, finish_schema))) => {
            Ok((db, api_journal, keys_db, finish_schema))
        }
    }
}

/// The clock trust check after the take, in the time left before `deadline`, then the clock's
/// health: a clock that lost its trust while the lease was taken ends the start.
async fn trusted_after_the_take(
    db: &mut JournalDb,
    clock: &SystemClock,
    deadline: tokio::time::Instant,
) -> Result<(), StartEnded> {
    by(deadline, "the clock trust check", async {
        check_trust(db, clock)
            .await
            .map_err(|e| format!("FBX_JOURNAL_URL: {e}"))
    })
    .await?;
    if clock.health().is_fault() {
        return Err(StartEnded::Failed(
            "the clock lost its trust while the lease was taken".to_owned(),
        ));
    }
    Ok(())
}

/// The format-2 step's input (spec 1zzk rules 63 and 65): refused as `mode` in production,
/// where the faucet is off, else the step file in the data directory, read as `FBX_LAUNCH_TERMS`
/// is (no link followed, a regular file of the process's user with no group or other access, at
/// most [`fbx_budget::LAUNCH_TERMS_MAX`] bytes), or refused as `step-file` naming why, and
/// refused as `step-hash` unless its bytes hash to `hash`, the setting's SHA-256.
fn format2_step_file(
    s: &Settings,
    hash: &str,
) -> Result<fbx_server::Format2Step, (&'static str, String)> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    if !s.faucet {
        return Err((
            "mode",
            "the exchange runs in production, where the faucet is off; the step is for a test-money exchange"
                .to_owned(),
        ));
    }
    let path = s.data_dir.join(fbx_server::STEP_FILE);
    let shown = path.display().to_string();
    let refused = |why: String| ("step-file", why);
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&path)
        .map_err(|e| {
            refused(match (e.kind(), e.raw_os_error()) {
                (std::io::ErrorKind::NotFound, _) => format!("no file at {shown}"),
                (_, Some(libc::ELOOP)) => {
                    format!("{shown} is a symbolic link, which is not followed")
                }
                _ => format!("{shown}: {e}"),
            })
        })?;
    let metadata = file
        .metadata()
        .map_err(|e| refused(format!("{shown}: {e}")))?;
    let size = launch_terms::check_descriptor(&metadata, rustix::process::geteuid().as_raw())
        .map_err(|e| refused(format!("{shown} {e}")))?;
    let max = u64::try_from(fbx_budget::LAUNCH_TERMS_MAX).map_err(|e| refused(e.to_string()))?;
    let mut bytes = Vec::new();
    file.take(max.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| refused(format!("{shown}: {e}")))?;
    if u64::try_from(bytes.len()).ok() != Some(size) {
        return Err(refused(format!(
            "{shown} changed while it was read: {} bytes, not {size}",
            bytes.len()
        )));
    }
    let got = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&bytes));
    if got != hash {
        return Err((
            "step-hash",
            format!("{shown} hashes to {got}, not the FBX_FORMAT2_STEP value {hash}"),
        ));
    }
    fbx_server::Format2Step::parse(&bytes).map_err(|e| refused(format!("{shown}: {e}")))
}

async fn start_writer(
    db: JournalDb,
    store: SegmentStore,
    clock: &Arc<SystemClock>,
    start: launch_terms::Start,
    steps: fbx_server::Steps,
) -> Result<Writer, String> {
    let generation = Generation::new(rand::rng().random());
    let (now, health) = clock.reading();
    let error_ns = health.outcome_error_ns();
    let stamps = Arc::clone(clock);
    let stamp = move || {
        let (now, health) = stamps.reading();
        health.synced.then_some((now, health.error_ns))
    };
    match start {
        launch_terms::Start::AsBefore if steps.format3 || steps.format2.is_some() => {
            Writer::start_with_steps_stamped(db, store, generation, now, error_ns, stamp, steps)
                .await
        }
        launch_terms::Start::AsBefore => {
            Writer::start_stamped(db, store, generation, now, error_ns, stamp).await
        }
        launch_terms::Start::Launch(terms) => {
            Writer::start_format_2_stamped(db, store, generation, now, error_ns, *terms, stamp)
                .await
        }
    }
    .map_err(|e| format!("the writer: {e}"))
}

fn followers(
    clock: &Arc<SystemClock>,
    coinbase: Coinbase,
) -> (tokio::task::JoinSet<String>, Arc<FixedFeed>) {
    let mut watched = tokio::task::JoinSet::new();
    let chrony = Arc::clone(clock);
    watched.spawn(async move {
        follow_chrony(chrony).await;
        "the chrony follower stopped".to_owned()
    });
    let feed = Arc::new(FixedFeed::new(None));
    let (quotes, feed_clock) = (Arc::clone(&feed), Arc::clone(clock));
    watched.spawn(async move {
        follow_feed(coinbase, quotes, feed_clock).await;
        "the feed follower stopped".to_owned()
    });
    (watched, feed)
}

/// The live writer's limits on new orders from the settings, `FBX_ACCOUNT_OPEN_MAX`,
/// `FBX_BOOK_OPEN_MAX`, `FBX_ACCOUNT_ORDER_MAX` and `FBX_ORDER_WINDOW` (plan 1zu sections 10 and
/// 13; plan 1zz R); replay never applies them.
fn live_limits(writer: &mut Writer, s: &Settings) {
    writer.set_account_open_max(s.account_open_max);
    if let Some(max) = s.book_open_max {
        writer.set_book_open_max(max);
    }
    writer.set_account_order_max(Some(s.account_order_max));
    writer.set_order_window(s.order_window);
}

/// Sets the live writer's limits and snapshot form from the settings and prints what its start
/// began from.
fn started(writer: &mut Writer, s: &Settings) {
    live_limits(writer, s);
    writer.set_compressed_snapshots(s.compressed_snapshots);
    writer.set_pruned_snapshots(s.pruned_snapshots);
    eprintln!("{}", start_line(writer));
    eprintln!(
        "snapshots: pruned {}",
        if writer.pruned_snapshots() {
            "on"
        } else {
            "off"
        }
    );
}

/// What the start began from and passed over, and how it writes snapshots (plan 1zz S1).
fn start_line(writer: &Writer) -> String {
    let from = writer.restored_from().map_or_else(
        || "the launch".to_owned(),
        |at| format!("the snapshot at {at}"),
    );
    let passed = writer.passed_over();
    let each: Vec<String> = passed
        .iter()
        .map(|(at, why)| format!("{at} ({why})"))
        .collect();
    let detail = if each.is_empty() {
        String::new()
    } else {
        format!(": {}", each.join("; "))
    };
    let form = if writer.compressed_snapshots() {
        "on"
    } else {
        "off"
    };
    format!(
        "start: from {from}, {} passed over{detail}; compressed snapshots {form}",
        passed.len()
    )
}

#[expect(clippy::too_many_lines, reason = "one start-up sequence")]
async fn run() -> Result<ExitCode, String> {
    let s = Settings::from_env()?;
    let public_origin = setting("FBX_PAGE_ORIGIN")?
        .map(|_| page_origin())
        .transpose()?;
    let backup = backup_source()?;
    check_listen(&s)?;
    let terms = match launch_terms_setting().await {
        Ok(terms) => terms,
        Err(why) => return Ok(launch_terms_refused(&why)),
    };
    let service = ServiceConfig {
        seal_interval: s.seal_interval,
        custody_lease: fbx_budget::CUSTODY_LEASE,
    };
    service
        .check()
        .map_err(|e| format!("FBX_SEAL_INTERVAL_MS: {e}"))?;
    let mut coinbase = Coinbase::new(&s.feed_url).map_err(|e| format!("FBX_FEED_URL: {e}"))?;
    if let Some(pem) = &s.feed_ca {
        coinbase =
            Coinbase::with_roots(&s.feed_url, pem).map_err(|e| format!("FBX_FEED_CA: {e}"))?;
    }
    probe_chronyc(&s.chronyc).await?;
    let clock = Arc::new(SystemClock::from_chronyc(
        s.chronyc.clone(),
        READING_MAX_AGE,
    ));
    let (mut watched, feed) = followers(&clock, coinbase);
    let (store, pilot) = archive_store(&s).await?;
    check_archive(&s, pilot.as_ref()).await?;
    let walk_store = store.clone();
    wait_for_trusted_clock(&clock).await;
    let listeners = bind_and_announce(&s).await?;
    if let Err(why) = checked_before_the_lease(&s, terms.as_ref(), &backup).await? {
        return Ok(launch_terms_refused(&why));
    }
    #[cfg(feature = "test-util")]
    pause_for_test("pre_lease").await?;
    let (db, start, deadline) =
        match Box::pin(leased(&s, terms.as_ref(), &backup, &listeners)).await? {
            Ok(leased) => leased,
            Err(why) => return Ok(launch_terms_refused(&why)),
        };
    let recovering = fbx_api::recovery::pending(&s.data_dir)
        .map_err(|e| format!("checking the FBX_DATA_DIR recovery marker: {e}"))?;
    let (mut db, api_journal, keys_db, finish_schema) = Box::pin(opened_after_the_take(
        &s,
        pilot.as_ref(),
        (db, deadline),
        &mut watched,
        recovering,
    ))
    .await?;
    trusted_after_the_take(&mut db, &clock, deadline).await?;
    let epoch = db.epoch();
    let steps = fbx_server::Steps {
        format2: s
            .format2_step
            .as_deref()
            .map(|hash| format2_step_file(&s, hash)),
        format3: s.format3_switch,
    };
    let mut writer = Box::pin(start_writer(db, store, &clock, start, steps))
        .await?
        .with_archive_breach_marker(&s.data_dir)
        .map_err(|e| format!("FBX_DATA_DIR: {e}"))?;
    started(&mut writer, &s);
    let recovery = Recovery::of(&s, &writer);
    let config = app_config(&s);
    let keys = Box::pin(fenced_keys(
        keys_db,
        s.master,
        writer.head().generation().get(),
        epoch,
    ))
    .await?;
    let walk_clock = Arc::clone(&clock);
    let app = App::start_with_recovery(
        writer,
        Arc::clone(&clock),
        feed,
        service,
        Startup {
            keys,
            journal: api_journal,
            config,
            backup,
        },
        recovering,
    )
    .await?;
    if let Some(origin) = public_origin {
        app.configure_public_origin(origin);
    }
    if s.faucet {
        app.configure_leaderboard(
            s.leaderboard_rules,
            s.journal_url.clone(),
            s.keys_url.clone(),
        );
    }
    let walk =
        held_for_test(app.archive_walk(s.journal_url.clone(), walk_store, walk_clock, report_line));
    app.telemetry();
    watch_feedback_expiry(&s.keys_url, clock, &app, finish_schema, &mut watched);
    let kratos = s
        .kratos
        .map(|(kratos, _)| (kratos, s.registration_invites, s.open_registration));
    serve(
        kratos,
        (s.listeners, recovery),
        listeners,
        app,
        watched,
        walk,
    )
    .await
    .map(|()| ExitCode::SUCCESS)
}

/// The archive walk, held first at the `archive_walk` test stop point.
#[cfg(feature = "test-util")]
fn held_for_test(
    walk: impl Future<Output = String> + Send + 'static,
) -> impl Future<Output = String> + Send + 'static {
    Box::pin(async move {
        if let Err(e) = pause_for_test("archive_walk").await {
            return e;
        }
        walk.await
    })
}

/// The archive walk as it is: no test stop point outside `test-util` builds.
#[cfg(not(feature = "test-util"))]
const fn held_for_test<W>(walk: W) -> W {
    walk
}

/// Waits at `point` when `FBX_TEST_PAUSE` names it, as one or more `<point>:<fifo>` separated by
/// commas: the binary opens the FIFO to read, which waits for a writer, and goes on once the
/// writer closes it. The wait is on a thread of its own, not the runtime's, so a bound that runs
/// out while the binary is held there can still end the process. Built for tests only.
#[cfg(feature = "test-util")]
async fn pause_for_test(point: &'static str) -> Result<(), String> {
    let (done, paused) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("test-pause".to_owned())
        .spawn(move || {
            let _ = done.send(pause_here_for_test(point));
        })
        .map_err(|e| format!("FBX_TEST_PAUSE: {e}"))?;
    paused.await.map_err(|e| format!("FBX_TEST_PAUSE: {e}"))?
}

/// [`pause_for_test`] on the calling thread, for a stop point inside a blocking step.
#[cfg(feature = "test-util")]
fn pause_here_for_test(point: &str) -> Result<(), String> {
    use std::io::Read;
    let Some(value) = setting("FBX_TEST_PAUSE")? else {
        return Ok(());
    };
    for one in value.split(',') {
        let (at, fifo) = one
            .split_once(':')
            .ok_or_else(|| format!("FBX_TEST_PAUSE {value} is not <point>:<fifo>[,...]"))?;
        if at == point {
            let mut held = Vec::new();
            return std::fs::File::open(fifo)
                .and_then(|mut file| file.read_to_end(&mut held))
                .map(|_| ())
                .map_err(|e| format!("FBX_TEST_PAUSE {fifo}: {e}"));
        }
    }
    Ok(())
}

struct Recovery {
    data_dir: std::path::PathBuf,
    pilot_rules: bool,
    rails: Vec<String>,
    operator_listener: bool,
}

impl Recovery {
    fn of(s: &Settings, writer: &Writer) -> Self {
        Self {
            data_dir: s.data_dir.clone(),
            pilot_rules: writer.mainnet(),
            rails: writer.custody_rails().into_iter().map(|r| r.id).collect(),
            operator_listener: s.listeners.roles.iter().any(|role| role.name == "OPERATOR"),
        }
    }
}

async fn serve(
    kratos: Option<(Kratos, Option<std::path::PathBuf>, bool)>,
    (settings, recovery): (ListenerSettings, Recovery),
    listeners: Vec<listeners::Bound>,
    app: App,
    mut watched: tokio::task::JoinSet<String>,
    walk: impl Future<Output = String> + Send + 'static,
) -> Result<(), String> {
    let public = if let Some((kratos, invites, open)) = kratos {
        let proxy = auth_proxy(kratos, &app, invites, open)?;
        app.start_competition_import(proxy.clone());
        app.router().merge(proxy.router())
    } else {
        app.router()
    };
    let guard = fbx_api::recovery::Guard::new(
        &recovery.data_dir,
        recovery.pilot_rules,
        recovery.rails,
        recovery.operator_listener,
        app.service_handle(),
    )?;
    let routers = listeners::routers(
        guard.public(public),
        settings.roles.into_iter().map(|role| role.name),
        &guard.custody(fbx_api::internal::custody_api(app.service_handle())),
        &guard.operator(fbx_api::internal::operator_api(app.service_handle())),
        &guard.verifier(fbx_api::internal::verifier_api(app.service_handle())),
    )?;
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .map_err(|e| format!("shutdown signal: {e}"))?;
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
        .map_err(|e| format!("shutdown signal: {e}"))?;
    listeners::serve(listeners, routers, async {
        #[cfg(feature = "test-util")]
        pause_for_test("serving").await?;
        let handle = app.service_handle();
        watched.spawn(async move {
            handle.wait_until_recovered().await;
            format!("the archive walk ended: {}", walk.await)
        });
        tokio::select! {
            _ = interrupt.recv() => app.shutdown().await,
            _ = terminate.recv() => app.shutdown().await,
            cause = app.stopped() => Err(format!("the writer stopped: {cause}")),
            ended = watched.join_next() => Err(match ended {
                Some(Ok(why)) => why,
                Some(Err(e)) => format!("a watched task failed: {e}"),
                None => "no watched task is left".to_owned(),
            }),
        }
    })
    .await
}

async fn fenced_keys(
    client: tokio_postgres::Client,
    master: MasterKey,
    generation: u128,
    epoch: i64,
) -> Result<Keys, String> {
    let keys = Keys::with_fence(client, master, Fence { generation, epoch });
    keys.advance_fence()
        .await
        .map_err(|e| format!("the key fence: {e}"))?;
    Ok(keys)
}

fn database_limits() -> String {
    let bound = fbx_budget::SESSION_BOUND.as_millis();
    format!(
        "SET statement_timeout = '{bound}ms'; SET lock_timeout = '{bound}ms'; \
         SET transaction_timeout = '{bound}ms'"
    )
}

fn bucket_attempt(lease: Duration) -> Duration {
    fbx_budget::bucket_attempt(lease)
}

/// The S3 client for a pilot bucket in `region`, on that region's AWS endpoint. In a
/// `test-util` build `FBX_TEST_PILOT_S3_ENDPOINT`, when set, names a stand-in that answers the
/// bucket checks' calls instead, path-style (plan 1zg C2b').
async fn pilot_s3_client(region: &str, lease: Duration) -> Result<aws_sdk_s3::Client, String> {
    if region.is_empty()
        || !region
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err("invalid AWS region".to_owned());
    }
    let endpoint = format!("https://s3.{region}.amazonaws.com");
    #[cfg(feature = "test-util")]
    let (endpoint, path_style) = match setting("FBX_TEST_PILOT_S3_ENDPOINT")? {
        Some(stand_in) => (stand_in, true),
        None => (endpoint, false),
    };
    #[cfg(not(feature = "test-util"))]
    let path_style = false;
    let sdk = aws_config::defaults(BehaviorVersion::latest()).load().await;
    let attempt = bucket_attempt(lease);
    Ok(aws_sdk_s3::Client::from_conf(
        aws_sdk_s3::config::Builder::from(&sdk)
            .region(aws_sdk_s3::config::Region::new(region.to_owned()))
            .endpoint_url(endpoint)
            .force_path_style(path_style)
            .timeout_config(
                aws_sdk_s3::config::timeout::TimeoutConfig::builder()
                    .operation_attempt_timeout(attempt)
                    .read_timeout(attempt)
                    .operation_timeout(fbx_budget::bucket_call(lease))
                    .build(),
            )
            .build(),
    ))
}

async fn check_pilot_bucket(
    client: &aws_sdk_s3::Client,
    bucket: &str,
    region: &str,
    account: &str,
) -> Result<(), String> {
    if account.len() != 12 || !account.bytes().all(|b| b.is_ascii_digit()) {
        return Err("invalid AWS bucket account ID".to_owned());
    }
    client
        .head_bucket()
        .bucket(bucket)
        .expected_bucket_owner(account)
        .send()
        .await
        .map_err(|e| format!("bucket {bucket}: {e}"))?;
    let location = client
        .get_bucket_location()
        .bucket(bucket)
        .expected_bucket_owner(account)
        .send()
        .await
        .map_err(|e| format!("bucket {bucket} location: {e}"))?;
    let actual = location
        .location_constraint()
        .map_or("us-east-1", |v| v.as_str());
    if actual != region {
        return Err(format!("bucket {bucket} is in {actual}, expected {region}"));
    }
    let versioning = client
        .get_bucket_versioning()
        .bucket(bucket)
        .expected_bucket_owner(account)
        .send()
        .await
        .map_err(|e| format!("bucket {bucket} versioning: {e}"))?;
    if !pilot_versioning_valid(versioning.status()) {
        return Err(format!("bucket {bucket} versioning is not enabled"));
    }
    let lock = client
        .get_object_lock_configuration()
        .bucket(bucket)
        .expected_bucket_owner(account)
        .send()
        .await
        .map_err(|e| format!("bucket {bucket} lock: {e}"))?;
    if !pilot_lock_valid(lock.object_lock_configuration()) {
        return Err(format!("bucket {bucket} has inadequate default retention"));
    }
    Ok(())
}

fn pilot_versioning_valid(status: Option<&aws_sdk_s3::types::BucketVersioningStatus>) -> bool {
    status == Some(&aws_sdk_s3::types::BucketVersioningStatus::Enabled)
}

fn pilot_lock_valid(config: Option<&aws_sdk_s3::types::ObjectLockConfiguration>) -> bool {
    use aws_sdk_s3::types::{ObjectLockEnabled, ObjectLockRetentionMode};
    let Some(config) = config else {
        return false;
    };
    let Some(retention) = config.rule().and_then(|r| r.default_retention()) else {
        return false;
    };
    let days = retention
        .days()
        .and_then(|d| u64::try_from(d).ok())
        .and_then(|d| d.checked_mul(fbx_budget::RETENTION_DAY.as_secs()));
    let years = retention
        .years()
        .is_some_and(|y| y >= fbx_budget::RECORD_RETENTION_YEARS);
    config.object_lock_enabled() == Some(&ObjectLockEnabled::Enabled)
        && (retention.days().is_some() != retention.years().is_some())
        && retention.mode() == Some(&ObjectLockRetentionMode::Compliance)
        && (days.is_some_and(|d| d >= fbx_budget::RECORD_RETENTION.as_secs()) || years)
}

async fn check_pilot_replication(
    client: &aws_sdk_s3::Client,
    bucket: &str,
    backup: &str,
    account: &str,
) -> Result<(), String> {
    let result = client
        .get_bucket_replication()
        .bucket(bucket)
        .expected_bucket_owner(account)
        .send()
        .await
        .map_err(|e| format!("bucket {bucket} replication: {e}"))?;
    if !pilot_replication_valid(result.replication_configuration(), backup) {
        return Err(format!(
            "bucket {bucket} has no complete replication rule for {backup}"
        ));
    }
    Ok(())
}

fn pilot_replication_valid(
    config: Option<&aws_sdk_s3::types::ReplicationConfiguration>,
    backup: &str,
) -> bool {
    use aws_sdk_s3::types::{MetricsStatus, ReplicationRuleStatus, ReplicationTimeStatus};
    let arn = format!("arn:aws:s3:::{backup}");
    config.is_some_and(|config| {
        !config.role().is_empty()
            && config
                .rules()
                .iter()
                .filter(|rule| {
                    rule.status() == &ReplicationRuleStatus::Enabled
                        && rule
                            .destination()
                            .is_some_and(|destination| destination.bucket() == arn)
                })
                .count()
                == 1
            && config.rules().iter().any(|rule| {
                let all = rule.filter().is_some_and(|f| {
                    f.prefix() == Some("") && f.tag().is_none() && f.and().is_none()
                });
                rule.status() == &ReplicationRuleStatus::Enabled
                    && all
                    && rule.destination().is_some_and(|destination| {
                        destination.bucket() == arn
                            && destination.replication_time().is_some_and(|r| {
                                r.status() == &ReplicationTimeStatus::Enabled
                                    && r.time()
                                        .and_then(aws_sdk_s3::types::ReplicationTimeValue::minutes)
                                        == Some(fbx_budget::REPLICATION_TIME_MINUTES)
                            })
                            && destination.metrics().is_some_and(|m| {
                                m.status() == &MetricsStatus::Enabled
                                    && m.event_threshold()
                                        .and_then(aws_sdk_s3::types::ReplicationTimeValue::minutes)
                                        == Some(fbx_budget::REPLICATION_TIME_MINUTES)
                            })
                    })
            })
    })
}

async fn s3_client(path_style: bool, lease: Duration) -> aws_sdk_s3::Client {
    let attempt = bucket_attempt(lease);
    let call = fbx_budget::bucket_call(lease);
    let sdk = aws_config::defaults(BehaviorVersion::latest()).load().await;
    aws_sdk_s3::Client::from_conf(
        aws_sdk_s3::config::Builder::from(&sdk)
            .force_path_style(path_style)
            .timeout_config(
                aws_sdk_s3::config::timeout::TimeoutConfig::builder()
                    .operation_attempt_timeout(attempt)
                    .read_timeout(attempt)
                    .operation_timeout(call)
                    .build(),
            )
            .build(),
    )
}

#[cfg(test)]
mod tests {
    use super::{CHRONY_EVERY, READING_MAX_AGE, connect, lease_ms, take_fetch};

    #[test]
    fn key_create_new_draws_again_while_the_account_starts_with_ff() {
        let mut draws = [0xff01_u128 << 112, u128::MAX, 0xfe_u128 << 120, 7].into_iter();
        assert_eq!(
            super::account_or_new(None, || draws.next().expect("a draw")),
            (0xfe_u128 << 120).to_be_bytes(),
            "the first draw outside ff is the new account"
        );
        assert_eq!(draws.next(), Some(7), "no draw after the first outside ff");
        let given = [0xff; 16];
        assert_eq!(
            super::account_or_new(Some(given), || panic!("a given account draws nothing")),
            given,
            "a given account is kept as given"
        );
    }

    #[test]
    fn production_locks_each_record_for_the_rule_and_other_phases_for_the_days_given() {
        use super::{Retention, RetentionRefused, retention_for};
        assert_eq!(
            retention_for("production", "2557"),
            Ok(Retention {
                bucket_days: 2557,
                record: fbx_budget::RECORD_RETENTION,
            })
        );
        for days in ["1", "2554", "2555", "2556", "2558", "36500"] {
            assert_eq!(
                retention_for("production", days),
                Err(RetentionRefused::NotProduction(
                    days.parse().expect("a number")
                )),
                "production with {days}"
            );
        }
        for phase in ["certification", "local"] {
            for days in [1, 3, 2557] {
                assert_eq!(
                    retention_for(phase, &days.to_string()),
                    Ok(Retention {
                        bucket_days: days,
                        record: fbx_budget::RETENTION_DAY
                            * u32::try_from(days).expect("a positive count"),
                    }),
                    "{phase} with {days}"
                );
            }
            assert_eq!(
                retention_for(phase, "0"),
                Err(RetentionRefused::BelowOneDay)
            );
            assert_eq!(
                retention_for(phase, "-1"),
                Err(RetentionRefused::BelowOneDay)
            );
            assert_eq!(
                retention_for(phase, "a week"),
                Err(RetentionRefused::NotANumber("a week".to_owned()))
            );
        }
    }

    #[test]
    fn pilot_refuses_missing_or_suspended_versioning() {
        use aws_sdk_s3::types::BucketVersioningStatus;
        assert!(super::pilot_versioning_valid(Some(
            &BucketVersioningStatus::Enabled
        )));
        assert!(!super::pilot_versioning_valid(None));
        assert!(!super::pilot_versioning_valid(Some(
            &BucketVersioningStatus::Suspended
        )));
    }

    #[test]
    fn pilot_refuses_disabled_lock_or_weak_default_retention() {
        use aws_sdk_s3::types::{
            DefaultRetention, ObjectLockConfiguration, ObjectLockEnabled, ObjectLockRetentionMode,
            ObjectLockRule,
        };
        let make = |enabled, mode, days| {
            ObjectLockConfiguration::builder()
                .set_object_lock_enabled(enabled)
                .rule(
                    ObjectLockRule::builder()
                        .default_retention(
                            DefaultRetention::builder().mode(mode).days(days).build(),
                        )
                        .build(),
                )
                .build()
        };
        let good = make(
            Some(ObjectLockEnabled::Enabled),
            ObjectLockRetentionMode::Compliance,
            super::PRODUCTION_RETENTION_DAYS,
        );
        assert!(super::pilot_lock_valid(Some(&good)));
        assert!(!super::pilot_lock_valid(None));
        assert!(!super::pilot_lock_valid(Some(&make(
            None,
            ObjectLockRetentionMode::Compliance,
            super::PRODUCTION_RETENTION_DAYS
        ))));
        assert!(!super::pilot_lock_valid(Some(&make(
            Some(ObjectLockEnabled::Enabled),
            ObjectLockRetentionMode::Governance,
            super::PRODUCTION_RETENTION_DAYS
        ))));
        assert!(!super::pilot_lock_valid(Some(&make(
            Some(ObjectLockEnabled::Enabled),
            ObjectLockRetentionMode::Compliance,
            1
        ))));
    }

    #[test]
    fn pilot_refuses_missing_disabled_partial_or_wrong_replication() {
        use aws_sdk_s3::types::{
            Destination, Metrics, MetricsStatus, ReplicationConfiguration, ReplicationRule,
            ReplicationRuleFilter, ReplicationRuleStatus, ReplicationTime, ReplicationTimeStatus,
            ReplicationTimeValue,
        };
        let make = |status, prefix: &str, destination: &str, rtc: bool| {
            let time = ReplicationTimeValue::builder()
                .minutes(fbx_budget::REPLICATION_TIME_MINUTES)
                .build();
            let mut dest = Destination::builder().bucket(format!("arn:aws:s3:::{destination}"));
            if rtc {
                dest = dest
                    .replication_time(
                        ReplicationTime::builder()
                            .status(ReplicationTimeStatus::Enabled)
                            .time(time.clone())
                            .build()
                            .expect("RTC"),
                    )
                    .metrics(
                        Metrics::builder()
                            .status(MetricsStatus::Enabled)
                            .event_threshold(time)
                            .build()
                            .expect("metrics"),
                    );
            }
            let rule = ReplicationRule::builder()
                .status(status)
                .filter(ReplicationRuleFilter::builder().prefix(prefix).build())
                .destination(dest.build().expect("destination"))
                .build()
                .expect("rule");
            ReplicationConfiguration::builder()
                .role("arn:aws:iam::123456789012:role/replication")
                .rules(rule)
                .build()
                .expect("configuration")
        };
        let good = make(ReplicationRuleStatus::Enabled, "", "backup", true);
        assert!(super::pilot_replication_valid(Some(&good), "backup"));
        assert!(!super::pilot_replication_valid(None, "backup"));
        assert!(!super::pilot_replication_valid(
            Some(&make(ReplicationRuleStatus::Disabled, "", "backup", true)),
            "backup"
        ));
        assert!(!super::pilot_replication_valid(
            Some(&make(
                ReplicationRuleStatus::Enabled,
                "some/",
                "backup",
                true
            )),
            "backup"
        ));
        assert!(!super::pilot_replication_valid(
            Some(&make(ReplicationRuleStatus::Enabled, "", "other", true)),
            "backup"
        ));
        assert!(!super::pilot_replication_valid(
            Some(&make(ReplicationRuleStatus::Enabled, "", "backup", false)),
            "backup"
        ));
    }

    #[test]
    fn pilot_refuses_same_buckets_regions_or_custom_endpoints() {
        super::pilot_identity("primary", "backup", "us-east-1", "us-west-2", false)
            .expect("distinct AWS buckets");
        super::pilot_identity("primary", "primary", "us-east-1", "us-west-2", false)
            .expect_err("same bucket");
        super::pilot_identity("primary", "backup", "us-east-1", "us-east-1", false)
            .expect_err("same region");
        super::pilot_identity("primary", "backup", "us-east-1", "us-west-2", true)
            .expect_err("custom endpoint");
    }

    #[tokio::test]
    async fn a_session_opened_as_the_writer_role_lives_through_a_statement_past_its_role_bound() {
        let base = std::env::var("FBX_TEST_DATABASE_URL")
            .expect("FBX_TEST_DATABASE_URL: run `env=$(check/test_env.sh) && eval \"$env\"` first");
        let tag: u64 = rand::random();
        let (admin, connection) = tokio_postgres::connect(&base, tokio_postgres::NoTls)
            .await
            .expect("the test database");
        tokio::spawn(connection);
        let name = format!("fbx_main_{tag:016x}");
        admin
            .batch_execute(&format!("CREATE DATABASE {name}"))
            .await
            .expect("a database");
        let _database = fbx_test_db::Dropped::new(&base, &name);
        let (prefix, _) = base.rsplit_once('/').expect("a URL with a database");
        let (mut db, connection) =
            tokio_postgres::connect(&format!("{prefix}/{name}"), tokio_postgres::NoTls)
                .await
                .expect("the new database");
        tokio::spawn(connection);
        let role = format!("fbx_writer_{tag:016x}");
        fbx_io::install(&mut db, &role, "pw")
            .await
            .expect("install");
        let (scheme, rest) = prefix.split_once("://").expect("a URL");
        let (_, host) = rest.split_once('@').expect("credentials");
        let url = format!("{scheme}://{role}:pw@{host}/{name}");
        let mut watched = tokio::task::JoinSet::new();
        let client = connect(&url, "FBX_JOURNAL_URL", &mut watched)
            .await
            .expect("connected");
        client.batch_execute("SELECT pg_sleep(2.5)").await.expect(
            "a read the API bounds at 2.5 s is not ended by the role's 2 s transaction bound",
        );
        client
            .batch_execute("SELECT 1")
            .await
            .expect("the session is still open");
        assert!(
            watched.try_join_next().is_none(),
            "the connection did not end"
        );
    }

    #[test]
    fn a_book_that_gives_no_quote_leaves_a_usable_held_quote_to_age_out() {
        use fbx_api::{Feed, FixedFeed, Quote};
        use fbx_core::Price;
        use fbx_journal::UtcMicros;
        let held = Quote {
            mid: Price::new(7_587_684),
            time: UtcMicros::new(1_794_025_080_000_000),
        };
        let feed = FixedFeed::new(Some(held));
        let now = UtcMicros::new(1_794_025_083_000_000);
        let (state, _) = take_fetch(Ok(None), &feed, now);
        assert_eq!(state, "feed_no_quote");
        assert_eq!(feed.latest(), Some(held));
    }

    #[test]
    fn a_lease_runs_from_15_s_to_an_hour_the_range_fbx_budget_proves() {
        assert_eq!(lease_ms("9999").ok(), None);
        assert_eq!(lease_ms("14999").ok(), None);
        assert_eq!(lease_ms("15000"), Ok(15_000));
        assert_eq!(lease_ms("3600000"), Ok(3_600_000));
        assert_eq!(lease_ms("3600001").ok(), None);
    }

    #[test]
    fn a_reading_outlives_the_longest_gap_between_two_reads() {
        let longest = fbx_api::CHRONY_READ_TIMEOUT * 2 + CHRONY_EVERY;
        assert!(
            READING_MAX_AGE > longest,
            "a slow chronyc must not look stale: {READING_MAX_AGE:?} against {longest:?}"
        );
    }
}
