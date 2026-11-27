# Spec 1y: what the exchange owes custody slices 2 to 4 (plan)

Status: draft plan, 2026-11-23; Codex rounds 1 to 4 answered (`plan1y-review.md` to `plan1y-review4.md`,
`plan1y-answers.md` in
`~/claude/fbx-next/design-review-2026-11-18/`). Code review round 1 (`plan1y-code-review1.md`,
`plan1y-code-answers.md`, same folder) added the same-database check, the commit classification
under a stop point, `FBX_RECOVER_AT_BOUND_MS`, the non-Unicode argument refusal and the custody
lease test without a wall-clock wait, all below. Round 2 (`plan1y-code-review2.md`) added the
standby and server-start checks to the one-database proof, with a rebuttal recorded in step 2,
and the custody lease test's order (section 3). Round 3 (`plan1y-code-review3.md`) added the
check through the lease connection, in step 2. Risk tier A (it feeds the money service's tests).
Scope: the fbx-exchange side of custody spec 3a-3 slices 2, 3 and 4 (addresses and deposits,
withdrawals, reconciliation) on a **test journal** with a `BTC/bitcoin-testnet4` rail (regtest in
CI). Gap map item 1 (`~/claude/fbx-next/pilot-gap-2026-11-23.md`, section 2). Measured on
fbx-exchange `origin/main` 8a996579 and fbx-custody `main` 0b77ed61. No cargo was run for this plan.

**`fbx-recover-at` is a test fixture, not a recovery procedure.** It lets fbx-custody's tests ask
one question: "the exchange came back at an earlier cut; does custody cope?" It must never be used
to recover a real journal. It refuses every mainnet journal, and every run prints
`fbx-recover-at: test fixture, not a recovery procedure` on standard error first.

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
| Item 17, a recovery's cut is never before the verified run | 2, 3 (rows 6, 7); pilot start | **true on a mainnet journal; on a test journal run with `primary` it is an assumption** (section 2) | spec 1 line 456 and Records 3 step 1 (lines 630-636); 1c line 193; `service.rs:1565-1576` |
| Item 19, a recovery at a chosen cut that a test can run | 2, 3 (rows 6, 7) | **missing**. Recoveries exist only inside fbx-exchange's own tests | `git grep -n "Chain::recover(" origin/main -- crates` finds only `tests/` files (the constructor is `chain.rs:153`); the recipe is `crates/fbx-api/tests/http.rs:1261-1298` |
| Item 18, a controllable verifier | 6 (row 38) | mainnet; deferred (section 7) | |

So for slices 2 to 4 on a test journal, the exchange owes three things: the test fixture (item
19), the cut rule written down for test journals (item 17), and a decision on item 23 for test
journals. Items 10 to 13 are mainnet rules, already in 1c and in code; slices 2 to 4 on a test
journal do not use them.

## 2. The 1c amendments still missing

**A1. The recovery cut on a test journal (item 17): an assumption and its consequence.** On a
mainnet journal the verified run is the verifier's checkpoint of the backup, and spec 1's walk
starts there, so the cut is never earlier. On a test journal run with `FBX_BACKUP_POSITION=primary`
the verified run is the **primary** bucket's acknowledged checkpoint (`service.rs:1565-1576`).
Replication can lag the primary, so a recovery from the backup could cut before a record custody
acted on. No exchange code can stop an operator from doing that. So A1 is not an invariant. It is
an assumption that the pilot keeps by never recovering such a journal.

No real recovery command exists today. `main.rs:138-141` takes only `install`, `check-feed`, `key`
and `check-records`, and `git grep -n "Chain::recover(" origin/main -- 'crates/*/src'` finds
nothing: no source file calls the constructor (`crates/fbx-journal/src/chain.rs:153`). So there is nothing else to guard
now. Exact change to `specs/001c-record-format-2.md`: after line 193 (the last bullet of "What
replay cannot check"), add this paragraph:

> **The recovery cut, an assumption on a test journal.** On a mainnet journal a recovery's cut is
> never before the verified run, because spec 1 Records 3's walk starts at the newest verified
> checkpoint of the backup. A test journal that ran with `FBX_BACKUP_POSITION=primary` has no
> recovery from backup: its verified run is the primary bucket's, which the backup may not hold
> yet, so a region loss ends it, and the operators launch a new journal and return the testnet
> coins by hand. The custody service's gate (spec 3a-3 section 5) assumes this; replay cannot
> check it. Any future recovery command must refuse a journal that is not mainnet.

Two more guards come with it:
- **(a) Runbook line.** `docs/pilot-runbook.md`, section "Operating the pilot" (line 600), gains:
  "A test journal that ran with `FBX_BACKUP_POSITION=primary` is never recovered from backup: a
  region loss ends it (spec 1c, 'The recovery cut')." A test checks that the line exists
  (section 4).
- **(b) A requirement on the future recovery command.** The operator command line is not planned
  yet (gap map, slice 4; 1p 16.1). Its plan must include "refuses a journal that is not mainnet",
  with a test. This plan records the requirement in section 7, so that plan picks it up.

**A2. Item 23 on a test journal: no 1c change (recommended).** 1c line 185 keeps repeats of one
result on a test journal, and replay re-runs the writer's own `broadcast` (`replay.rs:442-449`).
Making the writer answer a repeat on a test journal would make replay refuse older test journals
that hold repeats, unless replay kept a second path. The fix goes on the custody side and is handed
to 3a-3 slice 3 (section 5). No exchange change.

## 3. The test fixture (item 19)

**What it must offer the custody tests** (3a-3 rows 6 and 7):
- a primary-region recovery at a cut the test picks, on the real journal database and store. The
  parent is the cut record, a new generation starts, and the orphaned segments are listed. This is
  spec 1 Records 3 step 4, and what `tests/http.rs:1261-1298` does today;
- the cut checked against what the store really holds, the same walk the writer makes at start;
- a pinned generation id, so runs are deterministic;
- no change to how the exchange decides anything. The real `fbx-exchange` binary is started again
  on the recovered database. It does its own start-up, its key-store recovery (`http.rs:1969`) and
  its gate.

**Interface.** A second binary, `fbx-recover-at`, in `crates/fbx-api`, with
`required-features = ["test-util"]` (the crate's existing feature, `Cargo.toml` line 17). The
production image builds only `--bin fbx-exchange` with no features (`Dockerfile` line 8), so it
never holds this binary.

```
fbx-recover-at --at <seq> --generation <32 hex> [--verified <gen>:<seq>:<hash>]
  env FBX_JOURNAL_URL, FBX_ADMIN_URL, FBX_BUCKET, FBX_BACKUP_POSITION, FBX_ENVIRONMENT, FBX_RETENTION_DAYS (spec 1n, "Retention per phase"; and the store's AWS settings, as fbx-exchange reads them)
  test seams: FBX_RECOVER_AT_STOP (a stop point), FBX_RECOVER_AT_BOUND_MS (the sessions' bound)
stdout, one JSON line: {"parent":{"gen","seq","hash"},"generation","recovery_seq","orphaned":[{"gen","first"}]}
exit 0: recovered, lease released
exit 2: refused before commit, naming the cause
exit 3: recovered (committed), but the lease release or the stdout line failed
exit 4: commit outcome unknown: inspect the journal's last generation before any retry
```

The setting names match the exchange's own (`main.rs:429`, `:458`, `:783`, `:1099-1105`).

**What each exit promises.**
- **Exit 0.** The recovery is committed and the lease is released.
- **Exit 2.** The transaction of step 6 is known not to have committed. Journal rows, `segment`
  rows and stored objects are as before. The lease epoch may have advanced, since taking the lease
  moves it to the next epoch (`JournalDb::connect`, `crates/fbx-io/src/db.rs:183-191`).
- **Exit 3.** The recovery is known to be committed, and then `JournalDb::release`
  (`db.rs:401-409`, which can fail) or the report failed. The test lets the lease lapse before
  restarting the exchange.
- **Exit 4.** The commit's answer was lost, and the step 6 check after a reconnect could not run.
  The fixture prints the one transaction that settles it. It locks first, then reads:
  `BEGIN; SELECT 1 FROM public.lease WHERE id = 1 FOR UPDATE; SELECT seq, encode(generation, 'hex')
  FROM public.journal ORDER BY seq DESC LIMIT 1; COMMIT;`
  The tables are `crates/fbx-io/migrations/V1__journal.sql:1-16`. The `FOR UPDATE` waits until any
  transaction still holding the lease row's shared lock has ended; the append takes that lock
  through `fbx_check_lease` (`V1__journal.sql:31`, called at `:88`). Only then does the read run,
  so it sees the final outcome. The recovery committed exactly when that row's generation is
  `--generation`. Nothing may be retried before this has been run.

**The floor: the verified position the exchange's own `verified_run` would answer.** It depends on
the journal's backup position, the same switch the exchange reads (`main.rs:1099-1105`):
- **`primary`.** The route answers the writer's acknowledged checkpoint (`service.rs:1565-1576`),
  which `Archiver::reconcile` computes at start (`crates/fbx-io/src/archive.rs:25-45`, its
  `acknowledged()`; `crates/fbx-server/src/writer.rs:630`). The fixture runs that same
  `reconcile` under its lease. The floor is that checkpoint only when it is in the journal's
  active generation, as the route filters it (`service.rs:1568-1570`). Otherwise the route would
  answer 503 `backup`, and the fixture exits 2 with "no verified position". So the floor is the end
  of the stored run, and the only possible cut is that end. **Only the tail not yet archived can be orphaned**, and no stored segment can.
  `--verified` is refused in this mode.
- **`verifier`.** The route answers the checkpoint a verifier posted, held in memory
  (`service.rs:1577-1588`; `crates/fbx-api/src/verified_run.rs:29-52`). A stopped exchange keeps
  no copy, so `--verified` is required. It is the checkpoint the test itself posted as the
  verifier. The fixture checks it with the exchange's own rule: `VerifiedRun::accept`
  (`verified_run.rs:29-52`), run against the journal's record hash at that sequence and the
  journal's active generation. `accept` compares the generation and the hash separately
  (`verified_run.rs:38-47`), so the fixture also requires the journal row at that sequence to
  carry the checkpoint's generation (`journal.generation`, `V1__journal.sql:12`). A checkpoint
  that names the active generation at an older record's sequence is refused. The floor is its
  sequence.
  **Stored segments past the verified position can be orphaned too.**

A test journal can run with `verifier`. `backup_source` takes it with only `FBX_BACKUP_BUCKET`
(`main.rs:1102`), and `check_backup_position` refuses non-verifier positions on mainnet only
(`http.rs:1635-1643`). In-process tests already configure a backup on a test journal
(`crates/fbx-api/tests/http.rs:6326`, `:6594`). No binary test yet starts a test journal with
`verifier` through to serving: `tests/binary.rs:1028-1030` checks only that a missing
`FBX_BACKUP_BUCKET` is refused. So Y2's verifier-mode orphan test starts one and asserts it serves. 3a-3 rows 6 and 7 run in `verifier`.

**One floor rule, in both modes.** The cut is never below the verified checkpoint, and that
checkpoint is a real record of the active generation. A held checkpoint of an older generation is
dropped (`verified_run.rs:39`, `:76-84`), and the primary checkpoint is filtered to the active
generation (`service.rs:1568-1570`). So in both modes the floor, and every cut, lies at or after
the active generation's first record. Two consequences follow:
- no stored segment of a later generation lies past the cut;
- no earlier recovery's parent can be the cut again.

The cross-generation orphan case and the competing-branch case (step 6) cannot arise end to end
through this fixture.
They are tested at library level, on the orphan function and the real `fbx_journal::walk`, with no
floor claim (section 4).

**Order of work.** Each step fails hard. No journal row, `segment` row or stored object changes
before step 6 commits; taking the lease in step 3 advances its epoch, and nothing else.
1. It prints the fixture line. A missing setting or argument exits 2 naming it. An argument
   that is not Unicode exits 2 naming it (`std::env::args_os`; `std::env::args` would panic).
2. **One database.** Before the lease or any change, it reads on an `FBX_ADMIN_URL` session and on
   an `FBX_JOURNAL_URL` session the cluster's `system_identifier` (`pg_control_system()`, which
   PostgreSQL 17.6 lets the writer role run: spiked 2026-11-24 with
   `SELECT system_identifier FROM pg_control_system()` as a plain login role), the database's
   oid (`pg_database`) and the launch row (`journal` at seq 1, generation and hash). Any
   difference exits 2 ("name different databases"): the mainnet check, the lease and the change
   must all be on one database. Nothing changes on either, the lease epoch included.
   Each session also reads `pg_is_in_recovery()`, which must be false (a standby is refused),
   and `pg_postmaster_start_time()`, which must be equal: one running server, so a replica, a
   clone or a promoted copy on another server is refused even with the same identifier, oid and
   launch row. The settling session of step 6 reads the same proof and must match, or the
   outcome is unknown (exit 4). The lease's own `JournalDb` connection is tied by the launch
   record it reads under the lease, which must equal the admin session's.
   **Round 3.** Before `JournalDb::connect`, the plain `FBX_JOURNAL_URL` session proves the
   identity, that it is not a standby, and that the journal is not mainnet (`is_mainnet` on that
   session too), so both URLs are proved before any lease. Right after `JournalDb::connect`, and
   before any read that decides anything, the fixture reads the launch record (generation and
   hash) through the lease-holding connection (`JournalDb::record_at(1)`) and compares it with the
   proof. On a mismatch it releases the lease, changes nothing else and exits 2, saying the lease
   epoch on that database advanced. Why not "before the lease, on the same connection":
   `JournalDb::connect` takes the lease as it connects (`db.rs:191`), and a test fixture must not
   change that production API. `JournalDb` exposes no raw query on its session: its reads are
   journal and segment reads (`record_at`, `tail`, `segments`), plus the test-only
   `timeout_ms_for_test`, which reads numeric `pg_settings` only and panics otherwise. So the
   system identifier, the server start and `pg_is_in_recovery()` cannot be read on the lease
   connection; the launch record is what it can prove there.
   **Rebuttal (round 2).** The review asks for tests that stand up physical replicas and promoted
   copies. Not done: this is a test-only fixture, built only with `test-util`, run against the
   single local test server of `check/test_env.sh`, and it refuses every mainnet journal. The
   comparison itself is tested at unit level, each value altered in turn, and the two-databases
   case end to end.
   Then a mainnet journal (`fbx_io::is_mainnet`) is refused.
3. **The lease.** It needs a free writer lease. The test stops the exchange cleanly, and
   `JournalDb::release` gives the lease back at once (`db.rs:401-409`). It never moves the lease
   clock. It takes the writer lease (`JournalDb::connect`, `db.rs:191`) before any read that
   decides anything. A lease still held by a live writer exits 2: "the lease is held; stop the
   exchange first".
4. **The floor and the boundary.** It finds the floor as above. Then it checks, independently of
   the database's `segment` rows, that `--at` is reachable in the stored walk. It runs
   `fbx_journal::walk` (`crates/fbx-journal/src/walk.rs:335-346`) over
   `SegmentStore::list` (`crates/fbx-io/src/store.rs:275-281`) from the launch. The walk follows
   recoveries and upgrades across generations. `--at` must be the last record of a segment on
   that walk, at or above the floor, with the journal's record hash there. That refuses a cut at a
   segment that is defined but not uploaded (a definition comes before its upload,
   `db.rs:582-584`) and a cut below the floor.
5. **The generation.** `--generation` must differ from every generation in the journal's rows and
   in every stored segment key (`store.rs:275-281`). Replay refuses a reused generation
   (`crates/fbx-server/src/replay.rs:130-139`), while `Chain::recover` checks only the parent's
   (`crates/fbx-journal/src/chain.rs:153-163`).
6. **One transaction.** On one admin connection under the lease it does three things, then
   commits: it deletes the journal rows and the `segment` rows past `--at` (the
   `http.rs:1267-1277` recipe), appends `Chain::recover` with the parent's format through the
   journal's append function, and reads the new tail back. Any failure before `COMMIT` rolls it
   all back (exit 2).
   - **A lost commit answer.** If `COMMIT` returns an error, the fixture reconnects and opens one
     transaction. It first takes the lease row's exclusive lock (`SELECT ... FROM public.lease
     WHERE id = 1 FOR UPDATE`). The original transaction's append holds a shared lock on that row
     until it ends (`fbx_check_lease`, `V1__journal.sql:31`, called from the append at `:88`), so
     this waits out any commit still in flight. Then, in a fresh statement of the same
     transaction, it reads the journal's last row. Its generation is `--generation`: committed, go
     on to step 7. It is not: not committed, exit 2. Both of the fixture's sessions set
     `transaction_timeout` and `lock_timeout` to the writer's transaction bound
     (`fbx_budget::WRITER_TRANSACTION_BOUND`, `db.rs:62`), as the writer role has it (`db.rs:141`).
     So the original transaction cannot outlive the wait. If it cannot reconnect, the lock wait
     times out, or the read fails, it exits 4.
   - **Every commit error is classified this way**, with or without a stop point. The stop points
     `lose_commit_answer` and `lose_commit_answer_and_reconnect` only add a lost answer after a
     commit that returned; a real `COMMIT` error under them goes through the same lock-then-read.
   - **The bound's test seam.** `FBX_RECOVER_AT_BOUND_MS` (milliseconds, above 0) replaces the
     bound on both sessions. The binary is built only with `test-util`, so production never reads
     it. A test that holds a commit open sets it long, so its orchestration never races the 2 s
     bound; a separate test, with it unset, proves the production bound ends a held commit.
   - **Orphans.** The orphan list is computed by one function, `orphans(store, cut)`, with two
     parts. First, every stored segment that the walk of step 4 reaches past `--at`, in any
     generation. Second, every stored segment of every generation whose first record names the
     cut as its parent: the competing branches at that point, including ones an earlier recovery
     already orphaned. The walk picks a branch only when its recovery names every other
     candidate's generation as orphaned (`choose`, `crates/fbx-journal/src/walk.rs:480-496`;
     names come from the orphaned keys' generations, `walk.rs:134-139`). So leaving out a sibling
     would make the walk ambiguous or pick another branch.
   - **Deleted records are gone.** A defined-but-unuploaded segment past the cut has no object,
     so it is not listed. Its row and its records are deleted. The archiver defines segments only
     from rows still in the journal (`archive.rs:115-122`), so the new writer never writes those
     records again.
   - **Nothing in MinIO is deleted**, as in spec 1.
7. It releases the lease explicitly (`JournalDb::release`). On success the exchange restarts at
   once; if the release fails, it exits 3.

**The custody lease.** The custody lease is the `custody_lease` row, not the journal
(`crates/fbx-io/migrations/V15__custody_lease.sql:1-5`). The fixture leaves it untouched. Its token
only rises (`fbx_custody_lease`, same file, line 23), so after the restart a holder's old token is
stale, and the next grant is above every token from before the recovery. A test proves it
(section 4), in this order: (a) after the recovery and the restart, with the old holder and
token still on the row, the old token's write is 409 `lease` (the restarted service holds no
custody lease in memory, `service.rs:364-372`, so no time needs to pass); (b) the test stops the
exchange, clears the old holder on the row (`UPDATE public.custody_lease SET holder = NULL`,
which leaves the token as it is), restarts it, and the next grant is above the old token; (c) the
old token's write is still 409 `lease` after that grant. It never waits out the restart's custody
grace (`service.rs:271-275`, a monotonic clock the binary does not let a test move).

**Holding a record outside the verified run.** Row 6's orphaned case needs a record outside the
verified run. The test runs the exchange with `FBX_BACKUP_POSITION=verifier` and posts its own
checkpoints over the verifier listener (`internal.rs:175`, mutual TLS from the test's `rcgen` CA
through `FBX_VERIFIER_CA` and `FBX_VERIFIER_LEAF_KEYS`). The exchange still checks every posted
hash (`verified_run.rs:46`). The test passes the same checkpoint to the fixture as `--verified`.

**Where it lives.** `crates/fbx-api/src/bin/fbx-recover-at.rs`.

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
to a WAL position. It cannot write the `region_loss_recovery` record, walk the segment store, list
orphans or refuse a cut below the store's run. Those are the exchange's own rules. So we build a
thin binary over existing code: `Archiver::reconcile`, `SegmentStore::list`,
`fbx_journal::walk`, `Chain::recover` and `JournalDb`. Nothing new decides anything.

## 4. Slices, tests first

Each slice is its own PR, in the order plan, failing tests, code (common rules). The tests live in
`crates/fbx-api/tests/recover_at.rs` and run the real binaries against PostgreSQL and MinIO.

**Y1 (spec only).** A1 goes into 1c, and the runbook line (a) goes into `docs/pilot-runbook.md`.
It is checked by the Y1 diff matching section 2's quotes.

**Y2 (failing tests only).** The commit carries only scaffolding, so each test reaches its own
assertion:
- the `[[bin]] fbx-recover-at` entry in `Cargo.toml`, **without** `required-features`;
- a `main` that exits 64 and does nothing.
- `crates/fbx-api/src/recover_at.rs` with an `orphans` stub that returns an empty list.

Each test's own red line from this commit is recorded in the PR.

| Test | Expected outcome | Red in Y2 because |
|---|---|---|
| `a_recovery_at_a_chosen_cut_keeps_every_record_up_to_it` | exit 0; the restarted `fbx-exchange` has the recovery record at cut + 1; a repeated write of a record at or below the cut answers its first position with `first` false; one past it is written anew | exit 64, no recovery record |
| `the_fixture_says_it_is_not_a_recovery_procedure` | the fixture line is on standard error, on success and on refusal | no line |
| `verified_run_answers_503_until_the_new_generation_is_acknowledged` | after the restart, `GET verified_run` is 503 `backup`, then 200 with the new generation | no new generation |
| `a_cut_below_the_stored_run_is_refused` | under `primary`: exit 2 naming the floor; journal rows, `segment` rows and stored objects unchanged (row counts, tail hash, object list; the lease epoch may differ) | exit 64 |
| `a_cut_below_a_checkpoint_that_moved_is_refused` | run 1 at cut X succeeds while the stored run ends at X; the exchange restarts and archives the new generation to Y; run 2 at a segment end of the new generation below Y is refused naming the floor Y | run 1 exits 64 |
| `a_cut_at_a_defined_but_unuploaded_segment_is_refused` | the archive's put is stopped (MinIO down for that put), the segment row exists, and exit 2 naming it; contents unchanged | exit 64 |
| `a_later_unuploaded_segment_is_dropped_and_its_records_are_gone` | the cut is at the stored run's end with one later defined-but-unuploaded segment; exit 0; that segment is not in `orphaned`; its row and its records are absent after the restart; the test issues the same operations again, and the new records are archived under the new generation | exit 64 |
| `a_stored_segment_beyond_the_cut_is_orphaned_under_a_verifier_position` | the real `fbx-exchange` on a test journal starts and serves with `FBX_BACKUP_POSITION=verifier` and `FBX_BACKUP_BUCKET`, and `GET verified_run` answers the checkpoint the test posted; then, with `--verified` below a stored segment and the cut at the verified position: exit 0; that segment is in `orphaned`; its object is still in MinIO | exit 64 |
| `the_same_cut_is_refused_under_primary` | the same journal and cut under `primary`: exit 2 naming the floor (the stored run's end); contents unchanged | exit 64 |
| `a_verified_checkpoint_off_the_journal_is_refused` | `--verified` with a wrong hash, another generation, or given under `primary`: exit 2; contents unchanged | exit 64 |
| `a_cut_into_an_older_generation_is_refused` | after an earlier recovery (generation 2 active, verified in generation 2), a cut in generation 1: exit 2 naming the floor; contents unchanged | exit 64 |
| `a_snapshot_past_the_cut_is_not_used` | a snapshot object stays in MinIO after its naming record is cut; the restart starts from an older named snapshot or the launch (`crates/fbx-server/src/snapshot.rs:38-41`), and its state equals a replay to the cut | no recovery |
| `a_used_generation_is_refused_before_any_change` | `--generation` equal to the launch's, to an earlier recovery's, or to an orphaned stored segment's: exit 2; contents unchanged; with a fresh one the restart succeeds | exit 64 (and the restart case would fail at `replay.rs:136`) |
| `a_mainnet_journal_is_refused` | exit 2; contents unchanged | exit 64 |
| `a_missing_setting_exits_2_naming_it` | exit 2 naming each of `FBX_JOURNAL_URL`, `FBX_ADMIN_URL`, `FBX_BUCKET`, `--at`, `--generation`, and `--verified` under `verifier` (the default when `FBX_BACKUP_POSITION` is unset, as `main.rs:1100`) | exit 64 |
| `a_live_writer_is_refused_and_nothing_changes` | with `fbx-exchange` running, exit 2 "the lease is held"; the exchange keeps serving | exit 64 |
| `a_competing_writer_cannot_take_the_lease_during_the_change` | while the fixture holds the lease (stopped at a test-util stop point before commit), a `JournalDb::connect` is refused | exit 64 |
| `a_failure_mid_change_leaves_the_database_as_before` | a test-util stop point fails the transaction after the delete; exit 2; row counts, tail hash and object list unchanged; the lease epoch has advanced | exit 64 |
| `a_failed_release_after_commit_exits_3` | a test-util stop point fails the release after commit: exit 3; the recovery record is the tail; once the lease lapses the exchange restarts on it | exit 64 |
| `a_lost_commit_answer_after_the_commit_is_classed_committed` | a test-util stop point runs the real `COMMIT`, then reports an error in its place; the fixture reconnects, finds `--generation` as the last row, releases and exits 0; the restart works | exit 64 |
| `a_lost_commit_answer_before_the_commit_is_classed_not_committed` | at a test-util stop point just before `COMMIT`, the test ends the fixture's backend with `pg_terminate_backend` (as `tests/binary.rs:952` does); the fixture reconnects, finds the old tail and exits 2; contents unchanged | exit 64 |
| `an_in_flight_commit_is_waited_out_before_it_is_classed` | the fixture's transaction is held at a test-util stop point inside `COMMIT`'s path with its locks held, and the test kills the fixture's client socket. The classify step's lock blocks (the test sees it waiting in `pg_locks`, with no sleep) until the test releases the stop point. Run with `FBX_RECOVER_AT_BOUND_MS` long, and the test releases only after the held transaction is older than the production bound. Run twice: the held transaction then commits, and the fixture exits 0 with the recovery as the tail; or it is rolled back, and the fixture exits 2 with contents unchanged | exit 64 |
| `the_production_bound_ends_a_held_commit` (round 1) | `FBX_RECOVER_AT_BOUND_MS` unset, the commit held and never released: exit 2 naming the timeout; contents unchanged | a guard: green before the fix too |
| `a_real_commit_error_under_a_stop_point_is_classified` (round 1) | as the in-flight test under `lose_commit_answer`: exit 0 with the recovery as the tail; under `lose_commit_answer_and_reconnect`: exit 4 | exit 2 "the change is rolled back" |
| `two_urls_naming_different_databases_are_refused` (round 1) | `FBX_JOURNAL_URL` on a mainnet journal with `FBX_ADMIN_URL` on a test journal, and two test journals both ways: exit 2 naming it; contents and lease epoch unchanged on both | the lease epoch advances |
| `a_non_unicode_argument_exits_2` (round 1) | an argument that is not UTF-8: exit 2 naming it | a panic, exit 101 |
| `an_unreadable_outcome_exits_4_with_the_query` | the commit's answer is lost as in the first case, and the test-util stop point also fails the reconnect: exit 4; standard error holds the lock-then-read transaction of section 3 | exit 64 |
| `the_exchange_restarts_at_once_after_the_fixture` | `fbx-exchange` starts within its normal start bound right after exit 0, with no lease wait | exit 64 |
| `the_custody_lease_token_only_rises_across_a_recovery` | the token granted after the restart is above the one before; the old token's write is 409 `lease`; the old holder is cleared on the row, not waited out (section 3) | exit 64 |
| `the_production_build_has_no_fixture_binary` | `cargo metadata` shows `required-features = ["test-util"]` on `fbx-recover-at`, and the `Dockerfile` builds only `--bin fbx-exchange` | the scaffold's bin has no `required-features` |
| `the_runbook_says_a_primary_test_journal_ends_at_a_region_loss` | `docs/pilot-runbook.md` holds A1's line (a) | the line is absent until Y1 merges; Y2 is based on Y1 |

Two library-level tests, in the fixture's module (`crates/fbx-api/src/recover_at.rs` under
`test-util`), cover the cases the floor rule keeps out of an end-to-end run (section 3). They
build stored segments with the real `Chain` and encoder, run the real `orphans` and
`fbx_journal::walk`, and make no floor claim:

| Test | Expected outcome | Red in Y2 because |
|---|---|---|
| `orphans_span_generations` | a store whose walk past the cut crosses into a later generation's segments: `orphans` lists the segments of both generations | `orphans` is a stub that returns nothing |
| `a_second_recovery_at_a_used_cut_walks_unambiguously` | a store holding an older recovery branch at the cut (its first record names the cut as parent): `orphans` lists that branch, and `walk` over the store plus the new recovery's segment picks the new generation with no ambiguity stop; without the sibling in `orphaned` the same walk is ambiguous (`walk.rs:42`) | the stub leaves the sibling out, so the walk is ambiguous |

"Contents unchanged" in this table means journal rows, `segment` rows and stored objects; the
lease epoch may advance (section 3). The verify steps for Y2 are
`cargo test -p fbx-api --features test-util --test recover_at` and
`cargo test -p fbx-api --features test-util --lib recover_at`. Every
test fails at its own assertion except the runbook test, which is green once Y1 is in. It is red
on a tree without Y1, and that red is recorded too.

**Y3 (code).** It builds the fixture and adds `required-features = ["test-util"]`. Verify: full CI,
and `check/test_inventory.py` gives `PASS` with `recover_at` listed.

## 5. Handed to plan 3a-3 (fbx-custody), not built here

- **Slice 3, one broadcast record per change of result on a test journal (A2).** The custody
  service handles one attempt at a time. Before each `POST broadcast` it compares the result with
  the attempt's newest journaled result, from the pass's `withdrawals` answer
  (`crates/fbx-api/src/internal_protocol.rs:1816-1830`, `"broadcasts"`). After a confirmed write
  it updates that local view. After an ambiguous answer (lost or timed out) it reads `withdrawals`
  again before any retry. A same-result call is skipped, and a changed `reason` alone is not a
  change, matching the mainnet result-only rule. A repeat never pays twice; this keeps the record
  invariant and the journal's size. Tests:
  - `a_same_pass_retry_writes_no_second_broadcast`;
  - `a_lost_broadcast_answer_is_read_again_before_a_retry`;
  - `a_lease_turnover_writes_no_second_broadcast`.
- **Slice 1, `check/exchange.sh`** (section 3).

## 6. Done when

- Y1 to Y3 are merged on fbx-exchange main, and CI is green on that tree.
- fbx-custody's `check/exchange.sh` builds that commit and exports both binaries.
- 3a-3 rows 6 and 7 lose "blocked" in fbx-custody.

## 7. Mainnet only, deferred, with the risk

| Deferred | Why a test journal does not need it | Risk |
|---|---|---|
| Items 10 to 13 and 23 on mainnet | already in 1c and in code (section 1); used only by 3a-3 slice 6 | none new: they wait for slice 6's tests to exercise them end to end |
| Item 18, a controllable verifier for "fresh but behind" (row 38) | row 38 is mainnet. The verifier-listener posting of section 3 already gives a test a position it controls. It is not specified as 1n's verifier | slice 6 may need 1n's real verifier, not the test posting a position |
| The real recovery command and procedure (1p section 12 runbook; the operator command line, 1p 16.1) | a test journal under A1 is never recovered from its backup. **Requirement recorded for that plan:** the command refuses a journal that is not mainnet, with a test | a region loss during the testnet pilot ends that journal; testers lose testnet coins and trading history only |
| Items 20 to 22 (no user cancel once authorized; bounding `watch`; what reconciliation journals each minute) | 20 is mainnet; 3a-3 decides 21 and 22 for the pilot (decided 5 and 6) | `watch` grows with the journal; fine for a short pilot |
| The verifier binary, 1n 6b and 6d | no real money, no enrolment | unchanged from the gap map, section 4 |

## 8. Open questions for the owner

1. How does fbx-custody's CI read the private fbx-exchange repo at a pinned commit? Recommended
   default: a read-only deploy key on fbx-exchange, held as an fbx-custody Actions secret.
2. Should the exchange, not the custody service, enforce item 23 on test journals? Recommended
   default: no. A2 keeps old test journals replaying and needs no exchange change.
3. Do you accept that a testnet pilot journal is ended, not recovered, after a primary-region
   loss? Recommended default: yes (A1).
