# Plan 1j: a start that serves within a bound, whatever the journal's age

Status: draft plan 6, 2026-11-28, for issue #69. It supersedes draft 5 (PR #76, branch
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
| P5 | The binary binds and announces its listeners, then leases, starts the writer and the app, and only then calls `serve()` | `crates/fbx-api/src/main.rs:1362`, `:1381`, `:1393`, `:1400`, `:1411` |
| P6 | The rollout's W8 gate waits 300 s; it passes only while the journal is under about 50 min old | `deploy/aws/pilot-rollout.sh:207` (`FBX_PILOT_READY_WAIT:-300`); 300 s / 5.8 min an hour |

Two more facts this plan found, not in the diagnosis:

| # | Fact | Proof |
|---|---|---|
| P7 | **The certification bucket expires objects.** Current versions get a delete marker 2 days after creation, noncurrent versions go 1 day later; segments are locked for 1 day (`FBX_RETENTION_DAYS=1`) | `aws --profile fbx-pilot s3api get-bucket-lifecycle-configuration --bucket fbx-pilot-test-records-688090942172-us-east-1-an` (run 2026-11-28 03:14Z: `Expiration Days 2`, `NoncurrentDays 1`); `deploy/aws/terraform/pilot/stack.tf:172-196`; `deploy/aws/ansible/pilot-phase.yml:164` |
| P8 | **So a restart of today's journal after about 2026-11-30 00:00Z is predicted to stall for hours.** Segment 1 was put 2026-11-27 21:27:59Z. Once its delete marker lands, `get_checked` answers `None`, `Walk::check` marks a gap at segment 1, the start acknowledges nothing, and `step_until` puts every segment again from 1 (a create-only put over a delete marker succeeds). One archive call holds the writer for the whole re-put | `aws ... list-object-versions --prefix 24d0375de3eca01e2b43da60504c0e9a/0000000000000000000 --max-items 3` (segment 1 `LastModified 2026-11-27T21:27:59Z`); `archive.rs:166-172`, `:102-114`; AWS quotes D2, D3 below. **Predicted, not run** |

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
| **(e) Probe the last defined segment, full walk in the background** | **about 0.1 s** | **about 0.1 s** | **about 0.1 s** | **no** | **one new statement; no migration, no IAM change** |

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
- (e): one statement for the last two segment keys, one rebuild of the last segment (`db.segment`,
  two statements today), one `get_checked`; a second rebuild and get only when the last segment
  is still in flight. About 1 x 48 ms plus three small statements.

**Recommended: (e), in stages.** It is the smallest change that makes the start constant. It uses
what the code already has: `db.segment` rebuilds and checks the end hash, `get_checked` compares
bytes and retention, the snapshot and replay prove the state, and the walk logic of today's
`Walk::check` becomes the background audit. It needs no migration, no new object, no IAM change
and no adoption step, so today's journal and bucket are adopted as they are. It also fixes P8:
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
3. Rebuild the last one (`db.segment`, which already refuses rows that no longer give its end
   hash) and `get_checked` it. Present with equal bytes and adequate retention: it is the
   acknowledged point.
4. Absent: do the same for the one before it. Present: that is the acknowledged point, and the
   next archive step puts the last one. Absent too: refuse the start as a chain break, naming both
   keys and `check-archive` (slice 5). Two missing segments mean a wrong bucket, a lost bucket or
   a deletion. A start must not guess.
5. Other bytes or inadequate retention at either key: an integrity breach, as today.

A lease check comes before each statement and get, as today, so the trace still shows a check
before each. `fbx_budget::PATHS` "reconcile" (`UNIT, GET`) is unchanged.

### 4.2 The background walk (slice 1)

Today's walk moves after `serve()`. The same comparison runs in a task on its own read-only
journal connection (the API journal client the binary already opens, `main.rs:1363`), with no
lease: it writes nothing. It walks every defined segment of the active chain in key order, a page
of keys a statement (`db.segments_page`, existing, `db.rs:915`).

- Equal bytes and adequate retention: fine.
- **Missing, past its deadline** (the segment's last record time plus the install's retention
  days, `store.rs` `retention_deadline`): expired, counted, not a breach. On the certification
  bucket this is P7 by design; with production's 2,557 days it never happens.
