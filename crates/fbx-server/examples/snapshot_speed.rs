//! The hourly snapshot at the sizes it is held to (plan 1zz S1b, "Format 2 finding 2026-12-12"),
//! each snapshotted as the writer does: encoded and checked, its digest taken, then compressed
//! with zstd; then decompressed under `SNAPSHOT_BYTES_MAX` and decoded back, as a start would.
//!
//! - Encoding 3, the encoding of a journal launched without custody terms, as the pilot's is:
//!   the published encoding-3 state with 2,090,000 more batch entries (the pilot's object of
//!   77.5 MB on 2026-12-11) and 1,000 filled orders naming the newest batch. Encode plus compress
//!   must take less than the server loop's step, `fbx_budget::WEDGED`.
//! - Encoding 4, the encoding of a journal launched with custody terms: the published encoding-4
//!   state with [`FORMAT_2_LIMIT`] more batch entries, the supported limit of a format-2 journal
//!   until plan 1zz S2 bounds the batches, and the same 1,000 filled orders. Encode plus compress
//!   must take less than half of `WEDGED`: the margin for a slower host than the one measuring.
//!
//! Each run's peak memory, the process's high-water mark from a reset before the run, must be at
//! most half of the pilot host's 2 GiB (a t3.small), leaving the other half to everything else
//! the host runs. Exits 1 if any bound is broken or the peak cannot be read.
//!
//! `cargo run --release --locked -p fbx-server --example snapshot_speed` runs both checks, encoding
//! 4 first, before encoding 3's larger state has grown the process's heap;
//! `... -- 3 <batches>` or `... -- 4 <batches>` runs one encoding at another size against the
//! same bounds.

use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use fbx_server::SnapshotTimings;

type Timer = fn(&[u8], u64, u64) -> Result<SnapshotTimings, String>;

const PILOT_BATCHES: u64 = 2_090_000;
const FORMAT_2_LIMIT: u64 = 200_000;
const FINISHED: u64 = 1_000;
const HOST_MEMORY_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const PEAK_MEMORY_BYTES: u64 = HOST_MEMORY_BYTES / 2;

fn fixture(name: &str) -> Result<Vec<u8>, String> {
    let text = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../check")
            .join(name),
    )
    .map_err(|e| format!("check/{name}: {e}"))?;
    let line = text
        .lines()
        .next()
        .ok_or_else(|| format!("check/{name} is empty"))?;
    line.as_bytes()
        .chunks(2)
        .map(|pair| {
            std::str::from_utf8(pair)
                .map_err(|e| e.to_string())
                .and_then(|p| u8::from_str_radix(p, 16).map_err(|e| e.to_string()))
        })
        .collect::<Result<Vec<u8>, String>>()
        .map_err(|e| format!("check/{name} is not hex: {e}"))
}

fn reset_peak() -> Result<(), String> {
    std::fs::write("/proc/self/clear_refs", "5")
        .map_err(|e| format!("the peak memory cannot be reset through /proc/self/clear_refs: {e}"))
}

fn peak_bytes() -> Result<u64, String> {
    let status = std::fs::read_to_string("/proc/self/status")
        .map_err(|e| format!("the peak memory cannot be read from /proc/self/status: {e}"))?;
    status
        .lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))
        .and_then(|rest| rest.trim().strip_suffix("kB"))
        .and_then(|kb| kb.trim().parse::<u64>().ok())
        .map(|kb| kb.saturating_mul(1024))
        .ok_or_else(|| "/proc/self/status has no VmHWM line in kB".to_owned())
}

struct Check {
    encoding: u8,
    batches: u64,
    step_limit: Duration,
    step_limit_name: &'static str,
}

fn run(check: &Check) -> Result<bool, String> {
    let (name, time): (&str, Timer) = if check.encoding == 3 {
        ("snapshot_encoding_3.hex", fbx_server::snapshot_timings_3)
    } else {
        ("snapshot_encoding_4.hex", fbx_server::snapshot_timings)
    };
    let state = fixture(name)?;
    reset_peak()?;
    let t = time(&state, check.batches, FINISHED).map_err(|e| {
        format!(
            "encoding {} at {} batches: {e}",
            check.encoding, check.batches
        )
    })?;
    let peak = peak_bytes()?;
    let step = t.encode.saturating_add(t.compress);
    println!(
        "SNAPSHOT encoding={} batches={} finished={FINISHED} encoded_bytes={} compressed_bytes={} \
         encode_ms={} compress_ms={} step_ms={} limit_ms={} ({}) decompress_ms={} decode_ms={} \
         peak_bytes={peak} peak_limit_bytes={PEAK_MEMORY_BYTES} ceiling_bytes={}",
        check.encoding,
        check.batches,
        t.encoded_bytes,
        t.compressed_bytes,
        t.encode.as_millis(),
        t.compress.as_millis(),
        step.as_millis(),
        check.step_limit.as_millis(),
        check.step_limit_name,
        t.decompress.as_millis(),
        t.decode.as_millis(),
        fbx_budget::SNAPSHOT_BYTES_MAX
    );
    let mut good = true;
    if step >= check.step_limit {
        println!(
            "FAIL encoding {}: encode plus compress took {} ms, not under {} ({} ms)",
            check.encoding,
            step.as_millis(),
            check.step_limit_name,
            check.step_limit.as_millis()
        );
        good = false;
    }
    if peak > PEAK_MEMORY_BYTES {
        println!(
            "FAIL encoding {}: the peak memory {peak} bytes is over {PEAK_MEMORY_BYTES} bytes, \
             half the pilot host's",
            check.encoding
        );
        good = false;
    }
    if good {
        println!(
            "PASS encoding {} at {} batches: {} ms under {}, peak {peak} bytes",
            check.encoding,
            check.batches,
            step.as_millis(),
            check.step_limit_name
        );
    }
    Ok(good)
}

fn format_1(batches: u64) -> Check {
    Check {
        encoding: 3,
        batches,
        step_limit: fbx_budget::WEDGED,
        step_limit_name: "WEDGED",
    }
}

fn format_2(batches: u64) -> Check {
    Check {
        encoding: 4,
        batches,
        step_limit: fbx_budget::WEDGED.checked_div(2).unwrap_or_default(),
        step_limit_name: "half of WEDGED",
    }
}

fn checks() -> Result<Vec<Check>, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [] => Ok(vec![format_2(FORMAT_2_LIMIT), format_1(PILOT_BATCHES)]),
        [encoding, batches] => {
            let batches = batches
                .parse::<u64>()
                .map_err(|e| format!("the batch count is not a number: {e}"))?;
            match encoding.as_str() {
                "3" => Ok(vec![format_1(batches)]),
                "4" => Ok(vec![format_2(batches)]),
                other => Err(format!("the encoding is 3 or 4, not {other}")),
            }
        }
        _ => Err("give no arguments, or an encoding (3 or 4) and a batch count".to_owned()),
    }
}

fn main() -> ExitCode {
    let checks = match checks() {
        Ok(checks) => checks,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let mut good = true;
    for check in &checks {
        match run(check) {
            Ok(passed) => good &= passed,
            Err(e) => {
                println!("FAIL {e}");
                good = false;
            }
        }
    }
    if good {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
