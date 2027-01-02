# Plan 1j: a start that serves within a bound, whatever the journal's age

Status: draft plan 6, 2026-11-28, for issue #69, after one review round (section 12). It supersedes draft 5 (PR #76, branch
`spec/69-bounded-start`), which predates record format 2, retention per phase (#226), the
recover-at fixture and custody. Risk tier A (records) for slices 1, 4 and 6; tier B for slices 2,
3 and 5. It changes no market rule. Measured on fbx-exchange `main` 63852798. Codex is out until
2026-11-29; this draft had one fresh read-only review agent instead (section 12).

## 1. The problem, measured

The evidence is `~/claude/fbx-next/design-review-2026-11-18/startup-hang-diagnosis.txt` (the
diagnosis), read-only on the live pilot host on 2026-11-28.

| # | Fact | Proof |
|---|---|---|
| P1 | A restart after 5 h of running was silent for 29 min 35 s. The kernel took connections; nothing answered them | diagnosis evidence 1 and 4: `StartedAt` 02:33:53Z, first `/v1/markets` 200 at 03:03:28Z, `RestartCount` 0 |
| P2 | The start walks every segment, one at a time: a lease check, two statements, one S3 `GetObject` with a retention check | `crates/fbx-io/src/archive.rs:36-45`, `:157-175`; `crates/fbx-io/src/db.rs:618-641`; `crates/fbx-io/src/store.rs` `get_checked` |
| P3 | About 48 ms a segment live; 6.9 ms locally on loopback MinIO, flat from 1,000 to 20,000 segments | diagnosis evidence 4 (36,782 segments in about 1,770 s) and 5 (`DIAG segments=20000 ... per_segment_ms=6.919`) |
| P4 | About 7,250 segments an hour at a 0.5 s seal, traded or not: 5.8 min of start for each hour run, 2.3 h a day, 16 h a week | diagnosis "Growth"; `segment` rows by hour 22h..01h: 7252, 7252, 7253, 7254 |
| P5 | The binary binds and announces its listeners, then leases, starts the writer and the app, and only then calls `serve()` | `crates/fbx-api/src/main.rs:1362` (bind), `:1377` (lease), `:1388` (writer), `:1397` (`App::start`), `:1411` (`serve`) |
| P6 | The rollout's W8 gate waits 300 s; it passes only while the journal is under about 50 min old | `deploy/aws/pilot-rollout.sh:207` (`FBX_PILOT_READY_WAIT:-300`); 300 s / 5.8 min an hour |

Two more facts this plan found, not in the diagnosis:

| # | Fact | Proof |
|---|---|---|
| P7 | **The certification bucket expires objects.** Current versions get a delete marker 2 days after creation, noncurrent versions go 1 day later; segments are locked for 1 day (`FBX_RETENTION_DAYS=1`) | `aws --profile fbx-pilot s3api get-bucket-lifecycle-configuration --bucket fbx-pilot-test-records-688090942172-us-east-1-an` (run 2026-11-28 03:14Z: `Expiration Days 2`, `NoncurrentDays 1`); `deploy/aws/terraform/pilot/stack.tf:172-196`; `deploy/aws/ansible/pilot-phase.yml:164` |
| P8 | **So a restart of today's journal after about 2026-11-30 00:00Z is predicted to stall for hours.** Segment 1 was put 2026-11-27 21:27:59Z. Once its delete marker lands, `get_checked` answers `None`, `Walk::check` marks a gap at segment 1, the start acknowledges nothing, and `step_until` puts every segment again from 1 (a create-only put over a delete marker succeeds). One archive call holds the writer for the whole re-put. Even without P8, by 11-30 the journal is about 2 days old (about 350,000 segments), so a restart then is silent for about 4.7 h | `aws ... list-object-versions --prefix 24d0375de3eca01e2b43da60504c0e9a/0000000000000000000 --max-items 3` (segment 1 `LastModified 2026-11-27T21:27:59Z`); `archive.rs:166-172`, `:102-114`; `store.rs:301` (404 is `None`); AWS quotes D2, D3, D5 below; 48 x 7,250 x 48 ms = 16,704 s. **Predicted, not run** |

## 2. What a start must prove before it serves

Read from today's code. "Safety" is what a start must prove before any reply. "Audit" is what may
run after serving, as long as a failure stops trading.

**Safety (before serving):**

1. **One writer.** It holds the lease and checks it before every statement and bucket call
   (`leased()`, `unit()`, `fbx_budget::Threshold::Unit`). Kept as it is.
2. **A trusted clock.** `wait_for_trusted_clock`, `check_trust`. Kept.
3. **The state it serves is on the active chain.** The snapshot's object digest equals the one
   its record names, its head hash equals the journal's record at `covers`, and replay checks
   every record after it against the chain (`crates/fbx-server/src/snapshot.rs:42-140`). Kept.
4. **The writer extends exactly the chain the bucket holds, and knows what is acknowledged.**
   Replies and public data go out only for records in the bucket (spec 1 Records 3). Today this is
   the whole walk. This plan proves it with the last defined segment (section 4).
5. **No other bytes at the tail.** A key with other bytes is an integrity breach and stops
   trading (spec 1 Records 3, "Two different objects under one key"). Checked at the tail.
6. **Record format 2.** Every `segment_confirmed` the start relies on matches its segment row,
   unconfirmed archived outcomes are confirmed, and a restored sealed batch gets its outcome
   (`writer.rs:648-720`). Bounded in slice 4.

**Audit (may run after serving):**

1. Every older segment's object equals the bytes its rows give (the part of today's walk this
   plan moves).
