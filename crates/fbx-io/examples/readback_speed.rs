//! A committed segment of the maximum size reads back inside half of `SEGMENT_READ_BOUND` (plan 1j
//! section 4.2), measured in a release build on the host that runs it.
//!
//! The read-back's rebuild of a segment body near `SEGMENT_BODY_MAX` is CPU work: in a debug build
//! on a loaded host it takes seconds, so its wall-clock bound is checked here, alone and in the
//! build the exchange runs, not in the debug test suite. The body is the launch and six
//! cancel-alls of 100,000 orders each, a single segment within a tenth of the body limit. The
//! set-up journals each record in its own writer transaction, as the exchange journals a body
//! over many batches and defines the segment over them later: one append of the whole body would
//! put the set-up, not the read-back, under the writer's `transaction_timeout`. Each of
//! five read-backs must rebuild the committed bytes exactly, and the slowest must end inside half
//! of the bound: the margin for a slower host than the one measuring.
//!
//! It needs `FBX_TEST_DATABASE_URL`, the superuser URL of the test database server the crate's
//! tests use, makes its own database and drops it. Exits 1 if any read-back is slow, wrong or
//! fails.
//!
//! `cargo run --release --locked -p fbx-io --example readback_speed`

use std::process::ExitCode;
use std::time::{Duration, Instant};

use fbx_core::AccountId;
use fbx_io::{JournalDb, install};
use fbx_journal::{Body, Chain, Generation, Record, Segment, UtcMicros};
use fbx_test_db::Dropped;
use rand::Rng;
use tokio_postgres::{Client, NoTls};

const G1: Generation = Generation::new(0x6f1c_3e2a_9b8d_4f7e_0a1b_2c3d_4e5f_6071);
const T0: u64 = 1_793_836_800_000_000;
const RUNS: usize = 5;
const CANCELS: u64 = 6;
const IDS_PER_CANCEL: u64 = 100_000;

async fn connect(url: &str) -> Result<Client, String> {
    let (client, connection) = tokio_postgres::connect(url, NoTls)
        .await
        .map_err(|e| format!("PostgreSQL refuses the connection: {e}"))?;
    tokio::spawn(connection);
    Ok(client)
}

fn with_database(url: &str, name: &str) -> Result<String, String> {
    let (base, _) = url
        .rsplit_once('/')
        .ok_or("FBX_TEST_DATABASE_URL names no database")?;
    Ok(format!("{base}/{name}"))
}

fn with_user(url: &str, user: &str, password: &str) -> Result<String, String> {
    let (scheme, rest) = url
        .split_once("://")
        .ok_or("FBX_TEST_DATABASE_URL is not a URL")?;
    let (_, host) = rest
        .split_once('@')
        .ok_or("FBX_TEST_DATABASE_URL has no credentials")?;
    Ok(format!("{scheme}://{user}:{password}@{host}"))
}

fn body() -> Result<Vec<Record>, String> {
    let (mut chain, launch) =
        Chain::launch(G1, UtcMicros::new(T0), 1).map_err(|e| format!("the launch: {e:?}"))?;
    let mut all = vec![launch];
    let mut next = 1_u64;
    for i in 1..=CANCELS {
        let cancelled: Vec<u64> = (next..next.saturating_add(IDS_PER_CANCEL)).collect();
        next = next.saturating_add(IDS_PER_CANCEL);
        all.push(
            chain
                .append(
                    UtcMicros::new(T0.saturating_add(i.saturating_mul(1000))),
                    Some(AccountId::new(1)),
                    Body::CancelAll {
                        cancelled,
                        queued: vec![],
                    },
                )
                .map_err(|e| format!("cancel-all {i}: {e:?}"))?,
        );
    }
    Ok(all)
}

