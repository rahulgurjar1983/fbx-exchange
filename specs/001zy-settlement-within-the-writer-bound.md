# Plan 1zy: a full book settles inside the writer's 2 s bound (#375)

Status: plan, 2026-12-10. Nothing here is built. Class A: journal, matching, timers.
Goal: a book of at least 5,000 open orders (10,000 if reachable) clears in one batch without
stopping the exchange, proven by measurement. `WRITER_TRANSACTION_BOUND` (2,000 ms) never widens.
It follows plan 1zu (PR #350, branch `fix/295-bound-outcome-size`), whose section 13 measured the
defect and whose stopgap `FBX_BOOK_OPEN_MAX=190` blocks open sign-up.

## 1. The defect

- `Writer::outcome` builds the whole outcome in one `Tx`; `Writer::commit` writes it with one
  `SELECT fbx_append($1, $2)` (`crates/fbx-io/src/db.rs` 556-570) under the session's
  `transaction_timeout` = `WRITER_TRANSACTION_BOUND` (`crates/fbx-budget/src/lib.rs` 260).
- N orders that all fill write 3.5N + 1 records (code ceiling 5N + 2) at 0.55 ms of database time
  each on server 1, so N = 2,000 fails, and `Writer::start` (`writer.rs` 507) writes the same
  outcome again before taking requests: the exchange never comes back (1zu section 13.3).
- SQLSTATE 25P04 maps to `Kind::Fenced` (`crates/fbx-io/src/error.rs` 108), so the log says "this
  writer's lease has expired or been taken over", not "timeout".

## 2. Where the 0.55 ms goes (step 1)

Method: throwaway scripts (local branch `exp/append-profile`, never pushed, never product code)
run on server 1 by `agent-work.sh run 1 settle-exp`, 2026-12-10, then `clean`. PostgreSQL 17.6,
the test image's settings (tmpfs, `fsync=off`), the 21 migrations applied in order, 20,001 rows,
then one 1zu worst-shape batch: N = 2,000, 7,001 lines (an outcome of 49,182 bytes, 2,000 fills,
1,000 expiries, 4,000 balances; other lines 312 bytes on average). Each variant runs in `BEGIN ...
ROLLBACK`, then `VACUUM`; 5 runs, median shown. A variant is V21's `fbx_append` with one part
taken out; "micro" times one expression over the same 7,001 lines in one `SELECT`.

| Variant (7,001 records) | median ms | µs a record | what it costs |
| --- | --- | --- | --- |
| V21 as deployed | 3,906 | 558 | 100% |
| without the whole-line regular expression (V21 line 41) | 2,588 | 370 | 1,318 ms, 34% |
| without the 5 field regexes (account, seq, gen, prev, time) | 3,513 | 502 | 393 ms, 10% |
| without the `record_kind` lookup | 3,725 | 532 | 181 ms, 5% |
| without the time cast and the 1970 check | 3,781 | 540 | 125 ms, 3% |
| without the key-set subquery; without the format-2 kind list | 3,918; 4,186 | - | within run noise |
| every check removed, loop and insert kept | 1,301 | 186 | all checks: 2,605 ms, 67% |
| loop insert only, no parse in the function | 1,103 | 158 | |
| the same, `kind` column and 3 expression indexes dropped | 449 | 64 | indexes and `kind`: 654 ms, 17% |
| one `INSERT ... SELECT`, no checks | 825 | 118 | the per-row plpgsql loop: about 280 ms, 7% |

Micro, per line: `line::jsonb` 7 µs (48.9 ms / 7,001); `sha256` 5 µs (32.3 ms); the whole-line
regex 231 µs (1,620 ms), 228 µs without the outcome line, 232 µs with non-capturing groups
`(?:`; the key-set subquery 20 µs; the time cast 8 µs.

Findings:
- One regular expression is a third of the cost: about 230 µs on a 312-byte line. Not the big
  outcome line, not capture groups. It also repeats what 5 field regexes check again.
- Parsing and hashing are small. A line is parsed about 4 times (the function, the `kind` column,
  the account index, the recovery index predicate), a balance line twice more.
- With today's indexes and no checks at all a record costs 104-118 µs (two runs).
- Cost is linear: 35,001 records (N = 10,000) took 19,766 ms, 565 µs each.
- The unique index on `hash` costs little warm (2,652 ms with, 2,623 ms without).

Two set-based rewrites that keep the checks:

| Rewrite | N = 2,000 median ms | µs a record | gain over V21 (same run) |
| --- | --- | --- | --- |
| `opt2`: the checks as one set query, same regex | 2,652 | 379 | 1.47x |
| `opt3`: envelope rebuilt from the parsed values and compared as text; field formats on short strings; time by round trip through `to_char`; the body's text re-parsed and compared | 1,413 | 202 | 2.77x |
| `opt3`, `kind` column and expression indexes dropped | 949 | 136 | 4.13x |
| `opt3` at N = 10,000 (35,001 records) | 7,037 | 201 | linear |

Pilot-shaped run (`profile.sh pilot`): 3,900,000 rows (2,575 MB) on a Docker volume on server 1's
disk, `fsync` on, default `shared_buffers`, `--cpus 2 --memory 2g`, warm after the load, 3 runs:
V21 4,144 ms (592 µs), committed once 4,568 ms (652 µs); `opt2` 2,836 ms (405 µs).

Logs: `exp/logs/tmpfs.log`, `opt.log`, `opt3.log` on branch `exp/append-profile` (28a5918e).
Arithmetic: `python3 -c 'print(round(3920/1413,2),round(3906/2652,2),round(3920/949,2),round(4568/7001*1000))'`.

## 3. What an outcome promises today

- Atomic: all records of one outcome commit in one transaction, or none (spec 1 Records 4;
  `specs/001a-record-format-1.md`, "Records 4's order").
- Replay rebuilds the outcome from its `outcome` record and the fills after it (`recorded_fills`,
  `replay.rs` 818) and refuses a journal that ends early: "the journal ends before the writer's N
  records" (`same`, `replay.rs` 201-226).
- The archive already cuts segments by record, not transaction (1zu section 1), so the bucket can
  already show a prefix of an outcome. A standby takes over through `Writer::start`.

## 4. Candidate fixes (step 2)

| | (a) cheaper append | (b) outcome in bounded parts | (c) at most K orders fill a batch |
| --- | --- | --- | --- |
| What changes | migration V22 `CREATE OR REPLACE FUNCTION fbx_append`: `opt3`'s set-based checks and one insert | `Writer::outcome` commits in parts of at most `OUTCOME_PART_RECORDS`; a start finishes a part-written outcome before anything else | a market rule: K orders fill, the rest wait for the next batch |
| Journal format | none: same lines (one stricter case, section 6 S1) | no new kind; "one transaction" becomes "finished by the next writer" | new rule version: a format change at a launch or upgrade |
| Replay, archive | unchanged | replay takes a matching prefix of an outcome only at the journal's end | replay must reproduce the rationing |
| Standby, recovery | unchanged | takeover finishes it (same start path); no recovery inside an outcome | unchanged |
| Gain, measured | 2.77x (4.13x if the expression indexes also go) | any N: each transaction holds at most P records | N per batch capped at K |
| Risk class; build | A; small: one migration, a differential test | A; medium: writer, replay, start, recovery | A plus market design; large |

(c) is not recommended. Rationing a uniform-price auction leaves orders priced better than the
clearing price unfilled, which breaks the auction's main promise. Each order counts one whatever
its size, so a flood of one-lot orders at aggressive prices takes the K places (plan 1zx's costs:
free accounts, 20 orders each). It needs a format change and buys only what the stopgap buys.
Also not chosen: fewer records per outcome (2N of 3.5N are balances, derivable from fills): a
format change for at most 2.3x. A wider bound is ruled out.

Build versus buy (searched 2026-12-10): TigerBeetle caps a request at 8,189-8,190 events and
makes a larger unit atomic only as linked chains inside one request (docs.tigerbeetle.com, client
requests). Kafka's KIP-868 writes an atomic set larger than one batch between begin and end
markers; readers skip an unfinished set and recovery aborts it. pgledger and PostgreSQL threads
favour set-based checks over per-row work; none bounds a large atomic write. Our journal is
append-only under Object Lock, so a part cannot be aborted. But the `outcome` record and the
sealed book fix every later record of that outcome, so (b) finishes instead of aborting and needs
no marker. No library fits; (a) is PostgreSQL set-based SQL, the standard tool.

## 5. The route and its numbers (step 3)

Half the bound is 1,000 ms; 1zu measured 44 ms fixed. For a record cost c, one transaction holds
N ≤ ((1,000 - 44) / c - 2) / k, k = 3.5 (worst measured) or 5 (code ceiling).
Check: `python3 -c 'f=lambda c,k:int(((1000-44)/c-2)/k); print([f(c,k) for c in (0.558,0.202,0.104,1.0,0.36) for k in (3.5,5)])'`.

| one transaction at | N, 3.5N + 2 | N, 5N + 2 |
| --- | --- | --- |
| 558 µs (V21, server 1) | 488 | 342 |
| 202 µs (`opt3`, server 1) | 1,351 | 946 |
| 104 µs (no checks at all) | 2,625 | 1,838 |
| 1 ms (pilot today, assumed) | 272 | 190 |
| 360 µs (pilot with V22, assumed: 1 ms / 2.77) | 758 | 530 |

N = 5,000 at the ceiling needs 26,153 records/s (38 µs each); N = 10,000 needs 52,303 (19 µs).
Check: `python3 -c 'print(round(25002/0.956),round(956/25002*1000),round(50002/0.956),round(956/50002*1000))'`.
Even with no checks, one transaction stops near N = 1,838: (a) alone cannot meet the goal.

**Recommended: S0, then (a), then (b).** (b) makes any N fit the bound. (a) shortens the whole
outcome, which is the time the exchange serves no request (section 8).

- Part size `OUTCOME_PART_RECORDS = 500`: 280 ms at V21's 558 µs, 101 ms at `opt3`, 500 ms at
  the 1 ms pilot assumption: at most half the bound in every case measured or assumed.
- Whole outcome at N = 10,000, worst shape (35,002 records): 19.5 s today and 7.1 s with V22 on
  server 1; 35.0 s today and 12.6 s with V22 at the pilot assumptions. Code ceiling with V22 on
  server 1: 10.1 s. N = 5,000 with V22 on server 1: 3.5 s.
  Check: `python3 -c 'print([round(r*c/1000,1) for r,c in ((35002,.558),(35002,.202),(35002,1),(35002,.36),(50002,.202),(17502,.202))])'`.

The pilot's cost is not measured. Assumption: 1 ms a record (1zm's figure); server 1 under pilot
shape measured 652 µs committed, on an older CPU (Xeon E5620). A safe measurement: restore the
pilot's newest snapshot and journal copy on the rehearsal rig (a t3.small, gp3, PostgreSQL 17.6
in Docker, the rollout's images), never the live host, and run `check/outcome_commit.sh 2000`
there, once after a host restart (cold) and once warm.

