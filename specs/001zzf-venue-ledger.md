# Decision 1zzf: books share the venue ledger

Status: decision, 2026-12-26. Class B for this documentation slice. This records #494's
“Do now” item 6. Code references are to exchange `57fe97f3` and, where marked,
fbx-custody `50c4db3f`. The listing and chain-family estimates in #494 are from general
knowledge, unmeasured. Format allocation and the live migration gate are in §3.

## 1. Decision

The venue owns account balances, including trading reservations and withdrawal holds, and the
custody ledgers, including house, suspense and fees. Each book is a matching engine over that
one authoritative ledger, with its own orders, clock, reference and tie rotation. This rules
out balances or custody ledgers owned per book, copies of spendable funds in each book, and
requiring a shard or a transfer of funds for each market.

Use one durable atomic compare-and-reserve boundary on the venue ledger before a book
accepts an order or custody accepts a withdrawal. For each account and asset, available
funds exclude every open hold. Each accepted action and its ledger mutation must have one
durable outcome. Settlement and release must resolve the same reservation exactly once
across crash, retry and replay. A restart must recover all committed holds before admitting
any new debit.
With one ETH available, race two orders each requiring that ETH on ETH-USDT and ETH-BTC
against a withdrawal holding the same ETH. At most one can reserve it. After a crash and
retry, the winning hold is still recorded once and the available ETH is still zero until release.
Multiple journal or writer processes are an option only if they obey this shared commit boundary.
The workspace model records ownership at `docs/workspace.dsl:24`.

## 2. Today's code

Format changes affect recorded data, snapshots or replay rules and need readers first.
Code-only changes can reuse the existing record shapes and rules within their admitted scope.
In particular, widening a `markets` implementation that already has book keys does not grant
permission to relax the refusals of a released format.