/// Journals each record of `all` in its own writer transaction, checks the journal holds exactly
/// the body's records and the cut segment holds the body's `bytes` of lines before its trailer,
/// and defines that segment.
async fn journal(
    w: &mut JournalDb,
    admin: &Client,
    all: &[Record],
    bytes: usize,
) -> Result<(Segment, i64), String> {
    for (seq, record) in (1_u64..).zip(all) {
        w.append(std::slice::from_ref(record))
            .await
            .map_err(|e| format!("the append of record {seq}: {e}"))?;
    }
    let expected = Segment::cut(all).map_err(|e| format!("the segment: {e:?}"))?;
    let mut lines = Vec::with_capacity(bytes);
    for record in all {
        let line = record.to_line().map_err(|e| format!("a line: {e:?}"))?;
        lines.extend_from_slice(line.as_bytes());
        lines.push(b'\n');
    }
    if lines.len() != bytes || !expected.bytes().starts_with(&lines) {
        return Err(format!(
            "the segment of {} bytes does not start with the generated body's {bytes} bytes \
             of lines",
            expected.bytes().len()
        ));
    }
    let last = i64::try_from(all.len()).map_err(|e| format!("the record count: {e}"))?;
    let records = CANCELS.saturating_add(1);
    if u64::try_from(all.len()).ok() != Some(records) {
        return Err(format!(
            "the body is {} records, not the launch and {CANCELS} cancel-alls",
            all.len()
        ));
    }
    let journaled: i64 = admin
        .query_one("SELECT count(*) FROM public.journal", &[])
        .await
        .map_err(|e| format!("the journal's rows: {e}"))?
        .get(0);
    if journaled != last {
        return Err(format!(
            "the journal holds {journaled} rows, not the body's {last}"
        ));
    }
    admin
        .execute(
            "SELECT public.fbx_define_segment($1, $2, $3)",
            &[&w.epoch(), &1_i64, &last],
        )
        .await
        .map_err(|e| format!("the definition: {e}"))?;
    Ok((expected, last))
}

async fn run() -> Result<bool, String> {
    let base = std::env::var("FBX_TEST_DATABASE_URL").map_err(|_e| {
        "FBX_TEST_DATABASE_URL must name a PostgreSQL 17 superuser URL, as the crate's tests use"
            .to_owned()
    })?;
    let tag: u64 = rand::rng().random();
    let name = format!("fbx_speed_{tag:016x}");
    let role = format!("fbx_writer_{tag:016x}");
    let password = format!("pw{tag:016x}");
    connect(&base)
        .await?
        .batch_execute(&format!("CREATE DATABASE {name}"))
        .await
        .map_err(|e| format!("the speed check's database: {e}"))?;
    let _database = Dropped::new(&base, &name);
    let admin_url = with_database(&base, &name)?;
    let mut admin = connect(&admin_url).await?;
    install(&mut admin, &role, &password)
        .await
        .map_err(|e| format!("install: {e}"))?;
    let writer_url = with_user(&admin_url, &role, &password)?;
    let mut w = JournalDb::connect(&writer_url, "readback-speed", fbx_budget::DEFAULT_LEASE)
        .await
        .map_err(|e| format!("the lease: {e}"))?;
    let all = body()?;
    let mut bytes = 0_usize;
    for record in &all {
        let line = record.to_line().map_err(|e| format!("a line: {e:?}"))?;
        bytes = bytes.saturating_add(line.len()).saturating_add(1);
    }
    let body_max = fbx_budget::SEGMENT_BODY_MAX;
    if bytes.saturating_mul(10) <= body_max.saturating_mul(9) || bytes > body_max {
        return Err(format!(
            "the generated body is {bytes} bytes, not within a tenth of the limit {body_max}"
        ));
    }
    let journaling = Instant::now();
    let (expected, last) = journal(&mut w, &admin, &all, bytes).await?;
    let journaled = journaling.elapsed();
    let limit = fbx_budget::SEGMENT_READ_BOUND
        .checked_div(2)
        .unwrap_or_default();
    let mut times: Vec<Duration> = Vec::with_capacity(RUNS);
    for run in 1..=RUNS {
        let started = Instant::now();
        let read = w
            .segment(1)
            .await
            .map_err(|e| format!("read-back {run}: {e}"))?;
        let took = started.elapsed();
        if read.as_ref().map(Segment::bytes) != Some(expected.bytes()) {
            return Err(format!(
                "read-back {run} did not rebuild the committed segment"
            ));
        }
        times.push(took);
    }
    times.sort();
    let fastest = times.first().copied().unwrap_or_default();
    let median = times.get(RUNS / 2).copied().unwrap_or_default();
    let slowest = times.last().copied().unwrap_or_default();
    println!(
        "READBACK body_bytes={bytes} records={last} journal_ms={} runs={RUNS} min_ms={} \
         median_ms={} max_ms={} limit_ms={} (half of SEGMENT_READ_BOUND)",
        journaled.as_millis(),
        fastest.as_millis(),
        median.as_millis(),
        slowest.as_millis(),
        limit.as_millis()
    );
    if slowest >= limit {
        println!(
            "FAIL the slowest maximum-size read-back took {} ms, not under half of \
             SEGMENT_READ_BOUND ({} ms)",
            slowest.as_millis(),
            limit.as_millis()
        );
        return Ok(false);
    }
    println!(
        "PASS a {bytes}-byte segment read back {RUNS} times, the slowest in {} ms, under half of \
         SEGMENT_READ_BOUND",
        slowest.as_millis()
    );
    Ok(true)
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            println!("FAIL {e}");
            ExitCode::FAILURE
        }
    }
}