## 6. Slices in build order (step 4)

Each slice: failing tests first, then code, separate commits. Every test named fails on `main`.

**S0. A timeout says timeout.** 25P04 becomes `Kind::TransactionTimeout`: "the writer's
transaction outlasted its transaction_timeout"; the writer still stops.
- `an_append_past_the_transaction_bound_is_reported_as_a_timeout_not_a_lost_lease`
  (`crates/fbx-io/tests/db.rs`): a 1 ms transaction bound, 2,000 records.
- `a_writer_whose_outcome_times_out_stops_and_says_timeout` (`crates/fbx-server/tests/writer.rs`).
- Wrong builds: still `Fenced`; a plain database error the service retries as a connection fault;
  a writer that keeps serving.

**S1. V22 `fbx_append` (option a).** Same lines accepted and refused, `FB003` with V21's message
for the first failing line; a failing cast is caught and reported as `FB003`, never another code.
- `v22_accepts_and_refuses_exactly_the_lines_v21_does` (`crates/fbx-io/tests/db.rs`): V21's body
  under another name; every `record_lines*.json` line, and one mutated line per V21 refusal
  (missing or extra key, escaped hex, `seq` 1.5 and 2^53, `1e3`, time 24:00 and Feb 30, unknown
  kind, format-2 kind in format 1, gap, wrong `prev`, generation change, a launch later) through
  both. One stricter case, listed by the test: a line with a duplicate top-level key, which V21
  may accept and the Rust writer never writes.
