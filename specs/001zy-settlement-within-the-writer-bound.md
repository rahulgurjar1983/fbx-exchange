# Plan 1zy: a full book settles inside the writer's 2 s bound (#375)

Status: plan, revision 2, 2026-12-11. Nothing here is built. Class A: journal, matching, timers.
Revision 1 was reviewed REDESIGN (`375-plan-codex-terra1-findings.txt`). Revision 2 has no
recomputation: an outcome's first transaction stages all of it, later ones move it into the
journal (5); it adds a visibility contract (6), S1's mechanics and fuzz (7), a pause budget (8).
Goal: a book of 5,000 open orders (10,000 if reachable) clears in one batch without stopping the
exchange, proven by measurement, with `WRITER_TRANSACTION_BOUND` (2,000 ms) never widened.

## 0. Review findings and rulings

| Finding (review 1) | Ruling | Section |
| --- | --- | --- |
| P1 Finishing by recomputation ties recovery to the engine version | No recomputation. The first transaction stages every remaining line; any release drains it byte for byte | 5 |
| P1 A prefix is no completion protocol; crash and truncation look alike | `outcome_pending` holds the outcome's last seq and last hash, committed with part 1; complete = staging empty and the tail hash equals it | 5.2, 5.4 |
| P1 What the archive, confirmation, a standby, a verifier, a reader see between parts | One complete head; every consumer audited | 6 |
| P2 S1 equivalence unproven | V22 accepts only what V21 accepts by construction; seeded differential fuzz; intended differences: none | 7 |
| P2 Set insert: ordering, chain, concurrency | Ordinality, per-row predecessor, generation rules, an advisory lock; tests | 7 |
| P2 "Serves nothing" too broad | Narrowed: writer commands, seals, snapshots; the HTTP gate after 5 s | 8 |
| P2 The pause is an abuse decision | A pause budget sets the pilot bound; attack costs before and after plan 1zx | 8 |
| Simpler route: bound the book with S1 alone | Taken as the first shipped step | 4, 9 |

## 1. The defect (from plan 1zu section 13)

One `SELECT fbx_append` (`db.rs` 556-570) writes the whole outcome under the 2,000 ms bound. N
orders that all fill write 3.5N + 1 records (ceiling 5N + 2) at 0.55 ms each on server 1: N = 2,000
fails, `Writer::start` (`writer.rs` 507) retries it, the exchange never returns. 25P04 maps to
`Kind::Fenced` (`error.rs` 108), so the log blames the lease.

## 2. Where the time goes (measured, revision 1)

Server 1, PostgreSQL 17.6, the test image's settings (tmpfs, `fsync=off`), V21 applied, one 1zu
worst-shape batch of 7,001 lines; each variant in `BEGIN ... ROLLBACK`, median of 5. Scripts and
logs: local branch `exp/append-profile` (never pushed), `exp/logs/*.log`.

| Part of V21 `fbx_append` | ms of 3,906 | µs a record |
| --- | --- | --- |
| The whole-line regex (V21 line 41), 228 µs a 312-byte line, capture groups or not | 1,318 | 188 |
| 5 field regexes, `record_kind` lookup, time cast (all checks: 2,605 ms, 67%) | 699 | 100 |
| `kind` column and 3 expression indexes | 654 | 93 |
| Per-row plpgsql loop; parse 7 µs and hash 5 µs a line | about 280; small | 40; 12 |

`opt3`, a set-based rewrite with the same checks (envelope rebuilt from the parsed values and
compared as text, body re-parsed and compared, field formats on short strings): 1,413 ms, 202 µs
a record, 2.77x; linear to 35,001 records (7,037 ms). Pilot-shaped (3.9 M rows, 2.6 GB, disk,
`fsync` on, 2 CPUs, 2 GB): V21 592 µs a record, 652 µs committed; `opt2` 405 µs. In one
transaction of 35,001 lines this shape is slow either way: V21 23.7-32.8 s, `opt3` 23.6-25.7 s
(673-735 µs a record). S1 speeds up checks, not a large transaction's index and WAL work.

## 3. What an outcome promises

- Today: one transaction or none (spec 1 Records 4). Replay rebuilds an outcome from its record
  and the fills after it (`replay.rs` 818) and refuses a journal that ends early (`same`, 201-226).
