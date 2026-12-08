# Plan 1zw: feedback is deleted 90 days after it arrives

Status: plan, 2026-12-09. Class B (identity database housekeeping). Issue 346. Owner decision, not
reopened: a feedback row is deleted 90 days after it was received, read or not. The table and its
form are in plan 1zk and migration V10 of `crates/fbx-api/migrations`.

## 1. The rule

A row of `feedback` whose `received_at` is 90 days or more before now is deleted. The message,
the browser's name, the page view, the identity and the reply flag go with it. The reply address
is not stored in the table: it stays in Kratos with the account, and the operator reads it only
for a row that exists, so deleting the row ends its use. The terms page and `llms.txt` say so.

## 2. Acceptance example

Rows received 91 days, 90 days and 89 days ago, one of them already listed. After one expiry run
the first two are gone and the 89-day row is still listed by `fbx-exchange feedback --all`. A
backlog of 2,500 old rows is gone after one run, which took five statements of at most 500 rows.

## 3. Where it runs

In the exchange process, which owns the identity database (`FBX_KEYS_URL`): a task watched like
the chrony and feed followers, so a task that ends stops the process. It runs at once after the
start, then every `FEEDBACK_EXPIRY_EVERY` (one hour). Each run deletes oldest first, at most
`FEEDBACK_EXPIRY_BATCH` (500) rows per statement, until a statement deletes fewer. The oldest
rows have the lowest ids, so each statement reads the primary key from its start and stops after
the batch: no new index and no migration. The connection already carries the statement, lock
and transaction timeouts of `database_limits`. A run prints `feedback expiry: <n> deleted`, a
count only, and only when `n` is above zero. A failed statement prints `feedback expiry: failed`
and is tried again at the next hour. The retention is `FEEDBACK_RETENTION` in `fbx-budget`.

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

`crates/fbx-api/tests/support.rs` against the test PostgreSQL: an old row is gone, a younger one
stays, the 90-day boundary row is gone and the one a minute younger stays, a backlog is deleted
in batches of at most the bound, and `FEEDBACK_RETENTION` is 90 days. README Verify row
"Feedback retention".
