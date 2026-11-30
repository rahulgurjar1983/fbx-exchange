# Plan 1j: a start that serves within a bound, whatever the journal's age

Status: draft plan 6, 2026-11-28, for issue #69, after one review round (section 12); slice 1 merged 2026-11-29 (0973c7c6); Codex round 1 rulings and the slice 1 hardening (issues #239, #243) added 2026-11-29. It supersedes draft 5 (PR #76, branch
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
  **unverified**. AWS (D1) gives a floor, not a ceiling: S3 "supports at least ... 11,000
  GET/HEAD requests per second per partitioned prefix and automatically scales to higher
  request rates as your traffic grows", and while it scales "you might see some 503 (Slow
  Down) errors" (Codex round 1, finding 8). So S3's rate sets no lower bound on (c) here. What
  limits (c) is ours: two statements a segment on the host's Postgres, the writer's own seals on
  the same database and network, and the instance's network. The table's (c) rows are a model.
  Slice 5 measures end to end, on the test env and then once on the pilot host, the walk at
  20,000 segments at 1, 16 and 32 at once while the writer seals every 0.5 s, and records
  segments a second, the writer's archive step time (p99), Postgres statement time and any 503
  Slow Down. Concurrency is chosen, or ruled out as a start option, only from those numbers. It
  stays linear in the journal either way.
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

Each walk also checks the mark before its first page: the row ending at the mark's `through`
must exist on the active chain with the stored generation and end hash, and `through` must not
be past the acknowledged point the walk began with. Otherwise it is a breach, recorded as any
other. `a_walk_mark_past_the_tail_is_a_breach` (fbx-io `bounded_start`: the mark set past the
last row by hand) goes red without it. (Codex round 1, finding 5; planned, not built yet.)

