# Plan 1zzb: the archive step never holds the service task past its bound

Status: plan, draft 2, 2026-12-20 (draft 1 `b26753cb`; Codex plan review 1: REWORK, answered in
section 10). Class A (journal, archive, lease). Issue 458. Read at fbx-exchange `8816fda0`
(origin/main) and `c093375d` (origin/q/04, PR #414, which merges first). No product code changes
before this plan is approved. Line numbers are at c093375d.

Scope: the archive path of the service step (`Service::archive`, `service.rs:2096`). The snapshot
path has the same kind of risk and is a separate tracked item (section 8); this plan does not claim
it.

## 1. Problem, with evidence

`a_restored_mainnet_journal_requires_fresh_operator_pauses` (fbx-api `tests/binary.rs`) failed in
CI on 2026-12-19 (runs 50504167710 and 50527852454, server 2, load 28-36): "the markets route never
answered (200, "")". The CI log holds no stderr. On server 2, the test looped beside the whole
binary suite (load 10-25) failed 3 times in about 30 runs, always at line 7802 (the restart after
`x.killed()`). A diagnostic build (local branch `probe/458`, never pushed) printed every unanswered
`bounded()` call with its call chain and every failed archive. Third failure, after the restart:

| from first failure | what the exchange did |
|---|---|
| 0 s | `define_segment` from record 36 unanswered after 2.98 s; acked 35, head 2037, inherited 1036 |
| +6 to +78 s | 12 more attempts, all `define_segment` from 36, unanswered after 3.5-7.6 s; head +1000 a try (2037 to 14038) |
| +85 s | one attempt took 15.37 s; the next `keep_lease` was fenced (15 s lease); writer stopped; exit 1 |

Chain of every unanswered call: `bounded < JournalDb::define_segment < Archiver::step_until <
Writer::archive_noting < Service::archive < Service::step_with_recovery_gate < http::run`.

## 2. Mechanism

1. **The same range is retried for ever** (main `archive.rs` `step_until`: always
   `last_defined + 1 ..= generation_end(first)`). This is #390; #414 retries once, then halves,
   and keeps the attempt durably (`definition_attempt`).
2. **CPU work that scales with the segment runs on the service task.** `define_segment`'s `build`
   (parse every line, `Segment::cut`) runs inside `bounded()`, and `tokio::time::timeout` is
   checked only when the future yields: measured overruns 2.98-15.37 s against 2.5 s, and no
   `keep_lease` meanwhile. The recorded times are consistent with CPU but do not isolate it from
   scheduling; T2 and T4 below plant the CPU deterministically.

Refuted (probes on `probe/458`): a session wedged by a timed-out statement. A proxy held 3 s: each
call fails at its own 2.5 s bound; after release `tail` and `renew` answer in 42-56 ms. A row lock:
the server ends the session at 2.001 s with `25P04` and the writer already stops on it. A
format-1 `Writer`: `archive` acknowledged the head 130-170 ms after release.

**Can halving catch up at the measured rate?** Production: head grew 12,001 records in 85 s =
141 records/s. Cost: full ranges of about 2,000, 5,000 and 13,000 records took 2.98, 3.5 and
15.37 s, so 0.7-1.5 ms a record under that load. A range fits the 2.5 s bound when it has at most
2.5 s / 1.5 ms = 1,666 records (worst case). Such a range archives at up to 1,666 / 2.5 s = 666
records/s, about 4.7 times production, leaving a net drain of at least 525 records/s; the 13,000
record backlog drains in about 25 s once ranges fit. So halving can catch up, but only if no
single attempt holds the task past the lease first; that is fault 2. T4 asserts this with a stated
rate, target and deadline.

## 3. Build or buy (search recorded 2026-12-20)

Searched "tokio-postgres dropping query future cancel_token statement_timeout pipelining" and
"PostgreSQL 17 transaction_timeout implicit transaction single statement terminate session".
`CancelToken` is racy by its own documentation; PostgreSQL 17 `transaction_timeout` covers a
single-statement implicit transaction and ends the session (probe 2). CPU work in async Rust:
`tokio::task::spawn_blocking`, already the repo's pattern (fbx-api `auth.rs`, #414's read-back).

## 4. Options