- Missing before its deadline, other bytes, or a version not locked to its deadline: an
  integrity breach. The task stops the writer through the stop latch it already has for a
  breach found while archiving (`writer.rs:621-626`), logs the key, and pages through the existing
  log line.
- It runs after every start and once a day at 00:00 UTC, with the midnight snapshot (spec 1
  Records 6). It logs `archive walk: <n> checked, <e> expired, done in <ms>`.

**After a breach the process stays up** and answers 503 `integrity_breach` on every route. It
does not exit. Today a breach found at start refuses the start, and the supervisor's restarts never
serve. If the process exited, each restart would serve again until the walk reached the breach.
This is owner decision 3.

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
  (spawn the walk after `serve()` starts; the midnight run; the held 503 `integrity_breach`),
  `crates/fbx-api/src/http.rs` (the code), `crates/fbx-budget/src/lib.rs` (new `START_BOUND`; the walk pages by the existing `REPLAY_CHUNK`),
  `crates/fbx-io/tests/`, `crates/fbx-server/tests/`, README Verify rows.
- **Checks (each fails today or without the slice):**

| Check | Red how |
|---|---|
| `a_start_over_many_segments_reads_at_most_two` (fbx-io: 2,000 segments put by `Archiver::step`; the trace of `reconcile` has at most 2 `BucketGet`, and its statement count is the same at 20 and at 2,000 segments) | today's `reconcile` makes 2,000 gets |
| `a_start_over_many_segments_serves_within_the_start_bound` (slice 3's gate, written here: 20,000 segments, `reconcile` under `fbx_budget::START_BOUND`) | today 138 s locally (P3) against a 60 s bound |
| `a_start_with_the_last_segment_in_flight_acknowledges_the_one_before` (define, do not put; next start acknowledges `last - 1`, the first step puts it) | the probe that reads only the last key acknowledges nothing |
| `a_start_missing_its_last_two_segments_is_refused_as_a_chain_break` | a probe that falls back to "acknowledge nothing" starts and re-puts |
| `a_start_whose_oldest_segments_expired_serves_and_puts_nothing_old` (unlocked test bucket: delete segment 1's current version by a delete marker; the start acknowledges the last segment; the next step makes no put) | today: a gap at 1, every segment put again (P8) |
| `other_bytes_at_the_last_segment_is_an_integrity_breach` and `... at_the_one_before ...` | a probe that skips `get_checked`'s compare |
| `the_background_walk_stops_the_writer_on_other_bytes_in_an_old_segment` (segment 3 of 500 replaced in an unlocked bucket; the start serves; the walk stops the writer; every route then answers 503 `integrity_breach`; the process has not exited) | without the walk nothing finds it |
| `the_background_walk_counts_expired_segments_and_breaks_on_early_missing` (two segments missing, one past its deadline, one before) | a walk without the deadline rule |
| `the_walk_takes_no_lease_and_writes_nothing` (trace: no `fbx_renew`, journal `n_tup_ins` unchanged) | a walk on the writer's connection |

- **Wrong builds this must refuse:** a probe that trusts the last row without a get; a walk that
  pauses nothing on a breach; a walk on the writer's connection, which would hold up seals; a probe
  that handles "both missing" by walking everything (the hang comes back on a wrong bucket).
- **Migrations:** none. **IAM:** none (gets already allowed: `main.tf:107-110`;
  `deploy/minio/journal-policy.json`).
- **Rollout on the live pilot:** a normal image deploy. Today's journal and bucket are adopted as
  they are: the probe reads only the last two keys. The first walk after it runs for about 30 min
  in the background on today's journal (P3), while the exchange serves. If the W10 wipe (plan
  1zb, PR #229, fact 40) comes first, it walks a new journal. Either order works. **Deploy this
  slice, or the W10 wipe, before 2026-11-30 00:00Z** (P8), and do not restart today's journal
  after that until one of them is in.
- **Owner decisions:** 1, 2 and 3 (section 6).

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

### Slice 3: the gates (tier B, 2 rounds)

- **Files:** `check/docker_smoke.sh`, `deploy/aws/pilot-rollout.sh` (W8), `check/pilot_rollout_selftest.py`,
  README Verify rows.
- **What changes:** the smoke and W8 read `START_BOUND` from `crates/fbx-budget/src/lib.rs` with the
  same `sed` W8 already uses for `RECORDS_OUTAGE` (`pilot-rollout.sh:200-202`). They wait up to
  `START_BOUND` after the restart. Before 200, only a refused connection or 503 `starting` is
  "starting". Anything else, or no 200 within the bound, fails. W8 notes the seconds from the
  container's `StartedAt` to the first 200.
- **Checks:**

| Check | Red how |
|---|---|
| `w8_fails_a_start_slower_than_the_start_bound` (selftest: a fake host answers 503 `starting` past the bound) | today W8 waits 300 s from its own clock |
| `w8_fails_any_other_503_while_starting` (fake answers 503 `clock`) | today W8 retries any non-200 |
| `the_smoke_reads_the_start_bound_from_the_budget` (selftest: budget without `START_BOUND` stops the smoke) | today the smoke's 120 s is a literal |

- The CI start-time gate lives in slice 1's tests (`a_start_over_many_segments_serves_within_the_start_bound`). It
  would have caught this: today it takes 138 s at 20,000 segments.

### Slice 4: format 2's confirmation check, bounded (tier A, up to 4 rounds)

- **Why:** `check_confirmations` (`writer.rs:648-679`) checks every `segment_confirmed` on the
  active chain, one `segment_row` statement each. Under format 2 every outcome segment gets one,
  about 7,250 an hour at a 0.5 s seal. The pilot moves to format 2 at the W10 relaunch (plan
  1zb), so this is the next linear walk. Statement time on the host: **unmeasured**.
- **Change:** check only the confirmations after the restored snapshot's `confirmed.last`, the ones
  replay read. Earlier ones are in the snapshot's verified state. One statement a page (join the
  page to `segment`), not one a confirmation. The full check moves into the background walk.
- **Checks:** `a_format_2_start_checks_only_confirmations_after_the_snapshot` (trace: statements
  for 2,000 confirmations before the snapshot do not grow it; red today: 2,000 statements);
  `a_confirmation_after_the_snapshot_that_names_another_last_refuses_the_start` (kept rule);
  `the_walk_finds_a_bad_confirmation_before_the_snapshot` (red without the walk part).
- **Migrations / IAM:** none. **Rollout:** an image deploy; with the W10 relaunch or after it.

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
2. **The start target.** `START_BOUND` = 60 s from container start to the first 200, after any
   uptime. It covers the lease wait (`LEASE_CONNECT_BOUND` 15 s), the clock wait and the probe.
   **Recommended: 60 s.**
3. **After a breach the process stays up** with 503 `integrity_breach`, instead of exiting into
   restarts that would each serve until the walk finds it again. **Recommended: yes.**
4. **A new typed code `starting`**, apart from `resuming`. **Recommended: yes.**
5. **Defer the archive mark** (slice 6) until before mainnet. **Recommended: defer.**
6. **No change to the cut rule** for empty seals (option d). **Recommended: no change.**
7. **Before 2026-11-30 00:00Z:** deploy slice 1 or run the W10 wipe, and avoid restarting today's
   journal after that date until one of them is in (P8). **Recommended: the W10 wipe first if
   slice 1 is not merged by 11-29.**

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
- D4, `PutObject`'s `x-amz-version-id` (https://docs.aws.amazon.com/AmazonS3/latest/API/API_PutObject.html):
  "Amazon S3 automatically generates a unique version ID for the object being stored. Amazon S3
  returns this ID in the response." (slice 6 only.)

## 10. Unverified

- P8 is predicted from the code and D2/D3, not run. Slice 1's expired-segment test proves the new
  behaviour; the old behaviour on a delete marker is not reproduced yet.
- When segment 1's delete marker lands. AWS's exact timing of lifecycle actions was not quoted;
  the plan assumes "about 2 days after 21:27:59Z on 11-27".
- Option (c)'s speed-up on live S3 (slice 5 measures it locally first).
- Statement time on the host for slice 4.
- Slice 1's 20,000-segment test's seeding time in CI (the diagnosis seeded 26,000 in about 266 s
  of its 446 s run).

## 11. Verify

One row per check family, to be filled when the checks land: the command and its pass line.

## 12. Review

Codex is out until 2026-11-29. One fresh read-only review agent read this plan and the code it
cites. Its findings and the answers are below.
