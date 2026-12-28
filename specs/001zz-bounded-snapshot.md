# Plan 1zz: a records snapshot that stops growing (#384 part 1)

Status: plan, revision 3, 2026-12-11. S0 and S1 (S1a, S1b) are built on branch
`feat/1zz-s0-s1-snapshot` (section 5.1); R, S2 and S3 are not. Review 1
(`384-plan-codex-terra1.txt`) said BUILD AFTER S2's switch and rollback, complete pruning and
recovery, and S1's rollback and fallback; revision 2 answered it. Review 2
(`384-plan-codex-terra2-findings.txt`) said BUILD AFTER S0's retry, an abuse bound brought
forward, and every S2 reader; revision 3 applies the coordinator's rulings on it (section 9). Class A: records, replay, retention.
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
host are as close or closer. These are encoding 4's numbers, a format-2 journal's; the pilot's
journal is format 1 and its encoding 3 takes 0.6 s and 575 MB at the same size (0.2). A format-2
journal is supported up to 200,000 batches (1.2 days of seals) until S2 ships (0.2).

Order of work:
- **S0 (days, no byte changes): the consistency checks use an index.** Same bytes, same refusals; it
  removes the 7.7 ms per finished order. It does not make the upload fit: the object is the same.
- **S1 (this week, no journal change): compress the stored object.** The digest stays the digest of
  the encoding-4 bytes, so every journal record and every replay is unchanged. A stopgap: it fixes
  the upload for about two months, not memory or encode time. It is built only if the t3.small rig
  shows today's encode fits `WEDGED`; otherwise S2 is the first real step.
- **R (before S2b and before any real money): refusals are refused at admission and accepted
  places are budgeted per account.** Nothing new in the journal; what one account can make the
  engine remember falls from up to 190 MB a day to Q × 147 B a day.
- **S2 (the fix for the growth today): snapshot encoding 5 keeps only the batches a live order or
  an account's rotation names.** It adds one value (5) to the snapshot record's `format`, so it
  ships reader first, writer second, and every independent reader of the journal must accept it
  first.
- **S3 (before open sign-up or 100x load): bounded order history.** Client ids and finished
  orders are remembered for a horizon set by records. It changes answers, so it needs the owner.

## 0.1 Measured 2026-12-11

Records: `design-review-2026-11-18/real-money-pilot/rig-20261211/RIG-RUN.txt` and issue #384's
comment of 12:30Z.
- On the live pilot the hourly snapshot (77.5 MB, growing 6.4 MB a day) failed its first try at
  07, 09, 10, 11 and 12:00Z and the retry worked within 1 to 2 minutes. The pilot host shows
  `bw_out_allowance_exceeded: 4586` (`ethtool -S`): two back-to-back tries outrun the host's
  network burst allowance.
- A fresh t3.small in the same region puts the same 77.5 MB object in 957 ms median, 1,040 ms max
  over 30 tries (RIG-RUN B).
- zstd level 3 on the real object: 4.6 MB (16.7x) in 0.31 s using 40 MB; that object uploads in
  128 ms median, 213 ms max (RIG-RUN C, B).
- The live exchange's memory is not the limit: RSS 182 MB, peak 417 MB six hours after a restart.
  The rig's decode-memory figure came from its harness and does not apply.

Consequence: the limit is the host's network allowance, not the time of one try on a fresh host,
so S1 is the quick fix (a 4.6 MB object is about 14 times inside one attempt) and is built now,
as release 1 = S0 + S1a + S1b, at zstd level 3. S2 stays the lasting fix. Encode time against
`WEDGED` on a t3.small was not measured on the rig; the pilot's object lands at :00:03, so the
encode fits today. No time bound widens. Why it fits, and why a format-2 journal will not: 0.2.

## 0.2 Format 2 finding 2026-12-12

The pilot was launched without `FBX_LAUNCH_TERMS` (checked by the coordinator 12-12), so its
journal is record format 1 and its writer encodes **encoding 3**: `Writer::snapshot` picks encoding
4 only when `book.ledgers` is set (`crates/fbx-server/src/writer.rs:1227-1231`), and only a launch
with custody terms sets it. Encoding 3 is one typed CBOR write and one typed check
(`encoding3.rs:34-40`). Section 2.3 and the first `snapshot_speed` measured **encoding 4**, the
encoding of every journal launched with custody terms, which includes any custody or real-money
launch.

The pilot's own timeline agrees with encoding 3. "after 3.75s" in its log is the S3 client's
operation timeout, `bucket_call` of the 15 s lease (`crates/fbx-api/src/main.rs:2080`), which
starts at the put. The put therefore started at about :00:00.85 (4.6 - 3.75), so the encode and
everything before the put took under 0.85 s.

Measured on gurjar (i5-4570T, release, toolchain 1.96.0) with
`cargo run --release --locked -p fbx-server --example snapshot_speed -- <encoding> <batches>`,
1,000 finished orders each, peak = the process's `VmHWM` from a reset before the run:

| Encoding | Batches | Object | Encode | zstd 3 | Decode + restore | Peak memory |
| --- | --- | --- | --- | --- | --- | --- |
| 3 (format 1, the pilot) | 209,000 | 7.6 MB | 0.06 s | - | 0.08 s | 49 MB |
| 3 (format 1, the pilot) | 2,090,000 | 77.2 MB | 0.58-0.74 s | 0.18 s | 0.79-0.89 s | 575 MB |
| 4 (format 2) | 209,000 | 7.6 MB | 0.64 s | 0.05 s | 1.06 s | 276 MB |
| 4 (format 2) | 350,000 | 12.9 MB | 1.04-1.12 s | 0.03-0.08 s | 1.75-1.91 s | 477 MB |
| 4 (format 2) | 2,090,000 | 77.2 MB | 6.6 s | 0.54 s | 11.0 s | 2.71 GB |

The same on server 2 (DL380, a CI host), `1zz-s1-upgrade-rehearsal/e4-limit-server2.txt` and
`snapshot-speed-server2-loaded.txt` in the review folder, three runs each:

| Encoding | Batches | Encode plus zstd 3 | Peak memory | Load |
| --- | --- | --- | --- | --- |
| 4 | 150,000 | 0.92-1.06 s | 203 MB | load1 6 to 8 |
| 4 | 200,000 | 1.32-1.37 s; 1.42-1.51 s with 4 CI jobs running | 271 MB | load1 6 to 8 |
| 4 | 250,000 | 1.57-1.65 s | 351 MB | load1 6 to 8 |
| 4 | 300,000 | 1.79-1.90 s | 408 MB | load1 6 to 8 |
| 4 | 350,000 | 2.77 s (after encoding 3 in the same process) | 477 MB | its own gate run |
| 3 | 2,090,000 | 1.43-1.97 s | 575 MB | 4 CI jobs running |

A CI host is about 2.3 times slower per encode than gurjar, and the pilot (encoding 3 under
0.85 s) is near gurjar: `python3 -c 'print(1.51/0.66, 2.77/1.08)'`.

Both grow linearly in the batches (10x batches, about 10x time). The encoding-3 row is the pilot's
object size, fits its "under 0.85 s", and is near its measured peak of 417 MB. The 209,000-batch
rows of encoding 3 were timed without the 1,000 finished orders and without compression.