- Measurement S1-M: `profile.sh`'s method on V22 at N = 2,000: median under 220 µs a record.
- Wrong builds: a dropped check (its mutated line passes); a fixture line refused; rows inserted
  out of order; a gap inside one array accepted; another error code.

**S2. An outcome in parts (option b).**
- `an_outcome_larger_than_a_part_commits_in_parts`: test part size 50, 100 orders; the outcome
  spans ⌈records / 50⌉ database transactions (`xmin` groups); on `main`, one.
- `a_start_after_a_stop_between_parts_finishes_the_outcome_with_the_same_records`: the lease is
  taken over after part 1; the next start writes the rest; the journal equals an uninterrupted
  twin's byte for byte. On `main` the start refuses "the journal ends before".
- `a_part_written_outcome_that_differs_from_its_recomputation_stops_the_start`: integrity breach.
- `a_short_transaction_not_at_the_end_or_not_an_outcome_is_still_refused` (guard).
- `nothing_is_written_between_the_parts_of_an_outcome_at_start`: format 2 with confirmations due;
  the rest of the outcome precedes any `segment_confirmed`.
- `a_recovery_cannot_start_inside_an_outcome`.
- Wrong builds: the finish after `catch_up`; a finish that clears again at another price; a prefix
  accepted mid-journal; a part without its lease check; a part above P.