| Today's assumption | Owner and change |
| --- | --- |
| One `Writer` holds one `Chain` and one `Book` and commits changes in one transaction. The lease fences that journal's writes. A `Book` contains one engine, one set of batch state and optional custody ledgers. Its engine holds every account alongside the orders. `crates/fbx-server/src/writer.rs:167-196`, `crates/fbx-io/src/db.rs:307-315`, `:764-786`, `crates/fbx-server/src/book.rs:251-279`, `crates/fbx-core/src/engine.rs:434-445` | **Venue and books.** Moving ownership out of the engine is code. Persisting and replaying the split state needs a format change. Physical writer and journal placement depends on M1–M5 and must preserve §1's atomic boundary. |
| Book-level kinds write and read the existing `book` field with one accepted ID. The listing checks one BTC-USDT spot product, quote and settlement asset, with reserved derivative fields set to null. `crates/fbx-journal/src/record.rs:395-415`, `:534-542`, `:765-804` | **Book. Format.** Admit new book IDs and listings. Positions, margin, mark/index price, expiry settlement and any funding, liquidation or insurance rules come with their instrument's format. |
| `launch.assets` already carries per-asset scales. The parser checks the exact format-1 or format-2 list. `Asset` is a four-variant enum. `crates/fbx-journal/src/record.rs:350-377`, `:668-701`, `crates/fbx-journal/src/kinds.rs:12-26` | **Venue. Format.** Broaden the admitted asset set in a new generation. Use the already-recorded scales for display independently. |
| Available and reserved balances are four fields on each engine account. Encoding 4 serializes those same four fields, which encoding 5 inherits. Format 2 already has per-asset balance records. `crates/fbx-core/src/engine.rs:236-247`, `:365-374`, `crates/fbx-server/src/encoding4.rs:562-573`, `crates/fbx-server/src/snapshot.rs:29-40`, `crates/fbx-journal/src/record.rs:781-782` | **Venue. Format.** Store balances per asset in the persisted state. Books use reservations against that state. |
| BTC lots and USDT price ticks are fixed. Cost multiplies ticks by lots. Canonical JSON integers stop at 2^53 − 1. The current tick cannot express sub-micro prices, and 10^18 base-unit lots do not fit a record integer. `crates/fbx-core/src/types.rs:24-35`, `crates/fbx-core/src/engine.rs:1460-1466`, `crates/fbx-journal/src/record.rs:22-23`, `:1197-1209` | **Book terms and venue settlement. Format.** Generalize tick, lot and cost together. |
| The engine charges a fixed micro-USDT taker fee and collects it in one counter. `crates/fbx-core/src/engine.rs:21-49`, `:1056-1069` | **Book sets the fee, venue books the amount. Format.** Record a replayable fee rule per book. |
| Launch terms, the internal protocol, and encodings 4 and 5 already use book keys for market limits but refuse anything beyond BTC-USDT. The journal's asset limits also require the exact four keys. `crates/fbx-journal/src/custody.rs:207-235`, `:418-452`, `crates/fbx-api/src/internal_protocol.rs:915-976`, `crates/fbx-server/src/encoding4.rs:1279-1319`, `crates/fbx-server/src/snapshot.rs:34-40` | **Book terms and venue limits.** Handling maps with the existing shape is code-only once the format admits those IDs. The released journal and snapshot readers keep their book and asset checks. |
| `limits_changed` signs the whole limits and markets maps. Transfer and net deposit caps are per asset in base units. `crates/fbx-journal/src/custody_kinds.rs:871-899`, `crates/fbx-journal/src/custody.rs:143-155` | **Venue policy and book limits. Format.** Signed limit deltas and USD caps based on a journaled price change what replay verifies. |
| The service seals and writes an outcome on healthy idle slots and records missed slots during outages. Clock samples are bookless and replay checks seal and skip times against one `last_scheduled`. `crates/fbx-api/src/service.rs:2234-2323`, `crates/fbx-journal/src/record.rs:419-422`, `crates/fbx-server/src/replay.rs:1081-1098`, `crates/fbx-server/src/book.rs:1242-1257` | **Book clock, venue journal. Format.** Keep per-book schedule watermarks in replay and snapshots. Each seal or skip must identify its book and slot and be verifiable against its clock evidence. The format spec must define how clock samples apply and how quiet idle periods advance. |
| Tie rotation and order retries are account-scoped in the engine. Order records carry `book` on the wire, but parsing discards it after checking BTC-USDT and replay reconstructs the place without it. Withdrawals have a separate custody lookup. `crates/fbx-core/src/rotation.rs:6-14`, `crates/fbx-core/src/engine.rs:656-677`, `crates/fbx-journal/src/kinds.rs:103-120`, `crates/fbx-journal/src/record.rs:770-779`, `:1159-1175`, `crates/fbx-server/src/replay.rs:1185-1223`, `crates/fbx-server/src/ledgers.rs:70-78` | **Book. Format and code.** Persist rotation per account and book, retain book identity through parse and replay, and scope order retries and their snapshot index to `(account, book, client_id)` (spec 1a §§3 and 8). Withdrawal retries stay venue-scoped. |
| The place path applies a whole-book open-order limit to its one book. `crates/fbx-server/src/writer.rs:778-790` | **Book admission, venue memory. Code only.** A book limit cannot stand in for an aggregate memory cap (M6). |
| One process follows one Coinbase product into one quote holder. At restart `recent_clears` scans outcomes globally and `restore_clears` fills the queue used for public references. `crates/fbx-api/src/feed.rs:153-164`, `crates/fbx-api/src/main.rs:1602-1613`, `crates/fbx-server/src/writer.rs:1316-1347`, `crates/fbx-api/src/service.rs:467-483`, `:1835-1857` | **Book reference feed and restart. Code** once the format and parser preserve outcome book identity. On restart apply the age and publication checks per book, using the journal's archive and confirmation fences, and publish each clear only for its own book. A book without a fresh public clear uses its own eligible feed. A journaled valuation price for custody caps is a format change. |
| Place reads the known keys and drops `book`. The public markets answer describes one market and the balance answer names BTC and USDT fields. The API and page hard-code scales, including a fallback of zero for an unknown pending asset in the API. The page renders one trading book, and the internal limits protocol requires four asset keys. `crates/fbx-api/src/http.rs:6653-6674`, `:5944-5963`, `:4804-4817`, `:2814-2820`, `:4900-4928`, `deploy/front/site/app.js:311-332`, `:1254-1268`, `crates/fbx-api/src/internal_protocol.rs:915-933` | **Book orders and markets, venue balances and custody limits. Code only** for routing, API and page shapes, scale lookup and internal protocol work. |
| Cancel-all submits the account alone and cancels or queues every order it owns in the engine. The record has no `book`. `crates/fbx-api/src/http.rs:6736-6752`, `crates/fbx-core/src/engine.rs:832-855`, `crates/fbx-journal/src/kinds.rs:103-120`, `crates/fbx-server/src/replay.rs:1268` | **Venue-wide order control.** Preserve the account kill switch across all its books. The multi-book format must define replay of the affected orders across books. A future per-book cancel-all would need API and format work. |
| House, suspense and fee IDs have a two-byte prefix in a 16-byte ID, leaving 14 bytes for an asset ID, though spec 1a §3 allows 24 characters. The database pins mainnet rails and the USDT Ethereum contract. Plan 1zr uses a USDT sweep and a linked ETH top-up. `crates/fbx-journal/src/custody_kinds.rs:185-220`, `crates/fbx-io/migrations/V22__set_append.sql:73-95`, `crates/fbx-journal/src/custody_kinds/zr.rs:89-96`, `:199-216` | **Venue custody. Format** for a new ledger-ID scheme or a generic ERC-20 rail and sweep/top-up records. Token decimals, limits, quirks and automated sweeps belong with custody. |
| The custody interface uses `u64` amounts for deposits, rail balance, fees and preparation. At 18 decimals that holds about 18.4 whole units. The write trait takes outpoints and models coin locking, fee bumps and change. fbx-custody `crates/fbx-custody-api/src/lib.rs:99-109`, `:230-246`, `:262-279`, `:338-387` | **Venue custody. Code only** at this interface. Widen amounts before a provider backend depends on them. Keep the provider behind our interface (fbx-custody `specs/003-testnet-custody.md:4-6`). |
| The Python journal oracle pins assets, book IDs, the market-map entry and the book on balance lines. `check/journal_lines.py:110-121`, `:664-669`, `:2722-2730`, `:2868-2885`, `:2917-2921` | **Both. Format** for the new oracle rules and vectors. Keep prior-format checks with the prior formats. |