**Cause.** Encoding 4 writes the book in encoding 3, reads those bytes back into a `Value` tree,
then encodes the tree with every schema check and checks it again
(`crates/fbx-server/src/encoding4/state.rs:13-22`; `encoding4.rs:3549-3557`). Split at 2.09 M
batches on gurjar (temporary timers, not committed): encoding-3 book bytes 0.18 s, reading them into
the tree 2.30 s, encoding the tree 2.36 s, the consistency checks on the tree 0.98 s, dropping the
tree 0.32 s. The tree is also the memory: about 1.28 kB a batch at its peak against 37 encoded
bytes. `python3 -c 'print((2710-477)/(2.09-0.35)/1e3)'` gives 1.28 kB a batch.

**Consequence.** A fresh format-2 journal at 2 seals a second (172,800 batches a day) passes
`WEDGED` and the host's memory within days of launch:
- `WEDGED` (5 s, encode plus compress): at 3.47 µs a batch on gurjar after about 1.46 M batches,
  8.4 days; at server 1's 6.3 µs a batch (its 13.2 s at 2.09 M, 5.1) after about 0.79 M batches,
  4.6 days. `python3 -c 'g=(7.19-1.157)/1.74e6;print(g, (5-1.157)/g+0.35e6, ((5-1.157)/g+0.35e6)/172800, 5/(13.2/2.09e6)/172800)'`.
- Memory: half of the t3.small's 2 GiB (the other half is the host's other services) after about
  0.82 M batches, 4.7 days; all of it after about 1.65 M batches, 9.6 days.
  `python3 -c 'k=1.28e3;b=477e6-0.35e6*k;print((2**30-b)/k/172800, (2**31-b)/k/172800)'`.