2. Every older object is locked in compliance mode to its deadline.
3. The rows before the snapshot still give each segment's defined end hash (`db.rs:631-637`).
4. No delete marker and no second version under any key (spec 1 Records 3's hourly integrity
   check; in production the verifier's `Verifier::audit`, `crates/fbx-verifier/src/audit.rs:61`).

Why the old segments are audit, not safety: the served state comes from the snapshot and the
replay (safety 3), and records are hash-chained. If the last defined segment's object equals the
bytes its rows give, its last record's hash is in the bucket. Replay has checked every link from
the snapshot's `covers` to the tail. So the journal rows from `covers` to the tail are the ones
the bucket's chain ends with, short of a SHA-256 collision. Older objects cannot change: they are
compliance-locked and the writer role has no delete (`deploy/aws/terraform/pilot/main.tf:85-130`).
A delete marker or a second version there is what the audit is for.

**The limit of that argument: record format 2.** A format 2 restore also reads journal rows at or
before `covers`. `restore4::restore` scans every custody record from launch through `covers` into
the ledgers, and reads balance and confirmation rows there (`crates/fbx-server/src/restore4.rs:134-157`).
`placed()` hashes only the covers record's own line (`snapshot.rs:118-122`), and `Segment::cut`
checks `prev` only inside one segment (`crates/fbx-journal/src/segment.rs:121`). So under format 2
the probe does not catch an altered older row; today's full walk refuses it before serving. The
API also serves older rows (`published_page`, `writer.rs:895`). Under this plan those rows are
trusted on the database's access control (the journal role inserts only, spec 1 Records 3) until
the background walk reaches them, which after the first walk is at most a day. A row altered after
the walk passed it is found only by a full `check-archive` run (slice 5, weekly by default). That
is owner decision 8. The pilot moves to format 2 at the W10 relaunch. The custody scan is also linear in
custody history (not in seals); slice 4 measures it.

## 3. Options compared

Numbers use P3 and P4: 48 ms a segment, 7,250 segments an hour, 174,000 a day, 1.22 million a
week. Start time here is the archive check only.

| Option | 1 h | 1 day | 1 week | Grows? | Cost |
|---|---|---|---|---|---|
| Today: full walk before serving | 5.8 min | 2.3 h | 16 h | linear | none |
| (a) Archive mark (draft 5) | about 0.2 s | about 0.2 s | about 0.2 s | no, after one full walk | migration, DB function, `bucket-id` object, `adopt-bucket`, MinIO policy grant; the first start after the migration walks everything (30+ min on today's journal) |
| (b) Tail since the last snapshot, full walk in the background | up to 5.8 min | up to 5.8 min | up to 5.8 min | no, bounded by the snapshot interval | background walk; still too slow for a 60 s target |
| (c) 16-way concurrent gets | 22 s | 8.7 min | 61 min | linear | concurrency in the walk; S3 latency under load unmeasured |
| (c) 32-way | 11 s | 4.4 min | 30 min | linear | same |
| (d) Fewer segments when idle (2 s cut) | 1.4 min | 35 min | 4 h | linear; none while trading | a records-rule change |
| **(e) Probe the last defined segment, full walk in the background** | **about 0.1 s** | **about 0.1 s** | **about 0.1 s** | **no** | **one new statement for the probe; one small table for the walk; no IAM change** |

How each row is derived:

- Today: `n x 48 ms`. 7,250 x 0.048 = 348 s; 174,000 x 0.048 = 8,352 s; 1,218,000 x 0.048 =
  58,464 s.
- (a): draft 5 section 2 step 4: 3 bucket calls and 3 statements, 3 x 48 ms plus statements.
- (b): the hourly snapshot (`fbx_budget::SNAPSHOT_EVERY`) bounds the tail to one hour of
  segments, 348 s just before a snapshot, 174 s on average.
- (c): `48 ms / k` a segment if S3's latency stays flat under k requests at once. That is
  **unverified**. The ceiling is S3's rate per prefix, and every segment of a generation shares
  one prefix. AWS (D1): "Amazon S3 supports at least 3,500 PUT/COPY/POST/DELETE or 11,000
  GET/HEAD requests per second per partitioned prefix". So a day of segments cannot be read in
  under 174,000 / 11,000 = 16 s, and two statements a segment still go to the host's Postgres.
  It stays linear.
- (d): is "one segment per seal" a records rule? Not by name. Spec 1 Records 3 says the writer
  puts "every 250 ms, and right after every outcome record" (`specs/001-crypto-batch-demo.md:523`,
  `fbx_budget::ARCHIVE_EVERY` = 250 ms). Every scheduled time must be journaled: an empty batch
  seals and its outcome is `no_trade` with `curves: []` (`specs/001a-record-format-1.md:318`).
  So empty seals must be recorded, and today each one's outcome cuts a segment. Batching them
  needs a rule change: cut only when a reply or public data waits, else every few seconds. The
  cut must stay well under the 5 s records-outage bound (`fbx_budget::RECORDS_OUTAGE`), so 2 s
  gives 1,800 an hour (4 times fewer), and none fewer while trading. Under record format 2 a
  later cut also delays the publication time of every `no_trade` outcome
  (`specs/001c-record-format-2.md:39`). A constant factor for a rule change: not recommended.
- (e): one statement for the walk's mark (4.2), one for the last two segment keys, a rebuild of
  each (`db.segment`) and one `get_checked` each. About 2 x 48 ms plus four traced statements
  (slice 1 measured `bucket_gets=2 statements=4` at 1,000 to 20,000 segments).

**Recommended: (e), in stages.** It is the smallest change that makes the start constant. It uses
what the code already has: `db.segment` rebuilds and checks the end hash, `get_checked` compares
bytes and retention, the snapshot and replay prove the state, and the walk logic of today's
`Walk::check` becomes the background audit. The probe needs no migration, no new object, no IAM change and no adoption step, so today's
journal and bucket are adopted as they are. (The background walk adds one small table so its
progress and any breach outlive a restart, 4.2.) It also fixes P8:
the start no longer reads expired objects, and the archiver never re-puts them. The archive mark
of option (a) adds one thing (e) lacks: the start reads each segment by the exact version it put.
The hourly version audit (Audit 4) covers that in production. So (a) is deferred (slice 6, an
owner decision), not dropped. Concurrency (c) is used where linear work remains: the background
and daily audit (slice 5).

## 4. The design

### 4.1 The probe (slice 1)

The archiver keeps one segment in flight at a time. `step_until` puts every defined segment after
the acknowledged point before it defines a new one, and returns on the first failed put
(`archive.rs:102-133`). So at most one defined segment is ever missing from the bucket, and it is
the last one. Spec 1 Records 3 says the same: "It never starts the next segment before then."

`Archiver::reconcile` becomes:

1. Read the last two defined segment keys, newest first (one new statement: `SELECT generation,
   first FROM segment ORDER BY first DESC LIMIT 2`, on the primary key).
2. No segments: acknowledged is none, as today.
3. Rebuild the last one and the one before it (`db.segment`, which already refuses rows that no
   longer give its end hash) and `get_checked` each, so a start makes two gets. Both present with
   equal bytes and adequate retention: the last is the acknowledged point. The last present and
   the one before missing (and not expired by the rule in 4.2) is an integrity breach: by the
   define-after-put order that state cannot arise in normal running.
4. The last absent: it is in flight. The one before present: that is the acknowledged point, and
   the next archive step puts the last one. Absent too: refuse the start as a chain break, naming both
   keys and `check-archive` (slice 5). Two missing segments mean a wrong bucket, a lost bucket, a
   deletion, or (certification only) a journal down past the bucket's expiry. When both are past
   `FBX_ARCHIVE_EXPIRY_DAYS` (4.2) the message says so, and the certification answer is plan 1x's
   wipe. A start must not guess.
6. A row in `archive_walk` (4.2) that names a breach refuses the start.
5. Other bytes or inadequate retention at either key: an integrity breach, as today.

A lease check comes before each statement and get, as today, so the trace still shows a check
before each. `fbx_budget::PATHS` "reconcile" (`UNIT, GET`) is unchanged.

### 4.2 The background walk (slice 1)

Today's walk moves after `serve()`. The same comparison runs in a task on its own read-only
journal connection, with no lease. `JournalDb` can be built only by taking the lease
(`db.rs:191-260`), and the API journal client is a raw client moved into `App`
(`main.rs:1061-1065`), so slice 1 adds a small read-only reader type in fbx-io with `segment` and
`segments_page` on its own connection. It walks the defined segments of the active chain in key
order, a page of keys a statement (`db.segments_page`, `db.rs:915`), **from the last walked point
to the writer's acknowledged point captured when the walk starts**. It never walks the segment in
flight, which during a put or a bucket outage is defined but not yet put (`archive.rs:124-126`).

**The walked point and any breach persist.** A one-row table `archive_walk` (walked-through key
and end hash; breached key or null), written only through a lease-checked function
`fbx_note_walk(epoch, through, hash, breach)` that only moves forward. The writer writes it: the
walk task sends its verdict to the service loop as a command, and the loop calls the writer. So
each walk is incremental: after the first full walk, a daily walk reads one day of segments, not
the whole journal (with production's 2,557-day retention, a whole walk would outlast a day). A
start whose row names a breach refuses to start, naming the key, as a start that found it would
today.

**A recovery cut moves the mark back (review round 1, finding A).** `fbx-recover-at` deletes the
segment rows past its cut, so a mark past the cut names segments that no longer exist, and the
walk would skip the new generation's segments up to the old mark. In the same transaction as
its deletes, recover-at sets a mark past the cut to the segment ending at the cut (the walk had
checked it, as it lies before the old mark), or to the start when no row ends there. It keeps a
recorded breach. Chosen over "a mark of another generation means walk from the start": a mark
of the old generation at or below the cut is still right, and recover-at is the one place that
deletes rows, so it keeps the row that depends on them in the same transaction.
`a_recovery_below_the_walk_mark_walks_every_segment_of_the_new_generation` (fbx-api
`recover_at`) goes red without it.

- Equal bytes and adequate retention: fine.
- **Missing, past the bucket's expiry**: expired, counted, not a breach. Expiry is the
  lifecycle's, not the lock's: `FBX_ARCHIVE_EXPIRY_DAYS` (certification: 2, as `stack.tf`; unset in
  production, where nothing expires). S3 reports creation at whole seconds and expires an object
  at the first 00:00 UTC at or after its creation second plus the expiry days (D5), so a removal
  is lawful from the earliest instant it could have passed, not the latest. The lifecycle counts
  from the put, and no put time is stored, so the walk bounds the put from what it knows: no
  earlier than the segment's last record, no later than the next segment's `defined_at` (the
  archiver defines it only after this one's put, `archive.rs` `step_until`; spec 1 Records 3, "It
  never starts the next segment before then"). The count uses the earliest bound: the last
  record's time, which soundly precedes any put of it, truncated to the second is the earliest
  creation S3 can have seen. That bound is read on the exchange's clock while S3 stamps creation
  on its own: it is sound only while the host clock is not behind S3's, which the certification
  proof measures with `chronyc tracking` beside the object's `LastModified`
  (`docs/pilot-runbook.md`, "A recorded archive breach"); a host clock behind S3's would count a
  removal lawful before S3 could write it. The next definition is only what tells the walk a
  segment follows, and a segment with no next segment is never expired. A missing segment is expired once that
  earliest creation second plus the expiry, rounded up to 00:00 UTC only when it is not already
  one (D5), has passed on the trusted clock (the walk: the service clock, and a walk on an
  untrusted reading fails and is tried again; the start: the trusted time the writer starts at).
  Counting from the earliest bound is what keeps a lawful expiry from reading as a breach: the
  incident of 2026-12-13 was an object S3 created at 2026-12-11T00:00:00Z and deleted at the
  2026-12-13 midnight, which the latest bound (the next definition, a microsecond past midnight)
  pushed a day later. A missing segment younger than its earliest expiry is a breach, so a
  deletion before that earliest expiry is still caught. A late put is the gap: a bucket outage
  can delay a segment's put past its last record, so S3 creates the object later than the
  earliest bound, and a hand deletion between that bound's expiry and the delayed creation plus
  the expiry reads as expired. Nothing stored bounds the put closer (the `segment` row has no put
  time; slice 6's `version_id` is deferred), so certification accepts that gap, its bucket
  holding no real records; once a journal is down past the expiry, a deletion and the expiry are
  not distinguishable, and certification's answer is the wipe (plan 1x).
  `an_expiry_counts_from_the_earliest_second_the_object_can_have_been_created`,
  `a_missing_segment_expires_from_its_last_record_not_the_next_definition`,
  `a_segment_whose_last_record_is_past_the_expiry_missing_now_is_expired` and
  `a_start_missing_a_segment_whose_last_record_is_past_the_expiry_starts` (fbx-io
  `bounded_start`) go red without it, each on a time the latest bound and its strict-midnight
  round-up put past `now`; `the_archive_walk_judges_expiry_by_the_service_clock` (fbx-api `http`)
  passes under both rules, its service clock three days ahead of the record. Spec 1 Records 3
  calls any delete marker a breach (`specs/001-crypto-batch-demo.md:571-577`);
  this exception for certification needs a recorded spec amendment, owner decision 9.
- Missing before its deadline, other bytes, or a version not locked to its deadline: an
  integrity breach. The task stops the writer through the stop latch it already has for a
  breach found while archiving (`writer.rs:621-626`), logs the key, and pages through the existing
  log line.
- It runs after every start and once a day at 00:00 UTC, with the midnight snapshot (spec 1
  Records 6). It logs `archive walk: <n> checked, <e> expired, done in <ms>`.

**Where the expiry comes from (slice 1, added 2026-11-28).** This plan names only certification
(2) and production (unset). Local stacks, the try host, CI and the recover-at fixture are not
named, so the rule is the stricter one: the server and `fbx-recover-at` refuse any phase but
production without `FBX_ARCHIVE_EXPIRY_DAYS`, before they connect, as they refuse a missing
`FBX_RETENTION_DAYS`. Production refuses it set, empty included.

- Certification's value is the test bucket's lifecycle expiry, one number in one place:
  `test_expiry_days` in `deploy/aws/terraform/pilot/stack.tf`, which the lifecycle rule uses.
  The play reads it from that file, as `pilot-iam-check.sh` reads `test_retention_days`
  (a Terraform output would need an apply first, an AWS write). The play writes it to a
  per-phase exchange settings file (`FBX_PHASE_ENV`, `/opt/fbx/phase-exchange.env`): one line in
  certification, empty in production. The pilot Compose file adds that file to the exchange's
  `env_file`, so production's exchange has no such variable at all.
- Local stacks, the try host and CI run MinIO buckets that expire nothing. They pass 2, as
  certification does, so every phase but production runs certification's rule. On them a
  segment deleted more than 2 days (rounded to midnight) after its last record counts as
  expired, not a breach: accepted for buckets that hold no real records.
- `check/pilot_compose.py` fails when the certification exchange lacks the value from
  `stack.tf` or production's exchange has the variable; `check/pilot_play.py` fails when the
  play writes another file.

**After a breach.** The breach row is written first. Then the writer stops through its stop
latch, and the process exits as it does today for any writer stop (`main.rs:1473`,
`app.stopped()`). The next start reads the row and refuses, so restarts never serve again on a
known breach. `serve()` does not change. A breach found while archiving (`writer.rs:625`) is
written to the row the same way. This replaces this draft's first idea (stay up with 503
`integrity_breach`), which any restart would have undone. Owner decision 3.

A breach the on-call proves was the bucket's lifecycle expiry may be cleared on certification
only, with the recorded SQL in `docs/pilot-runbook.md`, "A recorded archive breach"; any other
breach goes to the owner. This slice builds no clearing command (production's, below, is a
go-live condition).

**A failure to record is not a breach (review round 1, finding C).** A database error while the
writer records a clean page does not stop trading: the writer stays up, the page's mark is not
moved, and the walk logs `archive walk: failed, tried again in <s> s: <why>` and walks again
after `ARCHIVE_WALK_RETRY`. A lost lease still stops the writer. A page with a breach stops the
writer whether or not the row is written; when it is not, the stop's cause says the breach could
not be recorded and why, and the mark has not passed it, so the next walk finds it again. A
breach found while archiving is recorded the same way, and each step that fails on the way (the
lease check, reading the segment row or the mark, writing the row) is named in the stop's cause,
which the process logs as it exits (`main.rs`, `app.stopped()`).
`a_database_error_recording_a_clean_walk_page_keeps_trading_and_the_walk_retries` and
`a_breach_the_writer_cannot_record_stops_it_saying_so` (fbx-server `writer`) go red without it.

**The walk proves the rows join, up to the acknowledged point (Codex round 1, finding 1).**
Today's start, on `main`, compared every row with its object but never checked that the rows
join: a deleted older `segment` row left the rest to pass (`archive.rs` on `main`, `Walk::check`).
The walk now checks each segment against the one before it, from the stored mark: its first
record is the last one's `last + 1`, and that record's `prev` is the last one's end hash (the
mark's hash for the first segment of a walk). A gap, a broken link, or rows that end, or skip
past, before the acknowledged point the walk began with is a breach, recorded as any other. The
walk is done only at that point. `the_background_walk_records_a_missing_segment_row`,
`the_background_walk_records_rows_that_end_before_the_acknowledged_point` and
`the_background_walk_records_a_mark_whose_hash_the_next_segment_does_not_chain_to` (fbx-io
`bounded_start`) go red without it. The probe reads only the last two rows; a gap further back is
the walk's to find.

**A row's generation is checked against its records (Codex round 1, finding 4).** A segment is
rebuilt from its journal records, and its key's generation comes from them; `main` never compared
it with the row's `generation`, so a forged row named one key while the bucket was read at
another. Rebuilding now refuses a row whose generation is not its records' as a chain break,
"no longer matches its rows": the probe refuses the start, and the walk records a breach.
`the_background_walk_records_a_row_naming_another_generation` and
`a_start_whose_last_row_names_another_generation_is_refused` (fbx-io `bounded_start`) go red
without it.

**A definition retry never grows and always makes progress (#390, queue slice 04, Codex round 4
P1).** A segment definition whose answer is uncertain (unanswered, the session's timeout, or a
lost connection) may have committed. Before any retry the archiver reads the durable definition
at the range's first record: present, it puts that one, so a committed range is never replaced
by a smaller one. Absent, it retries the same range once, then halves it, down to one record.
The retry range is kept by the archiver across steps, keyed by its first record, so the next
step resumes from the smaller range instead of choosing a new end from the advancing head. A
step stops retrying once `RECORDS_OUTAGE` (5 s) has passed, after it has stored the next range.
So a range whose definition always outlasts the 2.5 s statement bound cannot use up every step
on the same two attempts: each step tries a range no larger than the last, and a prefix that
fits commits. Every step first reads the last defined segment, so a range that committed while
its reply was lost moves the first record on and the stale retry is dropped.

**A session's attempt is durable, so a restart resumes from half of it (Codex round 5 P1).** The
kept range lives in the process, and a range-dependent query can outlast the writer's server
`transaction_timeout` (`WRITER_TRANSACTION_BOUND`, 2 s) before the client bound
(`STATEMENT_BOUND`, 2.5 s): the rows a definition rebuilds from (`db.rs` `build`) and
`fbx_define_segment`'s count over the range (`V1__journal.sql`) are each one implicit transaction
under the writer role's `transaction_timeout`. The server then ends the session with `25P04`
(`error.rs`, `is_transaction_timeout`), the read-back cannot run, and the writer stops
(`writer.rs` `archive_noting`). A new session would choose the same oversized range and stop
again, forever. So migration V24 adds a one-row table `definition_attempt` (first, last, epoch),
written only through the lease-checked `fbx_note_definition_attempt(epoch, first, last)`, which
keeps the smaller `last` when `first` is unchanged, so the row never grows for one first record.
Before its first definition, and before every retry, a session notes the range it is about to
try. A session's first definition reads the row: when it names the same first record, that
range was tried and left no segment (the step starts at the last defined segment's end), so the
session tries half of it, never more than the size bound allows. A restart loop therefore halves
the range once per restart and a prefix that fits commits within `log2` of its length restarts.
Ordinary sessions are unchanged: their noted range commits and moves the first record on, so the
row no longer applies, and a session that never defines writes nothing.

**What segment boundaries may depend on (Codex round 6 P2).** A note commits before its
definition is sent, and a stop after the note (a crash, a lost reply to the note, a takeover)
cannot be told apart from a definition the server ended, so the next session halves that range
too. Boundaries, and so the journal's `segment_confirmed` records, may therefore depend on
uncertain definition failures and on interruptions between a note and its definition. They never
depend on the number of clean sessions: a clean session's noted range commits, which moves the
first record past the note, and a session that defines nothing writes no note. Why that is safe:
the archive protocol accepts any contiguous cut. `fbx_define_segment` refuses only a segment
that does not start right after the last one or does not hold every record in it in one
generation (`V1__journal.sql:162-170`); the walk checks that each segment starts after the one
before and chains to its end hash, whatever its length (`archive.rs` `unjoined`, and
`fbx_journal::walk`, `walk.rs:465`); replay checks a `segment_confirmed` against the previous
confirmed segment and the oldest unconfirmed outcome, not against a length (`replay.rs`
`confirm_again`, line 632). The worst case is one-record segments while every session is
interrupted at that step; once a definition commits, `first` moves past the row's first record,
the row no longer applies, and full ranges under the size bound resume. The row is read by the writer role (SELECT, as `segment`); a recovery cut
leaves it naming a first record past the cut or, if equal, a range the next definition cuts to
its generation's end. Considered and not chosen: counting sessions from the epochs the rows keep
(no migration, but it halves after any session that ended without archiving, so segment
boundaries, and the journal, depended on session history: fbx-server's
`a_format_2_journal_of_every_kind_replays_to_one_state_from_the_launch_the_upgrades_snapshot_and_the_newest`
went red); a client bound under the server's (the statement keeps running after the client
gives up, and the server still ends the session unless a cancel lands first, which a loaded
host does not guarantee). Build or buy: PostgreSQL has no per-statement memory of a timed-out
range, and the archive protocol is this repo's own, so this is hand-rolled.
`a_range_that_always_outlasts_the_bound_shrinks_across_steps_until_a_prefix_commits` and
`a_range_the_server_always_ends_shrinks_across_restarts_until_a_prefix_commits` (fbx-io `archive`) go red without it.

**A committed segment's read-back ends within one 5 s bound, and a slow read keeps the session
(CI run 2 on q/04, owner decision 2026-12-19).** The read-back (`db.rs` `segment`) raises the
session's `transaction_timeout`, rebuilds the segment from its rows, and puts the setting back.
The whole call, restoration included, ends within `SEGMENT_READ_BOUND` (5 s), one deadline taken
at entry; the bound is not widened. The read steps may use that deadline minus
`SEGMENT_RESTORE_RESERVE` (500 ms, inside the 5 s, not added to it), and the restoration gets
whatever remains, so at least the reserve. Each of the read's two statements carries a server
`statement_timeout` of the read share remaining when it is sent, so the server itself ends a
rebuild still running at the share's end, as a statement, not left running in front of the
restoration and not ended with the session by `transaction_timeout`. Why 500 ms: a `SET` pair on a healthy session
took p50 0.055 ms, p99.9 0.133 ms and at most 0.798 ms over 8,000 tries in the test database on
the CI host (server 2, load 3), so the reserve is several hundred times the worst measured one
and leaves the read 4.5 s, still above the 2.5 s `STATEMENT_BOUND` that a committed
definition's own rebuild fitted inside. What a caller sees: a read that does not finish in its
share fails with the typed `unanswered` storage refusal ("no answer in 5000 ms"), whether the
client deadline or the server's cancel comes first; the restoration still runs and the session
stays usable; the archiver reports the failure as its archive error and retries on its next step.
Only a restoration that itself fails by the deadline marks the session unusable, so
`JournalDb::check` stops the writer and the next start reconnects, as before.

Three rules keep a raised setting from ever reaching another statement (Codex review of the
deadline change, round 1). First, the session is marked unusable before the raise is sent and
cleared only once the restoration is confirmed, so a caller that drops the read-back future
mid-read or mid-restore leaves a session that `check` and the read-back refuse, never one that
runs a statement under the raised timeouts. Second, the server bounds the read in-band, never
by an out-of-band cancel (Codex round 2: a cancel request is only sent, not acted on, so a late
one could land on the restoration or on a later lease renewal or append and stop the writer).
Before each read statement, the client sets `statement_timeout` to the read share remaining at
that moment, pipelined with the statement in one round trip, and sends the statement as one
Parse, Bind and Execute group (`query_typed`), so the server's timer covers the whole statement
from its first message: a rebuild that began late still ends by the share's end, and nothing
asynchronous can arrive after the call returns. The residual: the time between the client
sending a statement and the server starting it pushes the server's end past the share by that
transit time; the 500 ms reserve absorbs it, and if the restoration still cannot run by the
deadline, the session is marked unusable as before. A server `statement_timeout` cancel is the
same `unanswered` refusal as the client deadline. The read share only fetches the raw rows;
rebuilding and checking the segment from them is CPU work no timer can interrupt, so it runs after
the restoration, on tokio's blocking pool (`spawn_blocking`, as fbx-api's `auth.rs` reads its
invites), and the call waits for it only until the deadline, then compares the deadline once
more (Codex rounds 3 and 4). A rebuild that does not finish by the deadline is the same
`unanswered` refusal, at the deadline, on a session already restored and still usable; the
rebuild is abandoned, holds no session and no lock, finishes on its own and its result is
dropped. Until then it holds the segment's raw lines, at most `SEGMENT_BODY_MAX` bytes of line
text, and the records and bytes it cuts from them, a small multiple of one segment body. The
exclusive borrow alone would not stop a pile-up, since a call returns while its rebuild runs on,
so the session keeps the abandoned rebuild's handle and the next read-back waits for it only until
its own deadline: if it is still running, that call refuses with the same `unanswered` refusal
before sending anything. At most one abandoned rebuild is outstanding per session, and every call
still ends within the 5 s bound. Third, the read-back takes the session exclusively
(`&mut self`, as `append` and `define_segment` do), so two read-backs on one session cannot
overlap and one's restoration cannot cut short the other's rebuild; no call site overlapped
them before, but the type allowed it. Fourth, every statement the session sends passes one choke
point that refuses an unusable session before sending (`JournalDb::statement`, which every
statement method already called for its trace, and `check`'s own refusal), so after a dropped
read-back an append, a definition, a release or any read refuses rather than running under the
raised timeouts (Codex round 3). The tests are
`a_read_back_whose_read_outlasts_its_share_keeps_the_session_and_its_setting` and
`a_read_back_whose_read_and_restoration_together_outlast_the_read_bound_ends_at_it`,
`a_read_back_dropped_mid_read_leaves_the_session_unusable`,
`a_read_back_dropped_mid_restore_leaves_the_session_unusable` and
`a_read_back_whose_rebuild_starts_late_is_cancelled_at_the_share_and_keeps_the_session`,
`a_read_back_whose_rebuild_starts_late_ends_in_band_when_no_cancel_can_reach_the_server` and
`the_statements_after_any_read_back_run_uncancelled`,
`a_dropped_read_back_refuses_an_append_and_a_definition_before_sending` and
`a_rebuild_that_finishes_past_the_bound_is_refused_on_a_restored_session`,
`a_rebuild_that_outlasts_the_bound_is_abandoned_at_it_and_the_session_reused` and
`a_second_read_back_refuses_while_an_abandoned_rebuild_still_runs` (fbx-io
`db`), and the `JournalDb::segment` doc test that two overlapping read-backs do not compile.
`interrupted_notes_shrink_one_range_to_one_record_and_full_ranges_resume_after_it_commits` and
`clean_restarts_leave_the_same_segment_boundaries_as_one_session` (fbx-io `archive`) are
regressions for the contract above: no code changes with them, and they pass on the code they
follow.

### 4.3 Answering while starting (slice 2)

From bind until `App::start` returns, every listener answers every route 503 `starting`, "the
exchange is starting: checking its records", with `Retry-After: 1`. `starting` is new on purpose:
`resuming` already means "the writer is behind its schedule" (`Refusal::Opening`,
`crates/fbx-api/src/http.rs:4445-4449`; plan 1zd C1), and the page and clients treat it that way.

- `main.rs:run()` hands the bound listeners to `listeners::serve` at once with a holding router,
  and the holding router hands over to the app's routers once `App::start` returns. The custody,
  operator and verifier listeners answer `starting` too.
- The page's `UNAVAILABLE` map (`deploy/front/site/app.js:41-48`) gains `starting: "the exchange
  is starting; try again in a moment"`.
- A start that fails exits as today. The process never answers 200 before the writer is up.

It belongs in this plan, as its own slice. It shares the deploy gate change (slice 3), and it
touches no records path, so it is tier B and can land in parallel with slice 1.

## 5. Slices

Each slice: plan-only commit (this file), then failing checks only, then code. Every check below
says how it goes red without its slice's code.

### Slice 1: the probe and the background walk (tier A, up to 4 review rounds)

- **Files:** `crates/fbx-io/src/archive.rs` (probe; the walk as `Archiver::walk`), `crates/fbx-io/src/db.rs`
  (the last-two-keys statement), `crates/fbx-server/src/writer.rs` (`begin()` calls the probe; a
  `walk_archive` that returns the walk's verdict), `crates/fbx-api/src/service.rs` and `main.rs`
  (spawn the walk after `serve()` starts; the midnight run; the verdict as a service command),
  a new read-only reader in `crates/fbx-io/src/` (4.2), the journal schema migration
  (`archive_walk`, `fbx_note_walk`, grants to the writer role), `FBX_ARCHIVE_EXPIRY_DAYS` in
  `main.rs` settings and `deploy/aws/ansible/pilot-phase.yml` (certification 2),
  `crates/fbx-budget/src/lib.rs` (the walk pages by the existing `REPLAY_CHUNK`),
  `crates/fbx-io/tests/`, `crates/fbx-server/tests/`, README Verify rows.
- **Checks (each fails today or without the slice):**

| Check | Red how |
|---|---|
| `a_start_over_many_segments_reads_at_most_two` (fbx-io: 2,000 segments put by `Archiver::step`; the trace of `reconcile` has at most 2 `BucketGet`, and its statement count is the same at 20 and at 2,000 segments) | today's `reconcile` makes 2,000 gets |
| `a_start_with_the_last_segment_in_flight_acknowledges_the_one_before` (define, do not put; next start acknowledges `last - 1`, the first step puts it) | the probe that reads only the last key acknowledges nothing |
| `a_start_missing_its_last_two_segments_is_refused_as_a_chain_break` | a probe that falls back to "acknowledge nothing" starts and re-puts |
| `a_start_whose_oldest_segments_expired_serves_and_puts_nothing_old` (the locked test bucket: a delete marker on segment 1, which a lock allows (draft 5 pinned fact 5); the start acknowledges the last segment; the next step makes no put) | today: a gap at 1, every segment put again (P8) |
| `a_start_down_past_the_expiry_names_the_expiry` (both last segments carry delete markers and are older than `FBX_ARCHIVE_EXPIRY_DAYS`; refused, the message names expiry and the wipe) | a probe without the expiry rule names only a chain break |
| `a_start_after_a_recorded_breach_is_refused` (row names a breach) | a start that ignores `archive_walk` |
| `other_bytes_at_the_last_segment_is_an_integrity_breach` and `... at_the_one_before ...` | a probe that skips `get_checked`'s compare |
| `the_background_walk_records_a_breach_and_stops_the_writer` (locked bucket; segment 3 of 500 gets a delete marker and a new version with other bytes; the start serves; the walk writes the breach row and the writer stops; the next start is refused) | without the walk nothing finds it |
| `the_background_walk_counts_expired_segments_and_breaks_on_early_missing` (two delete markers, one older than the expiry, one younger) | a walk without the expiry rule, or with the 1-day lock as the deadline |
| `the_walk_stops_at_the_acknowledged_point` (the last segment defined, its put held off by a stopped MinIO; the walk ends clean before it) | a walk to the last defined row reports a breach |
| `the_walk_is_incremental` (second walk after 100 more segments reads 100, from the row) | a walk from segment 1 each time |
| `the_walk_takes_no_lease_and_writes_nothing` (trace: no `fbx_renew`, journal `n_tup_ins` unchanged) | a walk on the writer's connection |
| `the_background_walk_records_a_missing_segment_row` (an older row deleted, the tail kept) | a walk that pages rows without checking they join |
| `the_background_walk_records_rows_that_end_before_the_acknowledged_point` (the last row deleted after the walk's acknowledged point is taken) | a walk done when the rows run out |
| `the_background_walk_records_a_mark_whose_hash_the_next_segment_does_not_chain_to` | a walk that checks numbers but not hashes |
| `the_background_walk_records_a_row_naming_another_generation` and `a_start_whose_last_row_names_another_generation_is_refused` | a rebuild that takes the generation from the records only |

- **Wrong builds this must refuse:** a probe that trusts the last row without a get; a walk that
  pauses nothing on a breach; a walk on the writer's connection, which would hold up seals; a probe
  that handles "both missing" by walking everything (the hang comes back on a wrong bucket); a walk
  past the acknowledged point; a breach kept only in memory.
- **Migrations:** one: `archive_walk` and `fbx_note_walk`, applied by `install` as the other
  journal functions are. **IAM:** none (gets already allowed: `main.tf:107-110`;
  `deploy/minio/journal-policy.json`).
- **Rollout on the live pilot:** an image deploy and the migration. Today's journal and bucket
  are adopted as they are: the probe reads only the last two keys; `archive_walk` starts empty. The first walk after it runs for about 30 min
  in the background on today's journal (P3), while the exchange serves. If the W10 wipe (plan
  1zb, PR #229, fact 40) comes first, it walks a new journal. Either order works. **Deploy this
  slice, or the W10 wipe, before 2026-11-30 00:00Z** (P8), and do not restart today's journal
  after that until one of them is in.
- **Owner decisions:** 1, 3, 8 and 9 (section 6).

### Slice 2: 503 `starting` from bind (tier B, 2 rounds)

- **Files:** `crates/fbx-api/src/main.rs`, `listeners.rs`, `http.rs`, `deploy/front/site/app.js`, the
  page check fixtures, README Verify rows.
- **Checks:**

| Check | Red how |
|---|---|
| `every_route_answers_starting_while_the_writer_starts` (binary under `test-util`, held at the existing `FBX_TEST_PAUSE` point `pre_lease`, which is already after bind (`main.rs:1376`); `/v1/markets`, `/v1/orders`, a custody route: each 503 `starting` with `Retry-After`) | today the connection is accepted and never answered (P5) |
| `the_page_shows_starting` (page e2e fixture answers 503 `starting`; the page shows the new text, not "not answering") | no map entry: the page shows the fallback |
| `no_200_before_the_writer_is_up` (same hold; no route answers 200) | a holding router that forwards early |

- **Migrations / IAM:** none. **Rollout:** an image deploy. **Owner decisions:** 4.

### Slice 1 also: `START_BOUND` and the end-to-end gate (added 2026-11-28)

The owner approved the 60 s target (decision 2) on 2026-11-28, so slice 1 adds
`fbx_budget::START_BOUND` (60 s) and moves the binary check of slice 3 into slice 1, as the
regression gate for the incident:

- `the_binary_serves_within_the_start_bound_over_an_old_journal` (fbx-api `binary`, the real
  binary on the test env): a journal of 5,000 segments, one seal and its outcome each, put by
  the writer as the server does, with a snapshot an hour of seals before the end. The binary
  starts on it through a counting proxy in front of the test MinIO. Checks: the first
  `/v1/markets` 200 within `START_BOUND` of the spawn; at most 2 segment `GET`s at the bucket
  before the walk starts; 200 again while the walk runs.
- The walk is held at a test seam (`FBX_TEST_PAUSE=archive_walk:<fifo>`, `test-util` builds
  only) so the count is the start's alone.
- The seeding time and the start time at 1,000, 5,000 and 20,000 segments are measured and
  recorded in the slice's review folder; CI runs 5,000.
- Red: a build with `main`'s `reconcile` (the full walk at start) makes 5,001 segment gets at
  the bucket and fails the read count. Its start took 43.3 s locally, under `START_BOUND`, so on
  this runner the time bound alone would not turn it red; the read count does
  (`plan1j-slice1-wrong-builds.txt`, wrong build W-p3-0: `first_200_ms=43308
  segment_gets=5001`).

Slice 3 keeps the smoke and W8 changes.

### Production go-live conditions (review round 1, finding D)

Slice 1 may serve certification as it is. Production does not go live until both of these
exist, and they are conditions, not later items:

1. **The periodic full check is live** (slice 5, `check-archive`, weekly by default). A start no
   longer proves the segments behind the walk's mark again, so after a walk has passed a segment
   only the full check finds a row or an object changed later (section 2, "The limit of that
   argument").
2. **A command clears a recorded breach**: journaled, lease-checked, with an operator record of
   who cleared it and why. In production there is no wipe, so without it a recorded breach
   refuses every start forever. In certification the exit is the plan 1x wipe, after the
   owner's go (`docs/pilot-runbook.md`, "A recorded archive breach").

**By design, during the first walk** after a start on a journal whose mark is behind (the
first start after the migration, or after a recovery), the API serves public data for older
segments (`published_page`) before the walk has compared them with the bucket. The start has
proved the tail (4.1); the older rows are trusted on the database's access control until the walk
reaches them, as section 2 says for format 2.

### Known limits carried from before this slice (Codex round 1, findings 2 and 3)

`main`'s full walk at start had both of these; this slice neither adds nor removes them. Each is
tracked as an issue. The line numbers are in
`~/claude/fbx-next/design-review-2026-11-18/plan1j-slice1-codex1-rulings.md`.

1. **A bucket ahead of Postgres.** If Postgres is restored to an older state while the bucket
   keeps later segments, the start reads only the keys Postgres names, so it passes. What finds it
   today: the first put after the start. Keys are `generation/first` and the bucket's segments are
   contiguous, so the next segment the older journal defines lands on a key that already holds
   other bytes; the create-only put refuses, which is an integrity breach that stops the writer
   (`store.rs`, `put_once`). That comes within one archive step of serving (a seal every 0.5 s is
   journaled), and no reply goes out for the older journal's new records, as replies wait for
   their put. Until then the exchange serves the older state. In production the verifier's source
   call refuses a cursor that is no longer a segment end. The lease epoch and `segment_confirmed`
   do not detect it.
2. **A lost last object looks like a put in flight.** When the last segment's object is missing
   and the one before is present, the start takes the last as not yet put and puts it again, as
   `main` did. Nothing stored says its put was acknowledged: the `segment` row has no put mark
   (slice 6's `version_id` is deferred), and the last segment has no next one. Under record
   format 2 a `segment_confirmed` naming it is such evidence for a segment that holds an outcome.
   Decided 2026-11-29: not built in this slice; refusing a start on it goes to slice 4 (format 2's
   confirmation check), tracked as an issue. Nothing finds the format 1 case.

### Slice 3: the gates (tier B, 2 rounds)

- **Files:** `check/docker_smoke.sh`, `deploy/aws/pilot-rollout.sh` (W8), `check/pilot_rollout_selftest.py`,
  README Verify rows.
- **What changes:** the smoke and W8 read `START_BOUND` from `crates/fbx-budget/src/lib.rs` with the
  same `sed` W8 already uses for `RECORDS_OUTAGE` (`pilot-rollout.sh:200-202`). They wait up to
  `START_BOUND` after the restart. Before the hand-over, only a refused connection or 503
  `starting` is "starting". After it, `/v1/markets` can still answer 503 `resuming` or
  `records_unavailable` while missed times are journaled (`http.rs:4436-4449`); those are retried
  inside the same bound. Anything else, or no 200 within the bound, fails. W8 notes the seconds
  from the container's `StartedAt` to the first 200.
- **Checks:**

| Check | Red how |
|---|---|
| `w8_fails_a_start_slower_than_the_start_bound` (selftest: a fake host answers 503 `starting` past the bound) | today W8 waits 300 s from its own clock |
| `w8_fails_any_other_503_while_starting` (fake answers 503 `clock`) | today W8 retries any non-200 |
| `the_smoke_reads_the_start_bound_from_the_budget` (selftest: budget without `START_BOUND` stops the smoke) | today the smoke's 120 s is a literal |
| `the_binary_serves_within_the_start_bound_over_an_old_journal` (CI, the real binary on the test env: a journal seeded with 20,000 segments and one hour of tail after the last snapshot; container start to first `/v1/markets` 200 under `START_BOUND`) | today: `reconcile` alone is 138 s locally (P3) |

- **The regression gate has two parts.** The deterministic one is slice 1's trace count
  (`a_start_over_many_segments_reads_at_most_two`): it does not depend on runner speed. The timing
  one is the binary check above: the real outcome, first 200. Its red depends on the runner (at
  3 ms a segment, 20,000 segments would take 60 s), so slice 3 first measures the start today
  and after slice 1 on the CI runner, records both numbers here, and only then sets
  `START_BOUND` (owner decision 2). Both run in CI on every PR.

### Slice 4: format 2's confirmation check, bounded (tier A, up to 4 rounds)

- **Why:** `check_confirmations` (`writer.rs:648-679`) checks every `segment_confirmed` on the
  active chain, one `segment_row` statement each. Under format 2 every outcome segment gets one,
  about 7,250 an hour at a 0.5 s seal. The pilot moves to format 2 at the W10 relaunch (plan
  1zb), so this is the next linear walk. Statement time on the host: **unmeasured**.
- **Change:** check only the confirmations whose record is after the snapshot's `covers.seq` (the
  ones replay read; `kind_page` filters by record sequence). The snapshot holds no segment rows, so
  the earlier ones are not "verified by the snapshot": they were checked by earlier starts, and the
  walk checks them again. One statement a page (join the page to `segment`), not one a
  confirmation. This changes a start rule of spec 1c (`specs/001c-record-format-2.md:39`: "the
  writer checks each confirmation's `segment` and `last`... and refuses to start on a mismatch"),
  so it needs a recorded amendment, owner decision 10.
- **Also measured here:** `restore4`'s custody scan from launch (`restore4.rs:134-143`) and replay's
  three reads per confirmation, on 20,000 confirmations. If either is over a tenth of
  `START_BOUND`, this slice bounds it too.
- **Checks:** `a_format_2_start_checks_only_confirmations_after_the_snapshot` (trace: statements
  for 2,000 confirmations before the snapshot do not grow it; red today: 2,000 statements);
  `a_confirmation_after_the_snapshot_that_names_another_last_refuses_the_start` (kept rule);
  `the_walk_finds_a_bad_confirmation_before_the_snapshot` (red without the walk part).
- **Migrations / IAM:** none. **Rollout:** an image deploy; with the W10 relaunch or after it.
  **Owner decision:** 10.

### Slice 5: the audit, faster and on demand (tier B, 2 rounds)

- `fbx-exchange check-archive`: the background walk as a command, read-only, no lease, exit 0
  only when nothing is breached. It names every expired and breached key.
- Gets in the walk run `ARCHIVE_WALK_CONCURRENCY` at once (a budget, 16 recommended), each body
  still bounded. Slice 5 measures, on the test env, the walk at 20,000 segments with 1 and 16 at
  once, and records both numbers here before it claims a speed-up.
- **Checks:** `check_archive_names_a_missing_and_an_expired_segment`; `check_archive_exits_1_on_a_breach`;
  `the_walk_keeps_at_most_the_budgeted_gets_in_flight` (a counting store wrapper over the real
  MinIO; red if unbounded).

### Slice 6 (deferred, owner decision 5): the archive mark

Draft 5's sections 1 and 2 as written: `segment.version_id`, `fbx_mark_archived`, `archive_bucket`,
`adopt-bucket`, reads by version. It binds the start's read to the exact version the writer put.
Revisit before a mainnet journal, with the verifier's hourly audit results as evidence. It needs a
migration, `s3:GetObjectVersion` in `deploy/minio/journal-policy.json` (AWS already grants it,
`main.tf:109`), and a full walk on its first start. Not planned in detail here.

### Later, small: the snapshot search pages

Draft 5 section 3, unchanged: `snapshot_records()` reads every `snapshot` record
(`db.rs:881`). At one an hour that is 24 a day: slow growth. A tier B slice after slice 4.

## 6. Owner decisions

1. **Move the full archive comparison after serving.** The start proves the tail (section 4.1);
   the full comparison runs in the background after every start and daily, and stops trading on a
   breach. This reads spec 1 Records 3's "reconciles before writing anything: it reads the primary
   bucket and the database tail" as the tail check, with the run's body kept by the lock, the
   writer's order and the audit. **Recommended: yes.** The alternative is (c): linear, about 9 min
   a day.
2. **The start target.** `START_BOUND` from container start to the first 200, after any uptime.
   It covers the lease wait (`LEASE_CONNECT_BOUND` 15 s), the clock wait, the probe, the snapshot
   and up to an hour of replay. The number is set after slice 3 measures it. **Recommended target:
   60 s.** **Approved by the owner, 2026-11-28: 60 s.** `START_BOUND` lands in slice 1 (below).
   A start from the launch is a recovery, outside the bound; it prints its progress (plan 1zzp).
3. **A breach the walk finds is recorded**, the writer stops, and every later start refuses until
   the on-call clears it (a recorded operator event, as spec 1 Records 3's breach handling).
   **Recommended: yes.** On certification, a breach proven to be the bucket's lifecycle expiry is
   cleared by the recorded SQL in `docs/pilot-runbook.md`; in production only a journaled,
   lease-checked command clears it (a go-live condition, not this slice).
4. **A new typed code `starting`**, apart from `resuming`. **Recommended: yes.**
5. **Defer the archive mark** (slice 6) until before mainnet. **Recommended: defer.**
6. **No change to the cut rule** for empty seals (option d). **Recommended: no change.**
7. **Before 2026-11-30 00:00Z:** deploy slice 1 or run the W10 wipe, and avoid restarting today's
   journal after that date until one of them is in (P8). **Recommended: the W10 wipe first if
   slice 1 is not merged by 11-29.**
8. **Under record format 2, trust the rows before the snapshot on database access control** until
   the walk reaches them (section 2, "The limit of that argument"), with a weekly full
   `check-archive`. The alternative keeps those rows proven before serving: a persisted, verified
   checkpoint the restore reads up to (slice 6's mark, or the verifier's checkpoint journaled).
   **Recommended: yes for certification; revisit with slice 6 before a mainnet journal.**
9. **On the certification bucket, a segment missing past the bucket's 2-day expiry is "expired",
   not a breach**, amending spec 1 Records 3 for certification only. The alternative removes the
   lifecycle rule from the test bucket (an AWS write) so nothing expires while a journal lives.
   **Recommended: the amendment; keep the lifecycle, which plan 1zb fact 41 relies on.**
10. **Bound format 2's start check of confirmations** to those after the snapshot (slice 4),
    amending spec 1c section 2; the walk keeps checking all of them. **Recommended: yes.**

## 7. What this does not cover

- Loss of the whole region (spec 1, "Losing a region"); the recover-at fixture's new generation
  only changes which rows are "the last two", and the probe reads the active chain's.
- Replay from launch when no snapshot loads: linear in the journal, as today, and rare.
- The cost of 7,250 puts an hour; unchanged.

## 8. Build or buy

Searched for an existing way to prove "the bucket holds what the journal says" without reading
everything:

- **S3 Inventory** (a daily listing with checksums and lock retention): a day late and it does not
  compare with the journal's rows. Could feed slice 5 at AWS; not for the start.
- **ListObjectVersions**: what the verifier's hourly audit already pages through
  (`crates/fbx-verifier/src/audit.rs:457`). Used for Audit 4 in production; the start needs only
  two keys.
- **The verifier (spec 1n)**: already checks the backup against the journal's definitions from a
  checkpoint, and lists versions hourly. Production keeps it. Certification runs
  `backup_position: primary` without it (`pilot-phase.yml:164`), so the background walk is the
  certification audit.
- **Keyset pagination in PostgreSQL**: the standard way to page; already used (`db.rs:922`).

No tool replaces the probe. It uses code already in the repo.

## 9. AWS facts quoted

- D1, request rates (https://docs.aws.amazon.com/AmazonS3/latest/userguide/optimizing-performance.html):
  "Amazon S3 supports at least 3,500 PUT/COPY/POST/DELETE or 11,000 GET/HEAD requests per second
  per partitioned prefix".
- D2, expiration in a versioned bucket (https://docs.aws.amazon.com/AmazonS3/latest/userguide/lifecycle-expire-general-considerations.html):
  "If the current object version is not a delete marker, Amazon S3 adds a delete marker with a
  unique version ID." and "You can't use a bucket policy to prevent deletions or transitions by an
  S3 Lifecycle rule."
- D3, create-only puts (https://docs.aws.amazon.com/AmazonS3/latest/userguide/conditional-writes.html):
  "For buckets with versioning enabled, if there's no current object version with the same name,
  or if the current object version is a delete marker, the write operation succeeds."
- D5, expiry timing (https://docs.aws.amazon.com/AmazonS3/latest/userguide/lifecycle-configuration-examples.html):
  a rule of 0 days means objects "are eligible for archival ... at midnight UTC following
  creation", so lifecycle days count to a midnight UTC. Creation is reported at whole seconds;
  the plan counts from the earliest possible creation second (the last record's time, truncated)
  and rounds the creation second plus the expiry up to 00:00 UTC only when it is not already one.
  The record time is the exchange's and creation is S3's, so the certification proof also measures
  the host's chrony offset against S3's `LastModified` before treating a removal as lawful.
- D4, `PutObject`'s `x-amz-version-id` (https://docs.aws.amazon.com/AmazonS3/latest/API/API_PutObject.html):
  "Amazon S3 automatically generates a unique version ID for the object being stored. Amazon S3
  returns this ID in the response." (slice 6 only.)

## 10. Unverified

- P8 is predicted from the code and D2/D3, not run. Slice 1's expired-segment test proves the new
  behaviour; the old behaviour on a delete marker is not reproduced yet.
- When segment 1's delete marker lands: by D5, no earlier than 2026-11-30 00:00Z; AWS may act
  later than the eligible time.
- Option (c)'s speed-up on live S3 (slice 5 measures it locally first).
- Statement time on the host for slice 4. Replay after the snapshot also makes three paced reads
  for each `segment_confirmed` it replays (`crates/fbx-server/src/replay.rs:596-640`): up to
  about 21,750 statements just before an hourly snapshot at a 0.5 s seal. That is bounded by the
  snapshot interval, not the journal's age, but its time on the host is unmeasured. Slice 4's
  20,000-confirmation check measures it locally.
- Slice 1's 20,000-segment test's seeding time in CI (the diagnosis seeded 26,000 in about 266 s
  of its 446 s run).

## 11. Verify

One row per check family, to be filled when the checks land: the command and its pass line.

## 12. Review

Codex is out until 2026-11-29. One fresh read-only review agent read this plan and the code it
cites. It found 11 problems; all are folded in above.

| # | Finding | Severity | Answer |
|---|---|---|---|
| 1 | Under format 2, `restore4` reads rows before `covers` that the probe never proves | blocker | section 2 "The limit of that argument"; owner decision 8; slice 4 measures the scan |
| 2 | The walk would call the in-flight segment a breach | blocker | the walk stops at the acknowledged point taken when it starts (4.2); `the_walk_stops_at_the_acknowledged_point` |
| 3 | "Stay up with 503" conflicts with `serve()` exiting on `app.stopped()`, and a restart forgets the breach | major | the breach is persisted in `archive_walk`, the next start refuses, `serve()` unchanged (4.2) |
| 4 | The API journal client cannot run `JournalDb` reads without the lease | major | a read-only reader type on its own connection (4.2, slice 1 files) |
| 5 | A whole walk daily never finishes at 2,557-day retention | major | the walk is incremental from `archive_walk` (4.2); `the_walk_is_incremental` |
| 6 | On certification, a journal down past 2 days fails the probe; "expired" used the 1-day lock; spec 1 calls any delete marker a breach | major | expiry from the lifecycle (`FBX_ARCHIVE_EXPIRY_DAYS`), named in the refusal; owner decision 9 |
| 7 | `START_BOUND` had no derivation; the CI timing test on `reconcile` was a proxy that depends on runner speed | major | trace count is the deterministic red; the binary's first-200 time is the real outcome; the number comes after measurement (slice 3, decision 2) |
| 8 | Slice 4 changes a spec 1c start rule without a decision, and its bound should be `covers.seq` | major | owner decision 10; the bound is `covers.seq` |
| 9 | Tests named an "unlocked" bucket, where `get_checked` refuses everything | minor | the tests use the locked bucket, which still takes delete markers |
| 10 | W8's "any other 503 fails" would fail a healthy `resuming` after the hand-over | minor | slice 3 retries `resuming` and `records_unavailable` after the hand-over |
| 11 | P5 line numbers off; D5 rounding not quoted; 4.6 h at 11-30 even without P8 | minor | fixed in P5, P8, D5 |

Codex's adversarial round is still owed when it is back (2026-11-29), before the owner reads this.