- After S2: durable as a whole when its first transaction commits, complete when staging is
  empty; nothing else is appended meanwhile, and no consumer reads past the complete head.

## 4. Options

| | Bound the book, S1 alone | (b) S1 + staged parts (S2) | (c) ration fills per batch |
| --- | --- | --- | --- |
| What | V22 `fbx_append`; `FBX_BOOK_OPEN_MAX` set so one outcome fits half the bound. Every open order is sealed into every batch (`Engine::seal`), so a book bound is a batch bound | section 5 | K orders fill, the rest wait |
| Format | none | none: two tables, no record kind | new rule version |
| N it buys | pilot shape 410 (`opt2` measured, plus 60 µs commit) to about 700 (`opt3`, derived 213 + 60 µs); server 1: 946; today 190 | any N; the pause sets it (section 8) | K |
| Risk; build | A; small | A; medium | A plus market design; large |

(c) is rejected: rationing leaves orders priced better than the clearing price unfilled, and
one-lot floods take the K places. The reviewer's cap on admitted orders per batch is the book
bound above, since a batch holds the whole book. Fewer records per outcome (balances are 2N of
3.5N) needs a format change for at most 2.3x. A wider bound is ruled out.

Build versus buy (2026-12-10): TigerBeetle links events only inside one request of at most
8,189-8,190; Kafka KIP-868 brackets an oversized atomic set with markers and aborts an unfinished
one; pgledger favours set-based checks. Our journal cannot abort (append-only, Object Lock), so S2
makes the set durable first and completes it, in plain PostgreSQL tables; no library fits.

## 5. S2: an outcome staged, then drained

### 5.1 Tables (migration V23, owner-only, the writer role has no table grant)

| Table | Columns | Keys |
| --- | --- | --- |
| `outcome_pending` | `id` (= 1), `outcome_seq`, `last_seq`, `last_hash` (32 bytes), `generation` (16 bytes), `epoch` | one row at most: one outcome is incomplete at a time |
| `outcome_staging` | `seq`, `generation`, `line` | `seq` primary key; `seq` from `outcome_seq` + part 1 to `last_seq`, gapless |

### 5.2 Functions (SECURITY DEFINER, like `fbx_append`)

- `fbx_append_outcome(epoch, first lines, rest lines, last_hash)`: lease check, the journal lock
  (section 7), V22 append of the first part (the `outcome` record and up to P - 1 more), then one
  `INSERT ... SELECT` of the rest with seq from array ordinality (no per-row checks), then the
  `outcome_pending` row. One transaction. Refused if a pending row exists.
- `fbx_drain(epoch, max)`: lease check, journal lock, `outcome_pending FOR UPDATE`; takes the
  lowest `max` staged lines, appends them through V22 (every envelope and chain check), deletes
  them; when none are left, checks the tail is (`last_seq`, `last_hash`) and deletes the pending
  row. Returns the lines left. It reads no record body and runs no engine code.
- While a pending row exists, `fbx_append` called by the writer role refuses with `FB003` "an
  outcome is incomplete" (the drain uses V22's internal form), and `fbx_define_segment` refuses a
  segment past the complete head: nothing is appended or archived between parts, at any writer.

### 5.3 Who drains

`Writer::outcome` calls `fbx_append_outcome` then `fbx_drain` until 0, with the commit lease
check before each. `Writer::begin` (`writer.rs` 429, after `db.renew()`, before
`snapshot::restore` and `tail_from`) drains first; a restart and a standby's takeover use it. So
replay always sees complete outcomes and is unchanged, and any release finishes any earlier
release's outcome while the line grammar is one release back compatible (plan 1zn).

### 5.4 Fencing and inconsistent states

- Two writers: each call holds the lease row `FOR SHARE`, so a takeover waits, then the old epoch
  fails `FB002`. Two calls under one epoch serialize on the journal lock and `FOR UPDATE`; the
  second drains the next lines or none. `journal.seq` is the primary key: nothing lands twice.