**Supported limit until S2 ships: 200,000 batch entries in a format-2 journal**, 1.2 days of
seals after a fresh format-2 launch at 2 seals a second (`python3 -c 'print(200000/(2*86400))'`
gives 1.16). It is the largest round count whose encode plus compress stays under half of `WEDGED`
on a CI host with 4 CI jobs running, with 40% to spare (1.51 s of 2.5 s); half of `WEDGED` is the
margin for a host slower than the measuring one, and a CI host is already about 2.3 times slower
than the pilot class, so on a t3.small the step is about 0.7 s (gurjar's 1.1 s at 350,000, scaled). 350,000 failed that bound once on
server 2 (2.77 s). The peak at 200,000 is 271 MB, a quarter of the memory bound (half the pilot
host's 2 GiB). `snapshot_speed` asserts both at 200,000 in CI, encoding 4 first; at 2.09 M it fails
both (7.2 s on gurjar, 2.71 GB). Encoding 3 is asserted at the pilot's 2.09 M inside `WEDGED` and the
same memory bound. No bound widens.

**Rulings (coordinator, 2026-12-12).**
1. **S2 (bounded batches) gates the custody and real-money relaunch.** No journal is launched with
   custody terms for use beyond 1.2 days until S2b is deployed: a format-2 journal needs S2 before its
   batches pass the supported limit.
2. **A direct encoding-4 encoder is added as its own slice to evaluate (S1c, section 5), not built
   here.**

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

These figures are encoding 4's, the encoding of a format-2 journal. The pilot's journal is format
1 and encodes encoding 3, which takes 0.6 s and 575 MB at the same 2.09 M batches; that is why
its object lands at :00:03 (0.2). They hold for any journal launched with custody terms, and set
the supported limit of 0.2.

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
   growing with the square of the journal's age: the weekly restore drill
   (`Writer::start_from_launch`, `writer.rs:397-412`) and any start with no usable snapshot pay it. `python3 -c 'print(290*3*1.045/60)'`.

The orphans (1) and the rollout block (2) come first. A release must reach the pilot before every
try fails; section 5.0 says which and how.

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
| audit | `snapshot::check` (drill) checks every named object's digest and decodes encodings 3 and 4; any other format passes on its digest alone (`snapshot.rs:179-215`); the weekly restore drill replays the journal from the launch (`writer.rs:397-412`). `check/daily_audit.py` is the dependency audit and reads neither | | the drill must decode every encoding the journal names, encoding 5 included (S2) |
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

### 5.0 What ships first and by when

By 2.5's scenario every hourly try fails from 12-12 to 12-14. S0 does not change the object. The
slice that restores a fitting upload soonest is **S1**: today's object compressed is about 12.8 MB
at deflate level 1 (4.1), about 0.3 s at the 41 MB/s a try now reaches. S2 also makes it fit
(the object drops to the fixed part plus orders), but it is a grammar change that waits for every
reader (S2a's gate) and two releases, so it cannot land first.

Shortest safe path, in releases:
1. **The rig, before any release** (S1, first bullet): measure on a t3.small that encode plus
   compression plus a put of the compressed object fit one `bucket_attempt`. If the encode alone is
   past `WEDGED` there too, S1 still fixes the upload (the API pauses each hour, `http.rs:2515-2522`,
   as it may today), and S2 fixes the pause.
2. **Release 1 = S0 + S1a + S1b in one release, while some hourly try still succeeds.** S1's two
   steps exist so that a rollback to S1a stays possible. When the last good snapshot is already
   stale, a rollback below S1 replays from that stale snapshot either way, so the two-step rollout
   buys nothing and costs a day. One release, with rollback below it declared unsupported once it
   has written a `.z` object, and rehearsed (S1, U16) before it ships.
3. Release 2 = R. Release 3 = S2a (after every reader in S2's inventory accepts the switch).
   Release 4 = S2b.

If snapshots stop before release 1 ships:
- **Rollouts.** U5 refuses once the newest snapshot is 20,000 rows behind, about 83 minutes after
  the last good one (`pilot-rollout.sh:20`, `:777-791`). While the retry still works now and then,
  run the rollout of release 1 right after a good snapshot. If none succeeds any more, the only
  rollout path is to raise `snapshot_gap_max` by hand for that one rollout, which means the new
  release starts by replaying the whole tail since the last good snapshot: do it only after the
  replay measurement below says the tail fits `START_BOUND`.
- **Restarts.** Do not restart the exchange by choice. A forced restart replays every record since
  the last good snapshot (14,400 rows an hour, 2.5); how long that takes on a t3.small is not
  measured. Measurement to run on the rig: start from a snapshot with 14,400, 28,800 and 57,600
  rows of tail at pilot shape and time `/v1/markets`' first 200.
- **What to watch.** Each hour: the `snapshot failed` log lines and their count; the newest
  snapshot's gap (`host_script snapshots`, U5's own probe); the number of objects under
  `snapshots/` written in the hour (read-only list; more than one an hour is orphans); API 503
  `records_unavailable` around :00 (a step over `WEDGED`); the exchange's resident memory, swap
  use and any OOM kill (`free`, `dmesg`); and whether the host's network allowance is exceeded
  during the put (`ethtool -S <ena device> | grep allowance_exceeded`, before and after :00).
- **A larger instance.** It would buy runway only if the put is limited by the host's network
  allowance or the encode by CPU credits or memory. Evidence that shows it, none assumed:
  `bw_out_allowance_exceeded` rising during the put on the pilot; `CPUCreditBalance` near zero at
  :00 (CloudWatch, read-only); swap in use or an OOM kill; and on the rig, the same put and encode
  timed on a t3.small and on a t3.medium and an m7i.large with the same image. If none of the
  pilot counters move, a larger instance buys nothing and S1 is the only short path.

### 5.1 S0 and S1 as built, and their rollout (2026-12-11)

- **The switch is a setting, not a build.** One image carries S0, S1a and S1b.
  `FBX_COMPRESSED_SNAPSHOTS` unset or `false` is S1a: every start and the drill read a
  position's `.z` object first and then its old key, and the writer writes the old key.
  `true` is S1b: the writer writes `.z`. The journal record is byte-equal either way. So the
  plan's two releases are this image twice, and the rehearsed rollback from S1b to S1a is the
  setting removed and a restart.
- **The deploy carries the setting (built 2026-12-12).** The rollout input's
  `compressed_snapshots` (JSON `true` or `false`, leaving it out means `false`; anything else is
  refused before any step) is what W8 passes to the play as `compressed_snapshots=true`;
  `pilot-play.sh` takes only `true` or `false`, `pilot-inputs.yml` refuses any other value, and
  `pilot-phase.yml` writes `FBX_COMPRESSED_SNAPSHOTS=true` to host.env only for `true` (no line
  otherwise, so a later play without it turns it off). `compose.pilot.yaml` passes it to the
  exchange. `rollout/host/settings.sh` reports `SET` and `VALUE FBX_COMPRESSED_SNAPSHOTS`;
  `compare.py` counts it in `SET_NAMES` and stops U7 with 34 unless host.env and the exchange both
  hold `true` when the input says `true`, and neither holds it otherwise. Tests:
  `check/pilot_rollout_selftest.py` R.34 and four plants, `check/pilot_compose.py` 1.9,
  `check/pilot_play.py` 3.5c, and `check/pilot_deploy.sh`'s `pilot-play.sh` lists.
- **Rollout 1 (S0 + S1a, readers): this branch's commit with the setting off.** Input keys:
  `from`: the pilot's running release; `expected_changed_tasks`: the play tasks this commit's diff
  from it changes, including "The stack's files" and "Restart the stack"; `expected_migrations`:
  this commit's new versions since `from`; `expected_new_settings: []`;
  `expected_changed_files`: `["compose.pilot.yaml"]` plus any other file the diff changes;
  `sign_up` and `account_open_max` as the live pilot runs them (`"invited"`, `20`); no
  `compressed_snapshots` key. Rollback below it is supported: it writes nothing new.
- **Readers first is enforced from the release's own tree (revised 2026-12-12, review 2).** The
  marker is the line `pub const SNAPSHOT_COMPRESSED_BYTES_MAX:` in `crates/fbx-budget/src/lib.rs`
  (anchored, so a comment or a longer name does not count), which only a release with the bounded
  `.z` readers holds (`git grep` on the commit). An input with
  `compressed_snapshots: true` is refused unless the release running before the rollout (`from`)
  and the rolled commit both hold the marker; and while the host compresses (`FACT
  compressed_snapshots true`), a rolled commit without the marker is refused. The host's setting
  alone is never the evidence. U1 checks this before anything is touched, and W8, the step that
  writes the setting, checks it again from a fresh read of the host, and with compression on checks again, with U1's
  own function, that the host runs `from`, so a resumed `all` cannot use stale evidence. The pilot's running release 6795c492 has no readers, so rollout 1 (the
  readers) cannot turn compression on; rollout 2 can, from rollout 1's release. The settings-only
  path of review 1 is removed and U1's two commit checks are back. Tests:
  `check/pilot_rollout_selftest.py` R.35.
- **Rollout 2 (S1b, the writer, and R's place budget): the next release, from rollout 1's.** Input
  keys: `from`:
  rollout 1's commit; the rolled commit is any later one on main whose
  `deploy/aws/pilot-release` names it; `expected_changed_tasks` including "The stack's settings"
  and "Restart the stack" (plus what the diff changes); `expected_migrations` as the diff adds;
  `expected_new_settings: ["FBX_COMPRESSED_SNAPSHOTS", "FBX_ACCOUNT_ORDER_MAX",
  "FBX_ORDER_WINDOW"]`; `expected_changed_files` as the diff changes; `sign_up: "invited"`;
  `account_open_max: 20`; `account_order_max: 2000`; `order_window: 345600`;
  `compressed_snapshots: true`.
  `account_order_max` and `order_window` are input keys like `account_open_max` (1 to 2,000 and 1
  to 345,600): W8 passes them to the play, `pilot-phase.yml` writes them to host.env,
  `compose.pilot.yaml` gives them to the exchange, and U7 stops with 34 unless host.env and the
  exchange both hold them.
- **Rollback of rollout 2 is not built in `pilot-rollout.sh`.** Its input would drop
  `compressed_snapshots`, W8 would apply it, and U7 would stop with 31, since the input has no key
  for a removed setting (`compare.py` refuses any name host.env loses). The manual path: from a
  clean checkout of the running commit, `FBX_PILOT_DOMAIN=... FBX_PILOT_PHASE=certification
  deploy/aws/pilot-play.sh <commit> account_open_max=20` (no `compressed_snapshots`), which
  removes the line from host.env and restarts the stack; then check host.env and the exchange's
  environment hold no `FBX_COMPRESSED_SNAPSHOTS` and its `start:` line ends `compressed
  snapshots off` and names the newest `.z` snapshot (U20 rehearses exactly this start).
- **When:** run release 2 right after a good hourly snapshot (a `records snapshot works again`
  or a first try that did not fail, and U5's gap small), so the rollout's own gap check passes and
  a rollback to release 1 restarts from a snapshot at most an hour old. After release 2 has
  written a `.z` object, the only rollback target is release 1 (the setting removed); a release
  before S1a passes every `.z` over as missing and replays from the last old-key snapshot.
- **Measured 2026-12-11 on server 1** (`cargo run --release --locked -p fbx-server --example
  snapshot_speed`, three runs, load1 1.6 to 3.5 of 16 threads): 2,090,000 batches and 1,000
  finished orders encode to 77,240,608 bytes in 11.9 / 12.5 / 12.7 s; zstd 3 makes 3,215,252
  bytes (24x) in 0.87 s; decompress 0.13 s; decode and restore 18.3 s. Encode plus compress is
  12.8 to 13.6 s against `WEDGED` 5 s, so the example exited 1 there. That run timed encoding 4,
  a format-2 journal's, not the pilot's encoding 3 (0.2). The example now asserts encoding 3 at
  the pilot's 2.09 M batches inside `WEDGED` and encoding 4 at its supported limit of 200,000
  inside half of `WEDGED`, each with its peak memory at most half the pilot host's 2 GiB.
- **The start says what it did:** `start: from the snapshot at <generation>:<seq>, <n> passed
  over[: <position> (<why>); ...]; compressed snapshots on|off`, or `from the launch`.
- **Rehearsal** (deleted 2026-12-28 with `--switch`, U23-U27; plan 1zv section 2a's rollback check takes their place
  on each merge): `check/upgrade_rehearsal.py --snapshots` (U17-U22; section 6 named U16, which
  the rehearsal already uses for the log check), until then on `main` in
  `.github/workflows/upgrade-snapshots.yml`. A run takes the wait to 6 minutes before an hour, about
  two hours (the from release's snapshot, S1b's `.z` snapshot an hour later, the rollback's tail
  of an hour less 2 minutes, the rolled-back S1a's old-key snapshot) and the builds. U22 proves the
  old release started from that old-key snapshot. The old release prints nothing about its start
  (no `start:` line, no count of records replayed), so U22 counts the journal rows it read with
  Postgres's own counters (`pg_stat_user_tables`, `seq_tup_read + idx_tup_fetch` on `journal`),
  each count taken quiet: the exchange stopped, no journal session left, and two readings a
  second apart equal. A backend's statistics are flushed when it exits, so a quiet count holds
  every read of the sessions before it; the old release's start and run is the difference between
  a quiet count before it starts and one after it is stopped, and it must be fewer rows than the
  snapshot covers, which a replay from the launch cannot be. It fails closed rather than count
  across a statistics reset (the database's or the table's `stats_reset` changed, or the counters
  fell), an autovacuum or autoanalyze of `journal` (its counts changed), or a journal session or
  autovacuum worker still open at a quiet point (it names the sessions). The exchange then starts
  again for the state comparison. The differential of section 6 is
  `a_restore_from_each_snapshot_of_either_form_equals_a_full_replay` in
  `crates/fbx-server/tests/writer.rs`; the Docker rehearsal compares each user's orders and
  balance across every restart instead, since the binary has no drill mode.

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
- S0 does not make the upload fit and is not a fix for #384; it removes a cost that grows with
  every finished order and would otherwise hide inside S1's and S2's measurements.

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
  only rollback target once S1b has run, and the rehearsal proves S1b → S1a. If snapshots have
  already stopped, S1a and S1b ship as one release (5.0); its rollback is then unsupported.

The fallback envelope:
- **Ceiling.** `SNAPSHOT_BYTES_MAX` = 512 MiB of decompressed bytes. Today's legitimate object is
  77.5 MB and grows 6.4 MB a day until S2, so the ceiling is reached in about 68 days; S2 must ship
  well before, and the ceiling is a size, so raising it later is a reviewed change, not a time
  bound. `python3 -c 'print((512*2**20/1e6-77.5)/6.39)'`. Decompression reads at most the ceiling
  plus one byte and refuses beyond, so a hostile object cannot exhaust memory; peak memory is the
  compressed object plus at most the ceiling, measured on the rig at today's size.
- **Tested against real shapes**: every published fixture (`check/snapshot_encoding_3.hex`,
  `check/snapshot_encoding_4*.hex`) and a generated 2.09 M-batch state round-trip under the
  ceiling; a state one byte past it is refused by name.
- **Both keys unusable at a position**: passed over by name, the next older snapshot record is
  tried (`snapshot.rs:55-110`, unchanged).
- **No usable snapshot at all**: the start replays from the launch, as today. On the pilot that is
  4.2 M rows plus a re-encode at every snapshot record (2.5 item 6): far past `START_BOUND`. It is
  an outage, not a recovery path, and the rehearsal shows it as one: U4 ("serves /v1/markets
  within START_BOUND") fails, and the passed-over list names each snapshot and why.
- **Rehearsed rollback S1b → S1a** with a realistic tail (revised 2026-12-12, review 2): the
  number of `.z` snapshots before the newest does not change the rollback's start; the tail and the
  number of journal generations do. From the code: `snapshot::restore` reads snapshot records one
  at a time, newest first (`db.newest_of_kind("snapshot", 0, through)`,
  `crates/fbx-server/src/snapshot.rs:264`), and returns at the first usable one, so a start from a
  usable newest `.z` reads one snapshot record and one object however many came before. It then
  reads and replays the records after it (`replay::tail_from(db, covers.seq())`, `snapshot.rs:382`),
  a tail that holds no snapshot record, so replay's re-encode at each snapshot record
  (`replay.rs:743-763`) does not run, and it reads the record that starts each generation through
  the snapshot (`db.generations_through(covers.seq())`, `snapshot.rs:392`), one row a generation.
  A generation is added only by a recovery; the rehearsal's journal has one (`gens=1` in its chain
  line), and the pilot one per recovery since its launch. U20 rolls back to S1a `ROLLBACK_LEAD_S`
  (2 minutes) before the next hourly snapshot, an hour's tail less the lead (13,989 records in the
  12-11 run at the rehearsal's 500 ms seals), and requires its start within `START_BOUND` from the
  newest `.z` and a tail at least as long as the seals since that snapshot. That is all it shows:
  one generation, one hour's tail, on a DL380, not a t3.small and not the pilot's 2.09 M batches,
  whose object size is the separate measurement of 0.2.
- Changed snapshot duration changes when later seals land (the step is shorter): live timing after
  S1 differs from before, as it does after any change in step time; no record's content depends on
  it beyond `seal_skipped`, which replay already reads from the journal.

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
- `every_published_fixture_and_a_pilot_sized_state_round_trip_under_the_ceiling`.
- `a_start_with_every_snapshot_unusable_names_each_one_it_passed_over` (the no-snapshot case).
- Wrong builds: digest over compressed bytes; no ceiling; `.z` not tried first; the old key no
  longer read; a bad `.z` that skips the old key at the same position.

### S1c. A direct encoding-4 encoder (to evaluate, not built)

Encode the writer's state straight to encoding-4 bytes with typed checks, as encoding 3 does,
instead of writing encoding 3, reading it into a `Value` tree and encoding the tree (0.2,
"Cause"). From 0.2's split at 2.09 M batches it would remove the tree's read (2.30 s), its encode
(2.36 s), its checks (0.98 s, done on typed data instead) and its drop (0.32 s): about 6 of 6.6 s,
leaving about what encoding 3 takes (0.6 s), and the tree's peak of about 2.1 GB, leaving about
encoding 3's 575 MB. A matching typed decoder would do the same for the 11 s decode. Cost: a second
writer of encoding 4 that must give byte-equal output; it needs a differential test against the
`Value` path and the oracle on every published fixture and on generated states. It does not bound
growth: S2 is still needed, since every encoder is linear in the batches. Evaluate after S2a.

### R. What one account can make the engine remember (before S2b and before any real money)

Who reads a remembered refusal: only the duplicate check. A resend of a refused client id returns
the first refusal and its record position and writes nothing (`book.rs:2180`, `writer.rs:656-664`).
Nothing else reads it: history reads the journal (section 3), and no rule uses past refusals. So a
refusal need not be remembered at all, as long as nothing was placed, which is true of every
refusal.

The slice, in two parts, neither changing the journal's grammar:
1. **Engine refusals move to admission.** `Engine` gains `refusal(&place, reference) ->
   Option<Reject>`, the checks of `check_and_open` (`engine.rs:1151-1232`) without the opening;
   `check_and_open` calls it, so the two cannot differ. `Book::admit` (`book.rs:1935-1960`), which
   already runs first and writes nothing for `too_many_open` and `book_full` (`writer.rs:640-648`),
   calls it after the remembered-id check and refuses the place with the same reason and nothing
   journaled, nothing remembered. A resend of that client id is judged again; it cannot place twice
   because nothing was placed. `outcome_pending` and `unknown_account` move the same way.
2. **A budget of accepted places per account.** Admission refuses a place with a new client id,
   `too_many_orders`, when the account already has Q entries in `placed` whose record sequence is
   within the last W rows of the journal (both deployment settings, like `FBX_BOOK_OPEN_MAX`;
   W = 345,600 rows is about a day at pilot shape). The count is read from `placed`, which is book
   state, keyed by account (`book.rs:213`), so a restart gives the same count. The operator's bot
   gets its own Q from its measured daily order count, which the plan does not have.
   The pilot's rollout records Q and W: rollout 2's input names `account_order_max` and
   `order_window` (2,000 and 345,600 unless the bot's measured daily count says otherwise), the
   play writes `FBX_ACCOUNT_ORDER_MAX` and `FBX_ORDER_WINDOW`, and U7 checks the host and the
   exchange both hold them (5.1).

Journal compatibility: old journals replay unchanged (the engine still remembers the refusals they
hold, and admission never runs in replay). New journals hold fewer `order_refused` records and no
new kind or field. The API answer for an engine refusal changes from an accepted request carrying
a refusal to a typed refusal with nothing applied, as `book_full` is today: a Class B change to
`openapi.json` and the page, and decision 5 (refusals leave the records).

Cost to an attacker, per account, encoded snapshot bytes:
- Before: up to 190 MB a day from refused places (2.4), or about 121 MB a day by placing and
  cancelling funded orders at 10 a second each (147 B each, funds only reserved for a moment).
  `python3 -c 'print(20*86400*110, 10*86400*140)'`.
- After: refusals cost nothing. Accepted places cost at most Q × 147 B per W: at Q = 2,000 a day,
  0.29 MB a day per account. `python3 -c 'print(2000*147)'`. Still unbounded over months until S3
  forgets; R bounds the rate, S3 the total.

Tests (fail on `main`):
- `a_place_the_engine_would_refuse_is_refused_at_admission_and_leaves_no_record_and_no_answer`, for
  each engine reason.
- `refusal_and_check_and_open_agree_on_every_generated_place` (pinned seed, 20,000 places over
  funds, band, reference, frozen and draining states).
- `a_resend_of_a_client_id_refused_at_admission_is_judged_again_and_places_once`.
- `the_qth_place_in_the_window_is_accepted_and_the_next_is_refused_too_many_orders`, and again
  after a restart from a snapshot (same count).
- `an_old_journal_with_remembered_refusals_replays_unchanged`.
- Wrong builds: a predicted refusal that differs from the engine's; a refusal journaled; the window
  measured in wall time; Q counted from memory that a restart loses.

### S2. Snapshot encoding 5: only the batches something live names (the fix for seals)

S2b deployed is the gate for any custody or real-money launch (0.2, ruling 1).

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

**Every reader of the journal grammar and of snapshot objects** (S2a's gate: each accepts a journal
holding the switch, with its own test, before S2b may run anywhere):

| Reader | What it reads | Today with encoding 5 | Change and test |
| --- | --- | --- | --- |
| `fbx_journal` grammar (`kinds.rs:272-281`), used by the writer, replay, the archive (`fbx-io`), the API, `fbx-operator` and `fbx-verifier` (`crates/fbx-verifier/src/verifier.rs:8`, `Segment::parse` at `:416`, `:447`, `:491`) | every record line | refuses: "a snapshot encoding that never was" | accept 5 in format 2; refuse 4 after 5. `a_journal_holding_the_switch_parses_in_fbx_journal` (`crates/fbx-journal/tests/format2.rs`) and `the_verifier_walks_a_journal_holding_the_switch` (`crates/fbx-verifier`) |
| `check/journal_lines.py`, the Python oracle of the grammar, run in CI (`ci.yml:292`) and by `check/page_e2e.py:231` | every record line | refuses (`journal_lines.py:2653-2657` allows 4 only in format 2) | the same rule; a fixture line with the switch in `record_lines*.json`; `journal_lines_selftest.py` case for 5 and for 4 after 5 |
| `snapshot::restore` / `load` / `check` (the start and the drill) | snapshot objects | no decoder for 5; the drill passes it on its digest alone (`snapshot.rs:201-211`) | decode 5; `the_drill_decodes_encoding_5`, the restore tests above |
| Replay and the weekly restore drill (`Writer::start_from_launch`, `writer.rs:397-412`) | the whole journal | "no encoder for snapshot format 5" (`replay.rs:743-753`) | encode 5 and the switch; the differential tests above |
| `check/snapshot_encoding_4.py` and a new `snapshot_encoding_5.py` (oracles) | state JSON to bytes | no encoding 5 | the new oracle and its selftest publish fixed bytes |
| `fbx-recover-at` (`crates/fbx-api/src/bin/fbx-recover-at.rs`, `recover_at.rs`) | journal records through `fbx_journal` | refuses the line | rebuilt from S2a; `recover_at_reads_a_journal_holding_the_switch` |
| Recovery tooling on `origin/feat/g14-recovery` (spec `001zp-recovery-procedure.md`, `deploy/recovery/*.sh`, its `check` scripts) | the database and bucket copy; its copy step skips `snapshots/` | its exchange image refuses the journal if built before S2a | the branch rebases on S2a before it is used on a journal with the switch; its rehearsal adds a journal holding the switch |
| `check/upgrade_rehearsal.py` | old release → new release on a live journal | the old release refuses a journal with the switch (rollback below S2a) | U17 below: S2a replays a journal S2b wrote; the rehearsal never rolls below S2a |
| `deploy/aws/pilot-rollout.sh` U5 probe (`host_script snapshots`) | the newest snapshot record's sequence | reads `seq` only | none; a selftest case with an encoding-5 record |
| The deployed verifier host (backup position `verifier`, `pilot-phase.yml:81`) | the backup bucket's segments | runs whatever image it was given | it is upgraded to S2a before S2b runs on the pilot, checked by its own walk of a journal holding the switch |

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

### S2b build plan (slice 09)

Plan, 2026-12-21, read on `origin/main` 4e3ad175. Class A.

**Done on main (S2a, R, slice 15).** Encoding 5 is read, replayed and written once a book is
pruned (`writer.rs:1400-1405`; `replay.rs:850-874` encodes 5 and then calls `switch_pruned`).
The keep-set and the sweep after every outcome exist (`book.rs:1073-1105`, `:2865-2867`). The
downgrade is refused by the chain, so by the writer and replay alike ("a snapshot encoding older
than one already used", `crates/fbx-journal/src/chain.rs:216-226`), by the walk (`walk.rs:330-338`)
and by the oracle (`check/journal_lines.py:2767`). Every reader in S2's table has its test:
`format2.rs:982`, `:1035`; `fbx-verifier/tests/pass.rs:1044`; `recover_at.rs:266`;
`check/snapshot_encoding_5_selftest.py` (CI `ci.yml:304`); `the_drill_decodes_encoding_5`,
`s2a_writes_encoding_5_after_the_switch`, the sweep, commitment, fallback and differential tests
(`crates/fbx-server/tests/writer.rs:20020-20814`); U23-U27 ran in `upgrade-snapshots.yml` until 2026-12-28.
Slice R is built and deployed: `Engine::refusal` (`fbx-core/src/engine.rs:696`), its tests
(`engine.rs` test `:968`, `writer.rs:19045`, `:19150`), and `account_order_max`/`order_window` in
rollout p16 (`deploy/aws/rollout/inputs/p16-20261213.json`). The pilot runs 87a96401 (p22), after
S2a (p19).

**What remains.** No writer makes the switch: every switch in the tests is forged
(`w.forge_switch`, `writer.rs:20468`, `:20818`), and `the_live_writers_book_and_a_full_replays_book_are_equal_across_the_switch`
was never built. The switch snapshot costs what encoding 4 costs, because `encoding4::state_as`
reads every batch into the `Value` tree before the encoder projects to K (`encoding4/state.rs:18-30`;
`encoding4.rs:4647-4652`); replay pays it again at the switch record. Staging still stops every
format-2 journal at 24 h (`deploy/staging/lib.sh:1`, timer `up.sh:154-161`), which keeps it under
200,000 batches (172,800 at 500 ms). The pilot's journal is format 1 (no `FBX_LAUNCH_TERMS` in
`pilot-phase.yml` or `compose.pilot.yaml`) and encodes 3: S2b changes nothing there until a
custody relaunch. The rehearsal launches format 1 (`upgrade_rehearsal.py:1290` drops the terms).

**Measured 2026-12-21, server 2, 4 CI jobs running** (`agent-work.sh run 2`, scratch commit on
`q/09-spike`, not for merge, adding `5` = the switch of an unpruned book and `5p` = a pruned book
to `snapshot_speed`; 1,000 finished orders; peak = `VmHWM`). Bound: half of `WEDGED`, 2.5 s;
memory 1 GiB. Load1 13 to 23 of 16 threads during the runs.

| Encoding | Batches | Object (zstd 3) | Encode | Compress | Step | Peak | Bounds |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 4 | 200,000 (3 runs) | 7.3 MB (370 kB) | 1.39-1.48 s | 0.12 s | 1.51-1.60 s | 272 MB | pass |
| 4 | 2,090,000 | 77.2 MB (3.2 MB) | 14.6 s | 1.04 s | 15.7 s | 2.72 GB | fail both |
| 5, the switch | 200,000 (3 runs) | 42 kB (5 kB) | 0.70-0.86 s | 0.06-0.09 s | 0.77-0.94 s | 218 MB | pass |
| 5, the switch | 2,090,000 | 42 kB (5 kB) | 9.2 s | 0.69 s | 9.9 s | 2.23 GB | fail both |
| 5, pruned | 200,000 (3 runs) | 42 kB (5 kB) | 3-7 ms | 0 | 4-8 ms | 22 MB | pass |
| 5, pruned | 2,090,000 | 42 kB (5 kB) | 7 ms | 0 | 7 ms | 177 MB | pass |

So after the switch the step is milliseconds at any count. The switch itself is linear in the
unpruned batches (the tree) and fails past about 540,000 on this host
(`python3 -c 'g=(9.897-0.843)/1.89e6;print(0.2e6+(2.5-0.843)/g)'`); a journal switched while
young never meets that, an older one does, and replay pays it at the switch record. Row 2 removes
it. Lines: the run's `SNAPSHOT` lines, reproduced by the scratch commit's `snapshot_speed 5 N`.

**Rows.** Tests first in their own commit, each red on main; code after.

| # | Change | File | Test that proves it | Wrong build |
| --- | --- | --- | --- | --- |
| 1 | `Writer::set_pruned_snapshots(bool)`; on, a format-2 writer with an unpruned book writes encoding 5 and calls `switch_pruned` after the commit and before `stop.unlatch`, with no await between, the order replay uses (`replay.rs:850-874`); nothing reads the book in between, since the step holds the loop | `crates/fbx-server/src/writer.rs` | `s2b_makes_the_switch_at_its_first_format_2_snapshot` (format 5; batches equal K); `the_live_writers_book_and_a_full_replays_book_are_equal_across_the_switch` (S2's list) with a writer-made switch | prune before the commit (a failed put leaves a pruned book and no record); prune after the unlatch or across an await; the switch on a format-1 book; the switch keyed to wall time |
| 2 | The encoding-5 state projects `book.batches` to K before `encoding3::book_bytes`, so neither the switch nor its replay builds a tree of every batch | `crates/fbx-server/src/encoding4/state.rs` | `the_projected_switch_encodes_the_bytes_the_whole_tree_did` (pinned seed, every encoding-5 fixture and 2,000 generated states, byte-equal to today's path kept as the oracle); `snapshot_speed` gains the spike's modes as committed code: `5` (the switch of an unpruned book) and `5p` (a pruned book), and its default run adds `5` at 2,090,000 under half of `WEDGED` and 1 GiB | projection after the tree is built (the example goes red); K taken from another set than `kept_batches` |
| 3 | `FBX_PRUNED_SNAPSHOTS` (`true`/`false`, else refused at start); after the `start:` line the exchange prints `snapshots: pruned on|off` (a line of its own: the rehearsal compares the `start:` line exactly, `upgrade_rehearsal.py:198`) | `crates/fbx-api/src/main.rs` | `a_pruned_snapshots_setting_other_than_true_or_false_stops_the_start`; `the_binary_says_whether_it_prunes_snapshots` | any other value read as off |
| 4 | Rollback S2b to S2a keeps writing 5 | `crates/fbx-server/tests/writer.rs` | `a_rollback_from_s2b_to_s2a_writes_encoding_5_and_never_4`: real switch, restart with the setting off, a later snapshot is 5 and restores | S2a writing 4 after a writer-made switch |
| 5 | Rollout input `pruned_snapshots`, as `compressed_snapshots` (5.1): W8, `pilot-play.sh`, `pilot-inputs.yml`, `pilot-phase.yml`, `compose.pilot.yaml`, `settings.sh`, `compare.py`. Readers-first marker: a new anchored line `pub const SNAPSHOT_SWITCH_READERS:` in `crates/fbx-journal/src/kinds.rs`, added by this slice's image, so only a release with the S2a reader and slice 15's encoding-4/5 form holds it (`SNAPSHOT_FORMAT_5` is no marker: 431560dc holds it and refuses encoding 5 in replay; the pilot's 87a96401 lacks #457's form). `true` is refused unless `from` and the rolled commit hold it and the exchange's `FBX_BACKUP_POSITION` is `primary` (as built: no verifier host is deployed or reported to the rollout, so a host taking its position from the verifier is refused; the host reports `backup_position`, `pruned_snapshots` and `newest_snapshot_format`); while the host has the setting on, or its newest snapshot record is encoding 5, a rolled commit without it is refused. `fbx-recover-at` ships in the exchange image, so the exchange check covers it; the recovery branch (`feat/g14-recovery`) is not deployed and must rebase past the marker before use on a switched journal | `deploy/aws/...` | `check/pilot_rollout_selftest.py` R.45 (the input, U7) and R.46 (either release without the marker, a marker in a comment or a longer name, the verifier position, an unread fact, a pruning or switched host to a release without it at U1 and at W8; 431560dc and 87a96401 lack the marker); `pilot_compose.py` 1.12; `pilot_play.py` 3.5d | the marker read from the host; `SNAPSHOT_FORMAT_5` as the marker; the verifier unchecked; a rollback to an old reader allowed with the setting on |
| 6 | Staging sets `FBX_PRUNED_SNAPSHOTS=true`. The deadline stays launch + 24 h until this journal holds a committed encoding-5 snapshot record: `up.sh` (and a new `extend.sh`, run after the first hourly snapshot) reads the newest snapshot record from the stack's own journal database (read-only, the stack's postgres container), requires format 5 and the launch in `$state/launch`, then arms launch + 168 h under a second unit (`fbx-staging-stop-<project>-long`) and checks it is active with that calendar (`systemctl --user show -p TimersCalendar`), and only then stops the 24 h unit; if arming or the check fails, the 24 h timer stays and the script exits non-zero. Every later `up.sh` recomputes the deadline from that evidence; `stop.sh`'s reason names which limit applied | `deploy/staging/compose.staging.yaml`, `lib.sh`, `up.sh`, new `extend.sh`, `stop.sh`, `docs/staging-runbook.md` | `check/staging_up_selftest.sh` (faked docker, as today): no snapshot record, a newest record of format 4, a failed snapshot (no record), another launch's record, and a restart after the extension: only a format-5 record of this launch gives 168 h, and the timer is re-armed and checked; `systemd-run` failing, and the script killed between arming and stopping, each leave a deadline armed; `check/staging_safety_selftest.py` T.3: the stop timer, `wipe.sh`'s balance refusal and `--sweep` kept | the limit raised by the setting alone; the deadline extended before the record commits; the old timer stopped before the new one is armed and checked |
| 7 | Rehearsal `--prune` (U28-U32), launched with custody terms (format 2): U28 the from release (S2a) writes an encoding-4 snapshot; U29 S2b starts from it and its next hourly snapshot record is format 5; U30 restarted, it starts from that object; U31 rolled back to S2a (setting unset) it starts from the encoding-5 object within `START_BOUND` and its next hourly snapshot is 5; U32 each restart keeps every user's orders and balance. By hand since 2026-12-28; the pull request that turns pruning on puts it in `upgrade-snapshots.yml` | `check/upgrade_rehearsal.py` | its own run, about 3 h elapsed (three hourly snapshots) plus builds | a stage that forges the switch; a rollback below S2a |

Also run unchanged: `the_sweep_keeps_every_batch_the_state_names_and_nothing_else`,
`a_restore_from_each_snapshot_equals_a_full_replay_to_the_same_record`,
`an_encoding_4_record_after_an_encoding_5_one_is_refused`, `--switch` (U23-U27). After row 2,
the supported limit at 0.2 (line 128) is restated: a format-2 journal that made the switch is
bounded by |K|; one that has not is bounded by row 2's measurement.

| 8 | Crash at the switch: a stop point half way through `Book::switch_pruned`'s removal of the batches outside K. `Writer::set_sweep_stop` (behind fbx-server's new `test-util` feature, as fbx-io's `with_snapshot_read_bounds`, `store.rs:103`; on only in fbx-server's own dev-dependency, so no production build has it) runs a hook there; the test's hook panics, so the writer dies inside the sweep after the record committed, holding a half-pruned book and the lease. A successor takes the lease after it lapses and starts with the setting on, and again off. In-process, because the binary snapshots only on the wall-clock hour (`service.rs:1885`, `:2084`), which a test cannot wait for | `crates/fbx-server/src/book.rs`, `writer.rs`, `Cargo.toml`, `tests/writer.rs` | `a_writer_that_dies_inside_the_switchs_sweep_leaves_a_journal_any_successor_restores_as_a_full_replay` (the hook ran, the record is in the journal; each successor's engine and next snapshot record equal a replay from the launch, both settings). The step holds the loop, so nothing reads the book between the commit and the end of the sweep | a successor that trusts a stored pruned flag instead of the record; the book served between commit and prune; the stop point reachable without `test-util` |

**As built (2026-12-21).** Rows 1-6 and 8 are built on `q/09`, tests first; row 7 is not (below).
Row 8 as built: the stop point is the hook parameter of `Writer::snapshot_with(now, halfway)`;
`Writer::snapshot`, the exchange's only call, passes a hook that does nothing. Not a `test-util`
feature: `check/lints_deny.py` rule 5 allows no `#[cfg]` in fbx-server but `#[cfg(test)]` above
a mod, and fbx-server's own plants (encoding 4's `Reads`, `Unread` in production) are
crate-private and injected by in-crate unit tests, which cannot drive the journal and bucket the
crash test needs. Row 1 adds `a_switch_whose_put_is_refused_prunes_nothing_and_the_next_snapshot_switches`
(other bytes at the switch's key), red against "prune before the commit". Row 6 adds, from Codex
review round 1, `deadline_before_services`: up.sh arms the deadline before any service, and an
extended stack whose journal query or long timer fails is stopped.
Measured after row 2 on server 2, load1 16 to 25 with 3 CI jobs (`agent-work.sh run 2`,
`snapshot_speed`, 1,000 finished orders; peak includes growing the 2,090,000-entry state):

| Form | Batches | Encode | Compress | Peak | Bound (2.5 s, 1 GiB) |
| --- | --- | --- | --- | --- | --- |
| 5, the switch, before row 2 (the check commit) | 2,090,000 | 8.86 s | 0.78 s | 2.23 GB | fail |
| 5, the switch, after row 2 (3 runs) | 2,090,000 | 4-8 ms | 0-1 ms | 179-263 MB | pass |
| 5, pruned (3 runs) | 2,090,000 | 4-5 ms | 0 | 194-263 MB | pass |
| 4 | 200,000 | 1.56 s | 0.10 s | 272 MB | pass |
| 3 | 2,090,000 | 1.13 s | 0.37 s | 576 MB | pass (inside `WEDGED`) |

So a format-2 journal's snapshot step no longer grows with its seals once it switched, and the
switch itself fits at the pilot's 2.09 M batches; the supported limit at 0.2 (line 128) now binds
only a format-2 writer with `FBX_PRUNED_SNAPSHOTS` off that has not switched. Row 7 as built:
`--prune` launches with launch terms alone (`check/upgrade_prune.compose.yaml`; no custody
listener: `checked_before_the_lease` asks none) and takes `--from` like the other modes, the
pilot's release by default; its run is about 3 h of elapsed time (the lead before the hour, then
three hourly snapshots).

**Rollout order.** Readers are deployed (p19). One image carries rows 1-7 with the setting off
(S2a behaviour); then a settings rollout with `pruned_snapshots: true` right after a good hourly
snapshot. On the format-1 pilot both rollouts write nothing new. Rollback S2b to S2a is the setting
removed and a restart (the manual play of 5.1); U31 rehearses it with a later snapshot. A rollback
below S2a after a switch is refused by the older release (U24) and is not offered.

**Staging prove-on (elapsed time, not build time).** On server 2 (below), from the branch tree
with rows 1-8: launch one testnet4 format-2 journal with the setting on; its first hourly
snapshot is the switch (format 5), and only then does `extend.sh` move the deadline to 168 h. Keep the same journal (one launch position, `gens=1`, no wipe
or relaunch; a reset restarts the clock) past 28 h, when it has made about 201,600 seals
(`python3 -c 'print(28*7200)'`); pass two more hourly snapshots, each format 5, each step read
from the log against half of `WEDGED`; restart the exchange and see it start from the newest
encoding-5 object; withdraw test coins and see Completed. Elapsed: at least 30 h, plus testnet4
confirmations (one first confirmation took 4.6 h on 12-12). Then wipe with `--sweep`. Only then
does the limit raise merge and longer sessions start.

**Decisions (coordinator, 2026-12-21).** The setting `FBX_PRUNED_SNAPSHOTS`; the staging limit
168 h once the journal switched, timer and wipe protections kept; the pilot input plumbed now.
Codex round 1 (REWORK: marker, crash boundaries, staging guard) is answered by rows 5, 8 and 6;
round 2 (timer replacement order, a kill inside the sweep) by rows 6 and 8.

**Where the prove-on runs: server 2, safe with named changes.** Read: `deploy/staging/lib.sh`,
`up.sh`, `stop.sh`, `wipe.sh`, the compose files, `check/ci_cleanup.sh`, `ci_minio_stop.sh`,
`check/test_env.sh`, `ci_slot.sh`. Probed read-only 2026-12-21 (ssh, `ss -ltnH`, `loginctl`,
`docker ps`): 127.0.0.1 ports 8080, 8025, 9443, 9444 free; `Linger=yes`; no `fbx-staging` volume
or project; no `cloudflared`; `/` 77 GB free. What the stack touches: project `fbx-staging` only
(`lib.sh` refuses another), its own named volumes and a tmpfs volume, no `/dev/shm` path, user
timer `fbx-staging-stop-fbx-staging`; `wipe.sh` downs only that project and removes only images
`fbx-*:fbx-staging`. CI's reach: `ci_cleanup.sh` downs only projects whose working directory is
under the runner's workspace (`:35-46`); `ci_minio_stop.sh` and `test_env.sh` use their own
`/dev/shm` paths; CI's staging checks fake docker (`staging_up_selftest.sh`), and the regtest
checks use project `fbx-staging-check`. Named changes: (1) run from a plain clone outside every
runner workspace and outside `agent-work/w/` (so `ci_cleanup.sh` and `agent-work.sh clean` cannot
reach it); (2) the stack holds one of the two heavy places for the whole run (a `flock` on
`heavy-2.lock`, the overseer's call), since its containers sit outside the agent CPU quota;
(3) the runbook's tunnel line and the public origin point at 192.168.68.101, re-pointed on the
host that runs `cloudflared`, not on server 2; (4) a new testnet4 chain volume syncs first (prune
30,000 MB, time not measured) and the funder wallet of server 1 is not there, so test coins come
from the owner's wallet or a faucet. Credentials on server 2: none beyond the runbook's; `up.sh`
makes its own secrets, TLS and operator keys in its state folder, and the fbx-custody source
arrives as a git commit. The step reading under CI load is a harder test than the pilot class.

**Interaction with 001zzb (#458).** Not touched: `crates/fbx-io` archive.rs, db.rs, store.rs.
Its out-of-scope item, the snapshot step on the service task, is answered here by row 2 and the
pruned measurement above.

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

The cap's contract (R already keeps refusals out, so only accepted places fill it):
- **Sizing.** cap = Q of R for the same window: an account that stays inside R's budget never
  meets the cap. H is counted in scheduled times, so a day at 500 ms is H = 172,800; the cap and
  H are market limits, journaled by `limits_changed` and checked in replay.
- **Expiry while idle or skipped.** An answer ages by scheduled times, and every scheduled time is
  journaled, as a `seal` or a `seal_skipped` (`service.rs:1180-1208`; plan 1zm), so the horizon
  moves during an idle book, an outage and a restart alike, and replay moves it at the same
  records. The forgetting runs at each `seal` and `seal_skipped`, oldest first, bounded per record
  by `SKIPS_PER_TRANSACTION`-style batching so a long outage does not make one huge transaction.
- **Client guidance** (`openapi.json`, the docs page): use rising client ids (the current time in
  microseconds is enough); resend only inside H, and after a `client_id_stale` read
  `/v1/orders/open` and `/v1/history` instead; `too_many_ids` carries the scheduled time at which
  the oldest remembered answer is forgotten, so a client knows when it may place again.
- **Recovery from a full cap.** It clears by itself as answers age out; nothing an operator does
  is needed or offered (there is no journal kind to clear it, and adding one would let an operator
  reopen a forgotten client id). Cancels and cancel-all still work while the cap is full: they
  remember nothing.
- **Tests, against replay and restore:** the cap's refusal at cap, the forgetting across idle
  batches and across a `seal_skipped` run, a resend inside and outside H, a high forgotten id
  blocking a lower fresh one, each repeated from a restore of a snapshot taken mid-horizon.
- The cap bounds each account, not the number of accounts; sign-up's own limits (plan 1zx) bound
  those.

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
- Switch rehearsal (`check/upgrade_rehearsal.py --switch`, U23-U27; deleted 2026-12-28, plan 1zv section 2a). U24 shows why the readers go
  first: a release built before S2a's reader refuses a journal holding the switch and never starts
  its writer. The pilot's release cannot show this once the pilot runs S2a (p19, `50eb643a`), since
  S2a reads the switch. So U24's older reader is pinned to `431560dc`, the pilot's release before
  S2a (p18). The switch is an encoding-5 snapshot record in a record format 2 generation, the only
  place a writer makes one (`writer.rs:1400-1406`). Slice R's grammar already accepts encoding 5
  there (`kinds.rs:282`), so `431560dc` refuses in replay, at the switch record: "replay at
  <switch>: a snapshot record of encoding 5 inside a record format 2 generation"
  (its `replay.rs:724-733`). U24 requires that line. The grammar's "a snapshot encoding that never
  was: 5" is the refusal for encoding 5 in a record format 1 generation, which no writer makes.
- Rollout: U5 stays at 20,000 rows; it is the alarm that S1 must beat.

## 7. Decisions for the owner

1. **Fewer locked junk objects while tries fail: a separate, bounded retry policy, not part of
   any slice here.** `SNAPSHOT_RETRY` stays 60 s (spec 1 Records 6, asserted in
   `crates/fbx-budget/tests/budget.rs:36`). If the owner wants fewer orphans before S1 ships, a
   policy could space retries out after N failed tries in a row, but only with: the restart replay
   measured on the rig for the longest gap the policy allows (5.0), inside `START_BOUND`; U5
   headroom stated (U5 already refuses 83 minutes after the last good snapshot, so any spacing past
   that blocks rollouts until a try succeeds); an alert on every failed try and on the gap; and a
   recovery step (the operator's rollout of the fixing release right after the next good
   snapshot). Recommended: no such policy; ship S1 instead, since each day of the policy's design
   is a day of orphans anyway.
2. **Order: the S1 rig now; release 1 = S0 + S1 (one release if snapshots have stopped); release
   2 = R; then S2a, gated on every reader, then S2b; S3 before open sign-up.** R is required before
   any real money. Recommended: yes.
3. **S3's rule: refuse client ids older than a records horizon, and forget finished orders after
   it.** Recommended: yes, H = one day of batches, with a cap of remembered ids per account;
   alternative: keep every id forever and cap order requests per account per day.
4. **Retention of snapshots.** Snapshots are a cache of the journal, not records; locking each for
   seven years in two buckets costs more each day. Recommended: put snapshots under a separate
   prefix with a short Compliance period (for example 35 days) by a bucket policy that allows it;
   needs the retention review that set 2,557 days.

5. **Refusals leave the records (R).** An order the engine would refuse is refused at admission
   and not journaled, as `book_full` and `too_many_open` are today. Recommended: yes; the
   request is still in the access log, and nothing was placed.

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

Review 2: Codex `gpt-6.1-terra` on revision 2 (commit 57a34a53). File:
`~/claude/fbx-next/design-review-2026-11-18/real-money-pilot/384-plan-codex-terra2-findings.txt`.
Verdict: BUILD AFTER changing S0's retry policy, bringing an abuse bound forward, and covering all
S2 readers. Rulings are the coordinator's.

| # | Finding | Ruling | Where the text changed |
| --- | --- | --- | --- |
| P1 | An hourly retry in S0 breaks U5 and the start's "up to an hour of replay"; `SNAPSHOT_RETRY` is Records 6 | Accepted: S0 is the lookup change alone and does not make the upload fit; `SNAPSHOT_RETRY` stays; fewer orphans only as a separate bounded policy with measured restart and U5 headroom, an alert and a recovery step | Summary; S0; decision 1 |
| P1 | Remembered requests: one account grows the snapshot for everyone; bound it before real money | Accepted: new slice R before S2b and before real money: engine refusals move to admission (nothing reads a remembered refusal but the duplicate check), accepted places budgeted per account in a records window; no grammar change; attacker cost before and after | Summary; R; decision 5 |
| P2 | S2's reader-first rollout omits independent readers (`journal_lines.py`, the verifier through `kinds.rs`, audit, recovery tooling) | Accepted: an inventory of every reader of the grammar and of snapshot objects, each with a change and a test; all of them accepting a journal holding the switch is S2a's gate | S2, reader table; section 3 audit row (the daily audit is the dependency audit; the weekly restore drill is the replay) |
| P2 | S3's cap needs an availability contract | Accepted: sizing, expiry by scheduled times through idle and skipped batches, client guidance, self-clearing recovery, tests against replay and restore | S3, the cap's contract |
| P2 | S1 needs a measurable fallback envelope | Accepted: a 512 MiB ceiling with its runway, fixtures and a pilot-sized state under it, both keys unusable, no usable snapshot shown as an outage, S1b to S1a rehearsed with an hour of tail | S1, the fallback envelope |
| | Coordinator item 5 | New section: which slice restores a fitting upload, the shortest path in releases, what the operator does if snapshots stop, and the evidence a larger instance would need | 5.0 |