Before enabling a second book, replay two books with the same scheduled time and client_id
for one account. Each must recover its own schedule and retry answer. Give them different
clears with different archive or confirmation states. After restart, `/v1/markets` must
recover the same per-book references as before, including a book with no public clear.

## 3. Roadmap and dependencies

The step numbers are #494's. Each listing needs a deposit and withdrawal rail for its assets.
A trading-only listing would leave users holding a house IOU.

| Step | What it depends on and what can run beside real money |
| --- | --- |
| 0. Cheap work now | This decision, offline measurement harnesses, additive `markets` and `balances` read fields, and display scales from `launch.assets` can proceed alongside real money without changing the money path. Order-route validation is a write-entry contract: take an optional `book` and refuse anything other than BTC-USDT before submitting. Coordinate that, the 1zt switch work (reserve `book` and `rail`, spec 1zt §2), and the custody amount change with the owners of those paths. |
| 1. Venue-ledger format spec and build | Use the decision and M1–M7 before committing the design. Allocate the generation with 1zx and prove the mainnet migration below. Spec and offline evidence can proceed beside real money. Ship readers and oracle support before any writer emits the new format. |
| 2. ETH-USDT and ETH-BTC on the existing rails | Requires step 1 and end-to-end deposit and withdrawal support for ETH as a user asset. Having an ETH rail is insufficient while limits treat ETH as gas (`crates/fbx-journal/src/custody.rs:375-414`). This is the first exercise of a shared balance across books. |
| 3. Generic ERC-20 rail family | Follows the step 2 proof and uses step 1's format and venue ledger, plus step 0's wider custody amounts. Prove the rail, token-specific limits and sweep path before opening token books. |
| 4. Many books | Uses the live two-book proof from step 2 and the listing/rail work in step 3. Use M1–M7 to decide quiet idle books, clocks per book and whether to shard or state a cap. |
| 5. Provider-shaped custody and BitGo | Step 0's amount boundary precedes provider integration. Schedule breadth after step 4 in the issue's order. Non-EVM layer-1 coins each need a rail integration before listing. Offline provider interface research can overlap earlier work. |
| 6. Bounded BTC future | Follows spot breadth in the issue's order. Requires the ledger and journal support of step 1, the multi-book operating limits of step 4 and the owner's regulatory decision. The proposed first instrument is fully collateralized, dated, cash-settled and bounded by a floor and cap at listing. Funding, liquidation, an insurance fund and perpetuals are outside that first instrument. |

