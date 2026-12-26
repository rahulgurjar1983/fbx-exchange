# fbx-engine

## Purpose

A frequent batch auction exchange engine. Orders collect in a batch and clear together at one price
on a fixed clock, so being faster within a batch wins nothing. Every order, modify, cancel, seal and
outcome is journaled, hash-chained and archived write-once before it is acknowledged, so the records
alone prove what happened. This repository holds the matching core, the journal and its archive, the
writer, the signed REST API, the server, the image and a local Compose stack with the web page.

Operations, deployment and issue tracking are private and are not part of this repository.

- `crates/` holds the Rust workspace; `fuzz/` the journal fuzz targets.
- `deploy/` holds the image's parts and the local Compose stack, with the web page in `deploy/front/site/`.
- `check/` holds the Python ground truth for the clearing rules, the seal commitment and the
  journal's record lines, the test environment, the Docker smoke, the browser checks and `repodocs.py`.
- `docs/` holds the architecture model and the RACI that the sections below are made from.

No licence is granted for this repository's own code. Third-party material keeps its own licence:
`deploy/front/site/vendor/qrcode.js` (Kazuhiko Arase, MIT, header kept in the file) and
`check/minio-getconfig-race.patch` (a patch to MinIO, offered under MinIO's licence, the GNU AGPL
version 3).

## Use it

- **Tools:** Rust 1.96.0 (`rust-toolchain.toml`), Docker with Compose, Python 3, and the patched
  MinIO that `check/ci_tools.sh` builds (it sets `MINIO_BIN`; the pins it needs are the `env` block
  of `.github/workflows/ci.yml`). `nightly-2026-08-04` is needed only for `cargo udeps` and the fuzz targets.
- **Build:** `cargo build --workspace --all-targets --locked`.
- **Test:** `env=$(check/test_env.sh) && eval "$env"` starts PostgreSQL 17 and MinIO in memory; then
  `cargo test --workspace --locked`; `check/test_env.sh stop` removes them. CI runs one crate per job
  with `cargo test -p <crate> --locked --no-fail-fast`.
- **Lint:** `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`
  and `RUSTDOCFLAGS='-D warnings' cargo doc --workspace --no-deps --locked`.
- **Run a local shard:** `check/docker_smoke.sh` builds the image, makes the secrets, starts the
  Compose stack in `deploy/` and checks it; read it for the exact commands and settings.
- **Use the web page:** `python3 -I check/page_e2e.py main-check` and `funds-check` build the stack
  and drive the page in a real browser.
- **Fuzz:** `python3 -I check/fuzz_journal.py smoke` builds the journal targets, replays their
  regression inputs and runs them seeded.

Each claim and its command is under Verify; `.github/workflows/ci.yml` runs them.

## How it works

The diagrams and tables below are generated from `docs/workspace.dsl` and `docs/raci.toml`; edit
those and run `python3 check/repodocs.py gen` (it needs Docker and `pip install cogapp==3.6.0
PyYAML==6.0.3 markdown-it-py==4.0.0`).

<!-- [[[cog import repodocs; cog.out(repodocs.diagrams()) ]]] -->
<!-- [[[end]]] -->

<!-- [[[cog import repodocs; cog.out(repodocs.crates()) ]]] -->
<!-- [[[end]]] -->

<!-- [[[cog import repodocs; cog.out(repodocs.patterns()) ]]] -->
<!-- [[[end]]] -->

## Who does what

<!-- [[[cog import repodocs; cog.out(repodocs.roles()) ]]] -->
<!-- [[[end]]] -->

<!-- [[[cog import repodocs; cog.out(repodocs.raci()) ]]] -->
<!-- [[[end]]] -->

## Verify

Each check fails hard when a tool it needs is missing. CI runs every row on GitHub-hosted runners:
the merge queue runs all of them, a pull request the rows its changed paths need, and the fuzz run
and the dependency audit run daily on `main`. Its job summary lists each test binary and how many
tests passed.