- Staging that does not continue the journal (first staged seq is not tail + 1, its `prev` is not
  the tail hash, or another generation): journal and staging come from different moments, or
  were edited. Draining would fork or drop records, so the start stops naming both positions.
  One case is safe and handled: the journal already holds the staged lines (its row at `last_seq`
  has `last_hash`); staging is a stale copy and is deleted.
- A journal that ends inside an outcome with no pending row (staging lost): replay meets a proper
  prefix, and `same` always refuses one, since the rebuilt transaction is longer. S2 names it:
  "the journal ends inside the outcome at seq S and nothing is staged". It stops; recovery is a
  restore of journal rows and staging from one backup.

### 5.5 Backup, replication, recovery

- No database replica exists. `deploy/aws/rollout/host/backup.sh` takes `pg_dump` of all but the
  journal rows (line 66) and copies those separately (line 68): two snapshots. S2 excludes the new
  tables from the dump and copies journal rows and both tables in one `REPEATABLE READ` session;
  a restore loads the three, and section 5.4 catches any mismatch.
- The records bucket never needs staging: the archive stops at the complete head (section 6).
- A region-loss recovery (`fbx-recover-at`, not shipped, owner 2026-12-01) cuts the journal at a
  position (`fbx-recover-at.rs` 785). It must refuse a cut past the complete head and delete both
  tables in the same transaction; the incomplete outcome is then lost like any unarchived record.

## 6. Visibility: the complete head

Complete head = `outcome_seq - 1` while a pending row exists, else the journal tail.

| Consumer | Where it reads | Held today? | Change |
| --- | --- | --- | --- |
| Archive export | `Archiver::step_until`: `db.tail()` then `generation_end`, `define_segment` (`archive.rs` 172-178) | no | read the complete head; `fbx_define_segment` refuses past it (5.2) |
| Segment confirmation, format 2 | `confirm`, `catch_up`, `check_confirmations` (`writer.rs` 839, 789, 756) follow the archive's stops (`holds_a_format_2_outcome`, 2429) | via archive | drain before them at start (5.3) |
| Snapshots | `Writer::snapshot` (`writer.rs` 1094) at a service turn | live yes; start after drain | V22 refuses appends while pending |
| Replies | after the archive acknowledges (`service.rs` `unarchived`) | via archive | none |
| API reads | history bounded by `acknowledged` (`http.rs` 7436-7465); markets at the watermark; published page via `segment_confirmed`; custody hash lookups at a verifier checkpoint (`http.rs` 272, 1979) | via archive | none. `OPENED_SQL` and `RECOVERY_SQL` are unbounded but cannot match an outcome's records |
| Standby | takes the lease, runs `Writer::begin` | yes | drain first (5.3) |
| Verifiers | `ArchiveReader` walk, the verifier position, Records export, `journal_lines.py`: bucket segments only | via archive | none |
| Operator scripts | `backup.sh`, `chain.sh`, `pgstate.sh`, `record.sh`, `snapshots.sh` read the raw head | no | print the staged count and the complete head; backup as 5.5 |
| `fbx-recover-at` | truncates the journal | no | 5.5 |
| Any direct SQL reader | the journal table | cannot be held | runbook: rows past the complete head are not settled |

## 7. S1: V22 `fbx_append`

- Fast path, one set query: rows numbered by array ordinality; row i has seq = tail seq + i and
  `prev` = sha256 of row i - 1's line (row 1: the tail hash); generation and format equal the
  predecessor's, unless the row is a `region_loss_recovery` or `format_upgrade` whose parent
  fields name the predecessor's generation, seq and hash and whose generation no earlier row or
  journal generation start uses; `format_upgrade` only from format 1 to 2; `launch` only as seq 1
  of an empty journal; plus every V21 envelope check, as in `opt3`. All rows valid: one `INSERT
  ... SELECT ... ORDER BY` ordinality.
- Any row invalid: V22 runs V21's row loop (kept as an internal function) on the same array, so
  the first error, its SQLSTATE and its text are V21's by construction, and a line the fast path
  refused but V21 accepts (the duplicate-key case of revision 1) is still accepted.
  Safety property: the fast path accepts only lines V21 accepts. Intended differences: none.
- Every append and drain takes `pg_advisory_xact_lock` on one journal key after the lease check.
  Two calls under one epoch serialize; the second reads the new tail and fails `FB003` "does not
  follow" (V21 today: `FB003` or a unique violation 23505, by timing).
