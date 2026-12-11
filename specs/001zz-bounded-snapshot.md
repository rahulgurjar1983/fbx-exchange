# Plan 1zz: a records snapshot that stops growing (#384 part 1)

Status: plan, revision 2, 2026-12-11. Nothing here is built. Review 1
(`384-plan-codex-terra1.txt`) said BUILD AFTER S2's switch and rollback, complete pruning and
recovery, and S1's rollback and fallback; revision 2 answers it (section 9). Class A: records, replay, retention.
Code is read on `origin/main` ca583883. No time bound widens: `bucket_attempt` (1.875 s),
`bucket_call` (3.75 s), `DECODE_BOUND` (2 s), `WEDGED` (5 s) and `START_BOUND` (60 s) stay.

## 0. Summary

The snapshot is almost all one map, `Book.batches`: one 37-byte entry for every seal the exchange
ever made, two seals a second on the pilot. That alone is 6.39 MB a day against the 6.2 MB a day
measured. Orders are a small share today, but every place request, even a refused one, adds about
100 bytes that never go, and one account at its rate limit can add about 190 MB a day.

Measured offline at today's size (2.09 M batches, section 2.3): encoding takes 6.0 s and about
2 GB of transient memory, decoding on restart 9.8 s, and every finished order that names a recent
batch adds 7.7 ms to each because one consistency check is quadratic. The upload is the symptom
seen first; encode time past `WEDGED` (5 s), decode past `DECODE_BOUND` (2 s) and memory on a 2 GB
host are as close or closer. These numbers do not fit the pilot's object landing at 07:00:03, so
the first step of S1 is the same measurement on a t3.small rig (S1, section 8).

Order of work:
- **S0 (days, no byte changes): the consistency checks use an index.** Same bytes, same refusals; it
  removes the 7.7 ms per finished order. It ships with decision 1 (a), a retry at the next hour.
- **S1 (this week, no journal change): compress the stored object.** The digest stays the digest of
  the encoding-4 bytes, so every journal record and every replay is unchanged. A stopgap: it fixes
  the upload for about two months, not memory or encode time. It is built only if the t3.small rig
  shows today's encode fits `WEDGED`; otherwise S2 is the first real step.
- **S2 (the fix for the growth today): snapshot encoding 5 keeps only the batches a live order or
  an account's rotation names.** It adds one value (5) to the snapshot record's `format`, so it
  ships reader first, writer second.
- **S3 (before open sign-up or 100x load): bounded order history.** Client ids and finished
  orders are remembered for a horizon set by records. It changes answers, so it needs the owner.

## 1. Facts from the code

| Fact | Where |
| --- | --- |
| The writer snapshots on the hour; a failed try is retried after 60 s | `crates/fbx-budget/src/lib.rs:34-36`; `crates/fbx-api/src/service.rs:2052-2076` |
| The snapshot runs inside the server loop's step: encode, put, commit. Nothing else is served or sealed while it runs | `service.rs:1187-1208`; `crates/fbx-server/src/writer.rs:1205-1244` |
| The snapshot record must be the very next record after the one it covers, so the upload cannot move off the loop without a grammar change | `crates/fbx-server/src/snapshot.rs:86-94`; `replay.rs:733-741` |
| A format-2 writer encodes encoding 4: the book is written in encoding 3, read back into a `Value` tree, then encoded and checked again | `snapshot.rs:27-35`; `encoding4/state.rs:13-22`; `encoding4.rs:3545-3553` |
| Replay re-encodes the whole book at every encoding-3 or encoding-4 snapshot record and checks the digest | `replay.rs:169-173`, `:743-763` |
| A format-2 journal accepts snapshot encoding 4 only (1 to 3 are format 1's) | `crates/fbx-journal/src/kinds.rs:69-73`, `:272-281` |
| Each put is create-only, Compliance-locked for the store's retention (2,557 days on the pilot's production phase), and replicated to the backup bucket | `crates/fbx-io/src/store.rs:197-235`; `deploy/aws/ansible/pilot-phase.yml:81`; `deploy/aws/terraform/pilot/main.tf:360-385`, `:567-600` |
| The pilot seals every 500 ms | `deploy/aws/compose.pilot.yaml:29`; `deploy/aws/ansible/pilot-phase.yml:61` |
| The rollout refuses when the newest snapshot is 20,000 rows or more behind the head | `deploy/aws/pilot-rollout.sh:20`, `:777-791` (U5) |

## 2. What is in the snapshot

### 2.1 Bytes per entry (derived from the encoding, measured with the oracle)

