# Decision 1zzf: books share the venue ledger

Status: decision, 2026-12-26. Class B for this documentation slice. This records #494's
“Do now” item 6. Code references are to exchange `57fe97f3` and, where marked,
fbx-custody `50c4db3f`. The listing and chain-family estimates in #494 are from general
knowledge, unmeasured. Format 3 has its own spec.

## 1. Decision

The venue owns account balances, including trading reservations and withdrawal holds, and the
custody ledgers, including house, suspense and fees. Each book is a matching engine over that
one authoritative ledger, with its own orders, clock, reference and tie rotation. This rules
out balances or custody ledgers owned per book, copies of spendable funds in each book, and
requiring a shard or a transfer of funds for each market.

The same available ETH must cover orders on ETH-USDT and ETH-BTC and any withdrawal hold.
If one book reserves all of it, the other book and custody must both see zero available.
The number of engine processes, journals and writers remains a decision for the measurements.
The workspace model records ownership at `docs/workspace.dsl:24`.

## 2. Today's code

Format changes affect recorded data, snapshots or replay rules and need readers first.
Code-only changes can reuse the existing record shapes and rules within their admitted scope.
In particular, widening a `markets` implementation that already has book keys does not grant
permission to relax the refusals of a released format.

| Today's assumption | Owner and change |
| --- | --- |
| One `Writer` holds one `Chain` and one `Book`. A `Book` contains one engine, one set of batch state and optional custody ledgers. Its engine holds every account alongside the orders. `crates/fbx-server/src/writer.rs:175-196`, `crates/fbx-server/src/book.rs:251-279`, `crates/fbx-core/src/engine.rs:434-445` | **Venue and books.** Moving ownership out of the engine is code. Persisting and replaying the split state needs a format change. Physical writer and journal placement depends on M1–M5. |
| Book-level kinds write and read the existing `book` field with one accepted ID. The listing checks one BTC-USDT spot product, quote and settlement asset, with reserved derivative fields set to null. `crates/fbx-journal/src/record.rs:395-415`, `:534-542`, `:765-804` | **Book. Format.** Admit new book IDs and listings. Positions, margin, mark/index price, expiry settlement and any funding, liquidation or insurance rules come with their instrument's format. |
| `launch.assets` already carries per-asset scales. The parser checks the exact format-1 or format-2 list. `Asset` is a four-variant enum. `crates/fbx-journal/src/record.rs:350-377`, `:668-701`, `crates/fbx-journal/src/kinds.rs:12-26` | **Venue. Format.** Broaden the admitted asset set in a new generation. Use the already-recorded scales for display independently. |
| Available and reserved balances are four fields on each engine account. Encoding 4 serializes those same four fields, which encoding 5 inherits. Format 2 already has per-asset balance records. `crates/fbx-core/src/engine.rs:236-247`, `:365-374`, `crates/fbx-server/src/encoding4.rs:562-573`, `crates/fbx-server/src/snapshot.rs:29-40`, `crates/fbx-journal/src/record.rs:781-782` | **Venue. Format.** Store balances per asset in the persisted state. Books use reservations against that state. |
| BTC lots and USDT price ticks are fixed. Cost multiplies ticks by lots. Canonical JSON integers stop at 2^53 − 1. The current tick cannot express sub-micro prices, and 10^18 base-unit lots do not fit a record integer. `crates/fbx-core/src/types.rs:24-35`, `crates/fbx-core/src/engine.rs:1460-1466`, `crates/fbx-journal/src/record.rs:22-23`, `:1197-1209` | **Book terms and venue settlement. Format.** Generalize tick, lot and cost together. |
| The engine charges a fixed micro-USDT taker fee and collects it in one counter. `crates/fbx-core/src/engine.rs:21-49`, `:1056-1069` | **Book sets the fee, venue books the amount. Format.** Record a replayable fee rule per book. |
| Launch terms, the internal protocol, and encodings 4 and 5 already use book keys for market limits but refuse anything beyond BTC-USDT. The journal's asset limits also require the exact four keys. `crates/fbx-journal/src/custody.rs:207-235`, `:418-452`, `crates/fbx-api/src/internal_protocol.rs:915-976`, `crates/fbx-server/src/encoding4.rs:1279-1319`, `crates/fbx-server/src/snapshot.rs:34-40` | **Book terms and venue limits.** Handling maps with the existing shape is code-only once the format admits those IDs. The released journal and snapshot readers keep their book and asset checks. |
| `limits_changed` signs the whole limits and markets maps. Transfer and net deposit caps are per asset in base units. `crates/fbx-journal/src/custody_kinds.rs:871-899`, `crates/fbx-journal/src/custody.rs:143-155` | **Venue policy and book limits. Format.** Signed limit deltas and USD caps based on a journaled price change what replay verifies. |
| The service has one schedule and one reference path. On a healthy idle interval it seals and writes an outcome, and missed slots are recorded even during an outage. `crates/fbx-api/src/service.rs:2234-2269`, `:2271-2323`, `crates/fbx-server/src/writer.rs:1573-1599` | **Book clock, venue journal.** Scheduling multiple clocks is code. Making idle books write nothing changes replay rules and is a format change. |
| Tie rotation is keyed by account in the engine. Order answers use the account's `client_id` and the book keeps positions by account and ID. Withdrawal IDs have their own custody lookup. `crates/fbx-core/src/rotation.rs:6-14`, `crates/fbx-core/src/engine.rs:656-677`, `crates/fbx-server/src/book.rs:263-270`, `crates/fbx-server/src/ledgers.rs:70-78` | **Book.** Rotation must be independent for each account on each book, with recorded state and replay rules (format). Keying order retries by book is code-only for order records that already carry `book` (spec 1a §3). The snapshot index must also grow with its encoding (spec 1a §8). Withdrawal retries stay on the venue side. |
| The place path applies a whole-book open-order limit to its one book. `crates/fbx-server/src/writer.rs:778-790` | **Book admission, venue memory. Code only.** A book limit cannot stand in for an aggregate memory cap (M6). |
| One process follows one Coinbase product into one quote holder, and the seal takes that feed. `crates/fbx-api/src/feed.rs:153-164`, `crates/fbx-api/src/main.rs:1602-1613`, `crates/fbx-api/src/service.rs:2295-2299` | **Book reference feed. Code only** for routing quotes to books. A journaled valuation price for custody caps is a separate format change. |
| Place reads the known keys and drops `book`. The public markets answer describes one market and the balance answer names BTC and USDT fields. The API and page hard-code scales, including a fallback of zero for an unknown pending asset in the API. The page renders one trading book, and the internal limits protocol requires four asset keys. `crates/fbx-api/src/http.rs:6653-6674`, `:5944-5963`, `:4804-4817`, `:2814-2820`, `:4900-4928`, `deploy/front/site/app.js:311-332`, `:1254-1268`, `crates/fbx-api/src/internal_protocol.rs:915-933` | **Book orders and markets, venue balances and custody limits. Code only** for routing, API and page shapes, scale lookup and internal protocol work. |
| House, suspense and fee IDs have a two-byte prefix in a 16-byte ID, leaving 14 bytes for an asset ID, though spec 1a §3 allows 24 characters. The database pins mainnet rails and the USDT Ethereum contract. Plan 1zr uses a USDT sweep and a linked ETH top-up. `crates/fbx-journal/src/custody_kinds.rs:185-220`, `crates/fbx-io/migrations/V22__set_append.sql:73-95`, `crates/fbx-journal/src/custody_kinds/zr.rs:89-96`, `:199-216` | **Venue custody. Format** for a new ledger-ID scheme or a generic ERC-20 rail and sweep/top-up records. Token decimals, limits, quirks and automated sweeps belong with custody. |
| The custody interface uses `u64` amounts for deposits, rail balance, fees and preparation. At 18 decimals that holds about 18.4 whole units. The write trait takes outpoints and models coin locking, fee bumps and change. fbx-custody `crates/fbx-custody-api/src/lib.rs:99-109`, `:230-246`, `:262-279`, `:338-387` | **Venue custody. Code only** at this interface. Widen amounts before a provider backend depends on them. Keep the provider behind our interface (fbx-custody `specs/003-testnet-custody.md:4-6`). |
| The Python journal oracle pins assets, book IDs, the market-map entry and the book on balance lines. `check/journal_lines.py:110-121`, `:664-669`, `:2722-2730`, `:2868-2885`, `:2917-2921` | **Both. Format** for the new oracle rules and vectors. Keep prior-format checks with the prior formats. |

