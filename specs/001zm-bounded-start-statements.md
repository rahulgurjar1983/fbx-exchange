# Plan 1zm: no start statement reads the whole journal

Status: draft plan, 2026-12-02. Risk tier A: the journal's start path and `fbx_append`. Issue #291.
It changes no record, no market rule and no time bound.

## 1. Problem

On 2026-12-02 at 05:25Z the pilot exchange exited 3.2 s after a start: `SELECT DISTINCT generation
FROM journal WHERE seq <= $1` (`JournalDb::generations_through`) outlasted the writer role's
2,000 ms `transaction_timeout` (`WRITER_TRANSACTION_BOUND`) on a cold Postgres, and Docker's retry
found a warm cache. The query is a parallel seq scan of the whole heap.

Measured on the pilot at 05:33Z, read-only
(`~/claude/fbx-next/design-review-2026-11-18/journal-scan-live-measure.txt`): Postgres 17.6,
1,057,993 rows, heap 549 MB, ~347 k rows a day (~189 MB of heap a day), 1.9 GiB of RAM, gp3 at
125 MB/s. A warm scan takes 370-433 ms and reads all 70.3 k heap pages from the OS page cache. A
cold scan needs ~4.4 s. In about two days the heap no longer fits the page cache; then every start
and every retry fails, and the exchange restart-loops.

The bound stays. The fix is that no statement the writer role runs at start or at a takeover reads
more of the journal than a bounded tail.

## 2. Every statement at start and takeover

A takeover is a start: `standby` takes the lease, then the same `Writer::start` runs. Plans were
measured on a pilot-shaped copy: 1.1 M rows, 549 k segments, shared_buffers 160 MB, two
generations (`journal-scan-plans.txt`).