**`fbx-recover-at` refuses a recorded breach before it changes anything (hardening item 1,
issue #239 item 8).** Under `FBX_BACKUP_POSITION=verifier` the floor comes from `--verified`,
not from the probe, so a recorded breach was never read: the cut was committed, and then every
start refused on the kept breach. Now, first under the lease and before the floor, the cut or
any delete, it reads `archive_walk` and refuses (exit 2) naming the breach's key and "A recorded
archive breach" in `docs/pilot-runbook.md`; the lease is released and no row changes. A
recovery that does go through still keeps the breach (no recorded breach can be there then).
Clearing a breach is not in this plan. `a_recovery_over_a_recorded_breach_is_refused_before_any_change`
(fbx-api `recover_at`) goes red without it.

**`fbx-recover-at` judges expiry on the trusted clock (hardening item 2, issue #239 item 7).**
Under `FBX_BACKUP_POSITION=primary` its floor is the probe's acknowledged point, and the probe
judges expiry at a time. It took the system clock unchecked. Now it reads chrony as the server
does (`FBX_CHRONYC`, default `chronyc`, one read within `CHRONY_READ_TIMEOUT`, `ClockHealth::is_fault`):
a trusted reading's time is the probe's `now`. Without one (chronyc fails, unsynchronised, or an
error above `CLOCK_BOUND`) it excuses no expiry: the probe runs at a time nothing is past its
expiry (the Unix epoch), so a missing segment is a breach or a chain break, and the refusal says
the clock was not trusted. `a_recovery_on_an_untrusted_clock_excuses_no_expiry` (fbx-api
`recover_at`: the one before the last missing past its expiry by the system clock, chronyc
unsynchronised; refused, nothing changed) goes red without it. With no chronyc at all (not
installed, or `FBX_CHRONYC` naming no program) it is the same: nothing is excused, and every
run that refuses for a missing segment says the clock was not trusted and why, never silently
(`a_recovery_with_no_chronyc_says_no_expiry_is_excused`, fbx-api `recover_at`). A refusal is
kept over failing at once, because fbx-custody's fixture runs set no `FBX_CHRONYC` and need no
expiry excused.

- Equal bytes and adequate retention: fine.
- **Missing, past the bucket's expiry**: expired, counted, not a breach. Expiry is the
  lifecycle's, not the lock's: `FBX_ARCHIVE_EXPIRY_DAYS` (certification: 2, as `stack.tf`; unset in
  production, where nothing expires). The lifecycle counts from the put, and a put can be late
  (a bucket outage, a catch-up after a restart), so the count starts from the latest time the
  put can have been made (review round 1, finding B). No put time is stored. The latest bound
  the journal holds is the definition of the next segment: the archiver defines it only after
  this one's put (`archive.rs` `step_until`; spec 1 Records 3, "It never starts the next segment
  before then"). So the migration adds `segment.defined_at`, filled by the database's clock
  (`fbx_now()`) when `fbx_define_segment` inserts the row; rows that exist when the migration
  runs get the migration's time, which is later than their real definition, so it excuses less.
  A missing segment is expired once the later of its last record's time and the next segment's
  `defined_at`, plus that many days, rounded up to the next 00:00 UTC (D5), has passed on the
  trusted clock (the walk: the service clock, and a walk on an untrusted reading fails and is
  tried again; the start: the trusted time the writer starts at). A segment with no next segment
  is never expired. A missing segment younger than that is a breach, so a real deletion between
  day 1 (the lock ends) and day 2 is not taken for expiry. A deletion after that time is not
  told apart from the lifecycle's: the walk sees only that the object is missing. This is
  accepted for certification only, because the lifecycle would have removed the object by then
  anyway, so no record is lost that the rule would have kept. Production sets no expiry, so
  every missing object there is a breach. Owner decision 9 covers it. The database and the exchange share
  one host clock on the pilot (Postgres runs in the same Compose stack, `deploy/compose.yaml`
  `postgres`); a database clock behind the trusted one would excuse that much early.
  `a_segment_put_late_and_removed_before_its_put_expiry_is_a_breach` and
  `a_late_put_expires_at_the_first_midnight_after_the_next_definition_plus_the_expiry` (fbx-io
  `bounded_start`), and `the_archive_walk_judges_expiry_by_the_service_clock` (fbx-api `http`),
  go red without it. Spec 1 Records 3 calls any delete marker a breach (`specs/001-crypto-batch-demo.md:571-577`);
  this exception for certification needs a recorded spec amendment, owner decision 9.
- **A skew margin (hardening item 6, issue #239 item 9).** Three clocks meet in the rule: the
  database's (`defined_at`), the bucket's (the lifecycle's midnight) and the trusted one (`now`).
  `fbx_budget::ARCHIVE_EXPIRY_SKEW` (5 s) is added twice, so the rule excuses later, never
  earlier: once to the put bound before the expiry and the rounding (a database clock behind the
  trusted one), and once after the midnight (a trusted clock ahead of the bucket's). A missing
  segment is expired once `now >= midnight_after(put_by + skew + expiry) + skew`.
  `an_expiry_is_excused_only_a_skew_margin_after_the_midnight` (fbx-io `bounded_start`: a
  breach one microsecond before, expired at it) goes red without it; the earlier midnight test
  `a_late_put_expires_at_the_first_midnight_after_the_next_definition_plus_the_expiry` moves its
  boundary by the margin with this rule.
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

**After a breach (Codex round 1, finding 1).** The writer latches its stop **first**, before it
writes anything, so no reply, seal or public data goes out from that moment
(`writer.rs:630-631` for a breach found while archiving, `writer.rs:662` for a walk page;
`Stop::latch`, `writer.rs:154-157`). Then it writes the breach row, then the process exits as
it does today for any writer stop (`main.rs`, `app.stopped()`). The next start reads the row
and refuses, so restarts never serve again on a recorded breach. Each boundary fails closed or
is bounded:

- **Killed after the latch, before the row:** nothing went out after the latch. The mark has
  not passed the breached segment, so the next start's walk begins at it and finds the breach
  in its first page; a tail breach is also found by the next start's probe (4.1) before it
  serves. Between that start and the walk's first page, the next start serves: at most one
  walk page (`REPLAY_CHUNK`, 1,000 segments, `crates/fbx-budget/src/lib.rs`). Making the start
  wait for that page would cost up to 1,000 x 48 ms = 48 s of `START_BOUND` (P3), so it is not
  done; owner decision 3 accepts the window.
- **The row write fails** (database error, lost lease): the writer stays stopped and the stop's
  cause names the failed step. The process then **does not exit** (hardening item 4, below), so
  the supervisor never starts a writer that would serve.
- **Killed after the row:** the next start refuses.

Planned checks, not built yet (each red without its part):
`a_writer_killed_between_the_latch_and_the_breach_row_sent_nothing_after_the_latch_and_the_next_walk_finds_it_first`
(fbx-api `binary`: an `FBX_TEST_PAUSE` point `breach_latched` between the latch and the write;
kill -9 there; no reply after the latch in the client's log; the next start's first walk page
records the breach and stops the writer) and
`a_writer_killed_after_the_breach_row_is_refused_at_the_next_start`. Built:
`a_breach_the_writer_cannot_record_stops_it_saying_so`. This replaces this draft's first idea
(stay up with 503 `integrity_breach`), which any restart would have undone. Owner decision 3.

**A breach that could not be recorded holds the process (hardening item 4, issue #239 item 6).**
When the stop's cause is a breach whose row was not written (typed:
`IoError::is_unrecorded_breach`, set by `not_recorded`), the binary does not exit. It logs
`fbx-exchange: breach_not_recorded: <cause>` once and keeps its listeners up, so every route
answers as a stopped writer does (503 `stopped`, never a 200 from the writer), until it gets
SIGTERM or SIGINT; then it exits with the distinct status 3 (`BREACH_NOT_RECORDED`). A
signal that came first, while the breach was being found, also ends it with status 3 at once,
not a hold for a second signal
(`a_signal_while_a_breach_cannot_be_recorded_exits_3_at_once`, fbx-api `binary`: a row lock on
`archive_walk` holds the breach row's write until its statement bound, and SIGTERM is sent while
the writer waits on it). Chosen of the
two options the review named:

- "Hold serving at start until the first walk page is clean" costs up to 48 s of `START_BOUND`
  on every start (above) and would undo slice 1's "at most two gets before serving".
- "The supervisor does not restart for that status" cannot be set: the exchange runs under
  Docker Compose with `restart: unless-stopped` (`deploy/compose.yaml`), and Docker's restart
  policies (`no`, `always`, `on-failure[:max]`, `unless-stopped`) restart by outcome, never by a
  chosen exit status (searched 2026-11-29: docs.docker.com "Start containers automatically"
  and the Engine API's `RestartPolicy` schema; systemd's `RestartPreventExitStatus=` has no
  Docker equivalent; the marker below is kept outside the container instead). A process that does not exit is never restarted by `unless-stopped`, and after
  `docker stop` it is not restarted either; status 3 says why it ended.

The hold alone does not cover a host reboot, a `docker restart`, a kill -9 or an OOM kill: the
next start would serve until the walk's first page finds the breach. The marker below closes
that. `docs/pilot-runbook.md`, "A breach that could not be recorded", tells the on-call not to
restart it. `a_breach_the_binary_cannot_record_holds_the_process_and_exits_3_on_sigterm`
(fbx-api `binary`) goes red without it.

**A durable marker for a breach that could not be recorded (Codex round 1 on the hardening,
finding 1; owner's choice: a host bind mount).** Holding the process covers a live process
only: after a kill -9, an OOM kill, `docker restart` or a host reboot, the next start would serve
until its walk found the breach again. So the exchange keeps one file outside Postgres:

- `FBX_STATE_DIR` names a directory the process owns. Certification and production need it:
  the start refuses, before anything connects, if it is unset, missing, not a directory or not
  writable (proved by creating, syncing and removing a probe file), with the setting named.
  `local` may leave it unset, as `FBX_LAUNCH_TERMS` is optional there; then nothing is marked,
  and the hold alone covers the live process.
- On the pilot hosts it is `/opt/fbx/exchange-state` (owner `fbx`, mode 0700, made by the play
  beside `/opt/fbx/state`), bind-mounted read-write at `/var/lib/fbx-exchange`; the container
  stays `read_only: true` everywhere else. `deploy/compose.yaml` mounts a tmpfs there (owner
  `FBX_UID`, mode 0700), so every local stack starts; `compose.cert.yaml` replaces it with the
  bind mount, and `check/pilot_compose.py` 1.8 asserts every deploy path has it.
- When the writer finds a breach, it writes `breach-not-recorded` in that directory before it
  tries the breach row (Codex round 2 on the hardening, finding 1): a kill -9 or a reboot while
  that write hangs on a lock would otherwise leave neither a row nor a marker, and the next
  start would serve. The marker holds the key (or, for a breach found while archiving, the
  first sequence of the breached segment, since its key is read from the row), the time and
  the cause, written to a temporary file, synced, renamed, and the directory synced. If the row
  write then fails, the marker is written again with the key and why the row failed; only then
  does the stop go out and the process hold. A marker that cannot be written is added to the
  stop's cause ("and the marker could not be written: ..."), logged in the one
  `breach_not_recorded` line, and the process holds as before. A breach whose row is written
  keeps its marker: both refuse every start, and the runbook removes the marker once the row is
  there.
- Every start reads the directory first. A marker refuses the start with an integrity breach
  that names the key, the time and the runbook section "Clearing a breach marker", before the
  lease is taken. A leftover `breach-not-recorded.partial` (a kill between the temporary file
  and its rename) refuses the same way, naming that file (Codex round 2, finding 2).
- `fbx-recover-at` reads `FBX_STATE_DIR` too, when it is set, and refuses (exit 2) on a marker
  or a partial one before it connects or takes the lease, naming the key and "Clearing a breach
  marker" (Codex round 2, finding 4). It is a test fixture built only with `test-util`; no deploy
  file or image runs it, so no deploy file gives it a state directory. Unset, it checks no
  marker, as fbx-custody's fixture runs set none (the same reason as `FBX_CHRONYC`, review
  round 1 finding 7).
- Only an operator removes the marker, by the runbook; nothing clears it automatically.
  `pilot-wipe.sh` removes `/opt/fbx/exchange-state` with the journal's volume, since a wiped
  journal has no breach.

Build or buy (searched 2026-11-29): the marker is a fail-closed file written with the standard
POSIX durable-rename sequence (write a temporary file, `fsync`, `rename`, `fsync` the directory;
LWN "Ensuring data reaches disk", and the `rename(2)` and `fsync(2)` man pages). Rust's
`std::fs::File::sync_all` is `fsync`; no crate is needed for four calls.

Checks (each red without its part): fbx-io unit tests (a marker written then read names its key
and time; a directory that is not writable is refused; a directory whose sync fails (mode 0300:
files can be made but the directory cannot be opened) fails the write); fbx-api `binary`
`an_unrecorded_breach_survives_a_kill_9_and_the_next_start_refuses_on_its_marker`,
`a_kill_9_while_the_breach_row_waits_leaves_its_marker_and_the_next_start_refuses` (a row lock
on `archive_walk` holds the breach row's write) and `certification_needs_a_writable_state_dir_and_a_clean_one_serves`;
fbx-io `a_partial_marker_left_by_a_kill_before_its_rename_refuses_the_start`; fbx-server
`writer` `a_breach_found_while_archiving_is_marked_before_its_row_is_written_and_stays_marked`
and `a_recorded_walk_breach_keeps_the_marker_written_before_its_row`; fbx-api `recover_at`
`a_recovery_with_a_breach_marker_in_the_state_dir_is_refused_before_any_change`; `check/pilot_compose.py` 1.8 (the mount, read-write,
at the fixed path, `FBX_STATE_DIR` set, the container still read-only, no other writable mount);
`check/pilot_play.py` 3.5 (the directory's owner and mode) and 3.7 (the wipe removes it). The
fsync calls are shown by `strace` on server 1 (`1j-hardening-wrong-builds.txt`), not in CI,
whose runners have no strace in their tool list.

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

**Only a transient failure is retried; a dead audit stops the writer (hardening item 3, issue
#239 item 5).** A clean page the writer cannot record is retried only when the error is
transient, classified by its type and SQLSTATE, never by its text (`IoError::is_transient`):
SQLSTATE class 08 (connection exception), 25006 (read only, a standby right after a failover),
40001 (serialization failure), 40003 (statement completion unknown), 40P01 (deadlock), 55P03
(lock not available), 57014 (query canceled, a statement timeout), 57P01-57P03 (the server
shutting down or starting), 57P05 (idle session timeout), 58030 (I/O error), class 53
(insufficient resources); a connection closed with no
SQLSTATE; and the client's own statement bound (`IoError::unanswered`). Anything else (42501
`insufficient_privilege` from a missing grant, a check violation, a type error) is permanent:
the writer keeps trading for now, the walk is not retried until the bound below, and it logs
`archive walk: stopped, not retried: <why>`. The walk counts from its first failure after the
last page it recorded (the time of that failure, not of the walk's start, so a long walk that
fails late is not stopped at once); a failure once that count reaches
`fbx_budget::ARCHIVE_WALK_STALL` (1 h, so 60 retries at `ARCHIVE_WALK_RETRY`; a permanent
failure is walked once more at the bound, so a grant fixed within the hour keeps trading) stops the writer
through the service loop with the typed cause `WriterError::is_audit_stalled` ("the archive walk
made no progress for 3600 s: <why>"), and the process exits as for any writer stop. Chosen over
"stop at once on a permanent error": the hour lets an on-call fix a grant without a restart,
and it bounds a dead audit to an hour, not days. A page recorded clean, or a walk done, resets
the count. `a_transient_error_recording_a_clean_walk_page_is_retried_and_a_permanent_one_is_not`
(fbx-server `writer`: a trigger on `archive_walk` raises each listed SQLSTATE through the real
`fbx_note_walk`), `a_walk_page_the_writer_cannot_record_is_retried_and_trading_goes_on` (fbx-api
`http`, now with a transient 40001; the missing grant it used is permanent under this rule) and
`a_walk_that_cannot_record_stops_the_writer_after_the_stall_bound` (fbx-api `http`, a
ManualClock: trading goes on just before the bound, 503 `stopped` naming the stall at it) go red
without it.

`a_walk_failing_late_counts_the_stall_from_the_failure` (fbx-api `http`: the walk held before
its page until 1 ms short of the bound from its start, then a transient failure; the retry a
minute later still trades) goes red when the count starts at the walk's start.

**A walk that hangs stops the writer too (Codex round 1 on the hardening, finding 2).** The
deadline runs beside the walk, not only after it fails: while a walk is in progress, it ends the
walk and stops the writer with the same typed cause, whatever step the walk waits in (its
connection, a get, a statement, or the service loop's answer). The deadline is
`ARCHIVE_WALK_STALL` after the first failure, or after the walk's start when nothing has failed;
each page the writer records moves it to `ARCHIVE_WALK_STALL` after that page, so a healthy long
walk is never stopped; and a walk run at the bound after a permanent failure gets
`ARCHIVE_WALK_RETRY` to record a page, so a grant fixed within the hour still keeps trading. So a
dead audit trades on for at most `ARCHIVE_WALK_STALL` plus `ARCHIVE_WALK_RETRY`. The walk's
read-only connection is bounded too: `ArchiveReader::connect`, its setup statement included,
fails after `fbx_budget::CONNECT_BOUND` (5 s), the bound the exchange's other connections use
(`main.rs`, `CONNECT_TIMEOUT`); before this, a database that accepted and never answered held
the walk for ever. `a_walk_held_past_the_stall_bound_stops_the_writer` (fbx-api `http`: a
test-util hold before the walk's first page, a ManualClock; trading 1 ms short of the bound, 503
`stopped` naming the stall at it) and `an_archive_reader_that_gets_no_answer_fails_within_the_connect_bound`
(fbx-io `bounded_start`: a listener that accepts and never answers) go red without it.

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

### What `START_BOUND` promises, and when (Codex round 1, finding 3)

The 60 s (decision 2) is promised only when all of these hold: (1) chrony is trusted within a
new budget `CLOCK_START_BOUND` (recommended 10 s) of the spawn; (2) Postgres and the bucket
answer within their existing bounds (`CONNECT_TIMEOUT`, `main.rs`, and the statement and get
bounds); (3) a usable snapshot exists at most `SNAPSHOT_EVERY` (1 h,
`crates/fbx-budget/src/lib.rs`) before the tail; (4) for a format-2 journal, slice 4 has landed
and its measurement is under a tenth of `START_BOUND`. Outside these the start never hangs
silent, but the bound is not promised:

- Slice 2 moves `wait_for_trusted_clock` (today `main.rs:1384`, before bind at `:1389`) after
  bind, so a clock wait answers 503 `starting` from bind, and it logs
  `start bound not promised: the clock is not trusted after <s> s` once `CLOCK_START_BOUND`
  passes.
- A start with no usable snapshot replays from launch (section 7) and logs
  `start bound not promised: no usable snapshot`.
- The snapshot search pages (today "Later, small") moves before slice 3, so slice 3's gate
  measures a bounded search (`db.rs` `snapshot_records` reads every snapshot record).
- Slice 3's gate claims the bound for format 1 at once and for format 2 only after slice 4.

Checks (planned): `a_start_with_an_untrusted_clock_answers_starting_from_bind` (red today: the
clock wait is before bind, so nothing answers); `a_start_with_no_usable_snapshot_says_the_bound_is_not_promised`;
`a_start_after_a_long_downtime_serves_within_the_start_bound` (the journal stopped for more
than `SNAPSHOT_EVERY`; the first `/v1/markets` 200 within `START_BOUND`; missed times caught up
after it under `resuming`).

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
   **Built (hardening item 5, issue #243 item 2):** `check_confirmations` refuses a start whose
   journal holds a `segment_confirmed` naming a segment that ends past the probe's acknowledged
   point, as an integrity breach naming the key ("confirmed after its put but missing from the
   bucket"). A confirmation is journaled only after its segment's put (`writer.rs` `confirm`),
   so such a segment was in the bucket and is lost.
   `a_start_refuses_a_confirmed_segment_missing_from_the_bucket` (fbx-server `writer`, a format 2
   journal) goes red without it. Nothing finds the format 1 case, nor a segment holding no
   outcome. **Expiry first (Codex round 1 on the hardening, finding 4):** on a bucket with an
   expiry (certification), such a missing segment is first judged by the expiry rule
   (`SegmentStore::expired_at`, with `ARCHIVE_EXPIRY_SKEW`) at the start's trusted time, counted
   from the confirmation's own time, which comes after the put, so it can only excuse later,
   never earlier. Past it, the segment expired as the lifecycle says and the start goes on;
   short of it, the start refuses as above.
   `a_start_excuses_a_confirmed_segment_past_the_bucket_expiry` and
   `a_start_refuses_a_confirmed_segment_missing_just_short_of_the_expiry_margin` (fbx-server
   `writer`) go red without it.
3. **A confirmed segment deleted after the walk passed it (Codex round 1 on the hardening,
   finding 3; not changed).** `check_confirmations` compares each confirmation only with the
   acknowledged tail, so an older confirmed object deleted after the walk's mark passed it is
   not found at start. This is the limit section 2 names ("The limit of that argument"): a
   start no longer proves the segments behind the mark again. The periodic full check (slice 5)
   revisits every segment, and it is production go-live condition 1 above, so production never
   runs without it. Re-reading every confirmed object at start would undo the bound this plan
   exists for.

### Slice 3: the gates (tier B, 2 rounds)

- **Files:** `check/docker_smoke.sh`, `deploy/aws/pilot-rollout.sh` (W8), `check/pilot_rollout_selftest.py`,
  README Verify rows.
- **What changes:** the smoke and W8 read `START_BOUND` from `crates/fbx-budget/src/lib.rs` with the
  same `sed` W8 already uses for `RECORDS_OUTAGE` (`pilot-rollout.sh:200-202`). They wait up to
  `START_BOUND` after the restart. Before the hand-over, only a refused connection or 503
  `starting` is "starting". After it, `/v1/markets` can still answer 503 `resuming` or
  `records_unavailable` while missed times are journaled (`http.rs:4436-4449`); those are retried
  inside the same bound. Anything else, or no 200 within the bound, fails. W8 judges the bound
  against the container's real start, not its own wait (Codex round 1, finding 7). Before the
  play it records the exchange container's id and `StartedAt` (`docker inspect`). While the play
  runs it polls `https://$domain/v1/markets` once a second in the background and records each
  answer with its time. After the play it reads the new container's `StartedAt`. It fails if the
  container did not restart (same id and `StartedAt`), if the first 200 at or after the new
  `StartedAt` came more than `START_BOUND` after it, or if none came within `START_BOUND` of it.
  Its wait after the play is only the rest of `START_BOUND` counted from `StartedAt`. The host's
  `StartedAt` and the build machine's poll times are compared only when both clocks are
  chrony-trusted and the host's offset (`chronyc tracking`) is under 1 s; else W8 fails.
- **Checks:**

| Check | Red how |
|---|---|
| `w8_fails_a_start_slower_than_the_start_bound` (selftest: a fake host answers 503 `starting` past the bound) | today W8 waits 300 s from its own clock |
| `w8_fails_any_other_503_while_starting` (fake answers 503 `clock`) | today W8 retries any non-200 |
| `the_smoke_reads_the_start_bound_from_the_budget` (selftest: budget without `START_BOUND` stops the smoke) | today the smoke's 120 s is a literal |
| `the_binary_serves_within_the_start_bound_over_an_old_journal` (CI, the real binary on the test env: a journal seeded with 20,000 segments and one hour of tail after the last snapshot; container start to first `/v1/markets` 200 under `START_BOUND`) | today: `reconcile` alone is 138 s locally (P3) |
| `w8_fails_a_start_whose_first_200_came_late_during_the_play` (selftest: the fake container started 70 s before the play returned and first answered 200 at 65 s after its start; today's W8 passes it) | today W8 starts its clock after the play (`pilot-rollout.sh:206-209`) |
| `w8_fails_when_the_container_did_not_restart` (same id and `StartedAt` before and after) | today W8 passes on any 200 |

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
- **Change, in this order (Codex round 1, finding 4).** (1) The background walk gains today's
  start rule as its own step: for each page of segments it walks, it joins every
  `segment_confirmed` in that range to its `segment` row (`segment` and `last` equal, as
  `check_confirmations` does today), one statement a page, and a mismatch is a breach, recorded
  and stopping the writer as any other (4.2). (2) The first start after the upgrade has checked
  no confirmation under the new rule, and a slice 1 mark may already be past them, so this
  slice's migration adds a separate `confirmations_through` to `archive_walk`, starting at 0, and
  the walk joins every confirmation once from launch. (3) Only after (1) and (2) are green does
  the start check only the confirmations whose record is after the snapshot's `covers.seq` (the
  ones replay read; `kind_page` filters by record sequence), one statement a page. The earlier
  ones are **not** assumed checked by earlier starts; the walk checks them. This changes a start
  rule of spec 1c (`specs/001c-record-format-2.md:39`), so it needs a recorded amendment, owner
  decision 10. The lost-upload refusal (hardening item 5, 4.2 "Known limits" 2) stays a start
  check: it compares with the probe's acknowledged point, which only the start knows.
- **Also measured here:** `restore4`'s custody scan from launch (`restore4.rs:134-143`) and replay's
  three reads per confirmation, on 20,000 confirmations. If either is over a tenth of
  `START_BOUND`, this slice bounds it too.
- **Checks:** `the_walk_finds_a_bad_confirmation_before_the_snapshot` (red without step 1);
  `the_first_walk_after_the_upgrade_joins_every_earlier_confirmation` (a journal whose slice 1
  mark is past a bad confirmation; red without step 2's reset);
  `a_format_2_start_checks_only_confirmations_after_the_snapshot` (trace: 2,000 confirmations
  before the snapshot do not grow the start's statements; red today: 2,000 statements);
  `a_confirmation_after_the_snapshot_that_names_another_last_refuses_the_start` (kept rule).
- **Migrations / IAM:** none. **Rollout:** an image deploy; with the W10 relaunch or after it.
  **Owner decision:** 10.

### Slice 5: the audit, faster and on demand (tier B, 2 rounds)

- `fbx-exchange check-archive --full` (Codex round 1, finding 6): walks from segment 1 of the
  active chain to the acknowledged point, **ignoring** `archive_walk`'s mark, read-only, no
  lease, writing nothing; it also runs slice 4's confirmation join over the whole range. Exit 0
  only when nothing is breached; it names every expired and breached key. Without `--full` it
  walks from the mark, as the background walk does.
- **Schedule:** a systemd timer on the exchange host runs `check-archive --full` weekly,
  `OnCalendar=Sun *-*-* 02:00:00 UTC` (recommended), `Persistent=true`, so a run missed while
  the host was down runs at the next boot. Production runs it from the verifier's host
  (spec 1n) on the same schedule.
- **Monitoring:** each run logs one line, `check-archive full: <n> checked, <e> expired, <b>
  breached, done in <ms>`. The unit's `OnFailure=` sends a mail through the existing SNS alerts
  topic on a non-zero exit. A missed run is caught by a check of the timer's last success: no
  success line for 8 days mails the same topic.
- **Failure response:** exit 1 mails the on-call. The runbook's step "A recorded archive
  breach" first stops the exchange, then records the breach with a new
  `fbx-exchange note-breach <generation>/<first> <why>`, which takes the lease (the exchange is
  stopped) and writes the row through `fbx_note_walk`, so every later start refuses until the
  breach is cleared (go-live condition 2).
- **Checks (slice 5):** `check_archive_full_finds_a_change_behind_the_saved_mark` (an object
  behind the mark given a delete marker and a new version with other bytes; red: the from-mark
  walk passes it); `a_missed_weekly_full_check_mails` (self-test on a recorded timer state 8 days
  old); `note_breach_makes_the_next_start_refuse`.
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
2. **The start target.** `START_BOUND` from container start to the first 200, after any uptime,
   under the preconditions of "What `START_BOUND` promises".
   It covers the lease wait (`LEASE_CONNECT_BOUND` 15 s), the clock wait, the probe, the snapshot
   and up to an hour of replay. The number is set after slice 3 measures it. **Recommended target:
   60 s.** **Approved by the owner, 2026-11-28: 60 s.** `START_BOUND` lands in slice 1 (below).
3. **A breach the walk finds is recorded**, the writer stops, and every later start refuses until
   the on-call clears it (a recorded operator event, as spec 1 Records 3's breach handling).
   **Recommended: yes.**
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
  per partitioned prefix and automatically scales to higher request rates as your traffic grows."
- D2, expiration in a versioned bucket (https://docs.aws.amazon.com/AmazonS3/latest/userguide/lifecycle-expire-general-considerations.html):
  "If the current object version is not a delete marker, Amazon S3 adds a delete marker with a
  unique version ID." and "You can't use a bucket policy to prevent deletions or transitions by an
  S3 Lifecycle rule."
- D3, create-only puts (https://docs.aws.amazon.com/AmazonS3/latest/userguide/conditional-writes.html):
  "For buckets with versioning enabled, if there's no current object version with the same name,
  or if the current object version is a delete marker, the write operation succeeds."
- D5, expiry timing (https://docs.aws.amazon.com/AmazonS3/latest/userguide/lifecycle-configuration-examples.html):
  a rule of 0 days means objects "are eligible for archival ... at midnight UTC following
  creation", so lifecycle days count to a midnight UTC. The plan rounds up to the next 00:00 UTC.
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