Command: `python3 -I 384-measure/entry_bytes.py check/snapshot_encoding_4.py` (a 20-line script that
calls the oracle's own encoders on one entry each). Evidence folder for every measurement here:
`~/claude/fbx-next/design-review-2026-11-18/real-money-pilot/384-measure/` (scripts and logs).

| Structure (encoding 4) | Grows by one entry per | Bytes an entry |
| --- | --- | --- |
| `book.batches`: batch id → seal position `{gen, seq}` | seal (2 a second) | 37 |
| `book.placed`: (account, client id) → position of the first answer | place request answered by the engine, accepted or refused | 50-58 |
| `engine.accounts[a].answers`: client id → first answer | the same | 42-50 accepted, 52-60 refused |
| `engine.gone`: order id → [account, how, batch] | order filled, cancelled, expired or replaced by a modify | 35-39 |
| `custody.client_ids`, `withdrawals`, `dispositions` | custody operation (none for testers on the pilot) | not measured |

The range is the client id's width (7 to 2^41). These are encoded bytes; the heap behind each
entry is larger (2.3 measures 80 B of heap per batch entry against 37 encoded). A placed order that later finishes costs
`placed + answers + gone` = 127 to 147 bytes. A refused place costs 102 to 118 bytes.

### 2.2 Which part grows, checked against the pilot

- Seals: 2 a second × 86,400 s × 37 B = 6.39 MB a day, 266 kB an hour.
  `python3 -c 'print(2*86400*37, 7200*37)'` → 6,393,600 and 266,400.
- Measured: (77.5 − 56.2) MB in 80 h = 266 kB an hour, 6.39 MB a day.
  `python3 -c 'print((77.5-56.2)*1e6/80, (77.5-56.2)*1e6/80*24)'`.
- So `batches` explains the whole measured growth to within the measurement's three digits; orders
  add a share below that resolution. The object holds at most 77.5 MB / 37 B = 2.09 M batch entries
  (an upper bound: the fixed part is 8 kB and the order part is not known),
  about 12.1 days of seals at 2 a second, and each seal brings two journal rows (seal, outcome):
  2 × 2.09 M = 4.19 M rows, the journal's measured 4.2 M rows.
- The prior reading said orders are the growth. They are not, on the pilot today; they are the
  growth an abuser controls (2.4) and the growth at 100x order flow (section 5, "S3 runway").

### 2.3 Memory and time at pilot shape (measured offline)

A throwaway `#[ignore]`d test (never committed; the code is in the review files as
`measure_snapshot_growth.rs`) loads the encoding-4 fixture state
(`check/snapshot_encoding_4_state.json`) with `encoding4::parts`, adds N batch entries to
`Book.batches`, then times `snapshot::encode_4` and `encoding4::decode` + `parts`. Release build,
toolchain 1.96.0, on gurjar (Intel i5-4570T, 2.9 GHz, 2013), one thread. Peak memory is `VmHWM`
over `VmRSS` after resetting it through `/proc/self/clear_refs`.
Command: `GONE=0 SIZES=0,500000,1000000,2090000,4000000 cargo +1.96.0 test --release --locked -p
fbx-server --lib measure_snapshot_growth -- --ignored --nocapture --test-threads=1`.

| Batches | Object | Encode | Decode + restore | Transient memory of the encode |
| --- | --- | --- | --- | --- |
| 500,000 | 18.5 MB | 1.55 s | 2.39 s | at least 0.5 GB |
| 1,000,000 | 37.0 MB | 3.03 s | 4.73 s | at least 0.56 GB |
| **2,090,000 (the pilot today)** | **77.3 MB** | **6.04 s** | **9.84 s** | **2.08 GB** (fresh process) |
| 4,000,000 (about 12-22 at this rate) | 148.0 MB | 11.2 s | 17.4 s | at least 2.2 GB |

Rows after the first reuse memory the allocator kept, so "at least"; the 2.08 GB is from a fresh
process (`GONE=1000 SIZES=2090000`). `Book.batches` itself holds 168 MB at 2.09 M entries (80 B an
entry) in the live process, all day.

The quadratic check: `batches_named` looks each named batch up in a `Vec` of every batch
(`encoding4.rs:1965-2002`, `known.contains(b)`). Adding finished orders whose batch is the newest:

| Batches | Finished orders naming a recent batch | Encode | Decode |
| --- | --- | --- | --- |
| 2,090,000 | 1,000 | 13.6 s | 16.8 s |
| 2,090,000 | 5,000 | 44.6 s | 47.6 s |

7.7 ms an order on each side: every filled or expired order the bot makes adds 7.7 ms to every
later snapshot and every restart, growing with the batch count.
`python3 -c 'print((44638-6040)/5000, (13618-6040)/1000)'`.

These figures are from a 2013 desktop core, not a t3.small. They conflict with the pilot: a 6 s
encode and a 2 GB transient on a 2 GB host do not fit an object that lands at 07:00:03. Either
the pilot's encode is faster, or S3's Last-Modified is the time the put started rather than ended,
or the host swaps. The S1 rig settles it (section 8).

### 2.4 Orders: what a trader controls

`Engine::place` remembers the answer to every client id, refusals included (`engine.rs:659-679`),
and `Book::place` records its position (`book.rs:2215-2223`). Refusals by admission
(`too_many_open`, `book_full`) write nothing (`writer.rs:640-648`), but refusals by the engine
(`collar`, `funds`, `zero_size`, `price_range`, `value_too_large`) are remembered. One account at
its rate limit of 20 requests a second, each a fresh client id with a price outside the band:
20 × 86,400 × (52 + 58) B = 190 MB a day of encoded snapshot, more in heap, with no funds needed.
It is a ceiling: it assumes the account sustains its 20 a second (`crates/fbx-api/src/main.rs:38`)
and the engine refuses each one after the writer's own range checks (`writer.rs:2511`), for
example `no_reference` (`engine.rs:1173`) or `collar`. `python3 -c 'print(20*86400*(52+58))'` → 190,080,000. Open sign-up is closed (plan
1zy decision 2), so today only the operator's bot and the four seats can do this.

### 2.5 When every try fails, and what happens then

A try is one put of the whole object inside `bucket_call` = 3.75 s, at most two attempts of 1.875 s
(`fbx-budget/src/lib.rs:304-317`). At 77.5 MB a 1.875 s attempt needs 41 MB/s (330 Mbit/s).
`python3 -c 'print(77.5/1.875, 77.5/1.875*8)'`. A t3.small's sustained network baseline is about
0.13 Gbit/s (third-party measurement, cloudonaut.io 2018) with bursts to 5 Gbit/s from a credit
bucket, so the upload already rides burst credits: at baseline 77.5 MB takes 4.8 s, past the call.
`python3 -c 'print(77.5*8/130)'`.

The first try on the hour fails in three hours of four and the retry usually works, so a try's
time is now about the attempt bound. Each further try needs the same bytes in the same time while
the object grows 8% a day (6.2 / 77.5). If a try's time is linear in its size, every try fails once
the object is 10% to 25% larger than today: 7.8 to 19 MB more, 1.3 to 3.1 days after 12-11 08:00Z,
so **between 2026-12-12 and 2026-12-14**. This is a scenario, not a measurement: the 10% to 25%
margin is assumed (the spread of a try's time is not known), and the encode time before the put is
left out.
`python3 -c 'print(77.5*.1/6.2, 77.5*.25/6.2)'`. The owner can pin it from the pilot's
`snapshot failed` log lines; the plan does not read the pilot.

What breaks first, in order (each item a scenario under its stated assumptions):
1. **Locked orphans, from the first all-fail hour.** A timed-out try still lands its object (07:00,
   07:01, 07:02 all present). Each lands Compliance-locked for 2,557 days and is replicated: with
   every try failing, and assuming each failed try lands a whole object in both buckets (as the three
   objects of 07:00-07:02 did in the primary), the 60 s retry writes 60 × 77.5 MB × 2 = 9.3 GB an hour, 223 GB a day, none
   of it deletable for seven years. At S3 Standard's US$0.023 a GB-month, each day of this adds
   US$5.1 a month for seven years; a week adds US$36 a month, a month US$154 a month, against the
   pilot's US$150 a month budget. `python3 -c 'd=60*77.5*2*24/1000;print(d, d*.023, 7*d*.023, 30*d*.023)'`.
2. **Rollouts stop after about 83 minutes.** The journal grows 4.2 M rows in about 12.1 days, 14,400
   rows an hour (assumed steady; missed seals write fewer), so U5's 20,000-row bound is passed 83 minutes after the last good snapshot and
   `pilot-rollout.sh` refuses every rollout, including the one that would fix this.
   `python3 -c 'print(4.2e6/12.1/24, 20000/(4.2e6/12.1/24)*60)'`.
3. **A restart replays the whole tail.** `START_BOUND` holds "up to an hour of replay"
   (`fbx-budget/src/lib.rs:43-47`). Each hour without a snapshot adds 14,400 rows. At the budget's
   own replay bound (`REPLAY_CHUNK_BOUND` 1 s a 1,000 records, a ceiling, not a measured pace) a
   day's tail may take up to 346 s, six times the start bound. The real pace on a t3.small is not
   measured here.
4. **A pause each hour, then each minute.** Every try stops the loop for the encode (2.3) and up to
   `bucket_put` = 3.75 + 5.625 s for the put: 6 s + 3.75 s to 6 s + 9.4 s on 2.3's figures. The
   service journals the seals it missed as `seal_skipped` on its next step (`service.rs:1180-1208`),
   so up to about 20 to 30 seals a try are skipped.
   When every try fails this happens every minute.
5. **Memory and the start.** By 2.3 the encode already needs about 2 GB on top of the 168 MB the
   map holds, and a restart's decode takes 9.8 s against `DECODE_BOUND` of 2 s, inside the 60 s
   start bound only while the decode stays under about 50 s. If the pilot matches the offline
   numbers, memory breaks before the upload; if it does not, the upload breaks first.

6. **A full replay re-encodes every hourly snapshot.** Replay encodes the whole book again at each
   encoding-4 record (`replay.rs:743-763`). About 290 hourly records so far, at 2.3's linear
   3 s per million batches, sum to about 290 × 3 s × 1.05 M average batches ≈ 15 min of encoding,
   growing with the square of the journal's age: the drill, the daily audit and any start with no
   usable snapshot pay it. `python3 -c 'print(290*3*1.045/60)'`.

The orphans (1) and the rollout block (2) come first. A release must reach the pilot before every
try fails, or decision 1 applies.

### 2.6 What the stored objects already cost

Every hourly object is locked for seven years in two buckets. Assuming growth from zero, one good
object an hour, two full copies, no orphans and today's price: since launch (about 12.1 days, 6.39
MB a day of growth) the hourly objects sum to 2 × 24 × 6.39 × 12.1² / 2 MB = 22 GB; after a year of
this growth they would sum to 20 TB (US$470 a month, locked). Bounding the object is a cost
question as much as a timing one. `python3 -c 'print(2*24*6.39*12.1**2/2/1e3, 2*24*6.39*365**2/2/1e6, 2*24*6.39*365**2/2/1e3*.023)'`.

## 3. Who reads each growing structure

| Structure | Reader | Why | Smallest set that keeps every answer and replay identical |
| --- | --- | --- | --- |
| `Book.batches` | `Book::commitment` (`book.rs:2296-2327`) | the seal position of each sealed order's first batch, hashed into `C` | the batches of live orders (sealed or not: an unsealed order's batch is set when it first seals and kept after) |
| | `encoding3::Object::check` (`encoding3.rs:743-781`), `encoding4::batches_named` (`encoding4.rs:1963-2004`), `sealed_consistent` (`:2007-2057`) | snapshot consistency rules: every batch any entry names must have a `batches` entry | a rule, not an answer; encoding 5 drops it for `gone` and `answers` |
| | nothing in `fbx-api` reads it | | |
| `engine.gone` | `Engine::not_live` (`engine.rs:1137-1149`) | a cancel or modify of a finished order answers `already_filled` / `already_cancelled` / `already_expired` with its batch; an unknown id answers `unknown_order` | every finished order, forever, if the answer must stay the same. Pruning changes `order_refused`'s reason in the journal, so the prune point must be journaled or replay diverges |
| `answers` + `placed` | `Engine::place` (`engine.rs:663`), `Book::admit` (`book.rs:1942`), `Book::place` (`book.rs:2180`), `Writer::handle` (`writer.rs:656-664`) | a repeated client id returns the first answer and its record position and places nothing | every client id ever used, if a resend at any age must be safe. Forgetting one turns a late resend into a second order: money |
| all four | replay (`replay.rs:743-763`) | re-encodes the whole state at every snapshot record and compares the digest | whatever the snapshot encoding of that record held at write time |
| order history | `GET /v1/history` reads the journal by account (`crates/fbx-api/src/http.rs:7422-7460`), not the book | | pruning the book changes no history answer |
| audit | `snapshot::check` (drill) checks every named object's digest and decodes encodings 3 and 4; any other format passes on its digest alone (`snapshot.rs:179-215`); the daily audit replays the journal | | the drill must decode every encoding the journal names, encoding 5 included (S2) |
| lifecycle | `encoding4::state` builds encoding 4 from encoding 3's book bytes (`encoding4/state.rs:13-22`); `parts` restores through `encoding3::book_from_bytes` (`state.rs:94`); `snapshot::restore` picks the newest named object and passes over the rest by name (`snapshot.rs:55-110`); `SegmentStore::snapshots` lists keys of exactly 20 digits (`store.rs:177-192`, `:380`; used by tests only) | every path a snapshot travels | each must know encoding 5 (S2) and the compressed key (S1) |