## 3. Roadmap and dependencies

The step numbers are #494's. Each listing needs a deposit and withdrawal rail for its assets.
A trading-only listing would leave users holding a house IOU.

| Step | What it depends on and what can run beside real money |
| --- | --- |
| 0. Cheap work now | This decision, offline measurement harnesses, additive `markets` and `balances` read fields, and display scales from `launch.assets` can proceed alongside real money without changing the money path. Order-route validation is a write-entry contract: take an optional `book` and refuse anything other than BTC-USDT before submitting. Coordinate that, the 1zt switch work (reserve `book` and `rail`, spec 1zt §2), and the custody amount change with the owners of those paths. |
| 1. Format 3 spec and build | Use the decision and M1–M7 before committing the design. Spec and offline evidence can proceed beside real money. Ship readers and oracle support before any writer emits the new format. |
| 2. ETH-USDT and ETH-BTC on the existing rails | Requires step 1 and end-to-end deposit and withdrawal support for ETH as a user asset. Having an ETH rail is insufficient while limits treat ETH as gas (`crates/fbx-journal/src/custody.rs:375-414`). This is the first exercise of a shared balance across books. |
| 3. Generic ERC-20 rail family | Follows the step 2 proof and uses step 1's format and venue ledger, plus step 0's wider custody amounts. Prove the rail, token-specific limits and sweep path before opening token books. |
| 4. Many books | Uses the live two-book proof from step 2 and the listing/rail work in step 3. Use M1–M7 to decide quiet idle books, clocks per book and whether to shard or state a cap. |
| 5. Provider-shaped custody and BitGo | Step 0's amount boundary precedes provider integration. Schedule breadth after step 4 in the issue's order. Non-EVM layer-1 coins each need a rail integration before listing. Offline provider interface research can overlap earlier work. |
| 6. Bounded BTC future | Follows spot breadth in the issue's order. Requires the ledger and journal support of step 1, the multi-book operating limits of step 4 and the owner's regulatory decision. The proposed first instrument is fully collateralized, dated, cash-settled and bounded by a floor and cap at listing. Funding, liquidation, an insurance fund and perpetuals are outside that first instrument. |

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
Prebuild a launch and 100,000 clock samples with `Chain::launch` and `Chain::append`, then
use one leased `JournalDb` to append one row per call in sequence. Repeat with sets of
32 and 256 on fresh copies. Run the same commit sizes on 100,000 contiguous rows from
the healthy M2 run, including seals, outcomes and overhead. Load their exact preceding
prefix before starting the timer.
Time from the first call to the last acknowledgement, count committed rows and report
rows/s and commit latency. Keep lease renewals in the run. Use
`crates/fbx-journal/src/chain.rs:22-36`, `:186-209` and `crates/fbx-io/src/db.rs:308-315`,
`:700-711`, `:764-786`. The old 0.55 ms/record was a tmpfs database slope
(spec 1zu §13.3). The test environment disables durability (`check/test_env.sh:98-101`).
At or below 4,000 rows/s with today's idle commit pattern, one journal cannot sustain
1,000 idle books with capacity left for trades. Measure any change in commit grouping again.

