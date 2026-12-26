# Plan 1zzb: the archive step never holds the service task past its bound

Status: plan, draft 4, 2026-12-20 (drafts `b26753cb`, `1e004e99`, `0fcfe426`; Codex plan reviews 1-3:
REWORK; draft 4 follows the overseer's design after review 3, section 10). Class A (journal, archive, lease). Issue 458. Read at fbx-exchange `8816fda0`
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
read fields instead of parsing. T5a-c record, at each of those real operations, the id of the
task that ran it, so a build that leaves any of them on the service task is red.

## 6. The change (after #414 merges)

**Guarantee (the reason for this slice).** Every size-scaled CPU step of the archive path runs off
the service task, except the byte comparison of a 412 answer (one memcmp over at most the body
limit, measured on server 2 with `sha_speed` on `probe/458`: 4 MiB p50 0.42-0.54 ms, worst 1.23 ms in debug and 0.81 ms in release, 200 passes each). The call's total wait never exceeds its deadline. The definition
statement is sent with a bound equal to the time remaining to the deadline, computed at the send;
if nothing remains the call returns `late` and sends nothing. A clock check cannot close the
window in which the task is descheduled between check and send, so a statement started with a
sliver left is #414's existing uncertain-outcome path (read-back before retry).

1. **Worker.** One rebuild worker (`spawn_blocking`) does, for one range: parse every line, cut
   the segment (`Segment::cut`, `segment.rs:101`, its per-record loop), scan for an outcome, and
   SHA-256 the body. A cancel flag is checked in every per-record loop (parse, cut, scan). The
   SHA-256 is one pass over at most `SEGMENT_BODY_MAX` (4 MiB) and is not interruptible: measured
   on server 2 (sha2 0.11, `SEGMENT_BODY_MAX` bytes, 200 passes, example `sha_speed` on
   `probe/458`), release p50 33 ms, worst 56 ms; debug (the test build) p50 429 ms, worst 515 ms;
   debug beside 16 busy loops in the 8-CPU agent quota (load 14-15) worst 2.37 s. The slot clears
   within one record of a cancel plus at most one SHA-256 pass: at the worst per-record cost
   measured in section 1 (1.5 ms), about 1.5 ms plus the SHA. These are estimates from
   measurements, not bounds. The SHA never holds the service task; it only delays when the slot
   frees, which the tests treat as `waited` and size their plants to. A cancelled worker returns nothing. Every result
   carries the range `(first, last)` and the epoch it was built for, and a caller uses a result
   only when both equal its own request.
   Ownership: the session's one slot owns the worker's handle, cancel flag and progress counter
   from spawn until the handle is joined, and is filled before the call's first await, so a
   dropped caller leaves it in the session. A later call that finds the slot occupied by earlier
   work cancels it, joins it within its own deadline and drops whatever it returns; an abandoned
   result is never attached to a later request.
2. **Progress handoff.** The worker publishes records done in an atomic counter in the slot. At its
   deadline the caller reads the counter and returns; it never waits on the worker for the count.
3. **Timeouts.** After joining, the caller computes the time remaining to the deadline; if none
   remains it returns `late` and sends nothing, else it sends the definition bounded by exactly
   that remainder. Kinds:
   - `waited`: the deadline passed while the slot was held by earlier work. The range is kept.
   - `late`: this call's own rebuild of this range missed the deadline. `pace = max(1, done / 2)`.
   - a deadline spent in the row fetch, before any rebuild starts, is #414's unanswered-statement
     path (uncertain, read-back, durable halving), not a new kind.
   Once the definition is sent, a failure is uncertain and #414's read-before-retry applies (#414
   now carries the fix that saves the retry range before its read-back).
4. **Pace**: one number in memory in the archiver. It starts at the segment limit (the range
   `generation_end` allows); after a restart #414's durable retry row still governs the range in
   flight, so the first try is the smaller of the two. Each new segment's range is
   `min(generation_end range, pace)`. On a success whose elapsed time is under one third of
   `STATEMENT_BOUND` (B/3 = 0.833 s), `pace = min(limit, 2 x pace)`; otherwise it is unchanged.
   - No stall at 1: a one-record rebuild in 0.7 s is under 0.833 s, so pace doubles to 2, 4, ...
     until a segment takes 0.833 s or more.
   - No oscillation under a steady cost. Assumption: a segment of n records takes `F + c n`, with
     fixed `F >= 0` and per-record `c > 0` the same for consecutive segments. Pace doubles only
     when `F + c n < B/3`; then the doubled segment takes `F + 2 c n = 2 (F + c n) - F < 2B/3 - F
     <= 2B/3 < B`, so a doubling is never followed by `late`, and pace never falls under a steady
     cost: it rises, then stays.
   - Cost change: if `c` rises to `c'`, one segment is `late` with `done ~ (B - F) / c'` and pace
     becomes about `(B - F) / (2 c')`, which takes about `F + (B - F) / 2 = (B + F) / 2 < B` when
     `F < B`: the next one fits. Doubling resumes only below B/3. If `c` falls, pace doubles.