| Statement (caller) | Plan on 1.1 M rows | Bounded? |
|---|---|---|
| `fbx_acquire`, `fbx_renew`, `fbx_release` (lease) | one lease row | yes |
| `launch_record`, `record_at(1)` (`RECORD_AT`, before and after the take) | `journal_pkey`, 1 row | yes |
| `snapshot_records` (`snapshot::restore`) | `journal_kind_seq`, every snapshot record | **no**: ~24 rows a day |
| `records(covers)` (`snapshot::load`) | `journal_pkey`, the rows after the snapshot | yes: the snapshot interval |
| `generations_through(covers)` (`snapshot::load`) | parallel seq scan, the whole heap | **no**: the outage |
| restore4 `newest_of_kind`, `oldest_of_kind`, `kind_page`, `newest_balance` (format 2) | `journal_kind_seq` or the balance index, LIMIT | yes, each statement |
| `tail` (`fbx_append` and `JournalDb::tail`) | `journal_pkey` backward, 1 row | yes |
| `fbx_append` of a `format_upgrade` (start with launch terms on a format-1 journal) or a recovery: `EXISTS (SELECT 1 FROM journal WHERE generation = g)` | parallel seq scan, the whole heap | **no** |
| `walk_mark`, `tail_segments`, `segment_row`, `segments_page`, `next_defined_at`, `max(last)` (reconcile, catch-up) | segment indexes, LIMIT | yes |
| `check_confirmations` `kind_page('segment_confirmed')` + `segment_row` (format 2) | `journal_kind_seq`, 1,000 a page | yes per statement; the start's total grows (section 6) |
| `generation_first` (`App::start`, the API's journal connection, same role) | `journal_pkey` with a filter: ~1.1 M rows when the current generation starts at the tail (900 ms here) | **no** after a recovery or an upgrade |
| `records(1)` (start with no usable snapshot, and the restore drill) | the whole journal | no, by design (section 6) |

## 3. The fix

The database already enforces, in every version of `fbx_append` since V1, that a journal starts
with a `launch` at seq 1 and that only a `region_loss_recovery` or a `format_upgrade` changes the
generation; nothing else writes the journal (the writer role holds only SELECT on it). So every
generation's first record is one of those three kinds, and the generations at or before a
position are exactly the generations of the records of those kinds at or before it. The existing
index `journal_kind_seq (kind, seq)` reads only those records.

1. `generations_through(last)`: `SELECT generation FROM journal WHERE kind IN ('launch',
   'region_loss_recovery', 'format_upgrade') AND seq <= $1`. Measured: 0.17 ms, 2 rows.
2. `fbx_append`, migration V20 (`CREATE OR REPLACE FUNCTION`, the V14 body with one line changed):
   the used-generation check reads `WHERE kind IN (...) AND generation = g`. Measured: 0.11 ms.
3. `generation_first` moves to `fbx_io::generation_first_kind` with the same kind filter, so the
   first record of a generation is found among the generations' first records. Measured: 0.22 ms.
4. `snapshot::restore` reads the newest snapshot record with `newest_of_kind('snapshot', 0, through)`
   and, only when it passes one over, the next older one: one row per snapshot tried, and the
   same one statement before the bucket read as today.

Build or buy, searched 2026-12-02: Postgres 18 adds B-tree skip scan (release notes, "skip scan
lookups"), but the pilot runs 17.6 and skip scan is not a loose index scan for DISTINCT. A new
index on `(generation, seq)` with a recursive-CTE loose scan would answer item 1 and 2, but it
adds ~40 MB and ~14 MB a day to the page cache this host is short of, and its build blocks appends
or needs `CONCURRENTLY`, which refinery's per-migration transaction does not allow. The existing
index answers all four, so no new index and no new tool.

## 4. The invariant and its tests

"A start or a takeover reads the journal rows after its snapshot, one row per generation and one
row per snapshot tried; nothing grows with the journal's length."

Rows read are counted by Postgres: `seq_tup_read` of `journal` plus `idx_tup_read` of its indexes
(`pg_stat_user_tables`, `pg_stat_user_indexes`), read after every other session of the test
database has ended, since a session's counters are flushed when it ends
(`fbx_test_db::journal_rows_read`). The tests `ANALYZE` a journal under 30,000 rows first, so the
statistics cover every row and the plans are fixed. No test sleeps or measures time.

- fbx-io `db.rs`: over 3,000 records and a recovery, `generations_through` reads the 2
  generation starts, a recovery's append reads 4 rows (the tail twice and the 2 starts), and
  `generation_first_kind` reads at most the 2 starts per lookup.
- fbx-server `writer.rs`: over 3,000 clock samples and 30 snapshots, a restart and a takeover from
  the newest snapshot read only the tail after it, the newest snapshot record and the launch.

Postgres also counts one `journal_pkey` entry per range bound on `seq` a statement is planned
with: the planner reads the index's real end (`get_actual_variable_range`). The tests add it as
`PROBE`; it is one entry per bound, not per row.

On `main` each is red by its row count (the whole journal, or every snapshot), not by time.

## 5. Rollout

V20 is `CREATE OR REPLACE FUNCTION public.fbx_append`: no table lock, no data change, idempotent
under refinery (applied once, by version). It runs when the exchange's `install` runs at start, as
the journal's admin role, which has no `transaction_timeout`. On the 1.1 M-row copy it took
0.16-0.17 s in one transaction, three runs in a row, and left no lock on `journal`
(`journal-scan-plans.txt`). An older writer still running calls the new body from its next append;
both bodies accept and refuse the same records. Steps: merge, build the images, roll the pilot as
p5 did (W1, W8); expect the start to log "migrations applied" once; no wipe, no backfill.

## 6. Not in this plan

- `check_confirmations` (format 2) reads every `segment_confirmed` record at each start, 1,000 a
  statement: each statement is bounded, the start's total time is not. The pilot is format 1 (no
  `segment_confirmed` in the last hour of the journal). Plan 1j's bounded start owns it.
- A start with no snapshot it can use replays the whole journal in one `records(1)` statement.
- Request-time queries (`/v1` history, `published_page`) are not audited here.

## Done when

1. Every statement of section 2 marked **no**, except section 6's, reads a bounded number of rows.
2. Section 4's tests pass and are red on `main` by their row counts.
3. The pilot starts after the next deploy with no 25P04 in its log.

## Verify

| Claim | Command | Pass |
|---|---|---|
| Items 1 and 2 | `env=$(check/test_env.sh) && eval "$env"`, then `cargo test -p fbx-io --locked --test db -- bounded_read && cargo test -p fbx-server --locked --test writer -- bounded_read` | exit 0 |