- `v22_and_v21_agree_on_generated_lines` (`crates/fbx-io/tests/db.rs`), pinned seed, 20,000
  lines from `record_lines*.json` mutated: key order, duplicate keys, whitespace, escapes
  (`\u0061`, `\/`), Unicode, number forms (`1.0`, `1e3`, `-0`, leading zero, 2^53), trailing
  data, newlines, a 1 MiB body, bad dates (Feb 30, 24:00, :60, year 0000), wrong `prev`, gaps,
  generation and format changes, arrays with the bad line first, middle, last. Each array runs
  through V21 and V22 in rolled-back transactions: same verdict, SQLSTATE and message. About 12 s
  of database time, inside the CI test step.
- `two_appends_under_one_epoch_commit_one_and_refuse_the_other`; `a_takeover_waits_for_an_append_then_fences_it`;
  `a_bad_line_in_the_middle_writes_nothing`.

## 8. The pause, as a budget

While an outcome settles the writer serves no command, seal or snapshot (one loop step). Measured at N = 10,000 (35,001 lines), server 1, S1 + S2, 3 runs: staging 34,501 lines 267-276 ms
(8.2 µs a line); first transaction 552-941 ms; 70 drains of 500, median 128-154 ms, slowest 249
ms; complete with the hash checked every run. Whole outcome 9.5-11.7 s: 271-334 µs a record.
Pilot-shaped (same N, 2 runs each), V22: staging 569-596 ms rolled back (17 µs a line); first
transaction, committed, 1,630-1,666 ms, over half the bound; drains median 237-250 ms, slowest
803 ms; whole outcome 18.2-19.2 s, 521-548 µs a record. With V21: drains up to 920 ms, whole
30.6-34.8 s. Every run completed with the hash checked. Logs: `exp/logs/stage.log` (40c25158).
Check: `python3 -c 'print([round((f+70*m)/35001*1000) for f,m in ((941,153.5),(552,127.6),(1666,250.2),(1630,237.2))])'`.

Pilot bound from a pause budget B: N = (B / c - 2) / 5 at the code ceiling, c the per-record cost.

| Budget B | server 1, 334 µs | pilot-shaped, 550 µs |
| --- | --- | --- |
| 2 s | 1,197 | 726 |
| 5 s | 2,993 | 1,817 |
| 10 s | 5,987 | 3,635 |

Check: `python3 -c 'print([int((B/c-2)/5) for c in (0.334,0.550) for B in (2000,5000,10000)])'`.
So at pilot shape the goal costs pauses: N = 5,000 ceiling is 25,002 records, about 13.8 s.

- Over 5 s the HTTP gate answers 503 `records_unavailable`: the loop's beat is older than `WEDGED`
  and the oldest unarchived record older than `RECORDS_OUTAGE` (`http.rs` 2515-2522,
  `crates/fbx-budget/src/lib.rs` 17, 65). So 10 s means every pause also shows as an outage.
- The batch clock does not move: seals stay on the 500 ms grid. Each grid time missed during the
  pause is journaled after it as one `seal_skipped` (reason `late`, or `records` past 5 s), in
  transactions of 50 (`Writer::seals_skipped`, `SKIPS_PER_TRANSACTION`): about 2 per second paused.
- Recommended: B = 2 s, so `FBX_BOOK_OPEN_MAX` = 726 until the rig measures the pilot itself.

Repeating the worst pause (derived, not measured): keep M - 1 resting sells, send one buy that
takes them all. Records grow with fills and with accounts (2 balances each). Each order is a
request: 20 a second per account (`FBX_RATE`), 100 per address unit (plan 1zx section 0).
- Today, with `FBX_ACCOUNT_OPEN_MAX=20`: M / 20 accounts give about 1.1 × M records; one order
  per account gives about 3 × M records but takes M accounts, M / 200 days of the whole exchange's
  sign-up allowance. Funds are no limit: one faucet claim pays for 1,000 one-lot orders. A repeat
  needs the sells re-placed: M / (100 × address units) seconds.