| What | Command | Expected |
| --- | --- | --- |
| Format, lints and docs | `cargo fmt --all --check && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo doc --workspace --no-deps --locked` | exit 0 |
| Every Rust test, with the test PostgreSQL and MinIO | `env=$(check/test_env.sh) && eval "$env"`, then `cargo test --workspace --locked > test.log 2>&1 && python3 check/test_inventory.py test.log` | `PASS`: no test failed, ignored or filtered out, and every binary reported |
| Every migration is additive for one release, so the previous release starts on the newer schema | `python3 -I check/migrations_additive.py && python3 -I check/migrations_additive_selftest.py` | two lines starting `PASS` |
| No migration takes a long lock or rewrites a table on a live database, linted by Squawk (pinned by version and SHA-256) | `SQUAWK_BIN=<squawk> SQUAWK_VERSION=2.77.0 python3 -I check/migrations_squawk.py && python3 -I check/migrations_squawk_selftest.py` | two lines starting `PASS` |
| Lints stop a plain build, and the wildcard lint (`clippy::wildcard_enum_match_arm`) stops a wildcard arm in each file that denies it | `python3 check/lints_deny.py` | last line starts `PASS` |
| Supply chain | `cargo hack check --workspace --each-feature --locked && cargo audit --deny warnings && cargo deny check` | exit 0 |
| Timings come from the budget | `python3 check/timing_literals.py && check/timing_literals_selftest.sh` | two `PASS` lines |
| Every network name in the journal's readers is in the predicate or a listed table | `python3 check/network_literals.py && check/network_literals_selftest.sh` | two `PASS` lines |
| Seal speed | `cargo run --release --locked -p fbx-core --example seal_speed` | exit 0 |
| The hourly snapshot inside the server loop's step | `cargo run --release --locked -p fbx-server --example snapshot_speed` | a `SNAPSHOT` line and a `PASS` line for encoding 4, then for `5-switch`, `5-pruned` and encoding 3; exit 0 |
| A committed segment of the maximum size reads back inside half of `SEGMENT_READ_BOUND` in a release build, with the test PostgreSQL | `env=$(check/test_env.sh) && eval "$env"`, then `cargo run --release --locked -p fbx-io --example readback_speed` | a `READBACK` line and a `PASS` line; exit 0 |
| Clearing rules, second build | `python3 check/clearing_cases.py && python3 check/fuzz_tie_price.py && python3 check/fuzz_unfilled.py` | `clearing_cases.py` prints `PASS` on every line; each fuzz script ends with its count, 0 |
| Seal commitment, second build | `python3 check/seal_commitment.py` | every line `PASS` |
| Record formats 1 and 2, second build | `python3 check/journal_lines.py && python3 check/journal_lines_selftest.py` | every line `PASS` |
| The test inventory itself | `python3 check/test_inventory_selftest.py` | `PASS` |
| The image as deployed | `check/docker_smoke.sh`, as a user other than root | every line `PASS` |
| Sign-in flows against Kratos | `python3 -I check/kratos_flows.py` | every line `PASS` |
| The web page in a browser, and the funds page on a funds stack and a mainnet-mode stack | `python3 -I check/page_e2e.py main-check && python3 -I check/page_e2e.py funds-check` | every line `PASS` |
| The journal fuzz targets: they build, replay every committed regression input, and run seeded from a corpus the crate's own encoder writes, with no crash, hang or limit | `python3 -I check/fuzz_journal.py smoke` (Rust `nightly-2026-08-04`, cargo-fuzz 0.13.2) | `PASS` lines, last `PASS: the journal fuzz smoke` |
| The journal fuzz run: signatures from recorded libFuzzer reports, and its workflow's pins and budget | `python3 -I check/fuzz_journal_selftest.py` | `PASS` |
| The daily dependency audit: its scan and verdict on recorded `cargo audit` and `cargo deny` output, and its workflow's pins | `python3 -I check/daily_audit_selftest.py` | `PASS` |
| A change runs only the jobs its class needs: `check/ci_classes.toml` maps each tracked path by its longest listed prefix to one class, an unknown path to FULL, a pull request takes the union of its paths' classes from the merge base, a push to `main` runs every job so the caches stay warm, and a missing commit or a bad table fails the job | `check/ci_changes_selftest.sh` | one `PASS` line |
| The workflows run only on GitHub's `ubuntu-24.04` runners, use no privileged trigger, name no stored credential, grant nothing beyond `contents: read`, keep the checkout token out of the tree and pin every action by commit SHA; every commit of a pull request or merge group is authored and committed under a GitHub noreply address | the first check step of the `changes` job in `.github/workflows/ci.yml`, and `actionlint` 1.7.12 on `.github/workflows` | exit 0 |