Answers that would change and whether that is acceptable:
- Pruning `batches` to live orders' batches changes no answer and no journal record once encoding
  5 is the snapshot encoding (S2). Acceptable.
- Pruning `gone` changes the reason and the returned batch on a cancel or a modify of an old order from `already_*` to
  `unknown_order`. Both refuse; nothing moves. Acceptable to a client, but it is a journal
  difference, so it needs a journaled horizon (S3).
- Pruning `answers` / `placed` makes a resend of an old client id place a new order. Not
  acceptable without a rule that refuses old client ids instead (S3).

## 4. Options

Runway is the time until the object again reaches today's 77.5 MB, the size at which tries begin
to fail. Pilot: 6.39 MB a day of seals plus orders. 100x: 100x the order flow, same seals.

| Option | What it buys | Cost and risk | Encoding / grammar / replay |
| --- | --- | --- | --- |
| (b) Compress the object (S1) | measured 6.0x (deflate level 1, 0.42 s for 77 MB) to 26x (xz preset 0, 3.0 s) on a synthetic batches map (`384-measure/compress.py`); upload of today's object 12.8 MB. Runway at 6x: the object reaches 6 × 77.5 MB = 465 MB in 61 more days at pilot load | about 150 lines; the encode pause grows by the compression time; memory and encode time unchanged; a rollback to a release that cannot read it replays from the last uncompressed snapshot | none: digest over the uncompressed bytes, journal records identical, replay identical; the object's key changes |
| (c) Upload in parts, each part inside `bucket_attempt` | lifts the per-call limit; the whole upload is still a pause of the loop (1) and still locked for seven years | multipart with Object Lock and `If-None-Match` on completion; an aborted upload leaves parts to clean; the total pause is unbounded as the object grows | none; a stopgap that hides the growth |
| (a) Prune `batches` to the live orders' (S2) | the object stops growing with time: about 37 B × (live orders + accounts) plus orders' history. Runway at pilot: none needed for seals; orders' share left | snapshot encoding 5; a deterministic switch point | adds encoding 5 to the snapshot record (grammar value), replay switches at the first encoding-5 record |
| (a) Prune `gone`, `answers`, `placed` after a records horizon (S3) | bounds the order share: at 100x and an abuser, the only growth left | changes refusals and the client-id rule; owner decision | a rule version or record format, journaled; replay prunes at journaled points |
| (d) Incremental snapshots (base plus deltas) | upload per hour proportional to change, not size | a delta format is a second journal; restore reads N objects; every delta locked seven years; memory unchanged | new encoding, new restore path; the journal already is the delta |
| (e) History into the archive | `gone` and `answers` served from the journal or archive by query | a database read on the request path under the lease (`STATEMENT_BOUND` per request), or a second index; the history route already does this for reads | grammar unchanged; the duplicate check moves out of the engine: large |
| (f) Network path: S3 gateway endpoint or a larger instance | if the host reaches S3 through a NAT or the internet, a gateway endpoint is free and removes the NAT; a larger instance raises the baseline | terraform, an owner-approved AWS write; buys a factor, not a bound | none. The terraform names the default VPC and an EIP on the host (`main.tf:11-16`, `:844-851`) and no NAT gateway; the brief says NAT. Unverified |

