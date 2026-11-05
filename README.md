# fbx-exchange

A generic frequent batch auction exchange: the matching engine, REST API, records, web page and
AWS deploy. Spec 1 (`specs/001-crypto-batch-demo.md`) opens it with one market, BTC/USDT, for
market makers and retail traders, in a certification environment with test assets.

- `specs/` holds the product specs and the production needs they build toward.
- `check/` holds the Python ground truth for the clearing rules (rules 9 to 11), the seal
  commitment and the journal's record lines.
- `crates/` holds the Rust workspace.

## Verify

| What | Command | Expected |
| --- | --- | --- |
| Clearing rules ground truth | `python3 check/clearing_cases.py` | every line `PASS`, exit 0 |
| Tie-break never moves the price | `python3 check/fuzz_tie_price.py` | `price changed by the tie-break: 0` |
| Unfilled resting orders never move the price | `python3 check/fuzz_unfilled.py` | `moved the price through step 2: 0` |
| Format, lints, tests (first `env=$(check/test_env.sh) && eval "$env"` (it fails hard if a tool is missing or a service does not start), which starts PostgreSQL 17 and MinIO fresh and in memory and sets the four `FBX_TEST_*` variables; see `crates/fbx-io/README.md`) | `cargo fmt --all --check && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --locked` | exit 0 |
| Rust gives the Python model's outcome on 2,500 seeded books, and the books are the same under `PYTHONHASHSEED` 0, 1 and 4242 | `cargo test --locked -p fbx-core --test clearing vectors` | `2 passed`, exit 0 |
| The sealed-state commitment `C` matches its five published vectors, and changing any encoded field or the order of two orders changes it, in Python and in Rust | `python3 check/seal_commitment.py && cargo test --locked -p fbx-journal --test commitment` | every line `PASS`; `9 passed`, exit 0 |
| Journal records are canonical JSON lines chained by SHA-256; segments check themselves; the active-chain walk follows recoveries and stops at gaps (spec 1 Records 2, 3, 5) | `python3 check/journal_lines.py && cargo test --locked -p fbx-journal --test chain` | every line `PASS`; `37 passed`, exit 0 |
| The journal database enforces the lease and the chain itself: the writer role writes only through its functions, an old writer is fenced even on its own connection, a takeover waits for in-flight writers and ends any that hold the lease too long, segments are defined once from their rows (spec 1 Records 3) | start PostgreSQL 17 as in `crates/fbx-io/README.md`, then `FBX_TEST_DATABASE_URL=postgres://postgres:fbxtest@127.0.0.1:55432/postgres cargo test --locked -p fbx-io --test db` | `19 passed`, exit 0 |
| Segments go to a write-once bucket once, with S3 checking their SHA-256; other bytes under a taken key are an integrity breach; a locked segment cannot be deleted; the acknowledged records are the unbroken run in the bucket, a crash between defining and uploading loses and forks nothing, and a backlog across a recovery archives one generation per segment (spec 1 Records 3) | start PostgreSQL 17 and MinIO as in `crates/fbx-io/README.md`, then `cargo test --locked -p fbx-io --test archive` with the four `FBX_TEST_*` variables set | `7 passed`, exit 0 |
| The reference price is the last clearing price under 10 minutes old, else a Coinbase mid under 10 seconds old and at most 1 second ahead, else none; Coinbase's ticker reads to a mid rounded down to the tick (spec 1 rule 3) | `cargo test --locked -p fbx-api --test reference` | `5 passed`, exit 0 |
| The service drives the writer on a clock: seals on the UTC schedule with each outcome right after, acknowledges writes only once archived, refuses orders but takes cancels in a clock fault and skips its seals, journals a clock sample every minute, goes into a records outage after 5 seconds unarchived and comes back with the bucket, snapshots on the hour (spec 1 rules 1, 3 and 4, Records 3, 6 and 7) | first `env=$(check/test_env.sh) && eval "$env"`, then `cargo test --locked -p fbx-api --test service` | `10 passed`, exit 0 |
| One version of each crate (except the named `syn` skip), allowed licences, known sources | `cargo deny check` | `advisories ok, bans ok, licenses ok, sources ok` |
| The writer's sequence: orders join the open batch, unsealed changes apply at once and sealed ones queue until the outcome, holds and IOC expiry, acceptance checks, fills, cancel-all, faucet; random sequences conserve assets and replay identically; a recorded outcome applies without clearing again; the trading fee: buys reserve it, an aggressive fill pays it once, a passive fill pays nothing, a sell pays at most its proceeds, and USDT is conserved counting the fee account (spec 1 rules 2 to 8, Records 4) | `cargo test --locked -p fbx-core --test engine` | `36 passed`, exit 0 |
| The public curves `D(p)` and `S(p)` at every limit price in a batch (rule 13) | `cargo test --locked -p fbx-core --test clearing curves` | `3 passed`, exit 0 |
| The writer journals every request, seal and outcome in one transaction each; a restart writes the journal again through the same code and refuses any record it would not write (a missing or extra balance); recorded outcomes apply as recorded, tie rotation included, and a sealed batch with no outcome record gets its outcome once; queued requests get their final answers; a write reports the record it created and a retry the same one; a dropped call or a lost lease stops the writer; numbers above 2^53 - 1 are refused before the engine; archived records walk back to the journal; each fill record carries its fee and a restart rebuilds the fee account; a snapshot of the whole state goes to the bucket create-only and the journal names it by digest; the same state gives the same bytes, also after a restore; a restart loads the newest named snapshot that matches, passes over and reports one that does not, never uses an unnamed object, and still checks every record after it; replay rebuilds each snapshot record from the state it covers, so a start from the launch checks every snapshot, and the drill check reads every named object (spec 1 rules 4, 7 and 15, Records 3, 4 and 6) | start PostgreSQL 17 and MinIO as in `crates/fbx-io/README.md`, then `cargo test --locked -p fbx-server --test writer` with the four `FBX_TEST_*` variables set | `28 passed`, exit 0 |
| A lint stops a plain local build, not only CI | `python3 check/lints_deny.py` | exit 0, last line starts `PASS` |

CI (`.github/workflows/ci.yml`) runs all of these, with PostgreSQL 17 as a service and MinIO built from its last release, plus
cargo-hack, cargo-udeps and cargo-audit on every pull request.