### M2. Records and bytes per idle book-day

On the same machine class, seed two durable scratch journals using the service fixture
(`crates/fbx-api/tests/service.rs:156-198`). Warm to a slot boundary, leave orders empty,
and drive exactly 172,800 slots at 500 ms with the manual clock. Run a healthy bucket case
and an outage case using the unavailable bucket setup at `:501-523`. Capture sequence bounds
and `pg_total_relation_size('public.journal')` before and after each run. Between bounds query
`SELECT line::jsonb->>'kind', count(*), sum(octet_length(line)+1) FROM public.journal WHERE seq > :lo AND seq <= :hi GROUP BY 1`
in `psql` (`crates/fbx-io/migrations/V1__journal.sql:10-16`). Report book rows and journal
overhead separately. The implied baseline is 345,600 seal/outcome rows on a healthy day
and 172,800 skips on a full outage day (`crates/fbx-budget/src/lib.rs:10-11`,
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
Enable `set_pruned_snapshots(true)` and take encoding-5 snapshots of each via the writer
(`crates/fbx-server/src/writer.rs:658-665`, `:1411-1448`).
For 1, 10, 100 and 1,000 independent book images, sum the raw and compressed lengths and
time serial decompress and decode with the existing timing path
(`crates/fbx-server/src/snapshot.rs:105-120`, `:190-213`). Take the marginal change as
funded accounts and nonzero asset balances increase. For the 500-asset comparison, report the
observed range and the extrapolation at projected counts of populated account-asset pairs.
The four fields stay present even when empty (`crates/fbx-server/src/encoding4.rs:562-573`).
Both fixed-field cost and duplicate venue state distort this proxy.
At 512 MiB raw a single object has reached the existing ceiling. At 60 s for decode plus
decompress alone, it has consumed the entire start bound
(`crates/fbx-budget/src/lib.rs:42-46`, `:140-153`). Either result at the intended footprint
changes the snapshot partition or book cap.

### M4. Full replay rate and time

On production-class exchange and database hosts, keep a read-only copy of an approved
journal and separate scratch journals grown by the M2 driver to 1, 7 and 30 book-days.
Include healthy idle, outage and a traded sample. From a release build run
`FBX_JOURNAL_URL="$SCRATCH_READ_ONLY_URL" /usr/bin/time -p "$EXCHANGE_BIN" restore replay`
on each after a cold start and again warm. Use `REPLAY ok records=` divided by `real` seconds
and verify the count matches the copy (`crates/fbx-api/src/main.rs:1098-1115`). Compare
the expected full corpus at listing scale against the existing 3,600 s full replay budget
and the post-snapshot tail against the 60 s start budget
(`deploy/aws/rollout/host/full_replay.sh:12-18`, `crates/fbx-budget/src/lib.rs:42-46`).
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
age per book. Apply the intended source's confirmed sustained and burst allowances to
the fixture's rate limiter and compare against actual entitlements before committing.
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