**Gate M** (after S2): `check/outcome_commit.sh 5000 10000` under `JournalBounds::PRODUCTION` on
server 1: every outcome commits, the slowest part under 1,000 ms, the journal byte-identical to
the patient run; then a forced timeout (one part under a 1 ms bound), a start that finishes the
outcome, and the next batch sealed. Then the rehearsal rig at N = 5,000. Only then may
`FBX_BOOK_OPEN_MAX` rise, to the largest N that passed there.

## 7. Atomicity after S2

Promised: once the `outcome` record is committed, the rest of that outcome is fixed, and the next
writer writes it before any other record. Not promised: that no reader sees a part. The archive
and a reader of the database can see one; the bucket already can today. Replies go out after the
last part, as now.

## 8. What stays unbounded

- The outcome's wall time: 7.1 s at N = 10,000 on server 1 with V22, about 12.6 s on the pilot
  if the assumptions hold. No request or seal is served meanwhile; missed seals become
  `seal_skipped`. Nothing bounds this pause.
- The pilot's real cost a record, cold cache included, until the rig measures it.
- A start's total time with an outcome to finish (each transaction bounded, not the sum).

## 9. Decisions for the owner

1. Outcomes "finished by the next writer" instead of one transaction. Recommended: yes.
   Alternative: keep one transaction; the book stays near 190 orders.
2. Order S0, S1, S2, then raise `FBX_BOOK_OPEN_MAX`. Alternative: S2 first; any N fits sooner,
   but N = 10,000 pauses the exchange about 20 s on server 1.
3. A finish after a crash clears the rest again from the sealed book and must equal what was
   written, else the start fails closed. Recommended: yes. Alternative: a format change that
   journals all fills first, as one more record kind.
4. Rule out (c). Recommended: yes. Alternative: a rule version with rationing (section 4).

## 10. Questions for a hostile reviewer

- Can a new release that clears differently meet an outcome part-written by the old one? S2 must
  refuse, not finish; can a rollout land mid-outcome?
- Does any reader (API history, published page, Records export, `journal_lines.py`) assume all of
  an outcome's records exist once its `outcome` record does?
- Is `opt3`'s text comparison as strict as V21's regex for every line, and is the corpus complete?
- Is a pause of several seconds at N = 5,000-10,000 acceptable before open sign-up?
