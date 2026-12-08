# Plan 1zw: feedback is deleted 90 days after it arrives

Status: plan, 2026-12-09. Class B (identity database housekeeping). Issue 346. Owner decision, not
reopened: a feedback row is deleted 90 days after it was received, read or not. The table and its
form are in plan 1zk and migration V10 of `crates/fbx-api/migrations`.

## 1. The rule

A row of `feedback` older than 90 days at an expiry run is deleted; a row a minute younger than
90 days stays. The tests age rows against the database clock and the run reads it again, so they
do not pin the exact instant, and this plan does not claim it. The message, the browser's name,
the page view, the identity and the `may_reply` flag go with the row. The table holds no email
address: the form's checkbox "You may reply to my account email" stores only `may_reply`, and the
email lives in Kratos with the account, which this plan does not delete. The terms page and
`llms.txt` say exactly: "Feedback is deleted 90 days after you send it. Your account email is
kept with your account."

## 2. Acceptance example

Rows received 91 days, 90 days and 89 days ago, one of them already listed. After one expiry run
the first two are gone and the 89-day row is still listed by `fbx-exchange feedback --all`. A
backlog of 25 old rows with a batch of 10 is gone after one run of three statements. An exchange
started on a store holding a 91-day row and an 89-day row logs `feedback expiry: 1 deleted` and
keeps the 89-day row. An exchange started while another session holds the feedback table locked
logs `feedback expiry: failed: SQLSTATE 55P03`, deletes nothing and answers key-signed requests.

## 3. Where it runs

In the exchange process, which owns the identity database (`FBX_KEYS_URL`): a task watched like
the chrony and feed followers, so a task that ends stops the process. It runs at once after the
start, then every `FEEDBACK_EXPIRY_EVERY` (one hour) on the service clock (`Clock::wake_at`, the
archive walk's seam), so a test moves it with `ManualClock`.

Each run opens its own connection to `FBX_KEYS_URL` within `CONNECT_BOUND` and closes it after.
It never takes the key store's one connection (`Keys`), which every key lookup shares under the
`LOOKUP_BOUND` of 2.5 s: a run waiting on a lock there would fail key-signed requests with "the
key store is unavailable". On its own connection the session's `lock_timeout` is
`FEEDBACK_EXPIRY_BOUND` (2 s) and its `statement_timeout` twice that (4 s): with the two equal,
PostgreSQL ended the lock wait as a statement timeout (SQLSTATE 57014, measured in the first
green run of this plan's tests), and its documentation says the same. The client waits at most
`FEEDBACK_EXPIRY_WAIT` (5 s) for each statement, so the server ends a stalled statement first.

Each statement deletes, oldest first, at most `FEEDBACK_EXPIRY_BATCH` (500) rows; the run
repeats it until a statement deletes fewer. There is no index on `received_at` and no migration,
so every statement reads the whole table once: PostgreSQL 17 plans a sequential scan that
filters on `received_at`, then sorts the old rows by id and keeps the first 500. A run with
nothing old is one statement, so one read of the table. At the cap of 2,000 rows a day
(`FEEDBACK_PER_DAY`) for 90 days the table holds at most 180,000 rows. Measured on the test
PostgreSQL 17 on server 1 (2026-12-09, `EXPLAIN (ANALYZE, BUFFERS)` of this statement, 180,000
rows of 200-character messages, none old, three runs): 12,000 shared buffers (94 MB of heap,
102 MB with index and TOAST), 48.8 to 50.0 ms from cache; with 2,000-character messages the
heap was smaller (TOAST) and took 33 to 58 ms. Reasoned, not measured: from a cold disk the
same 94 MB read is well under the 4 s statement bound at sequential disk speed. A backlog of `b` old rows
takes `b / 500 + 1` statements, rounded down, each a full read.

A run that deleted something logs `feedback expiry: <n> deleted`, a count only, and nothing when
`n` is zero. A run that cannot connect, times out or is refused logs `feedback expiry: failed:
<cause>`, where the cause is the SQLSTATE (`SQLSTATE 55P03`) or, without one, a kind (`no
connection`, `no answer`, `connection failed`), never row content; the next interval runs
again. The retention is `FEEDBACK_RETENTION` in `fbx-budget`.

## 4. Build versus buy

Searched 2026-12-09: "PostgreSQL delete old rows retention pg_cron vs partitioning batched
delete". Findings: batched deletes in a loop are the standard for a modest steady retention;
partitioning with `pg_partman` pays off at high volume; `pg_cron` is an extension that the
pilot's PostgreSQL image does not ship. Feedback is at most 2,000 rows a day
(`FEEDBACK_PER_DAY`), so partitioning is more machinery than the data needs, and `pg_cron` would
add an extension and a second place where the rule lives, away from the test. A bounded batched
delete in the owning process needs neither. Hand-rolled only because nothing in the stack runs
a scheduled statement already.

## 5. Checks

`crates/fbx-api/tests/support.rs` against the test PostgreSQL: an old row is gone and a younger
one stays; a row just past 90 days is gone and one a minute younger stays; a listed row goes at
the same age; a backlog goes in batches of at most the bound; `FEEDBACK_RETENTION` is 90 days;
with the feedback table locked by another session a run fails with SQLSTATE 55P03 between
`FEEDBACK_EXPIRY_BOUND` and `FEEDBACK_EXPIRY_WAIT` while a key lookup answers within
`LOOKUP_BOUND`; the task logs a failed run with its code, runs nothing before the next interval
on a `ManualClock` and deletes at it; a run that cannot connect is logged and tried again.

`crates/fbx-api/tests/binary.rs` with the real binary: an aged row present at start is gone and
the log shows `feedback expiry: 1 deleted`; with the table locked at start the log shows the
failure with its SQLSTATE and the exchange keeps answering key-signed requests. The binary runs
on the system clock, which a test cannot move, so the retry after a failure is proven by the
`ManualClock` test above, not by the binary. README Verify row "Feedback retention".