5. **Blocking tasks, process-wide**: one slot per `JournalDb`; one writer session and one walk
   reader per process, so this path adds at most two blocking tasks (tokio's pool default 512).
   Shutdown releases the lease first, then cancels the slot; the runtime waits at most one record
   plus one SHA-256 pass.
6. **SDK checksum.** `put_once` today calls `.checksum_algorithm(ChecksumAlgorithm::Sha256)`
   (`store.rs:572`), which makes the SDK hash the body on the calling task. It is replaced by
   `.checksum_sha256(base64(worker's sha256))`, the PutObject field that carries a checksum the
   caller computed; the bucket still verifies it. `put` takes the worker's `last_time` and parses
   nothing.

No bound changes; any new constant lives in fbx-budget with its reason and
`check/timing_literals.py` passes.

`bounded()` call sites after a timeout: `define_segment` as above; `segment` (#414) typed
`unanswered`, session kept; `check`/`renew` error, retried at the next check, fenced stops the
writer; `append`/`append_by` stop the writer (uncertain commit); reads retried next step;
`release` drops the connection. The writer never seals or confirms on an uncertain session.

## 7. Tests (each red on the wrong build named)

| # | test | wrong build that turns it red |
|---|---|---|
| T1a | fbx-io: planted rebuild of 2 x B: returns `late` within B + `TICK`; no `fbx_define_segment` in the trace; `segment(first)` is none | rebuild inline in the bounded future (main, #414) |
| T1b | fbx-io: the plant finishes the rebuild exactly when the deadline passes: not sent | no clock check after join: sends the definition |
| T1d | fbx-io: a planted gate after the join and before the send holds until the deadline has passed (the test waits on the session's deadline, then opens it): `late`, nothing sent (trace and no row) | the remainder computed before the gate, or a fixed bound at the send: the definition is sent |
| T1c | fbx-io: definition sent, reply lost (#414 `AfterCommit`): uncertain; read-back returns the row; put once | a sent definition treated as certain: defined again (chain break) |
| T2 | fbx-server: frozen lease clock; the plant holds the rebuild on a gate; the test moves the clock 2/3 lease, waits up to B + `TICK` for `archive` to return, `keep_lease` renews, moves 2/3 again, `keep_lease` live, then opens the gate | inline rebuild: `archive` returns only after the gate, after 4/3 lease: fenced |
| T3a-d | fbx-io: definition then read-back, read-back then definition, caller dropped while waiting, never more than one worker per session (plant counter) | separate slots per kind; handle stored after the first await |
| T4 | fbx-server: inherited tail 12,000 records; plant 1.5 ms per record; production 150 records/s; real 15 s lease. Acknowledged reaches 12,000 within `START_BOUND` (60 s), the writer never stops. Arithmetic: try 1 is `late` at 2.5 s with 1,666 done; pace 833 (1.25 s, not under B/3, so it stays); with 0.25-0.5 s overhead a segment, 476-555 records/s, net 326-405/s; backlog 12,390 at 2.6 s drains by 33-41 s | #414 alone: try 1 inline holds the task 18 s > 15 s lease, fenced. Draft 2 (halve on any timeout, no cancel): about 190 records per 22 s cycle, never reaches 12,000 |
| T5a | fbx-server: test-util trace records, for every parse of a segment body, `tokio::task::try_id()` and the thread name; after one archive step the trace holds at least one parse, and every one is on a blocking-pool thread with a task id not the caller's | parse left in `put`: the caller's task id; no parse seen at all also fails |
| T5b | the same for the SHA-256; and an SDK interceptor (`Intercept::read_before_transmit`) on the test's S3 client sees the PutObject with `x-amz-checksum-sha256` equal to the worker's value and no `x-amz-trailer` or other `x-amz-checksum-*` header | `.checksum_algorithm(Sha256)` kept: the SDK adds its own checksum (trailer or a value not the worker's) |
| T5c | the same for the outcome scan, on a format-2 segment holding an outcome | scan left in `holds_a_format_2_outcome` on the caller |
| T6b | fbx-io regression, green on #414 after its fix: definition sent, reply lost, `segment(first)` fails; the next try is the reduced range | #414 at c093375d (retry cleared before the read-back) |
| T7a-b | fbx-io: worker `last_time`, `sha256`, `holds_outcome` equal those computed from `segment.bytes()`, on every record kind in both formats, and for a read-back in a fresh session of a range an earlier session committed; the bucket accepts the checksum | metadata of another range or a stale result |
| T8 | fbx-io: pace-1 recovery: a `late` forces pace to 1; plant cost F = 0.7 s plus 0.01 ms a record; pace doubles each success until a segment takes 0.833 s or more | a rescaling formula floored to an integer (draft 3): pace stays 1 |
| T9d | fbx-io: the first caller is dropped while its worker runs; the worker finishes successfully; then a request for a different range, and separately one with a different epoch (a new session after a takeover in the same test), each receives only a result tagged with its own range and epoch, and the old one is dropped (trace) | the slot's completed result attached without the range and epoch check: the old segment is returned |
| T9a-c | fbx-io: cancel during parse, during cut, during the outcome scan (a gate in each phase); the worker returns nothing (trace), and the next request, for another range, receives a result tagged with its own range and epoch | flag missing in that phase: the next call reports `waited`; result not tag-checked: the old range's segment is put |
| T10 | fbx-io: deadline while the worker is held mid-chunk: the call returns at B + `TICK` with `done` equal to the counter published before the hold | joining the worker for its count: returns after the hold |
| T11 | fbx-io: deadline spent in the row fetch (proxy stall): no worker started (counter 0); #414's unanswered path halves through the durable row | classified as `late` or `waited` |
| T12 | fbx-io: restart with a durable retry row at half the range; fresh pace at the limit: the first try is the row's range; then pace rules apply | pace ignoring the durable row: full range |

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

## 10b. Codex plan review 2 (REWORK), answered

- P1, waiting for the slot shrank ranges never rebuilt: section 6 items 4-6 (cancellable
  rebuilds, `waited` keeps the range, only `late` shrinks, `pace` across segments); T4 shows the
  arithmetic for this plan and for draft 2, which T4 turns red.
- P2, T6 did not prove the uncertain-write fix: T6b (sent, reply lost, read-back fails).
- P2, T5 delay did not prove C2-C4 left the task: T5a-c record the task id at each real
  operation; T7a-b bind the metadata to the exact bytes, including a read-back.

## 10c. Codex plan review 3 (REWORK), answered by the overseer's design

Rescaling dropped (throughput policy); pace doubles under B/3 (T8 pace-1); cancel in every
per-record loop with tagged results (T9a-c); progress counter read at the deadline (T10); row-fetch
deadline is #414's path (T11); restart (T12); T5 asserts positive observations and the SDK header.
T6b kept as a regression row, green on #414 after its fix.

## Review record

| round | commit | verdict | findings | closed by |
|---|---|---|---|---|
| 1 | `b26753cb` | REWORK | P1 shared handle loses the retry; P1 put, checksum and outcome scan still on the task; P2 snapshot CPU; P2 T1-T4 do not prove the guarantees; hashes wrong | draft 2: section 5 inventory, retry saved before read-back, snapshot split out (section 8), deterministic T1-T6, hashes and catch-up arithmetic |
| 2 | `1e004e99` | REWORK | P1 waiting for the slot shrinks ranges never rebuilt; P2 T6 misses the uncertain write; P2 T5 delay proves nothing | draft 3: `waited` vs `late`, cancellable rebuilds, T4 arithmetic against draft 2, T6b, T5a-c task ids, T7a-b |
| 3 | `0fcfe426` | REWORK | P1 pace stuck at 1 and oscillation; P1 cancel misses cut and scan, result disposal; P2 progress handoff and row-fetch deadline; P2 T5 passes on an empty trace | draft 4, the overseer's design: cancel in every per-record loop, tagged results, counter read at the deadline, row fetch on #414's path, pace doubling under B/3 with its arithmetic, T8-T12, positive T5 and the SDK header; T6b a regression row (the fix moved to #414) |
| 4 | `7e9e4892` | REWORK | P2 a clock check before the send leaves a window; P2 a completed abandoned result needs its own test | this commit: guarantee restated (send bounded by the remainder, none left means `late`, a sliver is #414's uncertain path), T1d, T9d; the 412 memcmp exception stated with its measurement |

Decision (overseer, after round 4, the round cap reached): the plan is accepted with these
amendments; the code review checks them. The build starts once PR #414 has merged.

## Build notes (2026-12-21, on main `fe204aa8` with #414 merged)

- Rows already satisfied by #414 as merged, kept as regression rows with no new test: T6b is
  `a_lost_definition_whose_read_back_fails_keeps_its_range_for_the_next_step`; T1c is
  `lost_definition_reply_reuses_the_committed_segment`; T12 (restart through the durable row) is
  `a_range_the_server_always_ends_shrinks_across_restarts_until_a_prefix_commits` (pace starts at
  the limit, so the durable row alone sets the first try).
- Found while building, added to section 5: C7, the SDK's SigV4 payload hash of the whole body on
  the calling task; C8, the copy of the body into the request (`bytes.to_vec()`). The worker now
  copies the body once into a shared buffer the put clones by reference, and the put sends
  `x-amz-checksum-sha256` from the worker with payload signing disabled (`UNSIGNED-PAYLOAD`), so
  the bucket's own SHA-256 check carries the payload's integrity instead of the signature.
- Payload signing off for segment puts (owner decision after Codex code review 1, accepted). The
  put sends `x-amz-checksum-sha256` from the worker and `UNSIGNED-PAYLOAD`. The pinned SigV4
  signer includes the supplied checksum header in the signed headers, so the signature still
  binds the body's hash, and the bucket checks the body against that hash before it stores it
  (`the_bucket_refuses_a_segment_body_that_does_not_match_its_checksum`, against MinIO). What is
  given up: no direct signature over the payload; the guarantee rests on the bucket verifying
  the checksum. TLS is not universal: the pilot's S3 endpoints are HTTPS, but other deployments
  take any configured endpoint and the Compose stack's MinIO is plain HTTP.
- A session that is released or dropped asks its held rebuild to stop, and a worker checks the
  flag before it starts, so one queued in a full blocking pool does no work after shutdown
  (Codex code review 1).
- If even a one-record definition is late every time, the archive cannot progress; nothing in
  this plan hides that: the records-outage accounting (`service.rs` `outage_at`, 5 s) reports it
  as an outage, as it reports any archive that does not advance.
- Rebuild steps are logged beside a trace's events, not among them, so the existing trace
  equality tests do not depend on task ids. `SegmentStore::put` (still used outside the archive)
  logs its parse there too, so T5a sees a parse left on the caller.
- T5c observes the worker's scan on any segment; the outcome is checked against the bytes in T7a
  (the format-2 vector journal, which holds outcomes).
- A `late` definition ends its archive step after setting the pace, instead of retrying at once:
  an uncancellable rebuild (a planted gate, or a SHA-256 pass) can still hold the slot, and a
  retry would spend a second deadline as `waited`. So each step waits at most one deadline; the
  next step, 250 ms later, tries the pace. T4's catch-up holds with this (it passes in 75 s
  including the 12,000-record tail written by the killed writer).
- The archiver keeps `pace` as a `u32` (a segment has fewer than 2^32 records), which keeps the
  writer's futures under clippy's `large_futures` bound.

## Issue 526: the pace grows back under half the bound (2026-12-26)

- Fault: section 6 item 4 grows the pace only on a success under B/3, and its no-stall argument
  assumes a definition's fixed cost F is under B/3. Under load F (row fetch, blocking-pool start,
  the definition statement) can pass B/3, and a late definition whose `done` was cut by time spent
  outside the parse (T4's first try fetches the whole 12,000-row range inside its deadline) leaves
  the pace small. No later success is under B/3, so the pace never rises again. T4 failed on
  server 2 at load 17-18 with 3,900 records acknowledged in 60 s (65 a second, under production's
  150).
- Change: a success under B/2 raises the pace to `floor(pace x (B/2) / took)`, one more at least;
  under B/3 it still doubles. With cost `F + c n`, `n' / n x took` bounds the cost of `n' >= n`
  records, so the first rise costs at most B/2 and the second at most `2 took < B`: no late under a
  steady cost. Growth stops at B/2, the size a late definition halves to.
- Test: `a_pace_cut_to_one_record_grows_again_while_each_definition_takes_over_a_third_of_the_bound`
  (fbx-io): a late rebuild at one record, then a fixed B/3 + `TICK` per rebuild. Before: 20
  records, 20 definitions. After: fewer than 10.
- Not claimed: a host whose fixed cost per definition is B/2 or more still keeps a small pace.

## 11. Open questions

- Q1: Is about 1000 records per attempt (likely missed seals of the fixture's old launch time)
  expected? Recommended default: out of scope; T4 builds its own tail.
