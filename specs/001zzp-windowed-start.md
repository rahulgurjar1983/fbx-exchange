# Plan 1zzp: a start replays the journal through a window

Status: plan, 2027-01-02. Class A (the writer's start). Issue #767.
It changes no record, no record format, no migration and no market rule. Replay computes what it
computes today.

## 1. Evidence

On 2027-01-01 the journal rehearsal started release ab76341e on a copy of the pilot journal:
11,533,562 rows, no snapshot in its bucket, 2 CPUs and 2 GiB. The kernel killed the exchange for
memory seven times, each about 3 minutes after it listened (issue #767).

`Writer::begin` called `tail_from(&mut db, 1)` when no snapshot fit. `tail_from` reads in pages
(plan 1zm slice 2), but it joins every page into one `Vec<Record>` before the replay starts, so the
start holds the whole journal in memory. The same read after a snapshot holds every row since that
snapshot. `fbx-exchange restore replay` already replays through a window
(`replay_from_launch_windowed`), but the start did not use it.

## 2. The rule

1. **One window.** A start replays the journal through the same window `restore replay` uses,
   whatever the journal's length: from the launch when no snapshot fits (or the restore drill asks
   for none), and after the snapshot's record when one fits. The window reads pages of
   `fbx_budget::RECORDS_PAGE` records and keeps at least `REPLAY_LOOKAHEAD` records after the next
   transaction's first. Each step is the same `Replaying::step` that `restore replay` and every
   earlier start ran. There is one replay path, not two.
2. **Memory.** A start never holds more than `REPLAY_LOOKAHEAD` plus `RECORDS_PAGE` records of
   the journal at once, so its memory is bounded by the window and the book, not by the journal.
   A transaction longer than the window is refused by replay, as `restore replay` refuses it.
   `REPLAY_LOOKAHEAD` is four times the longest transaction a full book writes, so no journal the
   writer wrote holds one.
3. **The lease.** Under the lease, the window checks the lease at the unit threshold before each
   page it reads, as `tail_from` did, and the replay keeps its pace (`Lease`): a check before each
   chunk of `REPLAY_CHUNK` records and before each snapshot record (spec 1e). `restore replay`
   holds no lease and keeps its `Unleased` pace: it checks nothing, as today.
4. **The snapshot.** A start that replayed more than `fbx_budget::START_SNAPSHOT_ROWS` records
   (50,000: more than one window, about four hours of the pilot's records), from the launch or
   after its snapshot's record, writes a snapshot before it serves. The exchange asks for it
   (`Writer::snapshot_after_a_long_start`) right after the start, under the same lease, once it
   has set the snapshot settings (`FBX_COMPRESSED_SNAPSHOTS`, `FBX_PRUNED_SNAPSHOTS`): the
   object is then compressed as the hourly one is. Written inside the start, before those
   settings, it was the pilot's whole uncompressed encoding-3 object (77.5 MB on 2026-12-11,
   growing 6.4 MB a day, against a 1.875 s bucket attempt at the 15 s lease), and the
   2027-01-02 rehearsal's cold start served with no snapshot. It comes after the pending
   seal's outcome, the format-2 step, the format switch and the options recovery. The writer
   takes it as its hourly snapshot does (`Writer::snapshot`), so a failure
   follows the same rule: a storage error changes nothing and leaves the writer running, so the
   start prints why and serves, and the hourly snapshot tries again; any other failure stops the
   writer and fails the start. A step or switch that took its own snapshot in this start already
   bounds the next start, so no second one is written. A start from the launch of a shorter
   journal writes none: its next start replays no more than the bound either. The restore drill
   (`Writer::start_from_launch`) writes none: it checks the journal and changes nothing else.
5. **Progress.** Under the lease, each time the replay passes a multiple of
   `fbx_budget::START_PROGRESS_ROWS` records (20,000), the start prints
   `replay: <n> records replayed, at <position>`. The start's snapshot prints
   `replay: snapshot at <position> after <n> records`, or why it was not written.
   `Writer::start_replay` answers what the start replayed, the most records it held, the lines
   it printed and the snapshot it wrote.
6. **The start bound.** `START_BOUND` (60 s) covers a start from a snapshot with up to an hour of
   tail. A start from the launch, or over a tail far past the snapshot interval, is a recovery. It
   is outside the bound; its progress lines show it is not stuck.

## 3. What an ordinary restart sees

A pilot restart from its hourly snapshot replays one hour of records or less, under both bounds.
It prints no progress line and writes no snapshot. It reads the same pages in the same order with
the same lease checks, now between steps rather than all before them. Its state is the same. Only
its memory differs: one window instead of the whole tail.

## 4. Tests

In `crates/fbx-server/tests/windowed_start.rs`, over a journal longer than the window:

- (a) a start with no snapshot gives the state a start from a snapshot and its tail gives: the
  engine (balances, open orders with their priority), the chain head, and the next batch's
  outcome;
- (b) it never holds more than one window of records (`StartReplay::held_max`);
- (c) after it, a snapshot exists, and the next start loads it and replays only its record;
- (d) the lease is checked before every page and every chunk of the replay, and a second holder
  cannot take the lease while the replay runs;
- (e) a pending seal at the tail is completed as a running writer completes it;
- (f) the progress lines fall at each multiple of `START_PROGRESS_ROWS`.

Every existing start, replay, snapshot and recovery test and vector stays as it is.

## 5. What only the rehearsal proves

The tests prove the window's bound in records and the state's equality. Peak memory and records a
second at 2 CPUs and 2 GiB on 11.5 million rows are measured only by the journal rehearsal's
`a0_cold_start` stage on build server 2.