Stopgaps: (b), (c), (f). The fix: (a) for batches now, (a) or (e) for orders before open sign-up.
(d) is rejected: it rebuilds the journal. (c) is rejected: it lengthens a pause it cannot bound.

### 4.1 Build versus buy

Searched 2026-12-11. Event-sourcing stores (EventStoreDB, Akka Persistence) keep snapshots as the
latest state and delete old ones; the state itself is the application's to bound. Kafka's log
compaction keeps the latest record per key and drops tombstones after `delete.retention.ms`: the
same idea as S3, a horizon after which an id is forgotten. LMAX keeps the journal and a periodic
snapshot of in-memory state that holds open orders and balances, not finished orders. Exchanges
bound client order ids: Binance requires `newClientOrderId` unique among open orders only
(developers.binance.com, spot trading endpoints); FIX ClOrdID must be unique within a trading
day. Nothing here can be bought: the snapshot format, the digest rule and replay are this
exchange's. What is reused: a standard compressor (S1: `zstd` or `flate2`, both widely used Rust
crates; the choice is pinned by a measurement in S1), and the open-orders-plus-horizon rule for
client ids (S3).

## 5. Slices

### S0. The consistency checks look batches up in an index (same bytes, same refusals)

- `batches_named` (`encoding4.rs:1963-2004`) builds a `BTreeSet` of the batch keys once and looks
  each named batch up in it; `sealed_consistent` (`:2007-2057`) builds a `BTreeMap` from key to
  position once and reads the sealed batch's position from it. `encoding3::Object::check` already
  uses a set (`encoding3.rs:751`). The named list is walked in the same order, so the first missing
  batch, and so the error text, is the one the scan finds. Duplicate or unsorted keys never reach
  these checks: `keyed_pairs` refuses them first (`encoding4.rs:391-409`), and both `encode_state`
  and `decode` run `snapshot` before `consistent` (`:3545-3570`).
