# Plan 1zzo: the rollout record never scans the journal

Status: plan, 2027-01-02. Class A (journal, writer). Base 6c6bbc51.

## 1. Evidence

On 2027-01-01 two stack rollouts stopped the live writer five times, about 80 s
of outage in all. `pg_stat_activity` showed one statement running for over five
minutes, by the rollout's own record in `deploy/aws/rollout/host/record.sh`:

    SELECT 'J_GEN ' || string_agg(DISTINCT encode(generation,'hex'), ',') FROM journal;

The journal held 11.47 million rows, about 6 GB, on a host with 2 CPUs and 2 GB
of memory. The statement read the whole table at normal priority, twice per
rollout. IO pressure rose to 91%. It fell to 8% within 20 s of a cancel.

The same script ran three more reads that grow with the journal:
`max(seq), count(*) FROM journal`, a replay of every order event since launch,
and `count(*) FROM segment` (2.35 million rows on the p14 fixture).

The indexes on the journal are the primary key on `seq`, `(kind, seq)`,
`((line::jsonb ->> 'account'), seq)` and two partial indexes. None leads with
`generation`, so a loose index scan cannot list the generations.

## 2. Change

1. Every read of the live journal by a rollout host script goes through one
   helper, `deploy/aws/rollout/journal.sh`. Each statement reads by an index key
   range or by a limited walk of an index.
2. `J_GEN` comes from the start records. Only `launch`, `format_upgrade` and
   `region_loss_recovery` begin a generation: the append function refuses any
   other change of generation. Each kind is read by the `(kind, seq)` index.
   The head row's generation is added by the primary key.
3. `J_HEAD <head> count <n>`: n is the archive walk's proved prefix
   (`archive_walk.through`, its hash checked again by key) plus the rows counted
   by key range above it. If the walk lags by more than
   `HOST_ROLLOUT_JOURNAL_TAIL_ROWS`, or has no row, the record says
   `J_HEAD <head> count unproven beyond <through> tail <n> of <tail>`: the last
   `<tail>` rows below the head, counted by key range. The comparison then
   needs a whole tail (`n` equal to `tail`) and a head that did not go back, and
   prints a note. The live pilot's walk was 1.97 million rows behind on
   2027-01-02, so the first form refused every rollout.
4. `SEG max_last <n>` reads the newest segment by the index on `last`. The
   segment count left the record. No comparison read it.
5. The order and account replay covers the last `HOST_ROLLOUT_JOURNAL_ROWS` rows
   below the head, by key range. A new line, `ORDERS_WINDOW first <seq> head <seq>`,
   says which rows. The comparison of testers' open orders is unchanged: new
   orders must still sit between the two records.
6. Every helper session runs read-only with `statement_timeout`
   (`HOST_ROLLOUT_JOURNAL_STATEMENT`) and `lock_timeout`
   (`HOST_ROLLOUT_JOURNAL_LOCK`), with sequential and bitmap scans off. Its
   backend runs at nice 19 and idle IO class. The backup's and full replay's row
   copies run in chunks of `HOST_ROLLOUT_JOURNAL_COPY_ROWS`, one statement each.
7. A journal dump and a rollout exclude each other. The dump holds a `flock` on
   `/opt/fbx/release.lock.journal-dump` from an ssh session that lives as long
   as the dump. The kernel drops the lock when that session ends. A rollout
   waits up to `HOST_ROLLOUT_DUMP_WAIT` for the lock. Then it stops, before any
   read, with `STOP journal-dump: ...` or `LOCK refused: a journal dump is running`.

## 3. Proof

`check/rollout_journal_selftest.py` applies the real migrations to a scratch
database in CI's test PostgreSQL and loads 200,000 rows. It runs `EXPLAIN` on
every helper statement with the host's session settings. It fails on any
`Seq Scan` on the journal and on any index walk that has neither a key range
nor a limit. It also fails if a rollout host script holds journal SQL outside
the helper, and it checks the lock both ways.

## 4. Later

Idle priority and a pressure guard for the other heavy steps, a named
writer-stops finding and a tooling-only path follow in a second change.
