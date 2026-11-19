# Spec 1s: changes from the design review of 2026-11-18, part 1

Status: draft. It defines the design review's "Changes before the pilot" 1 to 4. It changes no
market rule, no record on the wire and no record kind; replay and restore give the same bytes.

## Why

The design review of 2026-11-18 read the code at 559b7ed. It found three places where time enters
the product in a way a test cannot set, and one bug in the writer's stop latch (issue #156). The
three time seams touch 14 of the 35 rows in the review's flake ledger. Each section below is built
later as its own pull request: failing tests first, then the code. Every file and line named here
was read at 1373e40e.

Build order: section 4, then 2, then 1, then 3. Section 3's tests need section 2's bounds and
section 1's stop signal.

Words used in every section:

- A **change** is a write to any field of the `Book` or of the `Writer` other than the latch
  itself, or a journal, segment or custody-lease row, or a database transaction begun that may
  commit.
- Not a change: the `Tx` a call builds (a list of records on a copy of the chain, dropped on an
  error, `book.rs:96-100`; the writer's own chain is replaced only after a commit,
  `writer.rs:2094` and `:712`), a probe engine or a `next` copy of the ledgers, a lease renewal
  (it only extends this writer's own lease row) and the trace.

## 1. Lease time: a lease clock a test can move, and a release on clean shutdown

The lease keeps its length, but its expiry is read from one SQL function a test database can move,
and a clean shutdown gives the lease back. Today a restart after a stop must wait for the lease to
lapse on the database's wall clock: `crates/fbx-server/tests/writer.rs` sleeps `PAST_LEASE`
(5.5 s, `:39`) at 189 places, and `crates/fbx-api/tests/binary.rs` sleeps `LEASE_GONE` (15.5 s,
`:173`) at 4.

### The lease length is already a setting

The design review's change 1 asks for a lease time a test can set. The length already is one,
so it does not change:

| Item | Value at 1373e40e |
| --- | --- |
| Setting | `FBX_LEASE_MS`, whole milliseconds (`u64`), read by `lease_ms` (`crates/fbx-api/src/main.rs:212-224`) |
| Default | `fbx_budget::DEFAULT_LEASE`, 15,000 ms (`main.rs:459-462`; `crates/fbx-budget/src/lib.rs:88`) |
| Bounds | `MIN_LEASE` 15,000 ms to `MAX_LEASE` 3,600,000 ms (`main.rs:215`; `lib.rs:86`, `:90`) |
| Where it is used | `JournalDb::connect(url, holder, ttl)` (`main.rs:1190`; `crates/fbx-io/src/db.rs:139`) |
| Tests | Call `JournalDb::connect` with any length that fits `i64` milliseconds (`db.rs:142-143`); the writer and service tests use 5 s |

What a test cannot set is the time the lease is judged by: `clock_timestamp()` in
`crates/fbx-io/migrations/V1__journal.sql:33`, `:45`, `:49`, `:55`, `:67` and `:70`. And no call
gives a lease back: `JournalDb` has no release.

### What changes

1. **The lease clock.** A new migration, `V18__lease_clock_and_release.sql`, adds `public.fbx_now()
   RETURNS timestamptz`, a `VOLATILE` SQL function whose body is `SELECT
   pg_catalog.clock_timestamp()`, with `REVOKE ALL ... FROM PUBLIC`. It redefines `fbx_check_lease`,
   `fbx_acquire` and `fbx_renew` with `public.fbx_now()` in place of each `clock_timestamp()`, and
   nothing else in their bodies. Each redefinition repeats the function's full signature, `LANGUAGE
   plpgsql SECURITY DEFINER` and `SET search_path = pg_catalog, pg_temp` (`V1__journal.sql:27-28`,
   `:39-40`, `:61-62`). `CREATE OR REPLACE FUNCTION` keeps only the owner and the grants; every
   attribute the command does not name goes back to its default, and without `SECURITY DEFINER` the
   writer role cannot read `public.lease`. Every call is schema-qualified, because the functions run
   with `search_path = pg_catalog, pg_temp`. `fbx_append`, `fbx_define_segment` and
   `fbx_custody_lease` read the clock only through `fbx_check_lease`
   (`V14__mainnet_pilot_kinds.sql:22`, `V1__journal.sql:157`, `V15__custody_lease.sql:15`), so they
   are not redefined.
2. **Release in SQL.** The same migration adds `public.fbx_release(p_epoch bigint) RETURNS void`,
   `SECURITY DEFINER` with the same `search_path`. It reads the lease row `FOR UPDATE`. If the
   epoch is not `p_epoch` or the lease is not live by `public.fbx_now()`, it raises `FB002`
   (`fenced`), as `fbx_renew` does. Otherwise it sets `expires_at = '-infinity'` and keeps the
   epoch and the holder. That is the state `V1__journal.sql:8` installs, with the epoch kept.
   The migration revokes it from `PUBLIC` (`REVOKE ALL ON FUNCTION public.fbx_release(bigint) FROM
   PUBLIC`), as `V1__journal.sql:179-181` does for the first five functions: a new function can be
   run by `PUBLIC` until that is revoked, and an epoch is easy to guess. `install` then grants
   `EXECUTE` on it to the writer role, beside the functions it grants today (`db.rs:94-97`).
3. **Release in Rust.**

   | Call | Does | Fails |
   | --- | --- | --- |
   | `JournalDb::release(self)` | `SELECT fbx_release($1)` under the statement bound, then drops the connection | `IoError::is_fenced` if the lease was already lost; any database error |
   | `Writer::release(self)` | `running()?`, then `JournalDb::release` | `WriterError::is_stopped` for a stopped writer, which keeps its lease until it lapses |
   | `Service::release(self)` | `Writer::release` | as the writer |

4. **A clean shutdown.** `App::shutdown(&self) -> Result<(), String>` sets a stop signal (a
   `tokio::sync::watch` channel, as the loop's other signals are, `http.rs:1961-1964`) and waits for
   the loop's end result. The loop reads the signal at the top of each turn and again when a
   scheduled step returns (section 3, steps 2 and 3). So after the signal it takes no request and
   starts no step; a step or a request already in hand ends first. On the signal the loop closes the
   command channel (`Receiver::close`, tokio `src/sync/mpsc/bounded.rs:478`), so a later send fails
   at once and its caller is answered `Fail::Stopped`. It answers every pending answer
   `Fail::Stopped` through `fail_pending` (`http.rs:3341-3352`), drains the queue with
   `rx.try_recv()` until it is empty, answering each command `Fail::Stopped` as `:2380` does, and
   sets the gate to `Stopped`. Then it ends in one of two ways, by its own state when it read the
   signal:

   | The loop at the signal | The loop | End result | `shutdown` returns | Exit |
   | --- | --- | --- | --- | --- |
   | Running: no step has failed, the writer's latch is clear, and the last turn left the gate `Open` or closed for an outage | Calls `Service::release` once, with no retry | `Released`, or `ReleaseFailed(error)` | `Ok(())`, or `Err(error)` | 0, or not 0 with the error |
   | Stopped: a step failed (`http.rs:2437-2442`), or the writer's latch is set (`:2445`), or the last turn set the gate `Stopped` for a lapsed lease (`:2455-2457`) | Does not release (item 5) | `Stopped(text)`: the stored cause, or `App::stopped()`'s default text when none is stored (`:2211-2220`) | `Err("the writer stopped: text")` | Not 0, with the same text the `app.stopped()` arm gives (`main.rs:1259`) |

   The end result needs a carrier, because none exists today: `App::start` drops the task's
   `JoinHandle` (`http.rs:1969-1977`) and `run` returns nothing (`:2361-2369`). The loop gets a
   `watch::Sender<Option<Ended>>` and sends its result once, as its last act, after the release.
   `App` keeps the receiver from the start, as it keeps the gate's. `shutdown` clones it and waits
   with `wait_for(|e| e.is_some())`, as `stopped()` waits on the gate (`:2211-2213`). So a value
   sent before the call is seen, and a second call returns the same result. If the sender is dropped
   with no value (the task panicked, or ended because the command channel closed), `shutdown`
   returns `Err`. The wait has no timeout of its own: the step or request in hand and the release
   each run on section 2's bounds, and Docker's grace ends a process that still hangs, whose lease
   then lapses as today. The gate is not this signal: it is set to `Stopped` before the release, and
   also on a lapsed lease while the loop goes on.

   `serve` in `main.rs:1237-1268` waits for `SIGINT` (`ctrl_c`, as today at `:1258`) or `SIGTERM`
   (new: `tokio::signal::unix::signal(SignalKind::terminate())`). On either, that arm's handler
   awaits `app.shutdown()` and gives its result. The `select!` has dropped its other arms by then,
   so the gate's move to `Stopped` during the shutdown cannot win as the `app.stopped()` arm. When
   the loop had stopped before the signal, both arms give the same text, so the exit is the same
   whichever wins. `SIGTERM` matters because `docker stop` sends it. The exchange is the image's
   entrypoint (`Dockerfile`), and `deploy/compose.yaml` sets no `init` or `stop_signal`. So today
   `SIGTERM` is ignored by process 1 and the container is killed after Docker's grace.
5. **When the release is written.** Once, after the loop's last turn, only on a stop signal, and
   only while the writer is running. It is not written when the writer has stopped (the
   `app.stopped()` path, `main.rs:1259`), when the process is killed or panics, or when a test drops
   a writer. Nor is it written on `serve`'s other exits: a watched task that ends
   (`main.rs:1260-1264`) or a listener error (the result of `listeners::serve`, `:1256`, `:1267`)
   returns its error with no shutdown, and the lease lapses as today.
6. **A test moves the lease clock.** `fbx-test-db` gains
   `advance_lease_clock(admin_url: &str, by: Duration)`. The first call creates a one-row table
   `public.fbx_test_lease_clock (ahead_ms bigint)` and replaces `public.fbx_now()` with
   `SELECT pg_catalog.clock_timestamp() + (SELECT ahead_ms FROM public.fbx_test_lease_clock) *
   interval '1 millisecond'`. Each call adds `by` to `ahead_ms`. The clock only moves forward; `by`
   is a `Duration`, which cannot be negative. It needs the database owner, which every test
   harness already holds (`World::admin_url`, `writer.rs:63`).
7. **Tests stop sleeping on the lease.** In `crates/fbx-server/tests/writer.rs` a restart after a
   clean stop calls `release().await` in place of `drop` and `sleep(PAST_LEASE)`. A restart after a
   simulated crash keeps the `drop` and calls `advance_lease_clock(.., LEASE)` in place of the
   sleep. A test whose claim is the writer's own view of time keeps a real wait, because that view
   reads tokio's clock, not the database's (`lease_valid`, `writer.rs:1058-1060`). An example is
   `a_writer_knows_when_its_lease_may_have_lapsed` (`:1639`), which asserts `!lease_valid()` after
   the wait (`:1649-1652`). A test that only needs the database to see the lease gone, such as
   `a_writer_that_lost_its_lease_gives_no_reply_even_from_memory` (`:564`), moves to the helper. The
   pull request names each test that keeps one. `binary.rs` does the same for its four `LEASE_GONE`
   waits.

8. **The two-second confirmation test holds its lock outside the stamp read.**
   `a_confirmation_that_cannot_commit_within_two_seconds_of_its_stamp_gives_up_by_then` in
   `crates/fbx-server/tests/writer.rs` used to lock the lease row inside its stamp closure, so the
   lock's set-up counted against `CHRONY_READ_BOUND`. On a loaded box the read ran past that bound
   and the writer refused before any write, which failed the test in 2 of 10 full-suite runs. The
   test now locks `public.journal` in `EXCLUSIVE` mode before `archive()`: the lease renewal and the
   append's read of the journal's tail pass, and only the append's insert waits. It gains a lower
   limit: the writer gives up no sooner than `CONFIRMED_WITHIN` less one and a half `COMMIT_MARGIN`
   after the stamp. The test no longer shows that a confirmation's append checks the lease; rows 1.5
   and 1.9 show that for `fbx_append`. Its upper limit still races real time: this code gives up
   about 1,900 ms after the stamp, the limit is 2,100 ms, and a deadline counted from the append's
   start gives up at 2,200 ms. Issue #163 tracks a version that compares bounds, not elapsed time.

What a start finds:

| Lease row at the start, judged by `public.fbx_now()` | `fbx_acquire` | `JournalDb::connect` | The binary |
| --- | --- | --- | --- |
| Released (`expires_at = '-infinity'`) | Takes it: epoch + 1, the new holder, `expires_at = fbx_now() + ttl` | `Ok` | Starts at once |
| Unexpired (`expires_at > fbx_now()`) | Raises `FB001` "held by ..." at its first check, waiting on no lock (`V1__journal.sql:45-47`) | `Err`, `is_held` | Exits with `FBX_JOURNAL_URL: ...` (`main.rs:1194`) |
| Expired (`expires_at <= fbx_now()`) | Takes it, as today | `Ok` | Starts |
| Expired or released row locked by a live old transaction | Waits on `FOR UPDATE` (`V1__journal.sql:48`). An unexpired row never gets here: it is refused at the first check, locked or not | `connect` ends each blocker whose transaction is older than the transaction bound, from `BLOCKER_GRACE` on (`db.rs:157-171`, `:972-978`); a younger blocker is left, and the acquire waits or fails on its own bound | as today |

### Why fencing does not weaken

- Every write still calls `fbx_check_lease`, which reads the row `FOR SHARE` and checks the epoch
  and the expiry in the database. Only the expression for "now" moves into `public.fbx_now()`,
  whose production body is the same `clock_timestamp()`.
- A release only ends this writer's own live lease, under its own epoch, with the same check as a
  renewal. After it, the old epoch fails every check, because `'-infinity'` is never after now. A
  new writer gets epoch + 1. So no moment exists where two epochs pass the check.
- A release takes the row `FOR UPDATE`, so it waits for every `FOR SHARE` check on the row, as a
  takeover does.
- Only the database owner can replace `public.fbx_now()`. That owner can already update
  `public.lease` directly. The writer role has no `CREATE` on `public` (`V1__journal.sql:182`) and
  no `TEMPORARY` (`:184-188`). The calls are schema-qualified, so a function in `pg_temp` cannot
  shadow it. The test `a_temporary_lease_table_does_not_fool_the_lease_check`
  (`crates/fbx-io/tests/db.rs:485`) already proves the same for the table.
- `end_stale_blockers` keeps `clock_timestamp()` (`db.rs:976`). It compares
  `pg_stat_activity.xact_start`, which is real time, so it must not move with the lease clock.
- The writer's own check (`renewed().elapsed() < ttl`, `writer.rs:1059`) is unchanged and still
  conservative.

### What does not change

No record, record kind, replay byte or restore byte. The lease length, its setting and its bounds.
The takeover path and `BLOCKER_GRACE`. The writer's local lease view. A crash still leaves the lease
to lapse.

### Existing tool or standard considered

| Looked for | Result | Chosen |
| --- | --- | --- |
| A fake system clock for the database server (`libfaketime` under PostgreSQL) | Moves every timestamp of the whole server, including `xact_start`, which `end_stale_blockers` must read in real time. It also needs a custom test image | No |
| PostgreSQL session advisory locks as the lease | Released by the server when the session ends, but a partitioned old session can hold one until TCP gives up, and fencing by epoch is still needed. That is a redesign, not a small change | No |
| Moving the expiry by hand (`UPDATE public.lease`) in tests | Needs no product change, but it fakes the expiry instead of running the real comparison against a moved clock | No |
| An injected clock, the codebase's own pattern | The writer already takes its time as an argument, and the service tests drive a `ManualClock` | Yes: `public.fbx_now()` is that seam inside the database |
| tokio signal handling for `SIGTERM` | `tokio::signal::unix::signal(SignalKind::terminate())`, tokio 1.54.1 (`Cargo.lock:3099-3100`), `src/signal/unix.rs:193-199`: "Represents the `SIGTERM` signal". The repo uses only `ctrl_c` today (`main.rs:1258`); the `signal` feature is on (`crates/fbx-api/Cargo.toml:44`) | Yes |

PostgreSQL is 17.6 in CI, the local test environment and the deploy (`.github/workflows/ci.yml:21`,
`check/test_env.sh:54`, `deploy/compose.yaml:20`). Not confirmed: that a plpgsql function's cached
plan sees a replaced `public.fbx_now()` in a session that called it before the replacement. The
section's first failing test must prove it
(`a_moved_lease_clock_is_seen_by_a_session_that_read_it_before`). The tokio lines cited in this spec
were read in the dev box's cargo registry (`~/.cargo/registry/src/*/tokio-1.54.1/`), not in the
checkout. The `CREATE OR REPLACE FUNCTION` rule in item 1 is from the PostgreSQL 17 page for `CREATE
FUNCTION` ("the ownership and permissions of the function do not change. All other function
properties are assigned the values specified or implied in the command"), and so is the default
`EXECUTE` for `PUBLIC` in item 2. Both were run on the pinned image (postgres 17.6) on 2026-11-19: a
replace without the two clauses left `prosecdef` false and `proconfig` null; a new function could be
run by a new login role until `REVOKE ALL ... FROM PUBLIC`, and then failed with "permission denied
for function". Tests 1.16 and 1.17 keep both proven. Test 1.8's two refusals were run there too: the
writer-like role got "permission denied for schema public", a role with `CREATE` on the schema got
"must be owner of function fbx_now" (both 42501), and with no `fbx_now` that second role's statement
created it.

### Done when

Tests in `crates/fbx-io/tests/db.rs` unless named. None sleeps or adds a timing literal: lengths
come from each file's `LEASE` or `SHORT` constants and `fbx_budget`. The new lease tests in `db.rs`
take `fbx_budget::MAX_LEASE` as the lease length and as the clock's step, not `SHORT`: under a 2 s
lease a slow box lets the lease lapse on real time, and a build whose helper leaves the clock alone
would then pass.

| # | Rule | Test | Fails without the code because |
| --- | --- | --- | --- |
| 1.1 | In production the lease clock is the database's clock | `the_lease_clock_reads_the_database_clock`: on the admin's session (the owner: `fbx_now` is revoked from `PUBLIC` and granted to no role, and the lease functions reach it as their definer), `clock_timestamp()`, then `public.fbx_now()`, then `clock_timestamp()`, in three statements; the middle one lies between the other two | `fbx_now` does not exist |
| 1.2 | A moved lease clock expires a lease with no wait | `an_expired_lease_is_taken_once_the_lease_clock_passes_it`: writer `a` with `MAX_LEASE`; the admin reads `clock_timestamp()` as `t0` and the lease row; `advance_lease_clock(MAX_LEASE)`; the lease row reads the same, and `public.fbx_now() >= t0 + MAX_LEASE` (a lower limit, so load cannot fail it); writer `b` connects at epoch + 1, `a`'s append is fenced | No helper; without it the lease is live and `b` is refused `held`. A helper that leaves the clock alone and writes the lease row instead (the way "Existing tool or standard considered" rejects) fails the two reads |
| 1.3 | Replacing the clock reaches sessions that already used it | `a_moved_lease_clock_is_seen_by_a_session_that_read_it_before`: `a` renews; the lease row is read; the clock moves past its lease; the lease row reads the same; `a`'s next renew is fenced. The same lease row before and after means only the moved clock can have fenced it | As 1.2 |
| 1.4 | A released lease is taken at once | `a_released_lease_is_taken_at_once_by_the_next_writer`: `a.release()`; the lease row reads `a`'s epoch, holder `a` and `-infinity`; then `b` connects at epoch + 1 with no wait | No `release`. An `fbx_release` that writes a finite past time fails the row read |
| 1.5 | A released writer is fenced | `a_writer_that_released_its_lease_cannot_write`: after release, the old epoch's raw `fbx_append` and `fbx_renew` fail `FB002` | No `fbx_release` |
| 1.6 | A release by a writer that lost its lease changes nothing | `a_release_after_a_takeover_is_fenced_and_leaves_the_new_lease`: clock moved, `b` takes over, `a.release()` is fenced, `b` still appends | No `release` |
| 1.7 | An unexpired lease is refused at once | Existing `a_live_lease_cannot_be_taken` (`:186`) stays green | Not new |
| 1.8 | No role but the owner can move the clock | `no_role_but_the_owner_can_replace_the_lease_clock`: the writer role's `CREATE OR REPLACE FUNCTION public.fbx_now()` fails with SQLSTATE 42501; so does that of a new login role the admin gave `CREATE` on schema `public` ("must be owner of function fbx_now"). Afterwards `pg_proc` still holds `public.fbx_now()` with the admin as owner and the migration's body | No `fbx_now`: the second role's statement creates the function, so its "denied" check fails. The writer role alone would not prove this: it has no `CREATE` on `public` (`V1__journal.sql:182`), so it is refused with or without the migration |
| 1.9 | A temporary function does not fool the lease | `a_temporary_fbx_now_does_not_fool_the_lease_check`: grant `TEMPORARY` as admin; the role creates `pg_temp.fbx_now()` returning a far time; the expired lease still fences | No `fbx_now`; the redefined functions do not exist |
| 1.10 | A stopped writer keeps its lease | `a_stopped_writer_does_not_release_its_lease` (`crates/fbx-server/tests/writer.rs`): stop a writer with a failed commit (a `BEFORE INSERT` trigger that raises), `release` is `stopped`, a new start is `held` | No `Writer::release` |
| 1.11 | A clean restart replays into the same engine with no wait | `a_released_writer_restarts_at_once_into_the_same_engine` (`writer.rs`), the release form of `a_restart_replays_the_journal_into_the_same_engine` (`:312`) | No `release`; the restart is refused `held` |
| 1.12 | `SIGTERM` and `SIGINT` release the lease | `a_terminated_exchange_releases_its_lease_and_the_next_starts_at_once` and `an_interrupted_exchange_releases_its_lease_and_the_next_starts_at_once` (`crates/fbx-api/tests/binary.rs`): signal, wait for exit 0, a second process is `serving()` with no `LEASE_GONE` wait | Today `SIGTERM` kills the process and `SIGINT` exits without a release, so the second start is refused `held` |
| 1.13 | A killed exchange keeps its lease | `a_killed_exchange_keeps_its_lease_until_the_lease_clock_passes_it` (`binary.rs`): `kill`, a second start exits `held`; after `advance_lease_clock(LEASE_GONE)` a third is `serving()` | No helper |
| 1.14 | A stop signal answers queued work `stopped` and releases | Section 3's 3.4 | |
| 1.15 | Clean restarts in the writer tests no longer wait on the lease | `grep -c 'sleep(PAST_LEASE)' crates/fbx-server/tests/writer.rs` counts only the tests the pull request names under item 7 | A count of removed waits, not a proof; 1.1 to 1.13 are the proof |
| 1.16 | Only the writer role can release | `a_role_that_is_not_the_writer_cannot_release_the_lease`: a login role with `CONNECT` alone calls `public.fbx_release` with the live epoch; it fails with SQLSTATE 42501 (permission denied), and the writer still appends | No `fbx_release`: the call fails with 42883 (no such function), not 42501 |
| 1.17 | The lease functions keep their rights and their fixed path | `the_lease_functions_keep_definer_rights_and_a_fixed_search_path`: for `fbx_check_lease`, `fbx_acquire`, `fbx_renew` and `fbx_release`, `pg_proc.prosecdef` is true and `proconfig` is `search_path=pg_catalog, pg_temp`; four rows | Three rows: `fbx_release` does not exist |
| 1.18 | A release after the lease lapsed is fenced | `a_release_after_its_lease_lapsed_is_fenced_and_changes_nothing`: `a` with `MAX_LEASE`; the clock moves by `MAX_LEASE`; no other writer starts; `a.release()` is fenced; the lease row reads as before the release (its expiry is not `-infinity`); `b` then connects at epoch + 1 | An `fbx_release` that checks the epoch alone releases here, so the test's `expect_err` on the release fails |

### Open questions

None.

## 2. Statement and transaction bounds become settings of `JournalDb`

The journal database's three time bounds become one setting, `JournalBounds`, given to
`JournalDb` once at connect. Production keeps today's values, and tests set their own. Today
they are constants read at their places of use, so a test of something else runs inside the real
2.5 s and 2 s bounds. A loaded box then trips them (issues #57 and #154).

### Every bound on the journal database today

| Bound | Value | Where it is read | Kind | Becomes |
| --- | --- | --- | --- | --- |
| `STATEMENT_BOUND` | 2,500 ms (`fbx-budget/src/lib.rs:92`) | `bounded()`, `tokio::time::timeout`, `db.rs:43-47`, at 19 call sites in `db.rs`; the error text in `IoError::unanswered`, `error.rs:59-66` | Client | `JournalBounds::statement` |
| `WRITER_TRANSACTION_BOUND` | 2,000 ms (`lib.rs:152`) | The role's `transaction_timeout` at install (`db.rs:25-27`, `:91`); the session value put back after a confirmation append (`db.rs:384`); the age of a blocker a takeover ends (`db.rs:976-977`) | Server | `JournalBounds::transaction`, for the session (`:384`, `:977`) and a new session `SET` after the lease is taken. The role default at install stays this constant |
| `LEASE_ACQUIRE_BOUND` | 8,000 ms (`lib.rs:162`) | The acquiring session's `transaction_timeout` (`db.rs:33-35`, `:146-151`) | Server | `JournalBounds::acquire` |
| `BLOCKER_GRACE` | 5,000 ms (`lib.rs:137`) | The wait before a takeover ends blockers (`db.rs:160`) | Takeover pace | Stays a constant |
| `ACQUIRE_POLL` | 250 ms (`lib.rs:139`) | The poll while ending blockers (`db.rs:165`) | Takeover pace | Stays a constant |
| `CONFIRMED_WITHIN`, `COMMIT_MARGIN` | 2,000 ms, 100 ms (`lib.rs:155`, `:158`) | `append_by`'s deadline and margin (`writer.rs:700-702`, in the call at `:696-703`) | A record format 2 rule (section 2) | Stays a constant: it is a rule, not a box bound |

Out of scope, named so none is missed. They are not `JournalDb`:

- `SESSION_BOUND` (`main.rs:1283-1289`), the API's own database sessions.
- `fbx_budget::LEASE_CONNECT_BOUND` (named `LEASE_CONNECT_TIMEOUT` at `main.rs:117`, used at
  `:1188-1193`), the binary's outer bound on connecting.
- `CONNECT_BOUND`, `INSTALL_BOUND`.

The design review cites `db.rs:148` as the 2 s transaction bound. That line sets the 8 s acquire
bound; the 2 s bound is at `:91` and `:384`.

### What changes

1. `fbx-io` gains `pub struct JournalBounds { pub statement: Duration, pub transaction: Duration,
   pub acquire: Duration }` with `JournalBounds::PRODUCTION`, built from the three `fbx_budget`
   constants. It is the one place their values are set.
2. `JournalDb::connect(url, holder, ttl)` keeps its signature and calls
   `JournalDb::connect_with(url, holder, ttl, JournalBounds::PRODUCTION)`. `main.rs:1190` keeps
   calling `connect`, so production runs on today's values. No environment setting is added:
   `fbx_budget::worst_gap` proves the lease budget with `STATEMENT_BOUND` (`lib.rs:349-359`), so
   production must not change it.
3. `connect_with` refuses, before it connects, with `IoError::invalid`:

   | Case | Why |
   | --- | --- |
   | Any bound under 1 ms | `0ms` turns a PostgreSQL timeout off, and `bounded` with zero fails every statement |
   | Any bound above `fbx_budget::MAX_LEASE` | No path needs more |
   | `transaction >= statement` | The server must end a stalled transaction before the client gives up (`lib.rs:150-151`; `fbx-budget/tests/budget.rs:115`) |

4. `JournalDb` keeps the bounds and uses them at every place in the table: `bounded` takes the
   statement bound, and `IoError::unanswered` names it. After the lease is taken, `connect_with`
   sets the session's `transaction_timeout` to `transaction`, in place of `RESET` (`db.rs:173`).
   `append_by` puts back `transaction`, and `end_stale_blockers` ages blockers by `transaction`.
   `JournalDb::bounds(&self)` returns them.
5. Behind `fbx-io`'s `test-util` feature: `JournalBounds::patient()`, with `statement = MAX_LEASE`,
   `transaction = acquire = MAX_LEASE / 2`, for tests of other behaviour; and `async fn
   JournalDb::timeout_ms_for_test(&self, setting) -> i64`, which panics if its read fails (a hard
   failure, not a skip) and reads `setting::bigint` from `pg_settings` on the writer's own session.
   The value is in milliseconds whatever text `SHOW` would print: on the pinned image (postgres
   17.6), after `SET transaction_timeout = '2s'` the row is `2000` with unit `ms` and `SHOW` prints
   `2s`; after `'2500ms'` it is `2500` and `SHOW` prints `2500ms` (run 2026-11-19).

What the writer does when a bound fires. It still stops on doubt; nothing here adds a retry.

| Bound fires | Error | Writer |
| --- | --- | --- |
| Statement (client) | `IoError::unanswered`, "the journal database gave no answer in N ms", N the set bound | A `WriterError` of the `Io` kind, not a refusal: the latch stays set, `is_stopped()`, the loop gates `Stopped` (`http.rs:2445-2449`), the process ends (`main.rs:1259`). The statement may have committed, which is why it stops |
| Transaction (server) | PostgreSQL ends the session ("terminating connection due to transaction timeout", issue #154), SQLSTATE 25P04, which `IoError` maps to fenced (`error.rs:81`). It fires before the statement bound in any wait the server sees, because `transaction < statement` | As above; the connection is closed, so every later statement fails too |
| Acquire (server) | The acquiring session ends; `connect_with` fails | The start fails; the binary exits |

### Timing literals

`check/timing_literals.py` scans `crates/*/src` except `fbx-budget`. It flags
`Duration::from_*(` or `Duration::new(` followed by a digit, a quoted number with a unit, an
`"FBX_*_MS"` default given as digits, and a `const` named `_MS`, `_SECS` and so on, set to a digit
(`timing_literals.py:6-9`). The settings fit as follows:

- Every production value comes from a named `fbx_budget` constant, so `fbx-io/src` gains no
  literal. `patient()` is built from `MAX_LEASE` by division.
- The SQL text is built with `format!("{}ms", ..)`, which the quoted-number rule does not match,
  because the quote is followed by `{`, not a digit (`interval`, `db.rs:37-39`, already does this).
- No environment default is added, so the `"FBX_*_MS"` rule is not touched.
- Tests are not scanned, but none adds a timing literal: they use `JournalBounds::patient()`, the
  production values, halves and whole multiples of `fbx_budget` constants, and `fbx_budget::TICK`
  for the one bound that fires on a paused clock (row 2.3).

### What does not change

The values in production. The role's install-time `transaction_timeout`. `BLOCKER_GRACE`,
`ACQUIRE_POLL`, the confirmation's bound, the API's `SESSION_BOUND`. Every record and byte.

### Existing tool or standard considered

| Tool | What it does (PostgreSQL 17 docs, "Client Connection Defaults") | Used today | Chosen |
| --- | --- | --- | --- |
| `statement_timeout` | "Abort any statement that takes more than the specified amount of time." The session survives | `main.rs:1286`, API sessions only | No for the journal: a takeover needs the old session's transaction ended, and an aborted statement leaves its transaction open |
| `lock_timeout` | "Abort any statement that waits longer than the specified amount of time while attempting to acquire a lock" | `main.rs:1286`; `check/docker_smoke.sh:116` | No: a writer must not give up a lock wait silently; the transaction bound covers the wait |
| `idle_in_transaction_session_timeout` | "Terminate any session that has been idle ... within an open transaction" | No | No: it misses a transaction that is busy, not idle |
| `transaction_timeout` (new in 17) | "Terminate any session that spans longer than the specified amount of time in a transaction", explicit or implicit | `db.rs:91`, `:148`, `:384`, `:388` | Kept: it ends the whole session, idle or busy, which is what a takeover needs |
| `tokio::time::timeout` | Client bound on a future, tokio 1.54.1 (`Cargo.lock:3099-3100`) | `db.rs:44` | Kept; `tokio-postgres` 0.7.18 (`Cargo.lock:3126-3127`) has no per-statement timeout of its own |
| PR #82's `lookup_bound` pattern | A setting the server fills from `fbx_budget` | `http.rs:117`, `main.rs:1067` | Followed. `JournalDb::with_segment_body_max` (`db.rs:196-202`) is the same crate's precedent for a checked setting |

PostgreSQL version: 17.6 (`ci.yml:21`). The doc lines were read from postgresql.org's version 17
page on 2026-11-18. Nothing is hand-rolled.

### Done when

Tests in `crates/fbx-io/tests/db.rs` unless named.

| # | Rule | Test | Fails without the code because |
| --- | --- | --- | --- |
| 2.1 | `connect` runs on the production bounds | `a_journal_session_runs_under_the_production_bounds_by_default`: `bounds() == JournalBounds::PRODUCTION`, and `timeout_ms_for_test("transaction_timeout")` is `WRITER_TRANSACTION_BOUND`'s milliseconds | No `bounds()` or `timeout_ms_for_test` |
| 2.2 | A set transaction bound is the session's own, before and after a confirmation append | `a_set_transaction_bound_is_the_sessions_own_and_survives_a_confirmation_append`: with `patient()`, `timeout_ms_for_test` gives it after connect and after `append_by`. `a_transaction_bound_under_productions_is_the_sessions_own`: connected with `transaction = PRODUCTION.transaction - TICK` and production's other two bounds, `timeout_ms_for_test` gives 1,950. The only statement run under that bound is the read of `pg_settings`; it has 50 ms less than any statement has in production | Today `RESET` gives the role's 2 s, and `append_by` puts back the constant. A build that sets the larger of the set bound and the constant passes the first test and fails the second with 2,000 |
| 2.3 | A set statement bound ends the wait at its own length and is named | Two tests. `a_wait_past_its_bound_ends_at_that_bound` (in `crates/fbx-io/src/db.rs`, on tokio's paused clock; `fbx-io`'s dev dependency on tokio gains the `test-util` feature for it, as `fbx-api`'s has): `bounded(TICK, ..)` around a future that never ends gives `unanswered` naming `TICK`'s milliseconds, and the paused clock has moved by at least `TICK` and by less than twice `TICK`. `a_statement_past_its_set_bound_fails_with_no_answer_naming_that_bound`: through the stalling proxy (`:968`), connected with `statement = PRODUCTION.statement * 2` (5 s) and `transaction = PRODUCTION.transaction * 2`. The test times `tail()`: the error is `unanswered`, names the set bound's milliseconds, and came no sooner than the set bound. The proxy never answers, so load can only make the error later; the test's own outer wait is `PRODUCTION.statement * 8` | The message names 2,500 ms and the bound cannot be set. A build that waits `PRODUCTION.statement` and prints the set bound fails the second test's time check. A build whose `bounded` waits the longer of its bound and the constant passes the second test and fails the first: its paused clock moves by 2,500 ms. Neither check races real time |
| 2.4 | Bounds out of range are refused before connecting | `journal_bounds_out_of_range_are_refused_before_connecting`: zero, under 1 ms, above `MAX_LEASE`, `transaction == statement` and `transaction > statement` each give `IoError::invalid`, and the lease row is untouched. One more case, a zero statement bound, names a closed port (`127.0.0.1:1`) and still gives `IoError::invalid` | No check. A build that connects first and checks second passes every case but the closed port, where the connect fails first and the error is not `invalid` |
| 2.5 | A takeover's blocker age follows its own transaction bound, and its acquire runs no shorter than its own acquire bound | Both tests use the same blocker, a session in an open transaction that holds an expired lease row, and the same `acquire` bound, `LEASE_ACQUIRE_BOUND * 2` (16 s). `a_takeover_leaves_a_blocking_session_younger_than_its_own_transaction_bound`: the contender has the transaction bound from `patient()`. Its connect fails, and the time from just before the connect to the error is at least the acquire bound: the server cannot end the wait early, and the timed span contains the server's. The blocker's session is still alive, and the lease row is unchanged. An outer wait of `LEASE_ACQUIRE_BOUND * 4` turns a hang into a failure. `a_takeover_ends_a_blocker_older_than_its_transaction_bound_whatever_its_statement_bound`: the contender has `statement = MAX_LEASE` and `transaction = BLOCKER_GRACE * 2` (10 s). The blocker's transaction is about 7.5 s old at the first check (`PAST_SHORT` plus `BLOCKER_GRACE`), so that check or a later one ends it once it is 10 s old, about 8 s before the acquire bound, and the contender takes the lease | Today the age is always 2 s. The blocker is already `BLOCKER_GRACE` (5 s) old at the first check (`db.rs:160-166`), so today's code ends it and the contender takes the lease. A build whose acquire runs on the 8 s constant fails the first test's time check, unless its connect took 8 s more. A build that ages blockers by the statement bound fails the second test. A build with a fixed age would need that age above the blocker's age at 16 s for the first test and below it for the second. A build that ages by twice the transaction bound fails the second test: the blocker would be 20 s old only after the acquire bound. The row does not pin the age to the bound itself: a build that ages by half the bound passes both. Nor does it prove an upper limit on the acquire tighter than the outer wait: a build whose acquire runs between 16 s and 32 s passes |
| 2.6 | A fired transaction bound stops the writer | `a_writer_whose_transaction_bound_fires_stops` (`crates/fbx-server/tests/writer.rs`): the writer connects with `transaction = PRODUCTION.transaction * 2` and the other bounds from `patient()`, and starts; `timeout_ms_for_test("transaction_timeout")` is that bound's milliseconds. Then an admin session takes the lease row `FOR UPDATE`, and the writer renews. The lock comes after the start: taken before, the start's own first renew would wait on it. The error is the database's session end (`is_fenced`), not `unanswered` and not a refusal, and `is_stopped()` is true. The statement bound cannot be the one that fires here: the server ends the session first. Its own proof is 2.3, where the proxy keeps the statement from the server | The bound cannot be set, so the test does not compile. A build that leaves the session on the role's default (`db.rs:91`) fails the milliseconds check with 2,000; the stop alone would not prove the setting, because the role's 2 s default ends the same wait. The bound is twice production's, not `TICK` as this row first had it: under `TICK` a loaded box could end the session during the start's own statements |

### Open questions

None.

## 3. The service loop: a fixed order, and a wake-up made by the clock

The service loop polls in a fixed order (stop, then the clock's wake-up, then one request) and
the injected clock, not tokio's timer, says when the next step is due. Today `run`
(`crates/fbx-api/src/http.rs:2361`) waits in an unbiased `tokio::select!` (`:2376`) between the
next command (`:2377`) and `tokio::time::interval(TICK)` (`:2370`, `:2437`). When both are ready
it picks one at random, and the tick follows the runtime's wall time, which a `ManualClock` test
cannot hold or move. Issue #147 traced a `503 resuming` flake to that random order.

### What changes

1. **The clock makes the wake-up.** The `Clock` trait (`clock.rs:41`) gains
   `fn wake_at(&self, at: Duration) -> impl Future<Output = ()> + Send`. The future is ready once
   `monotonic() >= at`. It has no default, so each clock says how it wakes:

   | Clock | `wake_at` |
   | --- | --- |
   | `SystemClock` | `tokio::time::sleep_until(Instant::from_std(started + at))`, the runtime timer at the clock's own time (`started`, `clock.rs:173`). The sum is `started.checked_add(at)`; on `None` (past `Instant`'s range) the future is `std::future::pending()`, so it never wakes and never panics |
   | `ManualClock` | Ready at once if `monotonic() >= at`; otherwise it waits until `advance` (`clock.rs:117`) moves the clock to `at` or past it. It gains a `tokio::sync::Notify` (`Notify::const_new()`, so `new` stays `const`); `advance` calls `notify_waiters()` after it moves the time. `wake_at` registers its `notified()` future (`Notified::enable`) before it reads the time, so an `advance` between the read and the wait is not lost. Any number of waiters may wait at once |
   | `Arc<T>` | Delegates (`clock.rs:75`) |
   | Test clocks in `tests/service.rs` (`:1041`, `:1310`, `:1677`, `:2150`, `:2265`) and `tests/budget.rs:162`; with `Arc` (`clock.rs:75`), `ManualClock` (`:141`) and `SystemClock` (`:305`) these are all nine `impl Clock` | Each one that wraps a clock delegates to it. `RealClock` (`:1677`) wraps none and owns its start, so it does as `SystemClock` |

2. **One turn of the loop**, in this order:

   | Step | Does |
   | --- | --- |
   | 1. Yield | `tokio::task::consume_budget().await`. It is needed because a queue that never empties must not starve the runtime's other tasks: `try_recv` does not draw on tokio's coop budget, and a read such as `journal_head` is handled with no await (`http.rs:2915-2917`), so without it a full queue never gives the thread back. It comes first so that a stop set while the loop yields is read by step 2 before any step or request |
   | 2. Stop | If section 1's stop signal is set: close the command channel; answer every pending answer and drain the queue, each `Fail::Stopped`; set the gate to `Stopped`; release if the loop is running, and not if it has stopped (section 1, item 4's table); send the end result; end |
   | 3. Wake | "The loop has stopped" means today's one flag: a step failed (`:2437-2442`) or the writer's latch is set (`:2445`). It is not the latch alone, which section 4 lets a refusal clear. If `clock.monotonic() >= next_wake` and the loop has not stopped: `service.step()`, as today's tick branch (`:2437-2442`). If the stop signal is set when the step returns, the turn goes to step 2 and takes no request. Then `next_wake = clock.monotonic() + TICK`, read after the step ends. A stopped loop skips this step and leaves `next_wake` as it is |
   | 4. Requests | Take at most `REQUESTS_PER_TURN` queued command (`try_recv`) and handle it as today's command branch (`:2377-2435`), even if the wake is due again. A closed channel (`Disconnected` here, `None` in the wait) ends the loop with no release, as today (`:2378`) |
   | 5. Bookkeeping | Unchanged (`:2444-2464`) |
   | 6. Wait | Only if steps 3 and 4 did nothing: `tokio::select! { biased; stop, clock.wake_at(next_wake), rx.recv() }`. The wake branch is on only while the loop has not stopped, as today's `if !stopped` (`:2437`); else a stopped loop would find a due wake at every turn and never wait. A branch that is off still has its future built, but never polled (tokio 1.54.1 `src/macros/select.rs:29-31`, `:40-41`), so `wake_at` may be called and its future dropped. A stop or a wake is handled by the next turn's step 2 or 3. A command the wait received is handled at once, as step 4, and is that turn's one request: the biased wait polled the stop and the wake first and found neither ready. No received command is ever dropped or put back |

   `next_wake` starts at the clock's `monotonic()` when the loop starts, so the first turn steps
   at once, as tokio's first tick does today.

3. **The cap.** `fbx_budget::REQUESTS_PER_TURN: usize = 1`. At the cap the loop goes back to
   step 1, so a due stop or wake is checked before the next request. How it was chosen:

   - A seal waits at most one request after its wake is due, plus the step or request in progress
     when it came due. Any larger cap adds that many requests to every late seal.
   - Requests are not starved either. Every turn takes one queued request after its step, even
     when the wake is due again at once, as on a box where each step outlasts `TICK`.
   - Batching would gain nothing. Today the loop already handles one command per pass and runs its
     bookkeeping after each (`:2444-2464`). The pilot has four seats (spec 1m section 1).

4. **The cadence.** The next wake is `TICK` after the step ends, on the injected clock. Today's
   `interval` uses tokio's default `MissedTickBehavior::Burst`. After a stall that fires every
   missed tick back to back, and most of those steps do nothing. A step still catches up every
   missed scheduled time itself (`SKIPS_PER_STEP`, `service.rs:1792`), so nothing is lost.
5. **The queue size becomes a setting** so a test can fill it. `fbx_budget::REQUEST_QUEUE: usize
   = 1_024` replaces the literal at `http.rs:1944`. `AppConfig` gains `request_queue: usize`
   (beside `lookup_bound`, `http.rs:117`), which `main.rs`'s `app_config` (`:1055`) sets to
   `REQUEST_QUEUE`. `App::start` refuses 0, beside its rate checks (`check_rate_config`,
   `http.rs:1603`): a channel of capacity 0 panics.
6. **Test-only hook:** `App::queued_for_test() -> usize`, behind `test-util`. It returns the
   commands waiting in the queue (`max_capacity() - capacity()` of the sender; tokio 1.54.1
   `src/sync/mpsc/bounded.rs:1567`, `:1614`). It reads; it does not steer the loop. A second hook,
   `App::request_turns_for_test() -> Vec<(u64, u64)>`, also behind `test-util`, gives one pair for
   each request the loop took in step 4 or step 6: the turn's number (a count that rises by one at
   the top of each turn, after step 2) and the number of scheduled steps (step 3) run so far. It too
   only reads.
7. **The writer's lease in `tests/http.rs`.** A step is what renews the writer's lease
   (`service.rs:1118`), and a step now runs only when the injected clock reaches its wake. Under a
   `ManualClock` that stands still no step runs, so a lease counted in real time lapses. On the new
   loop three tests that hold their clock still for longer than the fixture's 5 s lease failed every
   time: `a_retry_after_the_sign_in_bound_sends_no_second_open`,
   `concurrent_first_sessions_for_one_identity_open_it_once_and_the_rest_answer_opening_at_once` and
   `every_fenced_call_rejects_a_missing_stale_or_expired_lease`. The fixture's default lease
   (`parts()`) becomes `fbx_budget::MAX_LEASE`, so no test's result depends on how long the box
   takes while its clock stands still. With that default 19 of the 224 tests failed, each because it
   waits for the lease to end; those 19 name the 5 s lease in their own set-up (16 places) and
   behave as before. No assertion, wait or bound changes. Two of the 19 serve their app on a
   `ManualClock` and so still hold a 5 s lease under a clock that can stand still:
   `address_requests_is_unavailable_once_the_lease_lapses_within_its_turn` and
   `address_waiting_for_archive_is_pending_after_recovery`. A third,
   `journal_returns_launch_hash_mainnet_and_rails`, holds its 5 s lease on a `SystemClock`
   (`tests/http.rs:14624-14626`). Production does not change: `SystemClock::wake_at` sleeps on
   real time (`clock.rs:350-355`), so a step, and its lease check, still comes due `TICK` after the
   last one ends (the check renews once a third of the lease has passed, row 3.10), and the wake
   for it comes no sooner than that time and within `WEDGED` (row 3.11).

What changes for issue #147: after a stall the step runs before the queued requests, so missed
times are journaled first. `resuming` then comes only from a backlog of more than
`SKIPS_PER_STEP` times, as #147's "possible follow-up" asked.

### What does not change

`TICK` (50 ms), `SKIPS_PER_STEP`, `ARCHIVE_EVERY` and every rule in `Service::step` and
`Service::handle`. A request still seals a passed time first (`service.rs:1147-1175`), so no
request joins a batch whose time has gone, whatever the loop's order. Every record and byte. The
review's idea of a certification setting that pauses scheduled seals is not part of this section.

### Existing tool or standard considered

| Tool | Version and documentation | Used today | Chosen |
| --- | --- | --- | --- |
| `tokio::select!` with `biased;` | tokio 1.54.1, `src/macros/select.rs:63-70`: "By default, `select!` randomly picks a branch to check first ... adding `biased;` ... will cause `select` to poll the futures in the order they appear from top to bottom". The same doc (`:75-80`) warns that fairness is then the caller's job, and to put the shutdown future first | Nowhere: `grep -rn biased crates` finds nothing | Yes, for the wait in step 5. The fixed turn and the cap give the fairness the doc asks for |
| `tokio::time::Interval` and `MissedTickBehavior` | `src/time/interval.rs:11`, default `Burst` | `http.rs:2370`; `main.rs:955`, `:978` use `Skip` | No for the loop: it follows the runtime's clock, not the injected one |
| `tokio::sync::watch` for the stop signal | tokio 1.54.1, `sync` feature (`crates/fbx-api/Cargo.toml:44`) | `http.rs:1961-1964` | Yes |
| `tokio::sync::Notify` for the `ManualClock`'s wake | tokio 1.54.1 `src/sync/notify.rs`: `const_new` (`:505`), `notify_waiters` (`:740`), which wakes only waiters already registered, and `Notified::enable` (`:1003`), which registers one without awaiting | No | Yes, in the test clock only |
| `tokio_util::sync::CancellationToken` | tokio-util 0.7.20 is in `Cargo.lock:3162-3163` through other crates; `fbx-api` does not depend on it | No | No: `watch` already does the job |

Not confirmed: that `std::task::Waker::noop()` is stable on the pinned toolchain 1.96.0 (stable
since Rust 1.85, from memory). Test 3.5 relies on it; its first run must prove it, else it uses a
hand-made no-op waker.

### Done when

Tests in `crates/fbx-api/tests/http.rs`, where the `App` tests with a `ManualClock` live, unless
named. Each runs with `JournalBounds::patient()` (section 2) and a lease of
`fbx_budget::MAX_LEASE`, unless its row names another lease, so no real bound or lease can fire
while the loop is held. No test sleeps, but for rows 3.10, 3.11 and 3.14: each waits real time its
check needs, a renewal's due time, a clock's age or a lease's lapse.

How a test holds the loop with no product hook: as the database owner it adds a `BEFORE INSERT ...
FOR EACH STATEMENT` trigger on `public.journal` that takes `pg_advisory_xact_lock(k)`. It holds
`k` in its own session and sends one write. It waits for the writer to show as waiting on that lock
in `pg_locks`, polling with `tokio::task::yield_now()`, not a sleep. Committing the test's session
lets the loop go. This is issue #147's stall, turned into an event the test controls.

| # | Rule | Test | Fails without the code because |
| --- | --- | --- | --- |
| 3.1 | After a stall, the missed times are journaled before any queued request, and no queued request is answered `resuming` | `missed_times_are_journaled_before_any_queued_request_after_a_stall`: `request_queue = 8`. Twenty rounds, each: hold the loop, fill the queue to 8 orders (`queued_for_test`), advance the `ManualClock` past two scheduled times T1 and T2, let go, wait for the 8 answers. In every round all 8 orders are accepted, none is answered `503 resuming`, and the records for T1 and T2 come before every queued order's record | Today the order is random and the tick is the runtime's. An order taken first finds two times passed and is refused `503 resuming` (`Progress::Behind`, `service.rs:1784-1787`, `:1163`), which is issue #147. A round passes only if the tick wins, at most half the time, so all 20 pass by chance at most once in 2^20 runs. The round needs two passed times: with one, an order seals the passed time itself (`service.rs:1147`, `:1774-1781`) and the test would be green on today's code. The new loop passes every round by its order, not by chance |
| 3.2 | A wake due at every turn still lets one request through each turn | `a_wake_due_at_every_turn_still_takes_one_queued_request_each_turn`: a test clock wrapping `ManualClock` moves `monotonic()` on by `TICK` at every read, so step 3 finds a wake due at every turn. With 8 requests queued behind a held loop, `App::request_turns_for_test()` gives 8 pairs whose turn numbers each rise by exactly one and whose step counts each rise by exactly one: an equal pair of turns means a turn took two requests, a gap means a turn took none, and a step count that stands still means a turn skipped its due wake. Tokio time is not paused: a paused runtime moves its time on whenever it waits for the database, which fires the journal's bounds at once (measured: `Writer::start` fails with "the journal database gave no answer in 3600000 ms") | The hook and the turn order are new. A count added to today's loop would not pass: its tick is the runtime's interval (`http.rs:2370`), one step each 50 ms of real time whatever the clock reads, so its step count rises by exactly one at each of 8 requests in a row only if every request happens to take one tick of real time. `wake_at` calls cannot count turns: step 6 runs only when steps 3 and 4 did nothing |
| 3.3 | The loop steps only when the clock reaches its wake | `the_loop_steps_once_per_clock_wake`: a clock that wraps a `ManualClock`, moves `monotonic()` on by one microsecond at every read, and counts the distinct times the loop passes to `wake_at`. Each step sets a new wake, so each step adds one distinct time; the wait after a write asks for the same time again and adds none. Advance it by `TICK` 50 times, each time waiting until the count rises; with one write between advances, the count ends at exactly 50 more than it began. The drift cannot make a wake due by itself: a `TICK` is 50,000 reads away | No `wake_at`, so it does not compile. With `wake_at` alone and today's loop, the runtime's timer adds a step every 50 ms of real time; the moving clock gives each such step its own wake time, so the count runs past 50 (measured with today's interval added back as a branch: 79 against 54). On a clock that stands still that extra step sets the same wake time again and the count cannot see it |
| 3.4 | A stop is taken before queued requests and releases the lease | `a_stop_signal_with_a_full_queue_ends_the_loop_before_any_queued_request`: hold, fill to 8, call `App::shutdown()`, let go. No queued request's record is in the journal, every queued call answers `stopped`, and a new `JournalDb::connect` succeeds at once | No stop signal or release (section 1) |
| 3.5 | A `ManualClock` wakes a waiter at its time and not before | `a_manual_clock_wakes_a_waiter_at_its_time_and_not_before` (`crates/fbx-api/tests/service.rs`): poll `wake_at(t)` once with a no-op waker after `advance` to just before `t` (pending), and again after `advance` to `t` (ready) | No `wake_at` |
| 3.6 | Every existing `http.rs`, `service.rs` and `binary.rs` test stays green | The suites as they are, but for the lease an `http.rs` test's set-up names (item 7); tests that drive the loop with a ticker task (for example `tests/http.rs:1027-1032`) still advance the clock | Not new |
| 3.7 | A request queue of zero is refused at start | `a_request_queue_of_zero_is_refused_at_start`: `App::start` with `request_queue = 0` returns an error that names the setting | No `request_queue` |
| 3.8 | A stopped loop waits, and stays alive | `a_stopped_loop_never_polls_the_clocks_wake_and_stays_alive`: stop the writer with a failed commit. A counting clock wraps each future `wake_at` returns and counts its polls. Three later requests are each answered `stopped`; the poll count does not rise; and `App::loop_ended_for_test()` (new, test-util: true once the end result's sender has sent or is gone) is false | No `wake_at`. A loop that kept the wake branch on would poll it at every turn. A loop that ended when the writer stopped would also answer `stopped` and poll nothing, so the test checks it is alive |
| 3.9 | A stop that arrives during a scheduled step takes no queued request | `a_stop_during_a_scheduled_step_takes_no_queued_request`: an admin session holds the lease row `FOR UPDATE`, so the step's append waits (bounds from `patient()`). Queue one order, call `shutdown`, then let the admin go. The order is answered `stopped`; the journal holds the step's record and no record of the order; `shutdown` returns `Ok` | No `shutdown`. A loop that reads the stop signal only at the top of a turn journals the order |
| 3.10 | A step renews the writer's lease | `a_step_renews_the_writers_lease` (`crates/fbx-api/tests/service.rs`): a service whose writer holds a 15 s lease (`LEASE * 3`). The test reads `public.lease.expires_at`, then calls `step()` at short gaps until `expires_at` is later than that first reading; it gives up when a step fails. The renewal is due a third of the lease after the last one, so the test takes about 5 s and a stall would have to last 10 s to end the lease first | Not new behaviour, so the proof is a mutation: a `step` without its `keep_lease` never moves `expires_at`, and the test ends when the lease is gone. Before this row no test failed that mutation: the two `..._once_the_lease_is_gone` tests stayed green on it (measured) |
| 3.11 | A `SystemClock` wakes a waiter at its time, within `WEDGED`, and not before | `a_system_clock_wakes_a_waiter_at_its_time_and_not_before` (`crates/fbx-api/tests/service.rs`, plain `#[tokio::test]` on real time): after the clock is built the test waits `WEDGED` of real time, so the clock has aged before `at = monotonic() + TICK` is read. Polled once at once, `wake_at(at)` is pending, unless the clock already reads `at` or later (a stall of `TICK` between two reads). Then it is ready within `fbx_budget::WEDGED`, and once ready, `monotonic() >= at`. `WEDGED` is the age at which the gate already refuses a loop's answers as wedged (`http.rs:2392`) | Not new behaviour, so the proof is a mutation. A wake that never comes (`std::future::pending()`) fails with "the waiter wakes within WEDGED: Elapsed(())". A wake that is always ready fails the first poll with "before its time the waiter still waits: ready at 5.001292572s, due at 5.051291078s". A wake that treats its time as a delay from now (`tokio::time::sleep(at)`) sleeps `WEDGED + TICK` and fails with "the waiter wakes within WEDGED: Elapsed(())"; in production it would sleep the uptime plus `TICK`, so the lease would lapse on an idle exchange. Before this row no test failed the first mutation: the loop also steps on a turn a request starts. Without the wait first, the test passed the third (measured): on a new clock `at` is about `TICK` either way. Not caught: a wake that comes late but inside `WEDGED` (say `TICK * 50` after its time) passes. The bound stays at `WEDGED`, because a tighter limit on real time fails a correct build on a loaded box |
| 3.12 | `shutdown` after the writer stopped fails with the stop, and a second call gives the same | `a_shutdown_after_the_writer_stopped_fails_with_the_stop_and_a_second_call_gives_the_same`: the writer stops on a failed commit, as in 3.8. `shutdown()` gives `Err` starting with `"the writer stopped: "`, and a second call gives the same `Err` | Not new behaviour, so the proof is a mutation. Without the stopped-writer guard in `finish` (`http.rs:2637`) the loop tries the release, `Writer::release` refuses the stopped writer (row 1.10), and the test fails with `Err("the lease was not released: the writer has stopped")` |
| 3.13 | A stop set while the loop yields takes no further request | `a_stop_set_while_the_loop_yields_takes_no_further_request`: plain `#[tokio::test]` (one thread), `request_queue = 256`, a `ManualClock` that stands still after the first step. 256 tasks each queue one `journal_head`, which the loop handles with no await, so the loop gives the thread back only at step 1's yield. The first read's task runs at that yield: it records that reads are still queued and the length of `request_turns_for_test()`, calls `shutdown()`, and records the length again. `shutdown` is `Ok` and the two lengths are equal | With the yield after the stop check, the turn that yielded takes one more read: the lengths were 130 and 129 in 20 of 20 runs. The right order gives equal lengths at whatever point the loop yields; the "still queued" check proves the task ran inside a full queue and not at the empty queue's wait |
| 3.14 | `shutdown` after the lease lapsed under a running writer fails with the stop and writes no release | `a_shutdown_after_the_lease_lapsed_under_a_running_writer_fails_with_the_stop_and_writes_no_release` (`tests/http.rs`, set up as `address_requests_is_unavailable_once_the_lease_lapses_within_its_turn`): a 5 s lease on a `ManualClock` that stands still after the first step, so no step renews it. The test waits the lease's 5 s of real time, the least the lapse needs, then sends one `journal_head`, whose turn's bookkeeping sets the gate `Stopped` for the lapsed lease (`http.rs:2606-2607`) while the writer still runs; `App::stopped()` proves that gate. `shutdown()` gives `Err` starting with `"the writer stopped: "`, and the lease row's `expires_at` is not `'-infinity'` | Not new behaviour, so the proof is a mutation. Without `\|\| lapsed` in the guard in `finish` (`http.rs:2637`) the loop tries the release, and the test fails with `Err("the lease was not released: this writer's lease has expired or been taken over")`. Row 3.12 stays green on that mutation (measured): there the writer's own stop meets the guard first. The `Err` text is the check that catches the mutation. The `expires_at` check holds on that mutation too: `fbx_release` itself refuses a lapsed lease before it writes (`V18__lease_clock_and_release.sql:62-63`, row 1.18), so "writes no release" rests on the database's own check, not on the guard |

### Open questions

None.

## 4. The writer's stop latch: one guard, cleared only by a refusal raised before any change

Every place that sets the writer's stop latch goes through one guard. The guard clears the latch
on success, and on a refusal raised before any change. It stays set on every other error, a
failed commit included. Today `Writer::handle` sets the latch (`writer.rs:457`) before
`self.book.request(...)?` (`:459`) and clears it only after the commit (`:466`). So a refusal from
`Book::request` leaves the writer stopped for good, and the process ends (`main.rs:1259`).
`custody_call` already clears it for a refusal (`writer.rs:2019-2022`).

### The guard

In `writer.rs`, private:

| Item | Does |
| --- | --- |
| `#[must_use] struct Latch(())` | Proof that the latch is set. Not `Clone` or `Copy`. It has no `Drop`: dropping it leaves the writer stopped, which also covers a dropped future, as today (`writer.rs:96-98`) |
| `fn latch(&mut self) -> Latch` | Sets `stopped = true`; the only place that does |
| `fn unlatch(&mut self, latch: Latch)` | Clears it after success |
| `fn unlatch_refused(&mut self, latch: Latch, e: WriterError) -> WriterError` | Clears it if `e.is_refused()`; returns `e` either way |
| `WriterError::after_change(e)` (`error.rs`) | A refusal becomes an `Unexpected` error with the detail `refused after a change: ...`; any other error is unchanged. Used at every site in the audit where a refusal can come after a change |

The rule: a call clears the latch through `unlatch_refused` only at a boundary where the audit
below shows every refusal is raised before any change. Every other error leaves it set. An input
error (`is_input`) is not cleared by the guard. Every input check runs before the latch is set:
`in_range` (`writer.rs:447`), `price_in_range` (`:484`), `check_number` in `clock_sample`
(`:943-944`), and `published_page` (`:823-825`), which never sets it.

### Every place that sets the latch today

`grep -n 'self.stopped = true' crates/fbx-server/src/writer.rs` gives 17 lines. Each becomes:

| Line | Method | Refusal exit after it today | With the guard |
| --- | --- | --- | --- |
| 457 | `handle` | None: a refusal leaves it set (the bug) | `latch` before `Book::request`; its error through `unlatch_refused`; commit errors leave it set |
| 489 | `seal` | None | `latch` / `unlatch` |
| 513 | `outcome` | None | `latch` / `unlatch` |
| 559 | `archive_noting`, on a fenced or integrity error | None; never cleared | `latch`, never cleared |
| 565 | `archive_noting`, around `renew_now` | None | `latch` / `unlatch` |
| 666 | `confirm` | Cleared at 671, 693 and 706 | Each of the three through `unlatch_refused`. So is the `ok_or_else(stale)?` at 700-701, which today returns a refusal with the latch still set |
| 747 | `custody_lease` | None | `latch` / `unlatch` |
| 760 | `renew` | None | `latch` / `unlatch` |
| 850 | `finals_since` | None | `latch` / `unlatch` |
| 894 | `snapshot`, on an integrity breach | None; never cleared | `latch`, never cleared |
| 898 | `snapshot`, around the commit | None | `latch` / `unlatch` |
| 992 | `seals_skipped` | None | `latch` / `unlatch` |
| 1038 | `check_at` | None | `latch` / `unlatch` |
| 1048 | `journal` | None | `latch` / `unlatch` |
| 2016 | `custody_call` | Cleared on any refusal at 2020 | `latch`; the call's error through `unlatch_refused` |
| 2052 | `adjust_house` | None | `latch` moves before `Book::adjust_house` (`:2048`); its error through `unlatch_refused` |
| 2078 | `change_limits` | None | `latch` moves before `Book::change_limits` (`:2074`); its error through `unlatch_refused` |

Why the last two move: today their book call swaps in the new ledgers (`book.rs:714`, `:734`)
before the latch is set. Then `tx.first().ok_or_else(..)?` (`writer.rs:2049-2051`, `:2075-2077`)
could fail with the book changed and the writer running. That is unreachable, because the push
before it succeeded, but every book change belongs under the latch.

### The audit

For every place under a guarded call that can return a refusal, the table says whether any state
changed before it. "Book" means a field of `Book` or of the `Ledgers` it owns. All reads through
`Book::custody()` are immutable by type: it returns `&Ledgers` (`book.rs:483-487`).

**Under `handle` (`Book::request`, `book.rs:1682`).**

| Site | Refusal | Changed before it | Evidence |
| --- | --- | --- | --- |
| `book.rs:1688-1690`, `require_pilot_state` (`:489-496`) | "mainnet custody state is not implemented", for every request but `OpenAccount` and `Place` on a mainnet journal | No | The first statement of `request`; `tx.next()` at `:1691` only reads |
| `book.rs:1765-1767`, `faucet` | "the faucet is unavailable on mainnet" | No | First statement of `faucet`; unreachable, since `require_pilot_state` refuses a faucet first |
| `book.rs:1821`, `self.custody()?` in `place` | "a custody record before record format 2" | No | Unreachable: inside `is_some_and(Ledgers::is_mainnet)` (`:1815`) |
| `book.rs:1821`, `order_accepted_check` (`ledgers.rs:1103-1116`): `require_enrolled` (`:1057-1063`) and a closing rail (`:1105-1114`) | "a mainnet action by an account that is not enrolled"; "an order accepted while a rail is closing" | No | Runs on `probe`, a clone of the engine (`book.rs:1816`), before the real `engine.place` (`:1825`). Only `engine.remembered` (`:1812`) runs before, and it reads |
| After the first change in each arm (`engine.open_account` `:1693`, `engine.faucet` `:1782`, `engine.place` `:1825`, `engine.cancel`, `modify`, `cancel_all`) | None | — | After the change only `tx.push` (a `JournalError`), `balances` (`Unexpected`, `:995-1027`) and `ledgers.draw` (`Unexpected` through `add`, `ledgers.rs:1905-1911`, `:926-929`) can fail |
| `commit` (`writer.rs:2084-2096`) | None | — | `conserved` (`Unexpected`), `check` and `append` (`Io`) |

**Under `custody_call` (`writer.rs:2009-2030`).** In every book method below, the checks run
through `custody()` before the first change. The first record goes into the `Tx` before the first
change, except where a `next` copy is used.

| Method | Refusals before its first change | First change | Refusal after a change | Evidence |
| --- | --- | --- | --- | --- |
| `address` | Account, `check_address` | `ledgers.bind` (`book.rs:522-524`) | None; `bind` returns nothing | `book.rs:500-526` |
| `house_address` | Mainnet, `check_house_address`, unknown asset | `add_house_address` (`:555-557`) | None | `book.rs:529-559` |
| `credit_with` (`credit`, `credit_from`, a pilot deposit) | `classify`, `claimed_deposit`, `credit_policy` | `engine.credit_*` for a credit (`:643-647`); else `ledgers.dispose` (`:655`) | **Yes**: `dispose` refuses "an amount of our asset past 2^126" (`ledgers.rs:4133-4135`) after the engine credit. Unreachable: a journaled amount above 2^126 does not decode (`crates/fbx-journal/src/custody.rs:642-644`, `:697-701`), `units` (`ledgers.rs:29-33`) passes only an amount that fits, and `credit_with` stops on `None` first (`book.rs:640-642`) | `book.rs:601-672` |
| `key_event` | All, on `next` | `self.ledgers = Some(next)` (`:693`), its last statement | None | `book.rs:674-696` |
| `adjust_house`, `change_limits` (now guarded) | All, on `next` | The swap (`:714`, `:734`), the last fallible statement | None | `book.rs:699-741` |
| `cursor` | `cursor_check` | `cursor_moved` (`:763`) | None; it returns nothing | `book.rs:743-766` |
| `reconcile` | `reconcile_check` | `reconciled` (`:825`) | None | `book.rs:777-832`, `ledgers.rs:4412-4418` |
| `pilot_inventory` | All, on `next`, with a separate `probe` `Tx` | The swap (`:438`) | **Yes**: `self.custody()?` (`:440-441`, unreachable, the ledgers are `Some`), and `resolution_settles` (`:442`). It refuses through `withdrawal` (`ledgers.rs:2570-2574`, unreachable, `resolve` found it on `next`) and through `fee_coin` in `settles` (`ledgers.rs:3067`, `:629-636`; unreachable too: `resolve` refuses, on `next` and before the swap, any withdrawal that is not on `USDT/ethereum`, a rail whose network is known) | `book.rs:352-451` |
| `ask_withdrawal` / `request_withdrawal` | `reuse_check`, pause, `request_check`, unknown account | `engine.take_*` (`:1107-1111`) | None: `requested` (`ledgers.rs:2436-2495`) and `balances` fail `Unexpected` only | `book.rs:1033-1125` |
| `prepare` | Fence, kind, `prepare_check`, `prepare_event_check` | `prepared`: `highest_fence` (`ledgers.rs:2812`) | None after it. `check_fence` at `ledgers.rs:2811` runs before it and repeats the check at `book.rs:1136` | `book.rs:1128-1170` |
| `send` | `sent_check` | `sent` (`ledgers.rs:2866-2879`) | None; `Unexpected` only | `book.rs:1173-1197` |
| `broadcast` | `broadcast_check` | `broadcast` (`ledgers.rs:2921-2939`) | None; `Unexpected` only | `book.rs:1200-1228` |
| `complete` / `write_completion` | `complete_check` | `completed`: `withdrawal_mut` (`ledgers.rs:3140`) | **Yes**: `fee_coin` through `settles` (`ledgers.rs:3144`) | `book.rs:1249-1293` |
| `pay_twice` | `paid_twice_check` | `paid` (`ledgers.rs:3211`) | **Yes**: `settles` (`:3213`) | `book.rs:1296-1340` |
| `reopen` | `reopen_check` | `reopened` (`ledgers.rs:3276`) | **Yes**: `settles` (`ledgers.rs:3319`). Then in `book.rs`: `paid_final` (`:1375`, through `withdrawal`), `write_reversal`'s push mapped to a refusal (`:1416`) and its `unpaid` (`ledgers.rs:3370`), `occurrence` (`:1377`; `next_occurrence` refuses "occurrence out of range", `ledgers.rs:3089`), and `write_completion`'s push mapped to a refusal (`:1283`) and its `completed` (`ledgers.rs:3144`) | `book.rs:1345-1381` |
| `unpay` / `write_reversal` | `unpay_check` | `unpaid` (`ledgers.rs:3362`) | **Yes**: `settles` (`ledgers.rs:3370`) | `book.rs:1386-1430` |
| `fail` | `fail_check` | `failed` (`ledgers.rs:3567`) | **Yes**: `settles` (`ledgers.rs:3579`) | `book.rs:1435-1472` |
| `unfail` | `unfail_check` | `unfailed` (`ledgers.rs:3610`) | **Yes**: `settles` (`ledgers.rs:3622`) | `book.rs:1476-1507` |
| `cancel_withdrawal` | `cancel_check` | `engine.credit_*` (`:1529-1533`) | None; `cancelled` (`ledgers.rs:3769-3783`) fails `Unexpected` only | `book.rs:1512-1541` |
| `credit_out` | `credited_out_at`, `credit_out_gate`, `credit_out_check`, the account | `engine.credit_*` (`:1578-1582`) | None; `credited_out` (`ledgers.rs:2252-2273`) fails `Unexpected` only | `book.rs:1546-1594` |
| `remove` | `removed_at`, `removal` | `engine.take_*` or `ledgers.removed` | None; `removed` (`ledgers.rs:2279-2324`) fails `Unexpected` only | `book.rs:1600-1679` |

Reachability of the "Yes" rows. `fee_coin` refuses only a rail of no known network. Every rail a
journal can hold is in `FORMAT_2_RAILS` (`crates/fbx-journal/src/custody.rs:19-33`, checked at
`:447`), and each of those names a `bitcoin`, `ethereum` or `tron` network. A withdrawal's rail is
checked by `rail()` in `request_check` (`ledgers.rs:2386`, `:3791-3797`). A restored snapshot is
checked the same way: `from_encoding_4` builds its `Custody` through the same rail list
(`crates/fbx-server/src/ledgers/state4.rs:1460`), and `rebuild_sums` calls `fee_coin` on every
restored withdrawal's rail (`:1617-1618`), so a restore fails before such a book exists. A record
with an unknown rail does not decode (`check_rail`,
`crates/fbx-journal/src/custody_kinds.rs:1478-1479`). A push fails only when a record cannot be
hashed (`chain.rs:225`), and these records carry `u64` fields the format holds.

**Under `confirm` (`writer.rs:665-726`).**

| Site | Refusal | Changed before it | Evidence |
| --- | --- | --- | --- |
| `:670-676` | "the clock is not trusted ..." | No: only `db.renew()` (`:667`, a renewal) and the trace | Cleared at `:671` |
| `:692-695` | the stamp aged past `CHRONY_READ_BOUND` | No: the `Tx` (dropped), `conserved` (reads), `check` (a renewal at most) | Cleared at `:693` |
| `:700-701` | `ok_or_else(stale)` when the deadline overflows | No | Today it returns with the latch set; unreachable |
| `:696-708` | `append_by` answered `false` | No: `append_by` returns `false` before `fbx_append` runs (`db.rs:377-382`, `:400-403`); `self.chain` is replaced only at `:712` | Cleared at `:706` |

**Under the other guarded calls** (`seal`, `outcome`, `archive_noting`, `custody_lease`, `renew`,
`finals_since`, `snapshot`, `seals_skipped`, `check_at`, `journal`): no refusal is raised
between the latch and its clear. Their errors are `Unexpected` (`book.rs:1887-2154`), `Engine`,
`Clear`, `Journal` or `Io`. `confirm` clears its own latch before a refusal leaves
`archive_noting` (`writer.rs:548`, `:563`). `Archiver::step_until` and
`JournalDb::custody_lease` return `IoError`, which is never a refusal.

### What happens at a refusal raised after a change

The latch stays set: each "Yes" site's error goes through `WriterError::after_change`, so it reaches
`unlatch_refused` as `Unexpected`. The sites, each the `?` on a call that can refuse after a change:
`book.rs:440-442` (`pilot_inventory`), `:655` (`dispose`), `:1287` (`completed`), `:1324` (`paid`),
`:1420` (`unpaid`), `:1460` (`failed`) and `:1493` (`unfailed`). In `reopen`, every `?` from
`reopened` on is wrapped at `reopen`'s own call: `:1369`, `:1375`, `:1376`, `:1377` and `:1378`.
That covers the pushes inside `write_reversal` (`:1416`) and `write_completion` (`:1283`) when
`reopen` calls them after its change. Those two pushes are not wrapped inside the shared functions:
reached from `unpay` or `complete` they come before any change and stay refusals. `after_change`
leaves an error that is already `Unexpected` as it is, so a double wrap does nothing. Today
`custody_call` clears the latch on them, so if one were reached, the writer would keep running with
a book that no record holds. Reading the code says none is reachable now. Replay calls the same book
methods, so a corrupt journal that reached one would fail replay with `unexpected: refused after a
change: ...` in place of `refused: ...`. The bytes are the same.

### What changes

1. The guard and the 17 sites above. Afterwards `self.stopped = true` appears once in
   `writer.rs`, in `latch`.
2. `after_change` at the sites listed.
3. A refused request on a mainnet journal leaves the writer running: the `Cancel`, `Modify`,
   `CancelAll` and `Faucet` refusals (issue #156), and also a `Place` while a rail is closing, which
   #156 does not name. A `Place` by an account not enrolled cannot reach the refusal: the check runs
   only when the probe accepts the order (`book.rs:1815-1822`), an accepted order needs funds, and
   every credit on a mainnet journal passes `require_enrolled` first (`credit_gate`,
   `ledgers.rs:1068-1077`; `suspense_credit_gate`, `:1088`; `credit_out_gate`, `:1126`), in replay
   too. Spec 1m section 1 says the writer refuses such an order. Today it is not refused: the probe
   rejects it for funds, the writer journals `order_rejected` and the route answers `200`
   (`book.rs:1835-1846`). This spec does not change that; issue #160 holds it.

### Typed answers for these refusals

Decided by Rahul on 2026-11-19 ("Yes to your recommendations"). Once the writer keeps running, a
refused mainnet request must say why. Today `Service::handle` maps every writer refusal to
`Refusal::LedgerId` (`crates/fbx-api/src/service.rs:1183`), which answers `409 ledger_id`, "an
account id starting with ff, the ledgers' prefix" (`http.rs:3856-3860`): the wrong text for all
three cases below.

1. `Reason` (`crates/fbx-server/src/error.rs:15-36`) gains three values, set with `refused_as`
   (`error.rs:66`) at the one site that raises each refusal:

   | `Reason` | Raised at | Answer |
   | --- | --- | --- |
   | `NotEnrolled` | `require_enrolled` (`ledgers.rs:1056-1063`) | `409 not_enrolled` |
   | `Closing` | `order_accepted_check`'s closing branch (`ledgers.rs:1103-1116`) | `409 rail_closing` |
   | `Mainnet` | `require_pilot_state` (`book.rs:489-496`), reached from `book.rs:1688-1690` | `409 mainnet_unavailable` |

2. `Service::handle` passes a refusal's reason on, as the withdrawal calls do (spec 1o section 2,
   "Typed outcomes"), and the route answers by the reason and never by the refusal's text. A refusal
   with no reason is answered `409 ledger_id`, as today.
3. The match that turns a `Reason` into a status and a code (`http.rs:3861-3870`) gains the three
   rows above, so a withdrawal request refused by `require_enrolled` (`ledgers.rs:2382`) is answered
   `409 not_enrolled`; today it is answered `503 stopped` (`service.rs:1252-1255`, `http.rs:3874`).
   That is the one route where `not_enrolled` can be seen. Two refusals stay with no reason: an
   `OpenAccount` with a ledger-prefixed id (`writer.rs:453-455`), which `open_account` must still
   see as `Refusal::LedgerId` to draw again (`http.rs:4400`), and `house_address`'s mainnet refusal
   (`book.rs:535-539`). The pull request lists every route whose answer changes; no custody or
   operator route's answer changes, because those calls answer by their own typed outcomes.
4. The refusals' texts, and which requests are refused, do not change. Typed codes for every other
   refusal stay with Actions change 10.

### What does not change

Records, record kinds, replay and restore bytes. Which errors stop the writer, other than the
refusals above. The latch's meaning for `lease_valid`, `lease_remaining` and `is_stopped`
(`writer.rs:1058-1076`). The answer a route gives for a refusal that carries no reason: `409
ledger_id`, as today.

### Existing tool or standard considered

| Looked for | Result | Chosen |
| --- | --- | --- |
| `std::sync::Mutex` poisoning | A guard marks the data bad if its holder panics. Same idea as a latch set by default, but it marks only on panic, and the writer must also stop on an error | The idea only |
| `scopeguard` (`defer!`, `ScopeGuard::into_inner` to defuse on success) | 1.2.0 is in `Cargo.lock:2664-2665` only through `lock_api` (`:1918`); no workspace crate depends on it | No: a guard that clears on drop would clear on a failed commit (adversarial review, finding 3). Keeping the latch set needs no drop at all, and a guard that borrows `self.stopped` across `self.commit(..).await` does not compile |
| Clone the book, then swap on success, for every call | The pattern `key_event`, `adjust_house`, `change_limits` and `pilot_inventory` use | Not everywhere: cloning the engine on every request costs the whole state. Kept where it is |

So the guard is hand-rolled, about 15 lines, with no dependency.

### Done when

Tests in `crates/fbx-server/tests/writer.rs`, beside the mainnet fixtures (`mainnet_journal`,
`:9651`), unless named.

| # | Rule | Test | Fails without the code because |
| --- | --- | --- | --- |
| 4.1 | A refused request on a mainnet journal leaves the writer running | `a_refused_request_on_a_mainnet_journal_leaves_the_writer_running`: a mainnet writer handles `Cancel`; it is refused with `reason() == Some(Reason::Mainnet)`, `is_stopped()` is false, the journal head is unchanged, and the next `OpenAccount`, of an account id the fixture has not opened, is journaled | The `?` at `writer.rs:459` leaves the latch set, and no `Reason::Mainnet` exists |
| 4.2 | Every gate that needs enrolment gives the typed reason | `unenrolled_accounts_cannot_act` (`ledgers.rs:6472`, existing) asserts `reason() == Some(Reason::NotEnrolled)` at each gate. Its list has five gates today and gains the sixth caller of `require_enrolled`, `credit_out_gate` (`ledgers.rs:1120-1136`); the six call sites are `:1069`, `:1088`, `:1104`, `:1126`, `:2382` and `:3829` | No `Reason::NotEnrolled`. There is no writer-level order test here: an order by an account not enrolled cannot reach the refusal (see the audit) |
| 4.3 | An order while a rail is closing is refused and the writer runs | `an_order_while_a_mainnet_rail_is_closing_is_refused_and_the_writer_runs`, in two halves with one order: a limit buy by enrolled, funded `a001` with a `client_id` it has not used (the fixture used 1), a reference passed, a price inside the collar and under `a001`'s own sell. First, on a writer started from the fixture's records before its `rail_closing` record, the order is accepted: the control. Then, on the whole fixture (BTC left closing), it is refused with `reason() == Some(Reason::Closing)`, `is_stopped()` is false, and the next request, for an account id not yet opened, is journaled | As 4.1. The control stops a build that refuses every mainnet order; an order the engine rejects never reaches the check, and would fail the second half's "refused" assert |
| 4.4 | A failed commit still stops the writer | `a_failed_commit_after_a_refused_request_still_stops_the_writer`: after 4.1's refusal, the admin adds a `BEFORE INSERT` trigger on `public.journal` that raises. The next write returns the database's error, not `stopped`, and then `is_stopped()` is true | Today the refusal already stopped the writer, so the write returns `stopped`, not the database's error |
| 4.5 | A refusal raised after a change stops the writer | `a_refusal_after_a_completion_changed_the_ledgers_is_not_a_refusal` (`crates/fbx-server/src/ledgers.rs` tests, with `insert_withdrawal`, `:5094`): a `Book` holding a withdrawal on a rail of no known network; `Book::complete` fails, and `is_refused()` is false. One test per reachable "Yes" method: `complete`, `pay_twice`, `reopen`, `unpay`, `fail`, `unfail`. Two "Yes" rows have no reachable case and so no test: `credit_with`, and `pilot_inventory`, whose site is still wrapped (found while building: `resolve` refuses first, with "resolution requires a sending or in-flight USDT/ethereum withdrawal") | `fee_coin`'s refusal comes back as a refusal, which `custody_call` clears |
| 4.6 | A refusal before any change in a custody call still clears | Existing tests of refused custody calls, for example `a_withdrawal_request_that_would_take_the_gross_flow_past_2_125_is_refused` (`ledgers.rs:7741`) and the writer's refused-withdrawal tests, stay green | Not new |
| 4.7 | A stale stamp still leaves the writer running | Existing confirmation tests stay green; the `:700-701` path is unreachable and has no test | Not new |
| 4.8 | A refused mainnet cancel says why, and the next request is served | `a_mainnet_cancel_is_answered_mainnet_unavailable_and_the_next_request_is_served` (`tests/http.rs`): on a mainnet journal the cancel route answers `409` with code `mainnet_unavailable`; the next account read is answered `200` | Today the answer is `409 ledger_id` and the next request finds the service stopped |
| 4.9 | A withdrawal by an account not enrolled says why | `a_mainnet_withdrawal_by_an_account_not_enrolled_is_answered_not_enrolled` (`tests/http.rs`): `a003`, opened (record 7) but never enrolled in the mainnet fixture, requests a withdrawal on `USDT/ethereum` to the fixture's one owner wallet that is active at `PILOT_NOW` (record 12, `0x2dab...cb6b`), with a key made for `a003`. It is answered `409` with code `not_enrolled`; the next request is served | Today the answer is `503 stopped`. The `to` matters: `active_wallet` is checked before `require_enrolled` (`book.rs:1075-1089`), so any other address gives another answer on the right build too. This row is about the answer only: withdrawals go through `custody_call`, which already clears a refusal (`writer.rs:2019-2022`) |
| 4.10 | A refused order while a rail is closing says why | `a_mainnet_order_while_a_rail_is_closing_is_answered_rail_closing`: the pilot app is served with a quote stamped `PILOT_NOW` (`serve_writer_with_feed`, `tests/http.rs:513`, with `quote_at`, `tests/http.rs:14542`), because the default test feed is stamped in real time and the order would be rejected for no reference. 4.3's order is answered `409` with code `rail_closing`; the next request is served | As 4.8. An order the engine rejects is answered `200` with a rejection, so the test is red unless the check is reached |
| 4.11 | The service passes a reason on, and a refusal with none is `ledger_id` | `the_service_passes_a_refusals_reason_on_and_answers_a_bare_refusal_ledger_id` (`tests/service.rs`): on a mainnet writer, built as `pilot_writer` builds one (`tests/http.rs:14270`; `tests/service.rs` has no such helper today, so the test adds the fixture's records and the start itself, and lets the service archive those records before its first request, or every answer is `RecordsUnavailable`), `Service::handle` of a `Cancel` gives a refusal carrying `Reason::Mainnet`; then an `OpenAccount` with a ledger-prefixed id gives `Refusal::LedgerId` | Today the cancel gives `Refusal::LedgerId` and the second call finds the writer stopped. No test asserts the `ledger_id` code today |
| 4.12 | A refusal's reason is the typed one, never read from its text | `a_refusals_reason_is_the_one_it_was_given_not_its_text` (`crates/fbx-server/src/error.rs` tests): `refused_as(Reason::Closing, "a mainnet action by an account that is not enrolled")` has `reason() == Some(Reason::Closing)`, and `refused("mainnet custody state is not implemented")` has `reason() == None` | No `Reason::Closing`. This row pins the accessor only. A service that read the reason from the text passes every row today: each refusal's text names its own reason, and no refusal whose text contradicts its reason can be built through the public service. Rows 4.8 to 4.11 fail the day a text changes |
| 4.13 | Only a refusal clears the stop at the guard | `only_a_refusal_through_the_guard_clears_the_stop` (`crates/fbx-server/src/writer.rs` tests): the type that holds the stop flag, with the latch taken. A refusal through `unlatch_refused` leaves it running; an `Unexpected` error and a `Stopped` error each leave it stopped. The flag is private to that type's module, so no code outside that module writes it directly. The type has no `Default`: a running value comes only from its one named constructor, whose only call outside tests is where the writer is built. Nothing ties a latch to the value that made it: that the writer keeps one value and never builds a second is a fact of that one call site, not of the types | A guard that clears on any error passes 4.1 to 4.12: no request and no custody call can raise an error after a change in a test, and 4.5 calls `Book` directly. It fails here |

### Open questions

None. The one question this section had, the answer to a refusal from `handle`, was decided on
2026-11-19: see "Typed answers for these refusals".