- Tests (fail on `main` by time; equivalence pinned besides):
  - `the_indexed_checks_accept_and_refuse_exactly_as_the_scans_did`: the old two functions kept as
    the test's oracle; 5,000 generated states (pinned seed) from the fixture state, each with a
    random named batch removed, a sealed position changed, or nothing changed; same `Ok` or the
    same error text from both.
  - `a_snapshot_with_many_batches_and_many_finished_orders_encodes_in_linear_time`: 200,000
    batches and 20,000 finished orders naming the newest encode and decode in under twice the time
    of the same state without them (on `main` about 150x, by 2.3's 7.7 ms an order, scaled).
  - The fixture byte tests (`fixture_bytes`, `test_snapshot_keeps_its_existing_bytes`,
    `the_rust_encoder_refuses_every_state_the_oracle_refuses_for_the_same_reason`) stay green
    unchanged.
- Wrong builds: an index built per lookup; a check removed instead of sped up; the named list
  walked in another order.
- Shipped with S0: decision 1 (a).

### S1. The stored object is compressed (no journal change)

- First, the rig: a scratch t3.small in us-east-1, the pilot's release image, the state of 2.3 at
  2.09 M batches, a scratch bucket with the same Object Lock and replication settings (never the
  pilot's bucket). Measure encode, compression at each candidate, put time over 20 tries, and peak
  memory. This settles 2.3's conflict with the pilot before anything else is built.
- `Writer::snapshot` encodes as today, takes the digest of the encoding-4 bytes as today, then
  stores `compress(bytes)` at `snapshots/<gen>/<seq>.z`. The journal record is unchanged.
- `snapshot::load` and `snapshot::check` try the position's `.z` key, then its old key. A `.z`
  object that is unreadable, past the ceiling, or not the named digest is passed over by name and
  the old key at the same position is tried; only if both fail does the start move to the next
  older snapshot record. Decompression stops at a fixed ceiling (a new
  `fbx_budget::SNAPSHOT_BYTES_MAX`, a size, not a time). The digest is checked on the decompressed
  bytes, as now. The put stays create-only with the same byte-equality and retention checks after a
  412 (`store.rs:197-235`), on the compressed bytes. `parse_snapshot_key` learns the `.z` suffix.
- The compressor and level are chosen on the rig: compression may add at most 0.5 s to the step at
  today's state (deflate level 1 took 0.42 s for 77 MB in Python's C zlib on gurjar); the smallest
  object that does wins. S1 does not shorten the encode itself; if the rig confirms an encode past
  `WEDGED`, S2 is the only fix and S1 is skipped.
- Rollout in two steps, each its own release: S1a reads both keys and writes the old; S1b writes
  `.z`. A rollback from S1b to S1a is safe. A rollback below S1a after S1b wrote a snapshot is not
  supported: that release finds no snapshot it can read since S1b and replays from the last
  uncompressed one, a tail that passes the start bound within hours. The rollout names S1a as the
  only rollback target once S1b has run, and the rehearsal proves S1b → S1a.

Tests (fail on `main`, where no `.z` path exists):
- `a_compressed_snapshot_restores_to_the_state_the_uncompressed_one_restores`
  (`crates/fbx-server/tests/writer.rs`): one journal, one snapshot written each way, two starts
  from each, books compared field by field and both replay the same tail.
- `a_compressed_snapshots_journal_record_is_the_uncompressed_ones` : the record line is byte-equal.
- `a_snapshot_whose_decompressed_bytes_pass_the_ceiling_is_passed_over_by_name`.
- `a_start_that_finds_only_the_old_key_still_restores` (S1a against an S1b-less bucket).
- `a_corrupt_compressed_object_falls_back_to_the_old_key_at_the_same_position`, and
  `...then_to_the_older_snapshot` when both fail; the drill (`snapshot::check`) reports the bad `.z`
  by name in both cases.
- `a_retried_compressed_put_that_finds_its_own_bytes_is_accepted_and_other_bytes_are_a_breach`.
- Wrong builds: digest over compressed bytes; no ceiling; `.z` not tried first; the old key no
  longer read; a bad `.z` that skips the old key at the same position.

### S2. Snapshot encoding 5: only the batches something live names (the fix for seals)

The keep-set. K(state) = the `open.batch` of every live order, the sealed batch and every sealed
order's batch, and every value in `engine.rotation`. A pure function of the state.

- **Encoding 5** is encoding 4 with `book.batches` restricted to K: same fields, same order, same
  checks, except that `batches_named` requires entries only for K's members; the batch ids inside
  `gone` and `answers` stay as they are. Encoding 4's checks are untouched for encoding-4 objects.
- **The switch is a journal record.** `Book` gains `pruned: bool`, false today. The first encoding-5
  snapshot record switches the book:
  - its digest is the digest of encoding 5 of the state at the record it covers, restricted to K
    (a projection; the book is not changed to compute it);
  - applying the record, live (after its commit) or in replay (in `again`), sets `pruned` and drops
    every batch not in K. Applying it to a book that is already pruned changes nothing.
  - So: a full replay meets the record and computes the same digest from the same unpruned state;
    a restore from an encoding-4 object before the switch replays across the record and prunes at
    it; a restore from an encoding-5 object starts pruned (encoding 5 implies it) and then replays
    its tail, whose first record is that snapshot record itself (`snapshot.rs:140-158`: the tail
    starts after the covered record); re-encoding the already-pruned state gives the same digest,
    and applying the record again changes nothing.
- **After the switch, a sweep after every outcome.** `Book::clear`'s end (where the outcome's
  records are complete) drops every batch not in K. Empty batches, finished orders' batches and
  rotation numbers that moved are all removed by the same sweep; a batch still named is never
  removed, since K is recomputed from the whole state each time. The sweep reads the map, which is
  small after the switch. Between the seal and its outcome the sealed batch is in K. Positions of
  kept entries are never rewritten, so a resting order's seal position keeps its generation and
  sequence and `commitment` (`book.rs:2296-2327`) is unchanged.
