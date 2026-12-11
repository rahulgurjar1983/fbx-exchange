//! The hourly snapshot at the pilot's shape (plan 1zz S1b): the published encoding-4 state with
//! 2,090,000 more batch entries (the pilot's object of 77.5 MB on 2026-12-11) and 1,000 filled
//! orders naming the newest batch, snapshotted as the writer does: encoded and checked, its
//! digest taken, then compressed with zstd. It is then decompressed under `SNAPSHOT_BYTES_MAX`
//! and decoded back, as a start would.
//!
//! Exits 1 unless the encode and the compression together fit the server loop's step,
//! `fbx_budget::WEDGED`, and the object decompresses under the ceiling to the bytes encoded.
//!
//! `cargo run --release --locked -p fbx-server --example snapshot_speed [batches]`

use std::path::Path;
use std::process::ExitCode;

const PILOT_BATCHES: u64 = 2_090_000;
const FINISHED: u64 = 1_000;

fn main() -> ExitCode {
    let batches = match std::env::args().nth(1).map(|a| a.parse::<u64>()) {
        None => PILOT_BATCHES,
        Some(Ok(n)) => n,
        Some(Err(e)) => {
            eprintln!("the batch count is not a number: {e}");
            return ExitCode::FAILURE;
        }
    };
    let hex = match std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../check/snapshot_encoding_4.hex"),
    ) {
        Ok(text) => text,
        Err(e) => {
            eprintln!("check/snapshot_encoding_4.hex: {e}");
            return ExitCode::FAILURE;
        }
    };
    let Some(line) = hex.lines().next() else {
        eprintln!("check/snapshot_encoding_4.hex is empty");
        return ExitCode::FAILURE;
    };
    let state: Result<Vec<u8>, _> = line
        .as_bytes()
        .chunks(2)
        .map(|pair| {
            std::str::from_utf8(pair)
                .map_err(|e| e.to_string())
                .and_then(|p| u8::from_str_radix(p, 16).map_err(|e| e.to_string()))
        })
        .collect();
    let state = match state {
        Ok(bytes) => bytes,
        Err(e) => {
            eprintln!("check/snapshot_encoding_4.hex is not hex: {e}");
            return ExitCode::FAILURE;
        }
    };
    let t = match fbx_server::snapshot_timings(&state, batches, FINISHED) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("FAIL the snapshot at {batches} batches: {e}");
            return ExitCode::FAILURE;
        }
    };
    let step = t.encode.saturating_add(t.compress);
    let wedged = fbx_budget::WEDGED;
    println!(
        "SNAPSHOT batches={batches} finished={FINISHED} encoded_bytes={} compressed_bytes={} \
         encode_ms={} compress_ms={} step_ms={} wedged_ms={} decompress_ms={} decode_ms={} \
         ceiling_bytes={}",
        t.encoded_bytes,
        t.compressed_bytes,
        t.encode.as_millis(),
        t.compress.as_millis(),
        step.as_millis(),
        wedged.as_millis(),
        t.decompress.as_millis(),
        t.decode.as_millis(),
        fbx_budget::SNAPSHOT_BYTES_MAX
    );
    if step >= wedged {
        println!(
            "FAIL encode plus compress took {} ms, not under WEDGED ({} ms)",
            step.as_millis(),
            wedged.as_millis()
        );
        return ExitCode::FAILURE;
    }
    println!(
        "PASS encode plus compress took {} ms, under WEDGED ({} ms)",
        step.as_millis(),
        wedged.as_millis()
    );
    ExitCode::SUCCESS
}