1zx already assigns format 3 and rule version 3 to its capacity and order-life work and
proposes them for G15b (`specs/001zx-book-capacity-and-order-life.md:224-233`, `:259-274`).
Keep that allocation and assign the venue-ledger changes a later generation in the reviewed
format spec. Today's readers accept formats 1 and 2, and the only upgrade is 1 to 2 with
mainnet rails refused (`crates/fbx-journal/src/record.rs:855-880`,
`crates/fbx-journal/src/chain.rs:76-147`). Before shipping a writer, prove an owner-approved
migration on a copy of a mainnet journal, including durable balances and holds, custody
continuity, and restart from both the old and new sides of the transition. The spec must
state the cutover and recovery procedure, including any relaunch and key ceremony, and
the G15b dependency must be resolved before any venue-ledger writer is enabled.

Steps 2–6 change trading or custody behavior when enabled. Keep their implementation and
activation out of the parallel real-money documentation and measurement work.

## 4. Measurements before choosing the design

Use disposable copies with paper assets. “Production class” means the target exchange CPU,
RAM, PostgreSQL version, storage and network latency, with a scratch volume and database.
Record hardware, commit, database settings, sample size, p50/p99/max where applicable, and
failures. These thresholds are decision criteria for #494's 1,000-book comparison, not results.
If a harness below needs a driver, assemble it around the named current entry points in a
benchmark checkout. Multi-book and new-asset readings from today's code are proxies.

### M1. Journal append rate with durable commits

On a production-class database host, install the current schema in scratch PostgreSQL with
`fbx_io::install` (`crates/fbx-io/src/db.rs:125-138`).
Confirm `SHOW fsync`, `SHOW synchronous_commit` and `SHOW full_page_writes` are all `on`.
Use `Chain::launch_format_2` and `Chain::append` to seed a format-2 launch and `book_listed`
in one commit, as the writer does (`crates/fbx-server/src/writer.rs:570-581`,
`crates/fbx-server/src/replay.rs:217-255`). Time 100,000 clock samples in commits of 1, 32 and
256 on fresh copies as a capacity probe. For the gate, copy an M2 format-2 prefix ending at
a transaction boundary into a scratch database, then time at least 100,000 following rows
including `segment_confirmed`, keeping the original grouping (group adjacent rows by `xmin`
from the unmodified M2 journal). Commit each `segment_confirmed` group alone in its
transaction through `JournalDb::append_by` with a fresh deadline `CONFIRMED_WITHIN` ahead and
`COMMIT_MARGIN`, so its `SET transaction_timeout` and the reset after it are in the run, and
the other groups through `JournalDb::append` as the writer's `commit` does
(`crates/fbx-server/src/writer.rs:1160-1164`, `:1199-1205`, `:3036-3044`,
`crates/fbx-io/src/db.rs:789-859`, `:764-787`). M2 measures archive and confirmation latency.
Time from the first call to the last acknowledgement, count committed rows and report
rows/s and commit latency. Keep lease renewals in the run. Use
`crates/fbx-journal/src/chain.rs:48-74`, `:186-209` and `crates/fbx-io/src/db.rs:308-315`,
`:700-711`, `:764-787`. The old 0.55 ms/record was a tmpfs database slope
(spec 1zu §13.3). The test environment disables durability (`check/test_env.sh:98-101`).
The pass criterion uses that rows/s, which includes the confirmation path's timeout set and
reset: at or below 1,000 times M2's healthy format-2 rows/s per idle book, one journal cannot
sustain 1,000 idle books with room for trades. The 4,000 rows/s floor counts seals and outcomes alone.

### M2. Records and bytes per idle book-day

