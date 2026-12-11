# Plan 1zy: an outcome settles inside the writer's 2 s bound (#375)

Status: plan, revision 3, 2026-12-11. S0 and S1 are built (section 11); M and S2 are not. Class A: journal, timers.
Review 1 (`375-plan-codex-terra1-findings.txt`) said REDESIGN; review 2
(`375-plan-codex-terra2-findings.txt`) said BUILD S0 AND S1 ONLY. Revision 3 builds S0 and S1,
measures the pilot's shape on a rig, sizes the book from that measurement, and defers S2
(section 6). `WRITER_TRANSACTION_BOUND` (2,000 ms) never widens. The pilot stays at
`FBX_BOOK_OPEN_MAX=190` (plan 1zu, PR #350) until the rig run of section 5 exists.

## 0. Findings and rulings

| Finding | Ruling | Section |
| --- | --- | --- |
| R1 P1 Finishing by recomputation ties recovery to the engine version | S2 deferred; S0 and S1 recompute nothing | 6 |
| R1 P1 A prefix is no completion protocol | No prefix exists: one outcome stays one transaction | 3 |
| R1 P1 Visibility between parts unspecified | No parts, nothing to see | 3 |
| R1 P2 S1 equivalence unproven | Differential fuzz over V21's whole predicate and errors; every difference named or the build stops | 4 |
| R1 P2 Set insert ordering and concurrency | Ordinality, per-row predecessor, generation rules, one lock order; tests | 4 |
| R1 P2 "Serves nothing" too broad | One transaction under half the bound: the pause is that transaction | 5 |
| R1 P2 The pause is an abuse decision | The book bound comes from the worst measured run, not from a budget table | 5 |
| R2 Recovery, completion, publication, snapshots, concurrency all PARTLY | Moot for S0 and S1; listed as S2's open problems | 6 |
| R2 P1 Segment calculation can cross the complete head | S2 problem | 6 |
| R2 P1 Backup consistency spans every table | S2 problem | 6 |
| R2 P1 Recovery cuts need an outcome boundary | S2 problem | 6 |
| R2 P2 First transaction unbounded, 11 MB input unmeasured | S2 problem; S1's measurement includes the input and the commit | 5, 6 |
| R2 Larger book through fewer records or a bigger host | Stated as arithmetic, no design | 7 |

## 1. The defect

One `SELECT fbx_append` (`crates/fbx-io/src/db.rs` 556-570) writes a whole outcome under the
2,000 ms `transaction_timeout`. N orders that all fill write 3.5N + 1 records (code ceiling 5N + 2)
at 0.55 ms each on server 1, so N = 2,000 fails, and `Writer::start` (`writer.rs` 507) retries it
for good (1zu section 13). SQLSTATE 25P04 maps to `Kind::Fenced` (`error.rs` 108): the log blames
the lease.

## 2. Where the time goes (measured)

Server 1, PostgreSQL 17.6, the test image's settings (tmpfs, `fsync=off`), V21, one 1zu
worst-shape batch of 7,001 lines, each variant rolled back, median of 5. Scripts and logs: local
branch `exp/append-profile` (never pushed), `exp/logs/`.

| Part of V21 `fbx_append` | ms of 3,906 | µs a record |
| --- | --- | --- |
| The whole-line regex (V21 line 41): 228 µs a 312-byte line, capture groups or not | 1,318 | 188 |
| 5 field regexes, `record_kind` lookup, time cast (all checks: 2,605 ms, 67%) | 699 | 100 |
| `kind` column and 3 expression indexes | 654 | 93 |
| Per-row plpgsql loop | about 280 | 40 |

A set-based rewrite with the same checks (`opt3`: envelope rebuilt from the parsed values and
compared as text, body re-parsed and compared) took 1,413 ms, 202 µs a record, 2.77x; 7,037 ms at
35,001 records. Pilot-shaped on server 1 (3.9 M rows, 2.6 GB, disk, `fsync` on, `--cpus 2
--memory 2g`): V21 592 µs a record at 7,001 (652 µs committed), the plain set version 405 µs; at
35,001 in one transaction V21 23.7-32.8 s and `opt3` 23.6-25.7 s. So at that shape a large
transaction is bound by index and disk work, not by checks; S1's gain there is not yet known.

## 3. What stays true

An outcome is one database transaction, as spec 1 Records 4 says. Replay, the archive, segment
confirmation, snapshots, a standby, backups and recovery are unchanged. The book bound keeps the
outcome small enough for one transaction: every open order is sealed into every batch
(`Engine::seal`), so a bound on the book is a bound on the batch.

## 4. Slices

**S0. A timeout says timeout.** 25P04 becomes `Kind::TransactionTimeout`, "the writer's
transaction outlasted its transaction_timeout"; the writer still stops.
- `an_append_past_the_transaction_bound_is_reported_as_a_timeout_not_a_lost_lease`
  (`crates/fbx-io/tests/db.rs`): a 1 ms transaction bound, 2,000 records.
- `a_writer_whose_outcome_times_out_stops_and_says_timeout` (`crates/fbx-server/tests/writer.rs`).
- Wrong builds: still `Fenced`; retried as a connection fault; a writer that keeps serving.

**S1. Migration V22: `fbx_append` set-based.** `CREATE OR REPLACE FUNCTION`, same signature.
- Fast path, one set query over the array by ordinality i: seq = tail seq + i; `prev` = sha256 of
  line i - 1 (line 1: the tail hash); generation and `fmt` equal the predecessor's, unless the
  line is a `region_loss_recovery` or `format_upgrade` whose parent fields name the predecessor's
  generation, seq and hash and whose generation no journal generation start and no earlier line
  uses; `format_upgrade` only from 1 to 2, a recovery keeps the format; `launch` only as seq 1 of
  an empty journal; every V21 envelope and kind check. All lines pass: one `INSERT ... SELECT
  ... ORDER BY` ordinality.
- Any line fails: V22 runs V21's loop (kept as an internal function) on the same array, so the
  first error, its SQLSTATE and its text are V21's, and V21 decides acceptance. The fast path
  may only accept what V21 accepts.
- Lock order on every path that appends (`append`, `append_by`): the lease row `FOR SHARE`
  (`fbx_check_lease`), then `pg_advisory_xact_lock` on one journal key. Two calls under one epoch
  serialize; the second fails `FB003` "does not follow" (V21 today: `FB003` or 23505 by timing).

S1 acceptance (tests fail on `main`, where V22 does not exist):
- `v22_and_v21_agree_on_generated_lines` (`crates/fbx-io/tests/db.rs`), pinned seed: 20,000
  arrays built from `record_lines*.json` and mutated through every V21 predicate: key set and
  order, duplicate keys, whitespace, escapes (`a`, `\/`), Unicode, number forms (`1.0`,
  `1e3`, `-0`, leading zero, 2^53), trailing data, newlines, a 1 MiB body, bad times (Feb 30,
  24:00, :60, before 1970), unknown kinds, format-2 kinds in format 1, mainnet rails and the
  pinned Tether contract, wrong `prev`, gaps, a launch later; and multi-line arrays with a
  recovery or upgrade at the start, middle and end, with right and wrong parent fields, a reused
  generation, and a bad line before and after the transition. Each array runs through V21 and
  V22 in rolled-back transactions: same verdict, SQLSTATE, message and inserted rows (seq,
  generation, hash, kind, epoch, line). The test's named list `INTENDED_DIFFERENCES` holds one
  entry, which the fuzz cannot reach (section 11); any difference in the fuzz fails the build. About 50 s of database time (measured, section 11; the
  V21 oracle alone takes about 22 s), inside the CI test step.
- `two_appends_under_one_epoch_commit_one_and_refuse_the_other`;
  `a_takeover_waits_for_an_append_then_fences_it`; `a_bad_line_in_the_middle_writes_nothing`.
- Wrong builds: a dropped check; a valid line refused; rows out of order; a gap or generation
  change inside one array accepted; another error text or code; the lock taken before the lease.

## 5. Measurement slice M: the pilot's shape on a rig

The rig is built, never copied, from the pilot; nothing reads the live host or journal.
- A scratch t3.small in the pilot's account and region (read-only `aws --profile fbx-pilot ec2
  describe-instances` gives the type, the gp3 volume size, IOPS and throughput), the same
  `compose.pilot.yaml` PostgreSQL 17.6 image and default settings, `fsync` on.
- `check/outcome_commit.sh --prefill 3900000` (new option): a fresh test journal, a launch, then
  3.9 M filler records with a valid chain loaded by `COPY` as the owner role, in the pilot's mix
  (mostly `seal` and `outcome` pairs every 500 ms, 1zm's 347 k rows a day), and a snapshot so the
  writer starts bounded. Then for each N, N accounts place one order each in the 1zu worst shape,
  seal, and `Writer::outcome` runs under `JournalBounds::PRODUCTION`: at least 10 runs per N,
  timing the whole call (building the lines, sending them, the append and the commit).
- Output per N: records, median, worst, spread. `FBX_BOOK_OPEN_MAX` = the largest N whose worst
  run, scaled from 3.5N + 2 to the ceiling 5N + 2 records, is at most 1,000 ms (half the bound).
  The scaling is linear by record (section 2 shows linear cost).
- Then the AWS instance is terminated; the run's output goes to the plan's evidence.

The pause is then the outcome transaction itself: at most 1,000 ms, under `WEDGED` and
`RECORDS_OUTAGE` (5 s, `crates/fbx-budget/src/lib.rs` 17, 65). No separate pause budget is
needed. For context, revision 2 derived 410-700 orders for S1 alone at pilot shape (server 1, not
a t3.small); the rig replaces that guess. Until the run exists the pilot stays at 190.

## 6. Deferred: S2, an outcome staged and drained

What it was: the first transaction appends part 1 and stores every remaining line in a staging
table; later transactions move them into the journal in bounded parts; any restart drains first.
Measured at N = 10,000 (35,001 lines, parts of 500, log `exp/logs/stage.log`):

| | server 1, tmpfs | pilot shape on server 1 |
| --- | --- | --- |
| Staging 34,501 lines, rolled back | 267-276 ms | 569-596 ms |
| First transaction, committed, with `opt3` | 552-941 ms | 1,630-1,666 ms |
| One drain of 500, median (slowest) | 128-154 (249) ms | 237-250 (803) ms |
| Whole outcome | 9.5-11.7 s | 18.2-19.2 s |

Under a 2 s pause it buys about 726 orders at pilot shape against 410-700 for S1 alone. Problems
any future version must solve:
1. Staged lines are not validated when staged; a bad one blocks every append and restart.
2. A later release must still accept the staged grammar; no repair path but a restore.
3. A journal-only truncation that drops the pending row and the whole outcome goes undetected.
4. Deleting stale staging needs a validation and provenance rule.
5. The archive's segment scan (`generation_end`, V17) crosses the complete head; bound the scan.
6. Confirmation must never publish a partial outcome after a crash, restore or recovery.
7. Backup needs one snapshot across every journal-database table, a restore order, skew tests.
8. A recovery cut needs an outcome boundary consistent with confirmations and snapshots.
9. One lock order on every append, drain and segment-definition path.
10. A snapshot restore must not pick a snapshot past a restored complete head.
11. The first transaction grows with the book (40 µs a staged line at pilot shape, derived); a
    timeout rolls it back and retries recreate the outage; the 11 MB input is unmeasured.
12. Direct SQL readers cannot be held to a complete head.
13. The whole pause, not each transaction, needs an enforced budget.

## 7. The two real routes to a larger book (arithmetic only, no design)

**Fewer records per order** (a later record format). The worst outcome is 1 + N fills + N/2
expiries + 2N balances: balances are 2N of 3.5N (57%), fills N (29%). One balance record per
account with both assets: 2.5N + 1, 1.4x fewer. One balance record per batch: 1.5N + 2, 2.3x
fewer, at a cost per record that then grows with its size (not measured).
Check: `python3 -c 'print(round(3.5/2.5,1), round(3.5/1.5,1))'`.

**A bigger host.** At pilot shape the cost of a large transaction did not fall when the checks
got 2.77x cheaper (section 2), and committing the staged lines cost about twice the rolled-back
insert: the journal (2.6 GB with indexes) exceeds 2 GB of memory, so cost follows memory for
index pages and disk write latency more than CPU. A host with the journal's indexes in memory
and faster disk would change it; only a rig run on that host can say by how much.

## 8. Consequence for plan 1zx

Plan 1zx (`specs/001zx-book-capacity-and-order-life.md`, on main) sizes its pools for 5,000
orders a side: reserved 1,000 (20%), open resting 3,750 (75%), open one-batch 250 (5%). Its pool
sizes must be re-derived from the measured bound. Example, a bound of 500 (250 a side): reserved
50, open resting 187, one-batch 12 (1 left over, given to reserved). Its invariant, reserved
accounts × cap ≤ the reserved pool, then fails at today's numbers: 5 test-journal seats × 200 =
1,000 > 51, so the cap per seat falls to 10 (5 × 10 = 50); on a pilot-rules journal (reserved
pool the whole side), 4 seats × 200 = 800 > 250, so the cap falls to 62. The open pool of 187 is
filled by 10 accounts at 20 orders. A follow-up revises 1zx; this commit does not edit it.
Check: `python3 -c 'print(int(250*.2)+1, int(250*.75), int(250*.05), 51//5, 250//4, -(-187//20))'`.

## 9. Decisions for the owner

1. Build S0 and S1 now, run section 5, and defer S2. Recommended: yes. Alternative: build S2 too:
   about 726 orders instead of 410-700 at pilot shape, for the 13 problems of section 6.
2. Open sign-up stays closed while the book is this small: a book of a few hundred orders is
   filled by a few dozen free accounts (10 at 20 orders fill an open pool of 187). Recommended:
   yes. Alternative: open it with a cap of 5 orders an account; 38 accounts still fill the pool,
   new users then meet `book_full`, and sign-up uses 19% of a day's 200.

## 10. Open points

- S1's gain at the pilot's shape is unknown until the rig: at 35,001 records on server 1's pilot
  shape it gained nothing; at 7,001 the simpler set version gained 1.46x.
- The rig's filler journal is synthetic; its kind mix is derived from 1zm, not read from the pilot.
- `fbx_append_v21` is owned by whichever role ran V22, with no grant to PUBLIC. If a later
  migration replaced `fbx_append` under another owner, the fallback would fail `42501` instead of
  V21's `FB003`. Every install today runs all migrations as one role.

## 11. S1 as built (2026-12-11)

Server 1, the test image (tmpfs, `fsync=off`), idle (load under 3), the 1zu worst shape (every
order fills, 3.5N + 1 records), 5 batches per N, each in a fresh writer session; two rounds,
alternating V21 and V22 (one round at 5,000). µs a record = the median database time of the seal
and outcome appends (`pg_stat_user_functions`) over the records. V21 ran with V22's file removed.

| N | Records | V21 µs a record | V22 as first built | V22 as built | V21 production commit | V22 production commit |
| --- | --- | --- | --- | --- | --- | --- |
| 190 | 666 | 572-574 | not run | 224-226 | 479-480 ms | 164 ms |
| 500 | 1,751 | 567-571 | 287-296, worst run 2.0 s | 219-221 | 1,010-1,069 ms | 442-448 ms |
| 1,000 | 3,501 | 558-572 | 652-657 | 219-220 | 1,999-2,063 ms, once fails | 856-908 ms |
| 2,000 | 7,001 | 544-561 | 234-238 | 219-229 | fails after 2.2 s | 1,754-1,844 ms |
| 5,000 | 17,501 | not run | not run | 223 | not run | fails after 2.6 s |

V22 as first built was bimodal: PostgreSQL planned its set query per call with the call's array
folded in (`plan_cache_mode = auto` gives the first five calls of a session custom plans, and
every outcome runs in such a session). Some of those plans were slower than V21: a N = 500 outcome
took 1.9 s to commit, against V21's 1.0 s. `fbx_append` now carries `SET plan_cache_mode =
force_generic_plan`. The setting holds for the whole call, so the V21 fallback runs under it too;
its statements are single-row and gain nothing from per-call plans. With the setting, cost is
linear from 666 to 17,501 records. On this host, N = 1,000 is the largest size measured to commit
within half the bound; the book bound still comes from the rig (section 5).
Commands: `check/outcome_commit.sh 190 500 1000 2000` and `check/outcome_commit.sh 5000`; for
V21, the same after `mv crates/fbx-io/migrations/V22__set_append.sql` out of the tree.
Guards: `the_installed_append_is_planned_once_not_per_call` and
`a_small_and_a_large_append_in_one_session_run_one_plan_that_holds_neither_calls_lines`
(auto_explain shows a 2-line and a 498-line call running one plan, holding neither call's lines).

Side costs (per-call times inside the differential fuzz, 20,000 arrays):
- Valid arrays of 1 to 5 lines: V22 1.33 ms a call, V21 1.71 ms (before the setting: V22 2.28 ms).
- Arrays V21 refuses: V22 1.36 ms a call, V21 0.81 ms, because V22 tries its set query, then runs
  V21's loop. The writer sends no such array.
- One valid 1 MiB line: V22 129-133 ms, V21 44-46 ms (the set query parses and compares the line
  several times).
- The fuzz: 49.2-50.0 s of database time, 57.6-58.5 s for the test (before the setting: 72 s
  and 80 s). The fixed seed makes V21 accept 6,171 of the 20,000 arrays, 4,263 of them with more
  than one line; the test asserts both counts.
  `cargo test -p fbx-io --locked --test db -- v22_and_v21_agree_on_generated_lines --nocapture`.

The one intended difference (`INTENDED_DIFFERENCES`). V22 checks the whole array before its
fallback, so for an array V21 refuses, V22 spends the set query's time first: 134-139 µs a line
when the first line's error is in the chain checks. A line that is not JSON stops the set query
at once (V22 took 236 ms against V21's 206 ms for a 60,000-line array). Measured on server 1
under the 2 s bound, with a first line whose seq is wrong:

| Lines | V21 | V22 |
| --- | --- | --- |
| 1,000 | `FB003`, 13 ms | `FB003`, 154 ms |
| 10,000 | `FB003`, 49 ms | `FB003`, 1,393 ms |
| 15,000 | `FB003`, 60 ms | `FB003`, 2,008 ms |
| 20,000 to 60,000 | `FB003`, 74-206 ms | `25P04` at the bound |

So past about 15,000 lines V22 answers `25P04` where V21 answers `FB003`. This is accepted
because:
- only the writer role (and the owner) may call `fbx_append`;
- the writer builds every line itself from its own chain;
- both answers stop the writer (`Writer::handle` and `outcome` keep their stop latch on a failed
  commit: `self.commit(tx).await?` comes before `self.stop.unlatch`);
- a valid array of that size also outlasts the bound (V22 commits about 9,000 records in 2 s).
The pilot's largest outcome at `FBX_BOOK_OPEN_MAX=190` is 5N + 2 = 952 records; the largest
`BOOK_OPEN_MAX` allows (10,000) is 50,002, which outlasts the bound under V21 and V22 alike.
Test: `an_array_v21_refuses_at_its_first_line_and_too_large_to_check_in_the_bound_times_out` pins
`25P04` against `FB003` at 60,000 lines and V21's exact answer from V22 at 1,000.

The generation lookup on a large journal. A recovery or upgrade checks that no generation start
in the journal used its generation. The generic plan, on a synthetic 3.9 million-row journal
(1,837 MB, analyzed, tmpfs, server 1), is `Index Scan using journal_kind_seq`,
`kind = ANY ('{launch,region_loss_recovery,format_upgrade}')`, filter `generation = fields.g`:
0.025 ms, reading only the generation starts (one row here). Its cost follows the number of
generations, not the journal's size, and V21 runs the same query. A two-line append starting
with a recovery took 9.5 ms on its first call and 1.9 ms after. No index change is needed.
