# Plan 1zzb: a slow segment definition never stalls the writer or loses its lease

Status: plan, draft 1, 2026-12-20. Class A (journal, archive, lease). Issue 458. Read at
fbx-exchange `8816fda0` (main) and `e3663935` (`origin/q/04`, PR #414, which merges first). No
product code changes before this plan is approved.

## 1. Problem, with evidence

`a_restored_mainnet_journal_requires_fresh_operator_pauses` (fbx-api `tests/binary.rs`) failed in
CI on 2026-12-19 (runs 50504167710 and 50527852454, server 2, load 28-36) with "the markets route
never answered (200, "")". The CI log holds no stderr. On server 2, the test looped beside the
whole binary suite (load 10-25) failed 3 times in about 30 runs, always at the last wait (line 7802: the
restart after `x.killed()`, marker already gone). A diagnostic build (local branch `probe/458`,
never pushed) printed every unanswered `bounded()` call with its call chain and every archive
result. In the third failure, after the restart:

| time from first failure | what the restarted exchange did |
|---|---|
| 0 s | `define_segment` unanswered after 2.98 s; acked 35, head 2037, inherited tail to 1036 |
| +6 s to +78 s | 12 more attempts, every one `define_segment` from record 36, unanswered after 3.5-7.6 s each; head grows by about 1000 records per attempt (2037 to 14038) |
| +85 s | one attempt took 15.37 s; the next `keep_lease` found the 15 s lease expired; the writer stopped; markets answered 503 `stopped`; exit 1 |

Markets answered 503 `records_unavailable` the whole time, because the inherited tail was never
archived (`service.rs` `outage_at`). Call chain of every unanswered call:
`bounded < JournalDb::define_segment < Archiver::step_until < Writer::archive_noting <
Service::archive < Service::step_with_recovery_gate < http::run`.

## 2. Mechanism

Two faults, both in the archive step on the service loop's task:

1. **The same oversized range is retried for ever.** `step_until` (`archive.rs`) always defines
   `last_defined + 1 ..= generation_end(first)`, a range up to `SEGMENT_BODY_MAX` (4 MiB). When its
   definition outlasts `STATEMENT_BOUND` (2.5 s) the next step chooses the same first record and a
   range at least as large, so on a loaded host it never commits. This is #390, which PR #414
   fixes (retry once, then halve, the attempt kept durable in `definition_attempt`).
2. **The definition's rebuild is CPU work inside the bound, on the loop's task.** `define_segment`
   (`db.rs`) runs `build` (parse every line, `Segment::cut`) inside `bounded()`. `tokio::time::timeout`
   is only checked when the future yields, so a rebuild that takes 15 s holds the task for 15 s:
   the bound is overrun by up to 6x (measured 2.98-15.37 s against 2.5 s), and no `keep_lease`
   runs meanwhile, so the 15 s lease expires (measured). #414 moves the read-back's rebuild
   (`segment`) to `spawn_blocking`; the definition's rebuild stays inline in #414.

**Refuted: a wedged session.** The first hypothesis was that a timed-out statement stays queued on
the PostgreSQL connection and every later call times out. Two probes on `probe/458` refute it:

- fbx-io, `stalling_proxy` (`tests/db.rs`) held for 3 s: `tail` unanswered at 2.501 s, `renew`
  unanswered at 5.002 s (each fails at its own bound while held); after release, `tail` and
  `renew` each answered in 42-56 ms, four times in a row. The dropped request's reply is
  discarded by tokio-postgres and the session is usable.
- fbx-io, a row lock (`LOCK TABLE journal IN ACCESS EXCLUSIVE MODE` from a second session): the
  server ends the session at 2.001 s with `25P04` ("transaction outlasted its
  transaction_timeout"); every later call fails at once with "connection closed". The writer
  already stops on `is_transaction_timeout` (`writer.rs` `archive_noting`).
- fbx-server, a format-1 `Writer` through the same proxy: `archive` unanswered twice while held,
  writer not stopped; after release `archive` acknowledged the head in 130-170 ms. An append held
  past its bound stops the writer (unchanged, correct: its commit is uncertain).

So no session-level option (server `statement_timeout`, `cancel_token`, reconnect) would have
changed this failure: the session was healthy; the client spent the bound on its own CPU.

## 3. Build or buy (search recorded 2026-12-20)

Searched: "tokio-postgres dropping query future cancel_token statement_timeout pipelining" and
"PostgreSQL 17 transaction_timeout implicit transaction single statement terminate session".
Found: tokio-postgres `CancelToken` is racy by its own documentation (a cancel may land after the
query ended, or on a later statement); PostgreSQL 17 `transaction_timeout` covers a single-statement
implicit transaction and ends the session (FATAL), as probe 2 measured. Standard mechanism for
CPU work in async Rust: `tokio::task::spawn_blocking` (already the repo's pattern: fbx-api
`auth.rs`, #414's read-back). Nothing to buy for the archive protocol; it is this repo's own.

## 4. Options

| option | fixes fault 1 | fixes fault 2 | cost |
|---|---|---|---|
| A. session `statement_timeout` just under the client bound | no | no (the time is client CPU) | none, useless here |
| B. per-statement in-band `statement_timeout`, as #414's read-back | no | no | as A |
| C. `cancel_token` on client timeout | no | no | racy: a late cancel can hit a renewal or an append (#414 Codex round 2) |
| D. drop and reconnect on timeout | no | no | needs a new lease take per timeout |
| E. #414's range halving + the definition's rebuild on `spawn_blocking`, awaited only to its deadline | yes (#414) | yes | small; same pattern as #414's read-back |

Chosen: **E**. Fault 1 is closed by #414 as merged; this plan adds only fault 2 on top of it.

## 5. The change (after #414 merges)

1. `define_segment` takes one deadline at entry, `STATEMENT_BOUND` from the call. It fetches the
   rows (one `query_typed`, as #414's read-back) under that deadline, then rebuilds the segment
   with #414's `spawn_rebuild` on the blocking pool and waits for it only until the deadline. A
   rebuild not done by the deadline is kept as the session's abandoned rebuild (#414's
   `abandoned`), the call fails `unanswered`, and nothing has been sent that writes: no
   `fbx_define_segment` call was made, so the outcome is certain (no row).
2. Only after the rebuild returns inside the deadline is `fbx_define_segment` sent, under the
   remaining deadline. Its reply can still be lost after a commit: #414's read-before-retry
   (`segment` at the range's first record) already makes that safe.
3. No bound changes. No new constant unless the deadline split needs one; any new one lives in
   fbx-budget with its reason, and `check/timing_literals.py` passes.

Call sites of `bounded()` and what each does after a timeout (unchanged except row 1):

| call | after a timeout |
|---|---|
| `define_segment` (archive) | certain no-row failure if the rebuild missed the deadline (new); uncertain if the define call was sent, read back before retry (#414) |
| `segment` read-back | #414: typed `unanswered`, session kept, retried next step |
| `check` / `renew` (lease) | error; the writer's next check retries; the server lease decides; a fenced renewal stops the writer (unchanged) |
| `append`, `append_by` | writer stops: the commit is uncertain (unchanged, probe 3) |
| `tail`, `segments_from`, `last_defined`, `generation_end`, walk reads | read only; retried on the next step (unchanged) |
| `release` | connection dropped either way (unchanged) |

The writer never seals or confirms on an uncertain session: an uncertain append already stops it;
a definition failure is an archive error, which never seals.

## 6. Failure cases

- **Rebuild late, define never sent:** certain, no row; the archiver halves next step (#414).
- **Define sent, reply lost after commit:** #414 reads the durable definition first and puts it.
- **Timeout during lease renewal:** the loop is no longer blocked by a rebuild, so the next step
  renews again within the lease; the measured 15.37 s stall cannot recur from this path.
- **Connection lost / `25P04`:** the writer stops (unchanged); the next start reconnects.
- **Abandoned rebuild still running at the next call:** #414's `abandoned_done_by` waits for it
  up to the new deadline, so at most one rebuild per session runs at a time.

## 7. Tests (each red on the wrong build named)

| # | test (fbx-io unless named) | wrong build that turns it red |
|---|---|---|
| T1 | `a_definition_whose_rebuild_outlasts_the_bound_returns_within_it_and_writes_no_row`: a planted thread-blocking rebuild delay of 2 x `STATEMENT_BOUND`; the call returns `unanswered` within `STATEMENT_BOUND` + one `TICK`, and `segment(first)` reads none | rebuild inline in the bounded future (main and #414): returns after the full delay |
| T2 | `a_definition_whose_rebuild_outlasts_the_bound_keeps_the_writer_renewing` (fbx-server): a frozen lease clock moved on by two thirds of the lease while the planted rebuild runs; `archive` then the next `check` keep the lease | the loop task held by the rebuild: the check comes after the lease moved past its end, fenced |
| T3 | `a_late_rebuild_is_finished_before_the_next_definition_starts`: two calls in a row with the plant; the second waits for the first's abandoned rebuild and no two rebuilds overlap (trace) | a second `spawn_rebuild` without `abandoned_done_by` |
| T4 | `a_restart_over_a_large_inherited_tail_archives_it_under_load` (fbx-api `binary.rs`): an inherited tail of 2000 records with a planted per-rebuild delay above the bound for ranges over 500 records; markets answers 200 within `START_BOUND` | #414 without this plan: the first full-range attempt stalls the loop past the lease (exit 1); main: never archives |
| T5 | the probes of section 2 become two fbx-io regression tests: a session held past the bound answers within one `TICK` after release; a server `25P04` leaves the session closed | neither has a code change in this plan: they are kept only if the overseer accepts them as pins of current behaviour (see Q2) |

`a_restored_mainnet_journal_requires_fresh_operator_pauses` is unchanged; it passes 20 runs in a
row under the section 1 load reproduction on the merged tree (the acceptance check).

## 8. Rollout

Merges after #414 on a tree that has it. No migration, no setting, no record kind. Pilot: a
routine deploy; the pilot's journal is small, so nothing visible changes there; the change shows
in CI (the binary suite on server 2) and in the load reproduction. Rehearsal: the slice 15
rehearsal journals (part 2b-ii) replay and archive as before.

## 9. Open questions

- Q1: Is the 1000-record growth per archive attempt (missed seals of the fixture's old launch
  time journaled in batches) expected for a mainnet fixture restarted days after its last seal?
  It makes every range full-size. Recommended default: yes, out of scope here; T4 builds its own
  tail.
- Q2: Keep T5 as pins although they pass without code? Recommended default: no; they stay in this
  plan as evidence only.