On the same machine class, adapt the service fixture (`crates/fbx-api/tests/service.rs:156-198`)
to open two durable scratch journals with `Writer::start_format_2` and regtest terms
(`crates/fbx-server/tests/writer.rs:250-264`, `:4055-4068`). Use `Service::new` to supply the trusted
manual stamp (`crates/fbx-api/src/service.rs:405-408`). Warm to a slot boundary, leave orders empty,
and drive exactly 172,800 slots at 500 ms with the manual clock. Run a healthy bucket case
and the unavailable bucket case (`crates/fbx-api/tests/service.rs:501-523`). Time archive and
confirmation in the healthy run. Capture sequence bounds and `pg_total_relation_size('public.journal')`
before and after each run. Between bounds query
`SELECT line::jsonb->>'kind', count(*), sum(octet_length(line)+1) FROM public.journal WHERE seq > :lo AND seq <= :hi GROUP BY 1`
in `psql` (`crates/fbx-io/migrations/V1__journal.sql:10-16`). Include `segment_confirmed` in
the healthy total (`crates/fbx-server/src/writer.rs:1160-1223`). Expect 345,600 seal/outcome rows
on a healthy day and 172,800 skips on a full outage day (`crates/fbx-budget/src/lib.rs:10-11`,
`crates/fbx-api/src/service.rs:2292-2307`). Any sustained idle cost above zero book rows
triggers the quiet-idle requirement at scale. An illustrative 1 GiB/day venue allowance
for idle journal growth allows about 1.02 MiB/book-day at 1,000 books. Crossing that also
rules out carrying today's idle policy forward even if M1 passes.

### M3. Snapshot size and decode time by books and assets

On a production-class exchange host run
`cargo +1.96.0 run --release --locked -p fbx-server --example snapshot_speed -- 5p 2090000`
for the single-book baseline (`crates/fbx-server/examples/snapshot_speed.rs:106-143`,
`:198-219`). For a scaling proxy, create format-2 scratch books with 0, 100 and 10,000
accounts and faucet subsets of size 0, 1 or 2 (`crates/fbx-journal/src/custody.rs:654-680`).
Enable `set_pruned_snapshots(true)` and `set_compressed_snapshots(true)`, as production runs
with `FBX_COMPRESSED_SNAPSHOTS=true` (`deploy/aws/pilot-settings.json:1`,
`crates/fbx-api/src/main.rs:818-826`, `:2273-2274`), and take encoding-5 snapshots of each via
the writer (`crates/fbx-server/src/writer.rs:648-665`, `:1433-1497`). With the default
`compressed_snapshots` false (`:628`) the writer puts encoding-5 bytes at the raw key only
(`:1465-1481`), so there is no compressed object to time.
For 1, 10, 100 and 1,000 independent book images from those compressed objects, sum the raw
and compressed lengths and time, serially per image from the compressed object bytes,
decompress, the digest check against the snapshot record, decode, and the journal-backed
restore (`restore4::restore`, the tail read `tail_from`, `generations_through` and
`replay_after`) that a start does (`crates/fbx-server/src/snapshot.rs:392-440`, `:197-213`,
`crates/fbx-server/src/restore4.rs:76-171`). The existing `snapshot_timings_5` path times only
decompress and decode and omits the digest check (`:200-202`) and journal-backed restore
(`:392-440`), so extend it or time the restore path. Bucket reads, the snapshot-record read,
process start and the lease wait are excluded and measured by M4's 60 s start gate. Take the
marginal change as funded accounts and nonzero asset balances increase. For the 500-asset
comparison, report the observed range and the extrapolation at projected counts of populated
account-asset pairs.
The four fields stay present even when empty (`crates/fbx-server/src/encoding4.rs:562-573`).
Both fixed-field cost and duplicate venue state distort this proxy.
Reject a single object at 512 MiB raw or when `decompress_ms + digest_ms + decode_ms` reaches
the 2 s per-object `DECODE_BOUND`. Reject the target footprint if that serial digest, decode
and journal-backed restore work alone reaches the 60 s start bound
(`crates/fbx-budget/src/lib.rs:42-46`, `:119-120`, `:140-153`).
Read the timing fields even on exit 0 (`crates/fbx-server/examples/snapshot_speed.rs:127-173`).
A miss changes the snapshot partition or book cap.

### M4. Full replay rate and time

On production-class exchange and database hosts, keep a read-only copy of an approved
journal and separate scratch journals grown by the M2 driver to 1, 7 and 30 book-days.
Include healthy idle, outage and a traded sample. From a release build run
`FBX_JOURNAL_URL="$SCRATCH_READ_ONLY_URL" /usr/bin/time -p "$EXCHANGE_BIN" restore replay`
on each after a cold start and again warm. This replays from launch without a snapshot,
bucket or lease. Divide `REPLAY ok records=` by `real` seconds and compare the projected
corpus to the 3,600 s full-replay budget after verifying the row count
(`crates/fbx-api/src/main.rs:1098-1115`, `deploy/aws/rollout/host/full_replay.sh:12-18`).
For the 60 s start gate, use the M2 scratch database and matching archive bucket with an M3
snapshot and 1, 15 and 60 minutes of later traffic. Stop the writer cleanly and repeat after
an abrupt stop with its lease still recorded. Time binary spawn to first `/v1/markets` 200,
verify the snapshot position in the start log, and report tail rows as head minus covers
(`crates/fbx-api/tests/binary.rs:6547-6577`, `:7085-7105`, `crates/fbx-budget/src/lib.rs:42-46`).
Even one day at 1,000 books writing 345,600 rows each would need 96,000 rows/s to
finish inside an hour. If the full corpus or tail misses its bound, change journal
partitioning, idle persistence or the listing cap.