- **Recovery.** `pruned` is book state: a region-loss recovery into a new generation keeps it, and
  a recovery cut that drops the switch record replays to an unpruned book, as the chain says.
- **Grammar.** `kinds.rs` accepts encoding 5 in a format-2 generation; once the chain holds an
  encoding-5 record, an encoding-4 record is refused ("a snapshot encoding older than one already
  used") in replay and by the writer. `fbx_append` checks no snapshot field, so no migration.
- **Writers.** S2a reads and replays encoding 5 and the switch, and writes encoding 5 whenever its
  book is pruned, encoding 4 otherwise; it never makes the switch itself. S2b makes the switch: its
  first snapshot writes encoding 5. A rollback from S2b to S2a is safe (S2a keeps writing 5). A
  rollback below S2a once the journal holds an encoding-5 record is impossible (the older release
  refuses the journal); the rollout says so before S2b runs.
- **Size after S2.** The batches map holds at most |K| ≤ live orders + 1 + accounts entries:
  at the pilot's `FBX_BOOK_OPEN_MAX` = 190 and its handful of accounts, under 10 kB. Accounts grow
  with sign-ups (one rotation number each). `gone`, `answers` and `placed` still grow: S2 bounds
  time, not orders.

Tests (fail on `main`, where encoding 5 does not exist):
- `the_live_writers_book_and_a_full_replays_book_are_equal_across_the_switch`: a journal with
  encoding-4 snapshots, the switch, empty batches, orders resting across the switch, fills, a
  rotation tie, then more snapshots; field by field, and the next snapshot's digest.
- Differential, pinned seed: `a_restore_from_each_snapshot_equals_a_full_replay_to_the_same_record`:
  20,000 batches with orders resting across many batches, modifies, cancels, the switch, and a
  region-loss recovery into a new generation after it; for every snapshot record, restore from its
  object and replay the tail; equal to a replay from the launch.
- `a_restore_whose_newest_object_is_missing_or_refused_replays_across_the_switch_from_encoding_4`.
- `a_commitment_after_the_switch_names_the_same_seal_positions_as_before` (an order resting since
  before the switch, in an older generation).
- `the_sweep_keeps_every_batch_the_state_names_and_nothing_else` (property test over K).
- `an_encoding_4_record_after_an_encoding_5_one_is_refused`; `s2a_writes_encoding_5_after_the_switch`.
- `the_drill_decodes_encoding_5`.
- The oracle `check/snapshot_encoding_5.py` (from `snapshot_encoding_4.py`) and its selftest publish
  fixed bytes, as encodings 3 and 4 do.
- Wrong builds: a live order's batch dropped; pruning before the switch record; the switch keyed to
  wall time or the release; a sweep only when an order leaves; the digest of the switch record
  taken after pruning in one path and before in another; gone/answers batch ids dropped.

### S3. Order history within a records horizon (before open sign-up)

Not designed here past its rule; it needs decision 3, and its own plan.
- Order of checks for a place: (1) a remembered client id returns its first answer, as today;
  (2) else a client id at or below the account's floor is refused `client_id_stale` and not
  remembered; (3) else if the account's remembered ids are at the cap, the place is refused
  `too_many_ids` and not remembered; (4) else as today. Steps 2 and 3 run before anything is
  remembered, so refusals cannot fill the cap.
- The floor: when an answer is forgotten (H batches after it was given, H a market limit journaled
  by `limits_changed`), the floor rises to the larger of itself and that client id. It is book
  state, in encoding 6 and replayed like any other. A client that used a high id once cannot later
  use lower ones: clients must use rising client ids, as the API already asks of nonces. A retry
  inside H always hits step 1.
- Finished orders: `gone` keeps an order for H batches after it finished. A cancel or modify of an
  older one answers `unknown_order` with no batch, or a new `already_done` (order ids rise, so a
  per-book floor tells a pruned id from one never issued). Tests cover cancel and modify, reason
  and batch.
- Both change journaled refusals: a new rule version, in force from the seal that carries it.
- Size: at most cap × accounts remembered answers plus H batches of finished orders.

### S3 runway: 100x order flow

With S2, growth is orders only. At pilot load orders are below the measurement's resolution
(2.2). At 100x order flow, call the order rate R a second: 140 B × R × 86,400 a day; R = 10 gives
121 MB a day, the 77.5 MB limit of today's upload in 15 hours without S1, 3.8 days with S1 at 6x.
`python3 -c 'r=10*140*86400;print(r, 77.5e6/r*24, 6*77.5e6/r)'`. So S3 is due before 100x.

## 6. Verification for every slice

- Tests above, each failing on `main`.
- Differential replay (S1, S2): a pinned-seed journal; for each snapshot, restore plus tail equals
  a full replay from the launch: every field of `Book`, then the digest of the next snapshot.
- Size and time at pilot shape: `measure_snapshot_growth` (2.3) becomes a committed `#[ignore]`d
  test run in the scheduled suite; the S1 rig measures upload time of the compressed object from a
  t3.small in us-east-1 to a scratch bucket with the same Object Lock settings (never the pilot's).
  Done when: for S1, today's state (2.09 M batches) compresses and uploads inside one
  `bucket_attempt`; for S2, the batches map holds at most |K| entries at every outcome of the
  differential journal and, at pilot shape (190 live orders, 10 accounts, 2.09 M batches before
  the switch), the object after the switch is the fixed part plus 37 B × |K| plus the orders' share.
- Upgrade rehearsal (`check/upgrade_rehearsal.py`): add U16, "the new exchange started from a
  snapshot the old one wrote (restored_from is set) and its next snapshot restores", and for S2,
  U17, "a journal holding the old release's encoding-4 snapshots replays in full under the new
  release". Each run is old release → S1a → S1b (→ S2a → S2b), with a restart between each.
- Rollout: U5 stays at 20,000 rows; it is the alarm that S1 must beat.

## 7. Decisions for the owner

1. **What to do if every try fails before S1 or S2 is on the pilot.** There is no setting that
   turns snapshots off (`service.rs:2206-2208` reads the constant). Each all-fail hour leaves 60
   locked 77.5 MB objects in each bucket. Options: (a) a one-line release that retries a failed
   snapshot at the next hour instead of after 60 s (`SNAPSHOT_RETRY`, a retry spacing, not an
   operation's bound), cutting orphans 60x; (b) accept the orphans for the days until S2.
   Recommended: (a), shipped with S0, because U5 blocks every rollout 83 minutes after the last
   good snapshot: the release carrying S0 and (a) must reach the pilot while some hourly try still
   works, or the owner must run that one rollout with U5's bound raised by hand.
2. **Build S0 now, then the S1 rig, then S2; S1 only if the rig shows the encode fits; S3 before
   open sign-up.** Recommended: yes.
3. **S3's rule: refuse client ids older than a records horizon, and forget finished orders after
   it.** Recommended: yes, H = one day of batches, with a cap of remembered ids per account;
   alternative: keep every id forever and cap order requests per account per day.
4. **Retention of snapshots.** Snapshots are a cache of the journal, not records; locking each for
   seven years in two buckets costs more each day. Recommended: put snapshots under a separate
   prefix with a short Compliance period (for example 35 days) by a bucket policy that allows it;
   needs the retention review that set 2,557 days.

## 8. Open points (unverified)

- The pilot's real upload time and its spread; the date every try fails is an estimate (2.5).
- Whether the pilot reaches S3 through a NAT gateway (the brief) or the internet gateway (the
  terraform).
- The t3.small baseline bandwidth (a 2018 third-party figure).
- The pilot's order count: inferred small from 2.2, not read.
- Compression ratios are on a synthetic batches map with a random seal gap; the real map may
  compress better or worse.

## 9. Review

Review 1: Codex `gpt-6.1-terra`, medium, read-only, on revision 1 (commit ac63ea00). File:
`~/claude/fbx-next/design-review-2026-11-18/real-money-pilot/384-plan-codex-terra1.txt`.
Verdict: BUILD AFTER fixing the S2 switch and rollback semantics, defining complete pruning and
recovery transitions, and specifying S1 rollback and object fallback tests.

| # | Finding | Answer |
| --- | --- | --- |
| P1 | S2a writing 4 contradicts "4 refused after 5" on rollback | Fixed: S2a writes 5 whenever its book is pruned; only S2b makes the switch (S2, Writers) |
| P1 | Pruning "when an outcome removes its last order" leaks empty batches and stale rotation numbers and could drop a named batch | Fixed: K defined over the whole state; a sweep after every outcome; positions never rewritten (S2) |
| P1 | The switch record's digest against the pruning is underspecified; restore and full replay can disagree; recovery | Fixed: digest = encoding 5 of the projection of the covered state; applying the record prunes, idempotently; restore paths and recovery spelled out and tested, including a missing or refused newest object (S2) |
| P1 | S1's rollback below S1a is not safe | Accepted: declared unsupported once S1b has written; S1a is the only rollback target; rehearsal S1b to S1a (S1) |
| P1 | S3's floor rule can refuse a legitimate retry; refusals can fill the cap | Fixed: remembered answers first, floor from forgotten ids only, cap and floor before anything is remembered; rising client ids stated as the client's duty (S3) |
| P2 | S0: `sealed_consistent` needs the position, not membership; refusal equivalence unproven | Fixed: a key-to-position map; same walk order; an oracle test against the old functions on 5,000 generated states (S0) |
| P2 | 190 MB a day is encoded bytes under assumptions | Agreed: labelled a ceiling with its assumptions and the heap note (2.1, 2.4) |
| P2 | S1 lacks a discovery and fallback contract; the drill passes unknown formats on digest alone | Fixed: per position `.z` then old key, then older; listing learns `.z`; put checks kept; the drill row corrected and encoding 5 added to it (S1, section 3) |
| P2 | Timeline and cost figures are conditional | Agreed: each labelled a scenario with its assumptions; the replay figure called a ceiling (2.5, 2.6) |
| P2 | S2 does not bound orders or accounts; "under 1 MB" does not follow | Agreed: S2 bounds time, not orders; acceptance restated as K's size and the orders' share; S3 bounds the rest (S2, section 6) |
| P3 | 2.09 M is an upper bound; skipped seals omit encode and later journaling | Fixed: called an upper bound; skipped seals restated with the encode and `seal_skipped` (2.2, 2.5) |
| P3 | Reader table misses lifecycle paths | Fixed: a lifecycle row (state build, restore through encoding 3, selection and pass-over, listing) (section 3) |

No finding was rebutted. Revision 2 is not re-reviewed.

