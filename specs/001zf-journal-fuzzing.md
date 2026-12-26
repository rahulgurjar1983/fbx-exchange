# Plan 1zf: coverage-guided fuzzing of the journal's parsers (suite 2, part a)

Status: draft plan, 2026-11-27. Risk tier A: the targets read regulator-grade records; no product
code changes. Source: `~/claude/fbx-next/dl380-usb/nightly-suites-proposal.md`, suite 2a, with
Codex rulings 3, 7 and 8 and the owner's decisions of 2026-11-27 (servers may run all day).
Builds on plan 1ze (#210, merged): it reuses that plan's issue filing and its `check/ci_jobs.py` rules
for scheduled DL380 workflows. Measured on this branch with Rust `nightly-2026-08-04` (the nightly
`ci.yml` already pins for cargo-udeps) and cargo-fuzz 0.13.2.

## 1. Goal

Three fuzz targets drive the journal's real parsers, `Record::parse_line`
(`crates/fbx-journal/src/record.rs`) and `Segment::parse` (`crates/fbx-journal/src/segment.rs`),
and the replay walk that reads segments (`walk`, `crates/fbx-journal/src/walk.rs`). A short,
seeded run of each target on every push keeps them building and working. A long run of each on
the GitHub-hosted `ubuntu-24.04` runner, one target per matrix job, every day, looks for
inputs a person would not think of. A crash files one GitHub issue per target and stack
signature.

## 2. Tool (searched 2026-11-27)

cargo-fuzz (libFuzzer) stays the choice: the Rust Fuzz project's standard tool, release 0.13.2 on
2026-06-09, libfuzzer-sys 0.4.13 on 2026-06-04 (crates.io API). cargo-afl (afl 0.18.2, 2026-05-11)
and bolero (0.13.7, 2026-10-03) are maintained too, but AFL++ needs its own instrumented build
and fork server, and bolero is a front end over the same engines; neither finds more on parsers
this size, so neither earns a second tool.

Structure-aware inputs use `arbitrary` 1.5.0 (the crate libfuzzer-sys takes inputs through).

## 3. What "canonical" means here

`Record::parse_line` already refuses a line that is not exactly the canonical line of the record
it holds: it re-writes the JSON canonically and compares, then re-encodes the parsed record with
`Record::to_line` and compares again (`record.rs`, the two "not canonical" and "does not
re-encode to itself" checks). So the crate has no accepted-but-non-canonical input by design, and
property P2 is the strong form: an accepted line is byte for byte `to_line()` of its record. The
weaker form, `parse(encode(parse(x))) == parse(x)`, is checked too.

## 4. Targets and properties

| Target | Input | Properties |
|---|---|---|
| `record_line` | any bytes; non-UTF-8 is skipped, since `parse_line` takes `&str` | P1: never panics, hangs or allocates without bound. P2: accepted ⇒ `to_line()` equals the input, re-parses to the same record, and `hash()` is the SHA-256 of the input |
| `segment_bytes` | any bytes; the key comes from the first line's `gen` and `seq` when they read, else generation 0, number 1 | P1 as above, on non-UTF-8 too. P2 for segments: accepted ⇒ one line per record then a trailer; each record is its line; each record names the SHA-256 of the line before, computed by the target, not the crate; one generation, numbers consecutive; the key names the first record; the trailer names the first and last numbers and the last line's hash; `Segment::cut` of the records gives the input back |
| `chain_replay` | an `arbitrary` plan: a first generation, a launch time, and up to 24 records (11 record kinds of record format 1, segment cuts, and region-loss recoveries into new generations); each number is drawn one time in four from the format's edges (0, 1, 2, 2^53 − 2, 2^53 − 1, the last time 9999-12-31T23:59:59.999999Z), one in four below 256, else any | P3: the crate's own writer (`Chain`) writes every record the plan keeps inside the format's ranges; every stored segment `Segment::parse`s back to exactly its records; `walk` from before launch returns every record in order, ends at the writer's head with `Stop::End`, every segment active, none unreached, not ambiguous |

A dictionary for `record_line` and `segment_bytes`, written with the seeds: every key and kind in
the published lines, and the edges above. Without it a five-minute run did not find W2 (an
allocation as large as `seq`), since no comparison in the parser leads the fuzzer to a 10-digit
`seq`; with it, W2 fell in seconds (section 7). The edge draw in `chain_replay` has the same
reason: W6 (a seal's reference 0 read as none) was not found in five minutes without it.

Limits on every run: `-timeout=10` (seconds per input: a hang), `-rss_limit_mb=2048` and
`-malloc_limit_mb=512` (unbounded allocation), AddressSanitizer on (cargo-fuzz's default;
the crate forbids `unsafe`, its dependencies do not). One target runs per job, so the 4
forks take the 4 cores of the hosted runner and at most 4 × 2,048 MB = 8,192 MB of its 16 GB.

## 5. Layout

- `fuzz/`: its own Cargo workspace (`[workspace]` in `fuzz/Cargo.toml`) with its own
  `fuzz/Cargo.lock`, so `cargo build --workspace`, clippy, `cargo deny` and `cargo audit` at the
  root never see it; the root `members = ["crates/*"]` does not name it. So the `fuzz-smoke` job
  runs both on it too (review round 1, finding 5), at the `check` job's pins (cargo-audit 0.22.2,
  cargo-deny 0.20.2): `cargo audit --deny warnings --file fuzz/Cargo.lock` and
  `cargo deny --manifest-path fuzz/Cargo.toml check` with the root `deny.toml`. Measured
  2026-11-27: audit exit 0 (80 crates); deny exit 4, `libfuzzer-sys` 0.4.13 is
  `(MIT OR Apache-2.0) AND NCSA` and NCSA was not allowed. NCSA is LLVM's old licence, for the
  libFuzzer sources the crate bundles, OSI approved; `deny.toml` allows it for `libfuzzer-sys`
  alone (an exception, not the global list), with `unused-license-exception = "allow"` so the
  root check, which never sees the crate, stays free of warnings. Then deny exits 0 on both. The
  daily audit's `scan` is not extended: it would take two more tool calls and their findings per
  workspace, not one line; that is later work (section 9).
- `fuzz/fuzz_targets/`: the three targets. `fuzz/src/lib.rs`: the plan type and writer the
  chain target and the seeds share.
- `fuzz/src/bin/seed_corpus.rs`: writes the seed corpus at run time from the crate's own
  encoder: each line of the three published fixtures (`crates/fbx-journal/tests/record_lines*.json`)
  parsed and re-encoded, segments cut from runs of them, and 64 generated journals from fixed
  seeds (bytes of the SHA-256 chain of 0 to 63) with their segments and lines, and the dictionary.
  No corpus file is committed by hand.
- `fuzz/regressions/<target>/`: inputs a fuzzer found, minimised by `cargo fuzz tmin`, each
  replayed by the smoke. Every wrong build's found input (section 7) is committed here, so the
  smoke fails on that wrong build from its committed input alone.
- `check/fuzz_journal.py`: `smoke`, `run`, `file`.

## 6. Design

### Per-push smoke

`python3 -I check/fuzz_journal.py smoke` requires `cargo +nightly-2026-08-04` and
`cargo fuzz --version` = `cargo-fuzz 0.13.2` (else exit 2), builds every target, writes the seed
corpus to a new temporary directory, replays every file under `fuzz/regressions/<target>/`, then
runs each target from an empty corpus plus the seeds with `-seed=1` and a fixed `-runs`
(record_line 20,000, segment_bytes 5,000, chain_replay 500) and the limits above. A crash, a
timeout or a limit fails it. It is a new job `fuzz-smoke` in `ci.yml`, on `ubuntu-24.04`: the
build alone takes 1 min 53 s with three jobs on this 4-core box (`cargo +nightly-2026-08-04
fuzz build --fuzz-dir fuzz` after a clean target), so inside the `check` job it would add more
than the three minutes allowed; as its own job it runs beside `check` on another hosted runner. No job may use the
m93p label `fbx-heavy` (`check/ci_jobs.py`, plan 1ze rule J2).

### Scheduled run

`.github/workflows/fuzz-journal.yml`, cron `23 5 * * *` (UTC), also `workflow_dispatch` (with
the boolean input `first_run`, default false), concurrency group `fuzz-journal` (queued, not
cancelled), top permissions `contents: read`.

- **`fuzz-journal`** (`ubuntu-24.04`, 360 minutes; section "Time budget"; permissions
  `actions: read` and `contents: read`): a matrix over
  `[record_line, segment_bytes, chain_replay]`, one target per job, fail-fast false. The pinned
  nightly and cargo-fuzz 0.13.2 by `cargo install --locked`; `FBX_FUZZ_HOME` is
  `$RUNNER_TEMP/fbx-fuzz` (`mkdir` brings the home into being).
  The target's corpus is kept between runs as the workflow artifact
  `fuzz-journal-corpus-<target>`, kept 90 days, the repository's maximum. It is not kept in the
  Actions cache. That cache holds 10 GB per repository and evicts by last access, and a corpus
  read once a day is its least recently used entry on any busy day (review of round 2, finding 3).
  The step `corpus_source`, `python3 -I check/fuzz_journal.py corpus-source <target>`, asks the
  artifacts API for that name and picks the newest unexpired artifact made by a run on `main` of
  this repository (not a fork's `main`, not another branch). It prints that run's id, or nothing.
  `actions/download-artifact` then restores it into the corpus directory, only when a run id was
  printed. After `minimise`, `actions/upload-artifact` keeps the corpus again, under the same
  name, `if-no-files-found: error`. It does so only when the step `run` succeeded and either a
  corpus was restored or the run was dispatched with `first_run: true`. So a run that never
  fuzzed, or one whose restore failed, never displaces a kept corpus. A first run never does
  either: a kept corpus is restored before `first_run` is read, so `first_run` only lets a target
  with no kept corpus start from the seeds.
  The step `run`, `python3 -I check/fuzz_journal.py run <target> <outcome>`:
  1. requires `FBX_FUZZ_HOME`, an existing writable directory, else exit 2, and the target's
     corpus `$FBX_FUZZ_HOME/journal/<target>/corpus` to exist; when it does not the run exits 2
     unless the workflow was dispatched with `first_run: true` (`FBX_FUZZ_FIRST_RUN`, the very
     first run only): a run never falls back to a temporary corpus;
  2. builds, writes the seeds;
  3. runs its one target with `-fork=4 -max_total_time=14400` (4 hours) on its corpus
     `$FBX_FUZZ_HOME/journal/<target>/corpus` plus the seeds, crashes into
     `$FBX_FUZZ_HOME/journal/<target>/crashes/<commit>-<run id>-<attempt>/`, a new directory per
     run (an existing one is exit 2), the run's own files under its `work/`;
  4. replays each crash file, at most 30 files and 30 s each, with `RUST_BACKTRACE=1`
     and AddressSanitizer symbolising through `addr2line` (required: the nightly ships no
     `llvm-symbolizer`, so an unsymbolised report names no function), and computes its signature
     from the replay's report: the kind (`panic`, `timeout`, `oom`, `crash`, or the sanitizer's name) and the
     SHA-256, first 12 hex digits, of the kind, the panic's file and the first eight stack
     function names in `fbx_journal`, `fbx_journal_fuzz` and the target, with addresses, hashes
     and line numbers removed, so a rebuilt commit
     keeps its signature. Crash files past the cap are named in the outcome's `unreplayed` list
     and give a failure line;
  5. writes the outcome: commit, toolchain, cargo-fuzz version, per crash the target, kind,
     signature and stored input paths, and `failures`, one line per part of the run that did not
     finish (a target that exited non-zero with no crash file, a phase past its budget, a corpus
     not minimised). No input bytes and no log lines. Once steps 1 and 2 held, the outcome is
     always written, with every crash found, even when another part failed (review round 1,
     finding 2).

  The step `minimise`, `python3 -I check/fuzz_journal.py minimise <target> <outcome>`, then
  minimises that target's corpus (section "Corpus minimisation"), minimises crash inputs
  with `cargo fuzz tmin` (never a timeout, since each try of a hang costs the full 10 s): one
  input per signature, at most 6 inputs and 150 s each; the rest stay stored unminimised, named
  by their input path with `minimised` empty. It writes the outcome again with the minimised
  paths and any new failure lines. `fuzz_journal.py verdict` then fails the job on any crash
  and on any failure line, and prints each.

  The step `seal`, unless cancelled, runs `python3 -I check/fuzz_journal.py seal <target>
  <archive>`. When this run's crash directory holds a crash, timeout, oom, leak or slow-unit
  file, it puts that whole directory (inputs, minimised inputs, `fuzz.log`, replay logs) in a tar
  file named by its path under `$FBX_FUZZ_HOME`, encrypts it with `age -R
  fuzz/crash-recipients.txt` into `crashes.tar.age`, and checks age's header and one recipient
  stanza per key; it prints `true`. With no such file it prints `false` and writes nothing. No
  age, an unreadable recipients file or an age failure is exit 2 with no archive left. age comes
  from the Ubuntu snapshot package pinned in `check/pilot_cert_apt_pins.json`, SHA-256 checked.
  `actions/upload-artifact` keeps `crashes.tar.age` as the artifact
  `fuzz-journal-crashes-<target>` for 90 days. The repository is public, so any signed-in user
  can download an artifact; a crash input may be a way to break replay, so it leaves the runner
  only sealed. The operator holds the identity for the public key in
  `fuzz/crash-recipients.txt`, off the repository (review of round 2, finding 2).

  The step `run` writes the target's outcome to
  `$RUNNER_TEMP/fuzz-journal-outcomes/<target>/outcome.json`, `minimise` rewrites it with the
  minimised paths, and an `actions/cache/save` step after `minimise`, unless cancelled, saves it
  under `fuzz-journal-outcome-<run id>-<attempt>-<target>`, so a job that failed after writing
  still has its outcome for filing. This cache entry is read minutes later in the same run, so
  eviction by last access does not reach it.
- **`fuzz-journal-collect`** (`needs: fuzz-journal`, 10 minutes, unless cancelled): restores the
  three targets' outcome caches with `actions/cache/restore` and runs `check/fuzz_journal.py collect <dir>`, which combines
  their outcomes into one, adding a failure line for a target that left none; its `outcome`
  output is that JSON, or empty when no target left an outcome.
- **`fuzz-journal-file`** (`issues: write`, 10 minutes, `needs: [fuzz-journal, fuzz-journal-collect]`,
  unless cancelled): `python3 -I check/fuzz_journal.py file` with `FBX_FUZZ_OUTCOME` from the
  collect job's output and `FBX_FUZZ_RUN_RESULT` from the matrix job's result. Title
  `fuzz journal: <target> <kind> <signature>`, one issue per title through plan 1ze's
  `GitHub.report` (open: comment; closed: reopen and comment; else open). The body names the
  commit, toolchain, cargo-fuzz version, target, kind, signature, the stored input's path inside
  the sealed archive (`journal/<target>/crashes/<commit>-<run id>-<attempt>/...`, refused
  otherwise), the artifact `fuzz-journal-crashes-<target>` of the run and its 90 days, and the
  reproduce commands: `gh run download <run id> -R <repo> -n fuzz-journal-crashes-<target>`,
  `age -d -i <identity> crashes.tar.age | tar -x`, `git checkout <commit>`, then
  `cargo +nightly-2026-08-04 fuzz run --fuzz-dir fuzz <target> <path>`. A scan job that left no
  outcome files `fuzz journal: fuzz-run-failed`; so does an outcome with failure lines, which the
  body lists, and its crashes still file their own issues in the same run, so an open
  `fuzz-run-failed` issue never hides a new crash signature. All jobs run only on
  `refs/heads/main`.

`check/ci_jobs.py` allows the writer job's one run line to be either filing command.

### Corpus minimisation

Spike, 2026-11-27, the real cargo-fuzz 0.13.2 on this box
(`~/claude/fbx-next/design-review-2026-11-18/suite-fuzz-cmin-spike.txt`): `cargo fuzz cmin`
merges into a temporary directory inside the fuzz dir, then renames the corpus into that
directory and the merged copy onto the corpus. With the corpus on `/dev/shm` (tmpfs) and the fuzz
dir on `/` (ext4), cmin exits 1 with `Invalid cross-device link (os error 18)` at its first rename
and leaves the corpus as it was (324 files before and after); with both on `/` it minimises (324
to 167 files). So on the runner, with the corpus in the fuzz home under the runner temp and the
checkout elsewhere, cmin would never minimise; it would lose the corpus only if its second rename failed after the first,
since the temporary directory then holding the old corpus is removed on exit (review round 1,
finding 1, which the reviewer had not confirmed).

So the run does not call `cargo fuzz cmin`. It runs the merge cmin runs,
`cargo fuzz run <target> <corpus>.next <corpus> -- -merge=1` and the limits, into
`$FBX_FUZZ_HOME/journal/<target>/corpus.next`, beside the corpus and so on its filesystem
whatever disk the checkout is on, and swaps only when all of these hold: the merge exits 0,
`corpus.next` holds at least one file, every file under `fuzz/regressions/<target>/` replays
clean on this build, and `corpus.next` replays clean with `-runs=0`. The swap renames `corpus` to
`corpus.prev`, then `corpus.next` to `corpus`, then removes `corpus.prev`; if the second rename
fails, `corpus.prev` is renamed back. A check that fails removes `corpus.next`, keeps the corpus,
and writes a failure line. `run` and `minimise` first repair a swap cut off between its renames:
no `corpus` but a `corpus.prev` renames it back, and a leftover `corpus.next` is removed.

### What the fuzz home keeps

`$FBX_FUZZ_HOME` on the hosted runner is `$RUNNER_TEMP/fbx-fuzz`; `addr2line` comes from the
runner image and `run` requires it. The target's corpus is the part kept between runs, as the
artifact above; a crash run directory and its logs leave the runner only in the sealed artifact.
The home holds only what the next run or an issue needs (review round 1, finding 4):

- `journal/seeds/<stamp>/` is removed by `run` once the fuzz runs end, however `run` ends after
  the build; `minimise` removes any seeds directory a cut-off run left.
- `journal/<target>/crashes/`: `minimise` keeps the newest 14 run directories per target, by
  modification time (`KEEP_RUNS`, two weeks of daily runs), and removes the rest with their logs.
  The minimised input to keep for good is committed under `fuzz/regressions/`.
- Size: `minimise` adds up the size of every file under `$FBX_FUZZ_HOME` (not following links)
  into the outcome's `home_bytes`; above 20 GiB (`HOME_CAP_BYTES`) it writes the failure line
  "the fuzz home holds N bytes, over its cap of 21474836480", so the job fails and files
  `fuzz-run-failed`.

### Time budget

Every phase of the scheduled job has a budget the code enforces: each tool call runs in its own
process group with a deadline, and past it the group is killed and a failure line written. The
constants live in `check/fuzz_journal.py`; check S11 reads them and the workflow's
`timeout-minutes` and fails if the sum does not fit.

| Phase | Budget | Constant |
|---|---|---|
| build and seeds | 900 s (the build took 1 min 53 s on the 4-core box, section 6) | `BUILD_SECONDS` |
| fuzzing, one target per job | 14,400 s, then 300 s grace before the kill | `TIME_BOX`, `FUZZ_GRACE` |
| replays for signatures | 30 files × 30 s | `REPLAY_FILES`, `REPLAY_SECONDS` |
| `run` step in all | 16,500 s; its `timeout-minutes` 276 | `RUN_SECONDS` |
| corpus minimisation | one target × 400 s | `CMIN_SECONDS` |
| crash input minimisation | 6 inputs × 150 s | `TMIN_FILES`, `TMIN_SECONDS` |
| tidying | 300 s | `TIDY_SECONDS` |
| `minimise` step in all | 1,600 s; its `timeout-minutes` 27 | `MINIMISE_SECONDS` |
| every other step | its own `timeout-minutes`, 34 minutes together (disk clean-up 4: it took 148 s on a hosted runner, run 51964145143) | read from the workflow |
| margin | 1,200 s | `MARGIN_SECONDS` |

S11 holds when every step of `fuzz-journal` has `timeout-minutes`, the `run` and `minimise` steps'
limits cover `RUN_SECONDS` and `MINIMISE_SECONDS`, and the steps' limits plus the margin fit the
job's: 34 + 276 + 27 = 337 minutes, plus 20, is 357 of 360. A GitHub-hosted job may run up to six
hours ("Each job in a workflow can run for up to 5 days of execution time" for self-hosted; the
hosted limit is 6 hours, docs.github.com/en/actions/reference/limits), so 360 minutes covers one
target's 240 minutes of fuzzing plus its build, replays and minimisation under the 4-core, 16 GB
runner: 4 forks × 2,048 MB = 8,192 MB is half its memory and four cores hold four forks.

## 7. Checks

| # | Claim | Red how (the wrong build that turns it red) |
|---|---|---|
| F1 | `record_line` finds a panic from any bytes | W1: `parse_hex128` slices `&s[..32]` before its length check |
| F2 | `record_line` finds an unbounded allocation | W2: `parse_line` reserves `seq` bytes |
| F3 | `record_line` finds a hang | W3: `parse_line` counts to `seq` |
| F4 | `record_line` finds an accepted non-canonical line | W4: both canonical checks dropped from `parse_line` |
| F5 | `segment_bytes` finds a segment whose records do not chain | W5: `Segment::cut` drops its `prev` check |
| F6 | `chain_replay` finds a valid chain that does not read back as written | W6: a seal's reference 0 read as none |
| F7 | The smoke replays every committed regression input | W1 to W6 again, with `-runs=0`: each fails on its committed input alone |
| F8 | The smoke fails hard with the wrong cargo-fuzz or no nightly | a stand-in `cargo` that answers `cargo-fuzz 0.13.1` |
| S rows | `python3 -I check/fuzz_journal_selftest.py`: signature, outcome, verdict and filing on recorded libFuzzer replay reports of W1, W2, W3, W5 and W6 (`check/fixtures/fuzz_journal/`, local paths rewritten to `/work`), a stand-in `cargo`, and plan 1ze's stand-in GitHub | per row below |
| S1 | Two reports of the same stack from different inputs give one signature; W1's and W5's differ | Signature from the input's hash |
| S2 | A rebuilt binary (other addresses, other symbol hashes, other line numbers) keeps the signature | Raw frames hashed |
| S3 | Kinds: W2's report is `oom`, W3's `timeout`, W1's and W5's `panic` | One kind for all |
| S4 | The issue body carries commit, toolchain, target, kind, signature, the input's path inside the sealed archive, the artifact name, file, recipients file and 90 days, and the download, decrypt and reproduce commands, and no runner path, no line of the report and no input byte; an input path outside `journal/<target>/crashes/<stamp>/` is refused before any GitHub call | Report pasted; a runner path nobody can reach |
| S5 | Filing twice comments, never a second issue; closed is reopened | Always open |
| S6 | `run` on a stand-in `cargo` for one target: one four-hour `-fork=4` run on the corpus under `FBX_FUZZ_HOME`, one corpus merge into `corpus.next`, one crash with W1's signature, minimised, no input byte in the outcome, `verdict` exit 1; a clean run `verdict` exit 0. A missing restored corpus exits 2 unless `FBX_FUZZ_FIRST_RUN` is set; `FBX_FUZZ_HOME` unset or missing, cargo-fuzz 0.13.1 or no nightly: exit 2, nothing written; filing with no outcome opens `fuzz journal: fuzz-run-failed`; an input path with `..` is refused | Fall back to a temp dir |
| S7 | `run` and `file` on another `GITHUB_REF`: exit non-zero, no GitHub call | No branch check |
| S10 | Collecting a `record_line` outcome with a crash and a `segment_bytes` outcome with a failure line gives one outcome holding both, `verdict` exit 1 naming both; filing with `fuzz-run-failed` already open comments on it and still opens the crash's own issue; a target that left no outcome adds a failure line naming it | Failures raised before the outcome is written |
| S11 | The budget sum above, from the code's constants and the workflow file, the matrix over the three targets, the corpus kept as an artifact (S14), the outcome saved by `actions/cache/save` after `minimise` unless cancelled and restored by the collect job with `actions/cache/restore`, no step on `actions/cache` itself, and the `first_run` input; `run` writes the outcome with no `cmin` or `tmin` call; 40 crash files give 30 replays and 10 named unreplayed with a failure line; 8 signatures give 6 `tmin` calls, each `-max_total_time` at most 150, the rest with `minimised` empty; a deadline kills the call's whole process group | Minimisation inside `run`, no caps |
| S12 | Stand-in `cargo`: after `run` no seeds directory is left; `minimise` removes a seeds directory left by an earlier run, keeps the newest 14 of 17 crash run directories (this run's among them), and with a 21 GiB sparse file in the home writes `home_bytes` above the cap and the failure line, `verdict` exit 1 | Seeds and logs never removed; no cap |
| S13 | `ci.yml`'s `fuzz-smoke` installs cargo-audit and cargo-deny at the `check` job's pins and runs `cargo audit --deny warnings --file fuzz/Cargo.lock`, `cargo deny --manifest-path fuzz/Cargo.toml check` and F9 | Fuzz dependencies outside audit and deny |
| S9 | Stand-in `cargo`: `minimise` merges each target into `corpus.next` beside its corpus and makes no `cmin` call; the merged files replace the corpus and nothing is left beside it; a merge that exits 1, a merge that writes nothing, or a `corpus.next` that does not replay keeps the corpus file for file, with a failure line and `verdict` exit 1; a swap cut off after its first rename is repaired by the next `run` | `cargo fuzz cmin` on the stored corpus |
| F9 | `python3 -I check/fuzz_journal_selftest.py real`, in the `fuzz-smoke` job: the real cargo-fuzz on a `record_line` corpus on `/dev/shm` while the checkout is on another filesystem (else exit 1): the corpus is minimised in place, fewer files, still on `/dev/shm`, nothing left beside it, no failure line | `cargo fuzz cmin` (exit 1, cross-device link) |
| S8 | The workflow and `ci.yml` pin the same nightly and cargo-fuzz; only the file job has `issues: write`; all jobs main only; one matrix leg per target with the `first_run` input | Drifted pins |
| S14 | `corpus-source` against the stand-in GitHub prints the run of the newest unexpired `fuzz-journal-corpus-<target>` made on this repository's `main`, passing over an expired one, another branch's, a fork's and another target's; nothing when none is left; exit 2 on another `GITHUB_REF`, an unknown target or no answer. The workflow restores with `actions/download-artifact` from that run only when it printed one, before `run`, and keeps the corpus with `actions/upload-artifact` (90 days, error on no files) after `minimise`, only when `run` succeeded and a corpus was restored or `first_run` is set; no corpus step uses `actions/cache`; the job reads with `actions: read` | Corpus in the evicting cache; a failed run or a first run displaces a kept corpus |
| S15 | Stand-in `age`: `seal` after a crash run hands age a tar of the run's crash directory (input, minimised input, `fuzz.log`) with `-R fuzz/crash-recipients.txt`, leaves only the archive, with age's header and no input byte, and prints `true`; a clean run prints `false` and calls no age; an age that exits 1 or no age on `PATH` is exit 2 with no archive; `fuzz/crash-recipients.txt` passes `deploy/aws/age-recipients.py`. The workflow installs the pinned age package with a SHA-256 check before `seal`, runs `seal` unless cancelled, and uploads `crashes.tar.age` as `fuzz-journal-crashes-<target>` for 90 days only when it printed `true` | Crash inputs lost with the runner, or published in plain |
| J5 | `ci_jobs.py`: the writer job may run either filing command, and nothing else | Any command |

Wrong-build outputs (time to find from the seed corpus, `-seed=1`, five-minute cap) are in
`~/claude/fbx-next/design-review-2026-11-18/suite-fuzz-wrong-builds.txt`. A target that does not
find its planted fault is not a check: the target is fixed, not the fault.

## 8. What fuzzing does not prove

- It finds inputs; it never shows none exist. A clean night is evidence, not a proof.
- P1 covers panics, hangs and allocation within the limits above; a slow input under 10 s per
  call, or an allocation under 512 MB, passes.
- P2 and P3 check the crate against itself: a property both the writer and the reader get wrong
  the same way passes. The independent reader is `check/journal_lines.py`; comparing the fuzzers'
  accepted lines with it is later work (section 9).
- `chain_replay` generates record format 1 records of 11 kinds only, no format-2 custody records,
  no upgrades and no damaged stores; `segment_bytes` and `record_line` reach the other kinds only
  through the seeds.
- AddressSanitizer finds memory faults only in code that has `unsafe`; the crate has none.

## 9. Not done here

- Comparing accepted lines and replays with `check/journal_lines.py` (ruling 3's last clause): a
  Python process per input is too slow inside libFuzzer; it becomes a nightly pass over the
  minimised corpus, its own plan.
- `fbx-verifier`'s own reader, fbx-api requests (2b), and clearing (2c): their own plans.
- Seeding the hosted cache with the very first run (dispatch with `first_run: true`), and the first scheduled run.
- The missed-run check of ruling 7 (plan 1ze, section 7).
- The daily audit's scan over `fuzz/Cargo.lock` (review round 1, finding 5): the per-push
  `fuzz-smoke` job covers it until then.