- After plan 1zx: the open GTC pool holds 3,750 a side and filling it takes 563 accounts and 2.8
  days of sign-ups (1zx section 3.1); the worst batch is then about 3,751 fills plus 2 balances
  per account, about 4,900 records, repeatable as fast as 3,750 sells can be re-placed.

## 9. Slices in build order

Failing tests first, then code, separate commits; each test named here fails on `main`.

1. **S0** 25P04 becomes `Kind::TransactionTimeout`, "the writer's transaction outlasted its
   transaction_timeout"; the writer still stops. `an_append_past_the_transaction_bound_is_reported_as_a_timeout_not_a_lost_lease`
   (fbx-io), `a_writer_whose_outcome_times_out_stops_and_says_timeout` (fbx-server). Wrong
   builds: still `Fenced`; retried as a connection fault; a writer that keeps serving.
2. **S1** V22 and the tests of section 7. Ship it; measure on the rehearsal rig (a t3.small, gp3,
   a restored copy of the pilot journal, never the live host) with `check/outcome_commit.sh`;
   raise `FBX_BOOK_OPEN_MAX` to the largest N whose ceiling outcome fits half the bound there.
3. **S2** V23 and section 5. Tests: `an_outcome_larger_than_a_part_is_staged_and_drained_in_parts`,
   `a_start_after_a_stop_between_parts_drains_the_staged_lines_byte_for_byte`,
   `a_start_with_staging_from_another_moment_stops_naming_both_positions`,
   `a_start_whose_journal_ends_inside_an_outcome_with_nothing_staged_stops`,
   `stale_staging_already_in_the_journal_is_deleted`, `nothing_is_appended_or_archived_while_an_outcome_is_incomplete`,
   `a_takeover_drains_before_replay_and_before_any_confirmation`, `a_release_with_another_engine_drains_an_older_outcome`
   (fixture staging, no engine call). Wrong builds: drain after `catch_up`; a drain that
   re-clears; draining staging that does not continue the tail; archiving past the complete head;
   staging backed up in a second snapshot.
4. **Gate M**: `check/outcome_commit.sh 5000 10000` under `JournalBounds::PRODUCTION` on server
   1: every outcome completes, every transaction under 1,000 ms, the journal byte-identical to the
   patient run; a forced timeout in a drain, then a start that drains and seals the next batch.
   The same at N = 5,000 on the rig. Then the bound rises to the section 8 value the owner picks.

## 10. Decisions for the owner

1. Outcomes durable at their first transaction and complete when staging is empty. Recommended:
   yes. Alternative: one transaction, and the book stays at S1's bound (410-700).
2. Pause budget 2 s (pilot bound 726 with S2). Alternative: 5 s (1,817; the HTTP gate's edge) or
   10 s (3,635; each pause also shows as an outage).
3. Order S0, S1 (raise the bound), S2. Alternative: S2 first; larger books sooner, longer pauses.

## 11. Open points and what stays unbounded

- **The first transaction at pilot shape.** Staging every line in the first transaction took
  1,630-1,666 ms committed at N = 10,000 (V22), over half the bound; rolled back, staging alone
  took 569-596 ms, so most of the rest is the commit writing about 11 MB of rows and WAL to disk.
  Derived limit at that shape: about 40 µs a staged line, so the first transaction fits half the
  bound up to about N = 3,800 (ceiling) or 5,400 (worst measured). Proposal to measure in S2:
  stage the rest as one compressed array value in `outcome_pending` instead of one row a line.
  Check: `python3 -c 'x=(1650-250)/34501; n=(1000-250)/x; print(round(x*1000,1), int((n+498)/5), int((n+498)/3.5))'`.
- On server 1 with V21 the first transaction took up to 1,108 ms (2 of 3 runs over half) while
  another agent shared the server: S2 needs S1.
- Sending a 35,001-line outcome (about 11 MB) from the writer to PostgreSQL is not measured; the
  measurements start from an array already in the database.
- Replay of a complete journal still rebuilds every outcome with the engine, so a release that
  clears differently cannot replay old history. True today; S2 adds no new dependency.
- Unbounded: the pause beyond the owner's budget; the pilot's own cost until the rig; the first
  transaction's growth with staged lines (above); direct SQL readers past the complete head (6).
