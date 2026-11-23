# Spec 1y: what the exchange owes custody slices 2 to 4 (plan)

Status: draft plan, 2026-11-23, not yet reviewed. Risk tier A (it feeds the money service's tests).
Scope: the fbx-exchange side of custody spec 3a-3 slices 2, 3 and 4 (addresses and deposits,
withdrawals, reconciliation) on a **test journal** with a `BTC/bitcoin-testnet4` rail (regtest in
CI). Gap map item 1 (`~/claude/fbx-next/pilot-gap-2026-11-23.md`, section 2). Measured on
fbx-exchange `origin/main` 8a996579 and fbx-custody `main` 0b77ed61. No cargo was run for this plan.

## 1. What slices 2 to 4 need, and what main already has

3a-3 section 8 lists, per slice, the 1o calls and the "Needs another spec" items (3a-3 section 10).
Each row below is proved on main by a file and line, read with `git show origin/main:<file>` or
`sed -n` in this worktree.

| Need (3a-3) | Slice | State on main | Proof |
|---|---|---|---|
| Every 1o call of slices 1 to 4 (`lease`, `verified_run`, `journal`, `address_requests`, `address`, `credit`, `removed`, `pending`, `watch`, `cursors`, `cursor`, `withdrawals`, `prepared`, `broadcast`, `sent`, `completed`, `reopened`, `paid_twice`, `paid_twice_reversed`, `failed`, `failure_reversed`, `cut`, `reconcile`) | 1-4 | **done** | `crates/fbx-api/src/internal.rs:134-161` (#129, #137, #155, #158) |
| Items 1 to 6 (`journal`, `rail_state`, `authorize`, `rail_pause`, `funding_stop`, `reference_price`) | 1, 6, 7 | **done** (routes exist) | `internal.rs:136,145,146,152,153,155` |
| The verified-run gate on a test journal with no verifier (gap map "Unknowns" row 2) | 2, 3 | **done**: `FBX_BACKUP_POSITION=primary` answers the archive's acknowledged checkpoint of the active generation, else 503 `backup` | `crates/fbx-api/src/service.rs:1511-1514`, `:1565-1576`; `main.rs:1099-1104` |
| Item 10, the conflict rule on `BTC/bitcoin` | 6 | **done**, mainnet only | 1c line 180 ("on `BTC/bitcoin` it shares at least one outpoint"); `crates/fbx-server/src/ledgers.rs:1531-1548` |
| Item 11, no coin shared with another withdrawal's live attempt | 6 | **done**, mainnet only | 1c line 180 ("Across withdrawals"); `ledgers.rs:1553-1555`, `:1563` |
| Item 12, a failure for authorized-only attempts | 6 | **done**, mainnet only | 1c line 179; `ledgers.rs:3502` |
| Item 13, a cancel's `withdrawal_prepared` where its authorization is taken | 6 | **done**, mainnet only | 1c line 180 ("A cancel's `withdrawal_prepared` is taken in every state"); `ledgers.rs:708-715` |
| Item 23, one `withdrawal_broadcast` per change of result | 3 | **done on a mainnet journal only**. A test journal still writes one record per broadcast | 1c line 185 ("This holds in a mainnet journal only"), line 123, line 379 ("three for one attempt are taken"); `ledgers.rs:2904-2915` (`self.is_mainnet()`), `book.rs:1200-1214`; replay re-runs the same path, `replay.rs:442-449` |
| Item 17, a recovery's cut is never before the verified run | 2, 3 (rows 6, 7); pilot start | **true on a mainnet journal, false on a test journal run with `primary`** (section 2) | spec 1 line 456 and Records 3 step 1 (lines 630-636); 1c line 193; `service.rs:1565-1576` |
| Item 19, a recovery at a chosen cut that a test can run | 2, 3 (rows 6, 7) | **missing**. Recoveries exist only inside fbx-exchange's own tests | `git grep -n "Chain::recover(" origin/main -- crates` finds only `tests/` files and `chain.rs:153`; the recipe is `crates/fbx-api/tests/http.rs:1261-1298` |
| Item 18, a controllable verifier | 6 (row 38) | mainnet; deferred (section 6) | |

So for slices 2 to 4 on a test journal, the exchange owes three things: the recovery harness
(item 19), the cut rule written for test journals (item 17), and a decision on item 23 for test
journals. Items 10 to 13 are mainnet rules, already in 1c and in code; slices 2 to 4 on a test
journal do not use them.

## 2. The 1c amendments still missing

**A1. The recovery cut on every journal (item 17).** On a mainnet journal the verified run is the
verifier's checkpoint of the backup. Spec 1's walk starts there, so the cut is never earlier. On a
test journal run with `FBX_BACKUP_POSITION=primary`, the verified run is the **primary** bucket's
acknowledged checkpoint (`service.rs:1565-1576`). After a primary-region loss the walk reads the
backup bucket, and replication can lag the primary. The cut can then fall before a record the
custody service already broadcast on. The custody gate (3a-3 section 5, "Between the check and the
act") would then rest on a false rule.

Exact change to `specs/001c-record-format-2.md`: after line 193 (the last bullet of "What replay
cannot check"), add this paragraph:

> **The recovery cut, on every journal.** A recovery's cut is never before the verified run that
> `GET verified_run` (spec 1o) last answered. On a mainnet journal spec 1 Records 3 keeps it: the
> walk starts at the newest verified checkpoint of the backup. A test journal run with
> `FBX_BACKUP_POSITION=primary` answers the primary bucket's acknowledged checkpoint, which the
> backup may not hold yet, so such a journal is never recovered from its backup: a lost primary
> region ends it, and the operators launch a new journal and return the testnet coins by hand. A
> test journal run with `verifier` follows the mainnet rule. Replay cannot check this rule; the
> fbx-exchange recovery harness (spec 1y) refuses a cut that breaks it.

**A2. Item 23 on a test journal: no 1c change (recommended).** 1c line 185 keeps repeats of one
result on a test journal, and replay re-runs the writer's own `broadcast` (`replay.rs:442-449`).
Making the writer answer a repeat on a test journal would make replay refuse older test journals
that hold repeats, unless replay kept a second path. The smaller fix is on the custody side. Before
each `POST broadcast` on a test journal, the service reads the attempt's newest result from the
pass's `withdrawals` answer (`internal_protocol.rs:1816-1830`, `"broadcasts"`). It skips the call
when the result is the same. One holder writes broadcasts under the lease, so the read is current
for its pass. A lost answer whose record was written is seen at the next pass's read, and no second
record is written. That gives rows 13 and 15 of 3a-3 one record per change of result. This is a
one-line rule in 3a-3 6d, written in fbx-custody, not here. If the owner wants the exchange to
enforce it instead, see open question 2.

## 3. The recovery harness (item 19)

**What it must offer the custody tests** (3a-3 rows 6 and 7):
- a primary-region recovery at a cut the test picks, on the real journal database. The parent is
  the cut record, a new generation starts, and the orphaned segments are listed. This is the same
  as spec 1 Records 3 step 4, and as `tests/http.rs:1261-1298` does today;
- a refusal of every cut that breaks A1 or that the real procedure could not reach;
- a pinned generation id, so runs are deterministic;
- no change to how the exchange decides anything. The real `fbx-exchange` binary is started again
  on the recovered database and does its own start-up, key-store recovery
  (`crates/fbx-api/src/http.rs:1969`) and gate.

**Interface.** A second binary, `fbx-recover-at`, in `crates/fbx-api`, with
`required-features = ["test-util"]` (the crate's existing feature, `Cargo.toml` line 17). The
production image builds only `--bin fbx-exchange` with no features (`Dockerfile` line 8), so it
never holds this binary.

```
fbx-recover-at --at <seq> --verified <seq> --generation <32 hex>
  env FBX_JOURNAL_URL, FBX_JOURNAL_ADMIN_URL
stdout, one JSON line: {"parent":{"gen","seq","hash"},"generation","recovery_seq","orphaned":[{"gen","first"}]}
exit 0 done; exit 2 naming the cause
```

Order of work, each step fails hard:
1. A missing setting or argument exits 2 naming it.
2. A mainnet journal (`fbx_io::is_mainnet`) is refused.
3. `--at` below `--verified` is refused (A1). The test reads `--verified` from `GET verified_run`
   just before it stops the exchange.
4. `--at` that is not the `last` of a row of the `segment` table (`crates/fbx-io/migrations/
   V1__journal.sql:18-25`) is refused, since a backup holds whole segments.
5. It lapses the stopped writer's lease with `fbx_test_db::advance_lease_clock`
   (`crates/fbx-test-db/src/lib.rs:73`), never by sleeping. A writer that still holds the lease
   after that is refused.
6. It lists the segments past `--at` as orphaned, deletes their rows and the journal rows past
   `--at` (the `http.rs:1267-1277` recipe), and appends `Chain::recover` with the parent's format
   (`crates/fbx-journal/src/chain.rs:153`) through `JournalDb::append`. MinIO objects stay, as in
   spec 1.

The test owns the exchange process: it kills it, runs the harness, and starts the binary again.
For row 6's orphaned case, a record must stay outside the verified run. The test then runs the
exchange with `FBX_BACKUP_POSITION=verifier` and posts its own checkpoints over the verifier
listener (`internal.rs:175`, mutual TLS from the test's `rcgen` CA through `FBX_VERIFIER_CA` and
`FBX_VERIFIER_LEAF_KEYS`). A test journal may use `verifier` (`http.rs:1635-1643` limits only
mainnet), and the exchange still checks every posted hash (`verified_run.rs:46`).

**Where it lives.** `crates/fbx-api/src/bin/fbx-recover-at.rs`, with `fbx-test-db` as an optional
dependency that `test-util` turns on.

**How fbx-custody's CI gets it.** 3a-3 slice 1's `check/exchange.sh`, in fbx-custody, does this:
- fetches fbx-exchange at the pinned commit, read-only (open question 1);
- builds `cargo build --locked -p fbx-api --features test-util --bins` into its own
  `CARGO_TARGET_DIR`;
- exports `FBX_EXCHANGE_EXE` and `FBX_RECOVER_AT_EXE`;
- starts PostgreSQL and MinIO with that checkout's `check/test_env.sh`, and stops them after.

A missing tool fails the step naming it. This plan pins the interface. The script is custody's.

**Build or buy.** Searched 2026-11-23: "PostgreSQL point-in-time recovery recovery_target_lsn
test harness fault injection event sourcing truncate journal". PostgreSQL's `recovery_target_lsn`
([docs](https://www.postgresql.org/docs/10/recovery-target-settings.html)) rolls a database back
to a WAL position. It cannot write the `region_loss_recovery` record, pick a segment boundary, list
orphans or refuse a cut before the verified run. Those are the exchange's own rules
(`chain.rs:153`). So we build a thin binary over existing code: `Chain::recover`,
`JournalDb::append` and `advance_lease_clock`. Nothing new decides anything.

**Spike before build** (slice Y2, pinned in the test file before the code):
- whether `Writer::start` picks a snapshot past the cut;
- whether a recovery whose parent is a segment's `last` while a later segment was only defined (not
  put) starts clean.

## 4. Slices, tests first

Each slice is its own PR, in the order plan, failing tests, code (common rules).

| Slice | Builds | Tests (named for the outcome; each fails without its code) | Verify |
|---|---|---|---|
| Y1 | A1 written into 1c (spec only) | none: text | the 1c diff equals section 2's quote |
| Y2 | failing tests for the harness, in `crates/fbx-api/tests/recover_at.rs`, against the real binary, PostgreSQL and MinIO | `a_recovery_at_a_chosen_cut_keeps_every_record_up_to_it` (the restarted `fbx-exchange` has the recovery record at cut + 1; a repeated write of a record at or below the cut answers its first position with `first` false; one past it is written anew); `verified_run_answers_503_until_the_new_generation_is_acknowledged`; `a_cut_below_the_verified_run_is_refused`; `a_cut_inside_a_segment_is_refused`; `a_mainnet_journal_is_refused`; `a_missing_setting_exits_2_naming_it`; `a_held_lease_is_refused` | `cargo test -p fbx-api --features test-util --test recover_at`: every test fails (no binary) |
| Y3 | `fbx-recover-at` and the feature wiring | Y2's tests; `the_production_build_has_no_recovery_binary` (`cargo metadata` shows `required-features = ["test-util"]` on it, and the `Dockerfile` builds only `fbx-exchange`) | full CI, `check/test_inventory.py` `PASS` with `recover_at` in the list |

What custody must build, not this repo: A2's read-before-broadcast rule (3a-3 6d) and
`check/exchange.sh` (3a-3 slice 1).

## 5. Done when

- Y1 to Y3 are merged on fbx-exchange main, and CI is green on that tree.
- fbx-custody's `check/exchange.sh` builds that commit and exports both binaries.
- 3a-3 rows 6 and 7 lose "blocked" in fbx-custody.

## 6. Mainnet only, deferred, with the risk

| Deferred | Why a test journal does not need it | Risk |
|---|---|---|
| Items 10 to 13 and 23 on mainnet | already in 1c and in code (section 1); used only by 3a-3 slice 6 | none new: they wait for slice 6's tests to exercise them end to end |
| Item 18, a controllable verifier for "fresh but behind" (row 38) | row 38 is mainnet. The verifier-listener posting of section 3 already gives a test a position it controls. It is not specified as 1n's verifier | slice 6 may need 1n's real verifier, not the test posting a position |
| The production recovery procedure (1p section 12 runbook) and its A1 check | a test journal under A1 is never recovered from its backup | a region loss during the testnet pilot ends that journal; testers lose testnet coins and trading history only |
| Items 20 to 22 (no user cancel once authorized; bounding `watch`; what reconciliation journals each minute) | 20 is mainnet; 3a-3 decides 21 and 22 for the pilot (decided 5 and 6) | `watch` grows with the journal; fine for a short pilot |
| The operator command line, the verifier binary, 1n 6b and 6d | no real money, no enrolment | unchanged from the gap map, section 4 |

## 7. Open questions for the owner

1. How does fbx-custody's CI read the private fbx-exchange repo at a pinned commit? Recommended
   default: a read-only deploy key on fbx-exchange, held as an fbx-custody Actions secret.
2. Should the exchange, not the custody service, enforce item 23 on test journals? Recommended
   default: no. A2 keeps old test journals replaying and needs no exchange change.
3. Do you accept that a testnet pilot journal is ended, not recovered, after a primary-region
   loss? Recommended default: yes (A1).