| option | fault 1 | fault 2 |
|---|---|---|
| A. session `statement_timeout` under the client bound | no | no: the time is client CPU |
| B. in-band per-statement timeout, as #414's read-back | no | no |
| C. `cancel_token` on client timeout | no | no; racy (#414 Codex round 2) |
| D. drop and reconnect on timeout | no | no; a lease take per timeout |
| E. #414's halving + every size-scaled CPU step of the archive path off the task, awaited to a deadline | yes | yes |

Chosen: **E**.

## 5. Inventory: CPU on the service task in the archive path that scales with segment size

| # | step (at c093375d) | today | change |
|---|---|---|---|
| C1 | `define_segment` `build`: parse lines, `Segment::cut` (`db.rs` 1942) | inline in `bounded()` | off-task (section 6) |
| C2 | `SegmentStore::put`: `Segment::parse` of the whole body only to read the last time (`store.rs:321-323`) | inline before the first await | the rebuild returns the last time; `put` takes it and parses nothing |
| C3 | `put_once`: SDK SHA-256 checksum of the body (`store.rs:572`) | SDK, on the task | the rebuild returns the SHA-256; `put_once` passes it as `checksum_sha256` |
| C4 | `holds_a_format_2_outcome`: parse of the whole body for `stops` (`writer.rs:2834`) | inline | the rebuild returns `holds_outcome` |
| C5 | read-back `segment` rebuild (`db.rs` 1798 `spawn_rebuild`) | off-task in #414 | shares the handle (section 6) |
| C6 | 412 path: byte compare of held vs ours (`store.rs:582`) | memcmp of at most 4 MiB | kept: microseconds; listed, not moved |

The off-task rebuild returns one `Built { segment, last_time, sha256, holds_outcome }`, so C2-C4
read fields instead of parsing. A test plant (`delay_next_put_for_test`) holds C2-C4's former
place, so T5 proves the post-definition path no longer runs size-scaled work on the task.

## 6. The change (after #414 merges)

1. `define_segment` takes one deadline at entry (`STATEMENT_BOUND`). It fetches the rows with one
   `query_typed` under the deadline, then starts the rebuild with `spawn_rebuild` and stores the
   handle in the session's one `abandoned` slot **before** any await, so a caller that drops the
   future leaves the handle in the session. It waits on the handle until the deadline.
2. After joining, it reads the clock: at or past the deadline it fails as a **pre-write timeout**
   (a typed `unanswered` with `sent: false`), even though the rebuild finished. Nothing that
   writes has been sent, so no row exists.
3. Only then is `fbx_define_segment` sent, under the remaining deadline. Once sent, a failure is
   uncertain (a dropped query can still commit) and #414's read-before-retry applies.
4. `define()` (`archive.rs` 422 at c093375d) on a pre-write timeout: no read-back; it advances
   `next` (same, then halved) and writes it to `retry` and, through
   `note_definition_attempt`, to the durable row before returning. On an uncertain failure it
   writes `retry` before calling `segment(first)`, so a read-back failure keeps the smaller range.
5. Every rebuild (definition or read-back) first waits for the slot's previous rebuild, up to its
   own deadline (`abandoned_done_by`); at most one rebuild per session runs at a time.
6. Process-wide policy for blocking tasks: one slot per `JournalDb`; the process has one writer
   session and one walk reader, so this path adds at most two blocking tasks; the blocking pool
   (tokio default 512) is never the limit. A timed-out rebuild keeps running to its end (bounded
   by one `SEGMENT_BODY_MAX` cut); shutdown releases the lease first (a statement, unaffected) and
   then the runtime waits for that one rebuild. No bound changes; any new constant lives in
   fbx-budget with its reason and `check/timing_literals.py` passes.

`bounded()` call sites after a timeout: `define_segment` as above; `segment` (#414) typed
`unanswered`, session kept; `check`/`renew` error, retried at the next check, fenced stops the
writer; `append`/`append_by` stop the writer (uncertain commit); reads (`tail`, `segments_from`,
`last_defined`, `generation_end`, walk) retried next step; `release` drops the connection. The
writer never seals or confirms on an uncertain session: an uncertain append stops it, and a
definition failure is only an archive error.

## 7. Tests (each red on the wrong build named)

| # | test | wrong build that turns it red |
|---|---|---|
| T1a | fbx-io: planted rebuild of 2 x `STATEMENT_BOUND`: returns `unanswered{sent:false}` within the bound + `TICK`; trace has no `fbx_define_segment`; `segment(first)` is none | inline rebuild (main, #414): returns after the full delay |
| T1b | fbx-io: plant completes the rebuild only once the deadline has passed (it waits on the session's deadline, then returns): `sent:false`, no define in the trace | a build that checks only the timeout wrapper, not the clock after join: sends the define |
| T1c | fbx-io: define sent, reply lost (#414 `AfterCommit`): uncertain; read-back returns the row; put once | treating a sent define as certain: the range is defined again (chain break) |
| T2 | fbx-server: lease clock frozen; plant holds the rebuild on a gate. The test waits for "rebuild started", moves the clock by 2/3 lease, waits up to `STATEMENT_BOUND` + `TICK` for `archive` to return, calls `keep_lease` (renews), moves the clock by 2/3 lease again, calls `keep_lease` again (live), then opens the gate | inline rebuild: `archive` does not return until the gate opens, which the test does only after both moves (4/3 lease): the check is fenced |
| T3a | fbx-io: definition rebuild abandoned, then `segment`: the read-back waits for it; trace shows no overlap | separate handles per kind |
| T3b | fbx-io: read-back abandoned, then `define_segment`: waits for it; no overlap | definition not consulting the slot |
| T3c | fbx-io: the `define_segment` future dropped while awaiting its rebuild; the next call waits for that rebuild | handle stored after the await (lost on drop) |
| T3d | fbx-io: plant counts concurrent rebuilds per session: never above 1 across T3a-c | any of the above |
| T4 | fbx-server: an inherited tail of 12,000 records; plant 1.5 ms of thread-held CPU per record rebuilt; production 150 records/s (above the measured 141) by appends between steps; real 15 s lease. Acknowledged reaches record 12,000 within `START_BOUND` (60 s) and the writer never stops | #414 alone: first full attempt holds the task 18 s > 15 s lease, fenced; main: never acknowledges past 0 of the tail |
| T5 | fbx-server: after a successful definition, `delay_next_put_for_test` holds the old parse place for 2/3 lease twice as T2 does; the writer keeps its lease | C2-C4 left inline: fenced |
| T6 | fbx-io: an earlier successful definition in this session, then a rebuild longer than both `STATEMENT_BOUND` and `SEGMENT_READ_BOUND`: two steps later the range tried is half the first | read-back failure clearing `retry` and `defined_here` skipping the durable row: full range again |

Acceptance: `a_restored_mainnet_journal_requires_fresh_operator_pauses` unchanged, 20 runs in a row
under the section 1 load reproduction on the merged tree.

## 8. Separate tracked item: snapshot CPU

`Writer::snapshot` (`writer.rs:1407`) encodes and hashes the book before a lease check and
compresses between checks; the service snapshots before archive and `keep_lease`
(`service.rs:1191-1216`). Measured in plan 1zz (gurjar, release, quiet): format 2 at 2.09 M
batches encode 6.6 s, zstd 0.54 s; format 1 0.58-0.74 s. Under the 2x load of section 1 a format-2
encode of that size would near the 15 s lease. Today's pilot books are far smaller. To be filed as
its own issue (measure the encode on server 2 under load; move encode and compress off the task as
here). Not claimed by this plan.

## 9. Rollout

Merges after #414. No migration (the durable row is #414's V24), no setting, no record kind. Pilot:
routine deploy, nothing visible; evidence in CI and the load reproduction.

## 10. Codex plan review 1 (REWORK), answered

- P1-a, shared handle and lost retry: fixed by section 6 items 4-5 and T6. Is it a defect in #414
  today? Partly: at c093375d `define()` clears `retry` (`archive.rs:442`) and returns a read-back
  error without restoring it (`:458`), and the durable row is read only while `defined_here` is
  false (`:217`). The read-back waits for an abandoned rebuild only from an earlier read-back
  (`db.rs:1001`), and on an uncommitted range it returns `Ok(None)` without a rebuild
  (`db.rs:1045-1047`), so in #414 alone the stall lasts until that one earlier rebuild ends:
  bounded, not indefinite. Recommended in #414 before merge (one line, low risk): set `*retry` before
  the read-back.
- P1-b, other size-scaled CPU: section 5 inventory, T5.
- P2-c, snapshot: scope narrowed; section 8.
- P2-d, tests: T1a-c, T2 gate design, T3a-d, T4 rate/target/deadline, policy in section 6 item 6.
- Hashes: corrected above; halving arithmetic in section 2.

## 11. Open questions

- Q1: Is about 1000 records per attempt (likely missed seals of the fixture's old launch time)
  expected? Recommended default: out of scope; T4 builds its own tail.
- Q2: Fix #414's lost `retry` there before it merges, or here? Recommended default: in #414.