### M5. One step with N books due together

On production-class exchange and database hosts, run the service fixture on 1, 10, 100
and 1,000 independent journals and buckets. Align their manual clocks
to the same 500 ms schedule. Before each timed trial preload the orders, advance every
clock to the same next seal, and time one serial pass of `Service::step` across all N.
Use empty books, then one busy book and N−1 empty ones, then all busy at the intended
per-book order cap. Use 100 trials per case, replenish outside the timed region, and
report p99/max plus missed seals. Use the fixture at `crates/fbx-api/tests/service.rs:156-206`
and time through archive and lease upkeep (`crates/fbx-api/src/service.rs:1463-1492`).
This measures replicated one-book steps, including per-journal overhead absent from a
shared writer. At p99 ≥ 500 ms, stagger clocks, partition work or lower the active-book
cap before choosing the design (`crates/fbx-budget/src/lib.rs:10-11`).

### M6. Resident memory per open order and balance

On a production-class exchange host, run fresh one-book writer fixtures, keeping the
database and bucket outside the measured process. Measure RSS before and after populating
100, 1,000 and 10,000 distinct accounts with 0, 1 and 2 funded assets, then repeat with
0, 1,000 and 10,000 accepted resting orders spread across funded accounts. Use
`/proc/<pid>/smaps_rollup` for steady RSS and record peak `VmHWM` during a seal and a snapshot.
Subtract equal-account zero-order runs to price each additional order including its answer
index. Use the account-only slope for venue balances, reporting the fixed cost of the four
fields even with zero funds. Build on the account and order setup in
`crates/fbx-server/examples/outcome_commit.rs:301-325`, and the peak measurement in
`crates/fbx-server/examples/snapshot_speed.rs:63-77`. Project order memory across books
and account memory once across the venue. Add the measured peak increase above steady RSS
during sealing or snapshotting. If the total passes 1 GiB on the 2 GiB reference host,
require a venue-wide cap or split the workload.
The snapshot harness already uses that allowance (`crates/fbx-server/examples/snapshot_speed.rs:18-20`).

### M7. Reference-feed fan-out against source quotas

On a production-class exchange host with the planned egress, reuse the TLS fixture and
`Coinbase::fetch` client in `crates/fbx-api/tests/coinbase.rs:18-61`, `:83-90`. Run
1, 10, 100 and 1,000 copies of the current poll loop for ten minutes, both aligned and
staggered. Count requests/s, peak requests in a one-second window, 429s, latency and quote
age per book. In the harness, extend the TLS handler with a shared token bucket per egress
identity, configured from the approved source's sustained and burst entitlements. Return 429
when it is empty and timestamp successful quotes at source. Keep polling on 429 and measure
age from the last accepted quote (`crates/fbx-api/src/main.rs:1602-1634`, `crates/fbx-api/src/feed.rs:210-229`).
Use an approved source test endpoint only within its quota. The loop polls once per
second and skips missed ticks (`crates/fbx-api/src/main.rs:1602-1613`,
`crates/fbx-budget/src/lib.rs:127-132`). One distinct product per book implies 1,000
requests/s at 1,000 books. A source allowance below that demand, rate limiting at the
required burst, or p99 age reaching 10 s (the reference age limit,
`crates/fbx-budget/src/lib.rs:18-19`) rules out direct polling per book at that scale.

## 5. Rule for the real-money slices

Keep the closed `Asset` enum, the exact BTC-USDT and four-asset refusals, the database rail
pins, and the USDT-only sweeps. Leave the multi-book engine and derivative fields for their
own work. Section 2 gives the locations and the change boundary. #494's step 0 is the limit
of the early changes.
