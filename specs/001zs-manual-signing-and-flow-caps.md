# Plan 1zs: manual signing and the owner's flow caps (an amendment to spec 1m)

Status: plan, 2026-12-04. Class A (money, custody, lease, record format). It amends spec 1m (the
mainnet pilot, approved 2026-11-13) and, through it, spec 1c (record format 2) and spec 1o (the
internal API). Spec 1m is edited in the same change so the two agree. Nothing here is built.
Facts about code are measured on fbx-exchange `origin/main` 9c1181b4 and fbx-custody `origin/main`
7febc6b. The real-money plan this serves is the design review's `real-money-pilot/plan.md`
(sections 1, 3 gate G1, 4 "Variant M", 5 decisions 2 and 5). It uses plan 1zr's terms
(`specs/001zr-usdt-ethereum-format-gate.md`, PR #320): a **pilot-rules journal** is a mainnet
journal or a **rehearsal journal** (a format-2 `launch` carrying `pilot_rules` `true` on 1zr's
testnet4/Sepolia or regtest/anvil rail sets, 1zr section 3). Every rule below that says "pilot-rules
journal" holds in both, so the Sepolia and testnet4 rehearsal exercises it.

## 0. One format gate with plan 1zr

A mainnet journal can never gain a key or kind after its launch (1zr section 2, "A mainnet journal
can never gain a kind later"). So this plan's slice 0 and 1zr's S0 are one format gate, built in
this order: **1zr S0 first, then this plan's slice 0 on top of it**, and then their Rust slices.
**Both land before gate G5** (the mainnet launch path); 1zr's G5 preflight, which replays its
vectors and plants through the release binary, also replays this plan's (slice 0).

| Owned by | Records, keys and state |
| --- | --- |
| **1zr** | `launch.pilot_rules` and the rehearsal journal's definition; `sweep_requested`, `top_up_requested`, `attempt_execution_failed`; `index`, `nonce` and `operators` on `deposit_address`; `index` on `house_address`; `gas` on completions, paid-twice records, resolutions and failure spenders; house operations on the attempt kinds; per-sender nonces; encoding-4 `pilot` fields `house_operations`, `executions`, `indices`, `sender_nonces`; `record_lines_pilot_eth.json` |
| **1zs (this plan)** | the `limits` key `deposit_day`; the pilot launch values and maxima of `deposit_day`, `day`, `exchange_day` and `net` (section 3.3; they replace 1m's 50,000 pins, which 1zr's vectors use until this plan's slice 0); classification step 4 and the credit-out rule; R1, R1x, R2, R3 and the high-water time; encoding-4 `pilot` fields `deposit_day`, `deposit_daily`, and `time` and `time_high` on each `pilot.authorizations` entry |

**No contradiction with 1zr, by construction:**

- **Limit keys.** 1zr adds no limit key; this plan adds only `deposit_day`. 1zr's rehearsal launch
  carries "the pilot's exact values" (1zr section 3): after this plan's slice 0 those are section
  3.3's launch values, five keys per asset, in both kinds of pilot-rules journal.
- **Launch fields.** 1zr adds `pilot_rules`; this plan adds none (only the `limits` member).
- **Encoding 4.** This plan's two `pilot` fields are appended after 1zr's four (`sender_nonces`
  last), so 1zr's order stands.
- **Vectors.** Slice 0 regenerates, in its tests commit, the rehearsal journal of
  `record_lines_pilot_eth.json` (`rehearsal_sepolia`) with five-key `limits` and the new launch
  values, and adds the `deposit_day` journal of 3.2 to it as a third, rehearsal, journal. The
  mainnet-rails journals (`record_lines_mainnet.json`, `mainnet_usdt`) keep their four-key form
  until slice 1 (section 4, slice 0 build choices). Each new named check
  gets a plant in 1zr's pilot-eth plant set, with its valid control, per 1zr section 9's rule.
- **House operations.** 1zr's sweeps and top-ups move no N, `day` or `exchange_day` (1zr section 4),
  and they move no `deposit_day` either: they are not credits to an account. R1 to R3 apply to
  withdrawals only: a house operation's every transaction pays only our own address (1zr check 4),
  so a stray signature of one moves nothing out, and R3 never blocks a sweep or top-up.


## 1. Decisions recorded (owner, 2026-12-04)

These are settled. This plan only makes them precise.

1. **Scope O only:** the owner's own money. **Variant M:** the pilot's custody keys are on his
   hardware wallet; a manual adapter is the custody client of the existing listener. No spending
   key is on any server.
2. **Flow caps.** In: 100 USDT and 180,000 sat per account per UTC day. Out: 1,000 USDT and
   1,800,000 sat per account per UTC day, and the same for the whole venue per UTC day. The BTC
   figures are fixed in satoshis; both operator keys reset them when BTC moves more than 20%.
3. **Holdings stop** US$100 for the first 14 days; then US$500, but only after one full withdrawal
   and the return of the whole balance. A **lifetime funding budget** of US$300 for the first phase.
   Never refill after an unexplained difference. The venue's `net` is 50 USDT and 90,000 sat while
   the stop is US$100.
4. **The operator market-maker bot** may trade the owner's real money as the ordinary `maker` seat:
   at most 25 USDT and 45,000 sat funded, and a 10 USDT daily loss stop.

## 2. Part A: manual signing

### 2.1 What spec 1m says today, and the code behind it

- The custody lease is 30 seconds: `CUSTODY_LEASE` (`crates/fbx-budget/src/lib.rs:427`).
- A renewal by the same holder keeps the token; a new holder raises it by one. The service grants
  with `grant = persisted != Some(holder)` (`crates/fbx-api/src/service.rs:390`), and the database
  adds one to the token only on a grant (`crates/fbx-io/migrations/V15__custody_lease.sql:19-24`).
- Every fenced call checks holder, token and the monotonic expiry first (`check_custody`,
  `crates/fbx-api/src/service.rs:411-420`; called by `custody_prepared` at `:660` and by
  `custody_authorize` at `:690`). The record's `fence` is the call's token (`:661-665`, `:691`).
- The writer refuses an `attempt_authorized` or a `withdrawal_prepared` whose fence is below the
  highest journaled (`crates/fbx-server/src/ledgers.rs:1550-1556`, `:2573-2578`, `:2729`). A
  preparation must name the newest authorization (`:2743-2748`), go to an active owner wallet unless
  it is a cancel (`:2757-2761`), and carry exactly the authorized terms (`:2762-2766`).
- A later holder may prepare an attempt an earlier holder authorized (spec 1o, done-when 35).
- **The time bound that does not fit a person.** The custody service starts `sign` only with at
  least 10 seconds of lease left (`SIGN_LEFT`, fbx-custody `crates/fbx-custody-service/src/pass.rs:32`,
  checked at `:1764`) and abandons a signature after 5 seconds (`SIGN_BOUND`, `:35`, used at
  `:1766`). The wallet is unlocked for one call of at most 5 seconds (`UNLOCK_SECONDS`,
  `crates/fbx-custody-node/src/lib.rs:52-54`). A person reading a hardware wallet's screen takes
  longer than 5 seconds.

### 2.2 What stays exactly as it is

Each item below holds for the manual adapter as it does for the custody service. None is relaxed.

1. **The writer's fence** at `attempt_authorized` and `withdrawal_prepared`, and the lease check at
   every fenced call (2.1). This is still the guarantee that only the current holder reaches the
   journal.
2. **Authorization before signing,** and a preparation whose bytes differ from its authorization is
   refused (spec 1m section 2, "The signing boundary").
3. **The backup gates:** the device is asked to sign only once the `attempt_authorized` record is
   inside the verified run, and bytes are broadcast only once their `withdrawal_prepared` is inside
   it; a verified position older than 5 minutes stops both (spec 1m section 5).
4. **The owner inventory** at the request, the authorization and the preparation.
5. **No `withdrawal_cancelled` once any attempt is authorized** (spec 1c, "Withdrawals"), so the
   hold stays until the chain proves how the withdrawal ended.
6. **Every later attempt conflicts** with each earlier one that could still be mined: it shares an
   outpoint on Bitcoin, or takes the live nonce on Ethereum (spec 1c, "Authorization";
   `ledgers.rs:1530-1548`). So at most one attempt of a withdrawal is ever mined.
7. **The lease length** (30 seconds), **the fee cap before signing**, and **broadcast only of
   journaled bytes**.
8. **The custody service's rules.** `SIGN_LEFT` and `SIGN_BOUND` stay for the automated service.
   This plan adds a second kind of signer; it does not change the first.

### 2.3 What is replaced, and by what

**Replaced, for the manual adapter only:** "the service signs only with at least 10 of the lease's
30 seconds left, and abandons a signing call after 5 seconds."

The old bound did two jobs. It kept a slow signature from reaching the journal after a new holder
had started, and it kept the hot wallet unlocked for at most 5 seconds. In Variant M there is no hot
wallet, so the second job is gone. The first job is done by five mechanisms instead of a clock:

1. **Continuous lease.** The adapter is one long-running process with a fresh random holder id
   (a version 4 UUID) made at each start and never stored. It renews the lease every 10 seconds,
   a third of the lease. It holds the lease from the `authorize` call through the `prepared` call,
   and the owner's time at the device does not count against anything.
2. **Discard on any lease change.** If a renewal is refused, fails, or answers a token other than
   the one it holds, the adapter has lost the lease. It throws away every signature it holds that is
   not yet journaled, never posts or broadcasts one, and exits. Its next start is a new holder: a
   grant, so the token rises (V15:19-24). The writer's fence then refuses anything the old process
   might still send (2.2 item 1).
3. **No copy of a signature outside the adapter and the journal.** The device returns signed bytes
   to the adapter's memory only. The adapter writes them nowhere but the `prepared` call. The
   signing tools are ones that sign without broadcasting (section 5). So a crash loses the
   signature with the process.
4. **The adapter checks the whole transaction, twice.** The journal authorizes only destination,
   amount and inputs or nonce, not the full transaction or its fee (spec 1c, "What replay cannot
   check"), and a format change to authorize a digest is not worth it here. So before the device is
   asked, the adapter decodes the unsigned transaction itself (rust-bitcoin; Alloy for Ethereum) and
   refuses it unless it matches its attempt kind and rail. Every kind: the inputs are exactly the
   authorized outpoints (Bitcoin) or the sender and nonce are the authorized ones (Ethereum), and
   the fee, from input values read on our own node or the fee bound, is at most the cap. The chain
   id and token are the rail's, per plan 1zr section 3: chain id 1 and Tether's pinned contract on
   a mainnet journal, the network's chain id (11,155,111 Sepolia, 31,337 anvil) and the rail's
   `token` on a rehearsal journal; `tb` or `bcrt` Bitcoin addresses there. **`send` or `bump` of a
   withdrawal:** on Bitcoin one output pays exactly `amount` to `destination` and any other pays
   the journaled house address; on Ethereum the house is the sender, `to` is the token,
   calldata exactly `transfer(destination, amount)`, value 0. **`cancel`:** on Bitcoin every output
   pays the journaled house address; on Ethereum a zero-value, empty-data transaction from the
   house to itself. **House operations** (1zr sweeps and top-ups) follow 1zr check 4's terms. The owner checks
   destination, amount and fee again on the device's own screen. After signing, the adapter decodes
   the signed transaction and refuses it unless its unsigned part is byte for byte the one it made.
5. **A maximum age for an unprepared attempt,** checked by the writer and by replay (2.4). After it,
   no signature of that attempt can ever enter the journal, and the only way on is a cancel.

**What now bounds the risk.** A signature that exists but was never journaled can pay only the
withdrawal's own `amount`, only to an address that was an active owner wallet at its authorization,
only from inputs (or a nonce) that every later attempt conflicts with. The hold stays meanwhile. So a
stray signature can move the owner's money only to his own wallet, and at most once. The loss bound
is still the holdings, as in spec 1m section 6. The age does **not** bound how long a hold can sit:
ending it needs a cancel signed on the device, its fee and its finality. What the age does is make
the state definite (after 60 minutes nothing of that attempt will be journaled except from the
chain, below) and stop new withdrawals on the rail until a person clears it (R3). Liveness rests on
the owner's device or, if it is lost, his seed words loaded into a second device of the same kind
(the recovery signer, rehearsed in slice 4).

### 2.4 An authorized attempt that was never prepared

**The age.** For an authorized `send` or `bump` with no `withdrawal_prepared`, its age at a record
is the journal's **high-water time** at that record (the latest record `time` from the
authorization up to and including that record) minus the `time` of its `attempt_authorized` record.
It never goes down, so once an attempt has expired it stays expired, even after a clock step back.
The age is never negative: the authorization's own `time` is in the range. Replay keeps one
high-water time per authorization, and encoding 4 carries it on each `pilot.authorizations` entry
(`time_high`, beside `time`); it stops moving at the attempt's `withdrawal_prepared`, after which
the age decides nothing. Both are the writer's trusted clock (spec 1m section 2, "Trusted time"), so replay computes
the same age. Record times are not monotone across service steps (`last_stamp` is reset each step,
`crates/fbx-api/src/service.rs:1146`), so a clock step back only makes an attempt look younger, and a
step forward expires it early, for good: both are safe.
**`UNPREPARED_MAX` is 60 minutes.**

**New writer and replay rules,** in a pilot-rules journal:

- **R1.** A `withdrawal_prepared` of a `send` or `bump` is refused when its age is more than 60
  minutes, with one exception, R1x. A `cancel` has no age limit: it pays only the house.
- **R1x (a mined expired attempt).** While the withdrawal's rail is paused, the withdrawal has no
  live completion, and it has only one live nonce (on Ethereum; always on Bitcoin), a
  `withdrawal_prepared` of an expired `send` or `bump` is taken even when it is
  no longer the newest authorization, from `requested`, `sending` or `in_flight`, and despite the
  pause's refusal of preparations (spec 1c, "What each flag refuses"). Its `tx` must carry exactly
  the authorized terms, and its destination is checked against the authorization (active then),
  not the inventory now. Such a **recovery preparation** (any preparation of an attempt whose age
  at it is over 60 minutes) is **never broadcast**: the writer and replay refuse a
  `withdrawal_broadcast` and a `withdrawal_sent` of it, on any rail state, for ever. The attempt
  stays expired for R2 and R3 until the withdrawal ends. **The bytes enter the journal only with their final inclusion:** an R1x preparation is
  taken only in the same writer transaction as a `withdrawal_completed` of that attempt, which
  follows it; the internal call takes both together (the completion's block at the rail's
  finality: 6 confirmations, or the agreed finalized cut on Ethereum, read by the adapter from our
  node or both providers), and the writer and replay refuse an R1x preparation not followed in its
  transaction by that completion. So a journal reader never sees bytes that are not already final
  on chain, and nothing can race the cancel with them. The completion books the payment and
  consumes the hold. The custody report of the completion is trusted as every completion is
  (spec 1o).
- **R2.** While a withdrawal has an expired attempt (R1), an `attempt_authorized` for it other than
  a `cancel` is refused.
- **R3.** While any withdrawal on a rail has an expired attempt, a `withdrawal_requested` on that
  rail is refused with reason `limit`. This makes the owner clear it before anything else moves.

An attempt that R1 expired is still **live** (spec 1c, "Live and dead attempts"). It stays live
until the withdrawal ends.

**After a crash inside the 60 minutes.** The new adapter process may resume: it asks the device to
sign the same journaled terms and prepares them under its own, higher token. Spec 1o already allows
this (done-when 35). A second signature of the same terms spends the same inputs or nonce, so only
one can be mined.

**What the operator must do once an attempt has expired.** The monitor pages at 30 minutes and again
at 60.

1. Authorize a `cancel` that conflicts with **every** live authorized attempt of the withdrawal,
   not only the expired one: on `BTC/bitcoin` it spends at least one outpoint of each (the writer
   already requires this, `ledgers.rs:1530-1548`), and in practice all of them, to the house; on
   Ethereum it is a zero-value self-send from the house at a live nonce, **one cancel for each live
   nonce** when a reopened resolution left two live (spec 1c, "Resolution"). Spec 1c already takes a cancel from `requested` over an
   attempt never prepared.
2. Sign it on the device, prepare it, and broadcast it under the backup gates.
3. Wait for finality (6 confirmations; the agreed finalized cut on Ethereum).
4. Both operators end the withdrawal with `withdrawal_failed`, whose `proof` names every live
   authorized `send` and `bump` with the cancel at its outpoints or nonce as its final spender (spec 1c, "Failure"). The hold
   returns and R3 lifts.
5. If the cancel cannot be mined because an earlier attempt was mined instead, step 4 is wrong:
   follow the next paragraph.

**A mined expired attempt.** If a signature of an expired attempt was mined (only possible by
breaking section 2.3 item 3, or by a crash after a broadcast that no correct adapter makes),
reconciliation shows the outflow as a shortage and pauses the rail (spec 1m section 5). The adapter
then reads the mined transaction from our node and prepares it under R1x; the completion books the
payment, consumes the hold and ends the withdrawal; a cancel authorized at the same outpoints or
nonce dies as a conflicting spend. **Two live Ethereum nonces** (a reopened resolution, spec 1c,
"Resolution") are out of R1x's reach: a cancel at the other nonce does not conflict and could still
be mined with gas no record books. That case keeps spec 1c's existing "left to hands" path: the
rail stays paused and the operators close it by hand. It needs a reorganisation below the
finalized cut and a leaked signature together. The hold is never returned for a payment that landed. A reorganisation reopens
the completion as for any completion (spec 1c). Both operators resume the rail once reconciliation
is clean.

**Snapshot.** Encoding 4's `pilot.authorizations` entries gain `time` (the authorization record's
time) and `time_high` (its high-water time at the snapshot's position), so a restore computes the
age as replay does. This is a step-0 format change (slice 0).

## 3. Part B: the caps

### 3.1 Can today's keys express each number?

Today each asset's `limits` has exactly four keys: `ceiling`, `day`, `exchange_day`, `net`
(spec 1c section 2; `AssetLimits`, `crates/fbx-journal/src/custody.rs:129-140`). In a mainnet
journal the writer pins `day`, `exchange_day` and `net` to at most 50,000 sat and 50,000,000
micro-USDT, and requires those exact values at launch (`check_pilot_caps`,
`crates/fbx-server/src/ledgers.rs:986-997`; launch at `:1007`; `limits_changed` at `:2031`).
The line checker pins the same numbers (`check/journal_lines.py:103`, `:543-544`).

| Cap | Value | Key today? | Change needed |
| --- | --- | --- | --- |
| In, per account per UTC day | 100 USDT; 180,000 sat | **No key.** `net` is venue-wide and net of withdrawals (spec 1c section 3, "Net deposits") | **New key `deposit_day`** (3.2) |
| Out, per account per UTC day | 1,000 USDT; 1,800,000 sat | `day` (`ledgers.rs:2461-2468`) | New pilot values (3.3) |
| Out, venue per UTC day | 1,000 USDT; 1,800,000 sat | `exchange_day` (`ledgers.rs:2469-2475`) | New pilot values (3.3) |
| Venue net deposits while the stop is US$100 | 50 USDT; 90,000 sat | `net` (`ledgers.rs:2087-2096`) | New pilot values: 90,000 sat is above today's maximum |
| Holdings stop US$100, then US$500 | US$ | **No key and none possible:** it is in dollars across assets, priced by the monitor | Monitor code plus a procedure (3.5) |
| Lifetime funding budget US$300 | US$ | **No key and none possible**, for the same reason | Procedure (3.6) |
| Bot funding 25 USDT and 45,000 sat; loss stop 10 USDT | | **No key:** the journal does not know which deposit is the bot's | Bot code and a procedure (3.7) |

### 3.2 The new key `deposit_day`

**Meaning.** The most one account may have credited in an asset per UTC day: the sum of the amounts
of its `deposit_credited` records and of the `suspense_credited` records crediting it, by the UTC
day of each record's `time` (`utc_day`, `ledgers.rs:812-815`).

**Where it exists.** Only in a pilot-rules journal (a mainnet or rehearsal journal, 1zr section 3),
like 1zr's kinds. In a pilot-rules journal's `launch` and every `limits_changed`, each asset's
object has exactly five keys: `ceiling`, `day`, `deposit_day`, `exchange_day`, `net`. In any other
journal it keeps exactly four, and `deposit_day` is refused there. So the certification journal and
`record_lines_format2.json` stay byte for byte as they are, while the testnet4 and Sepolia
rehearsal exercises the cap.

**Encoding.** An amount (spec 1c section 4's decimal grammar), or `null`. In canonical JSON like
the rest of the line: keys sorted, so `deposit_day` sits between `day` and `exchange_day`. For `BTC`
and `USDT` it is never `null` in a pilot-rules journal and at most the ceiling. For `ETH` and `TRX` it
is `null`. It is signed as part of `limits` in `limits_changed`, so the operators' signatures cover
it without a new tag.

**Enforcement point: the disposition.** The classification of spec 1c ("Origin") gains one step.
For the rail's own token to an account's deposit address on the rail, in this order:

1. `below_minimum` under the minimum;
2. else `unknown_origin` when the origin is not inventory;
3. else `over_limit` when N plus the amount would pass `net`;
4. **else `over_limit` when the account's credits of the asset for the record's UTC day plus the
   amount would pass `deposit_day`** (new);
5. else `rail_stopped` when the rail is paused or closing;
6. else `deposit_credited`.

An over-cap deposit goes to suspense as `over_limit`, per the 2026-11-12 decision ("over-limit
deposit to suspense"). No new suspense reason is needed: `over_limit` already means "a limit had no
room", and it is credited out by the same rule. The writer's place is `transfer_kind`
(`ledgers.rs:4005`, the account branch at `:4046-4061`), called from `classify` (`:4079`), which already has the record's `time`.

**Credit out.** `suspense_credited` of an `over_limit` or `rail_stopped` entry is refused when it
would pass `net` (today, `ledgers.rs:2285-2289`) **or** the receiving account's `deposit_day` for the
UTC day of the `suspense_credited` record (new). The credit counts toward that day. An entry larger
than `deposit_day` itself can never be credited and waits for spec 3e, as an entry larger than `net`
already does (spec 1m section 9).

**UTC-day rollover.** The writer keeps, per (account, asset), the pair (day, sum) of the newest
credit, as `daily` does for withdrawals (`same_day`, `ledgers.rs:807-810`). A credit on a later day
starts at 0. Record times are monotone only within one service step (`service.rs:280`; `last_stamp`
is reset at each step, `service.rs:1146`), and a deposit is a chain fact the writer cannot refuse
for its clock. So the day a credit counts toward is the **later** of its record's UTC day and the
day already kept for that (account, asset): a clock stepping back over midnight adds to the newer
day and never reopens the older one. Days only move forward. Nothing ever lowers a
day's sum: a `deposit_removed` of a credit (a reorganisation) does not give room back, as a cancelled
withdrawal does not for `day` (spec 1c section 2, "cancelled ones included"). That errs toward less
room.

**Limits in force.** The value at each record is the last `limits_changed` before it, else the
launch's (spec 1c, "`limits_changed`"). A lowered `deposit_day` does not undo credits already
journaled.

**Replay.** Replay keeps the same (day, sum) pairs from the records and re-decides step 4 at the
disposition's position, against the limits in force there. A `deposit_credited` that step 4 would
have sent to `over_limit` is refused; an `over_limit` entry is refused when neither `net` (step 3)
nor `deposit_day` (step 4) lacked room at its position.

**Snapshot.** Encoding 4's `pilot` map (pilot-rules state, `crates/fbx-server/src/encoding4.rs:1624-1667`;
a rehearsal journal's snapshot carries it too, 1zr section 5) gains two fields, appended after
1zr's `sender_nonces` (2.4's per-authorization `time` and `time_high` sit in `authorizations`):
`deposit_day` (pairs [`asset`, `amount`] for
`BTC` and `USDT`: the values in force) and `deposit_daily` (pairs [`account`, `asset`, map `day`
(uint), `amount`]: the sum for the UTC day of the account's newest credit of the asset; no entry
before its first credit). The top-level `limits` stays four members wide, so test-journal snapshots
do not change. A restore checks both against replay, as it does `daily` (spec 1c section 6).
A credit counts toward `deposit_daily` only while a `deposit_day` is in force. Until slice 15 a
four-key journal refuses a five-key `limits_changed`: a restore from a four-key snapshot does not
carry the UTC day's earlier credits, so an upgrade could neither count them in a restore nor keep
a restore and a full replay in agreement. Every five-key journal launches with `deposit_day` in
force, so no credit can precede it. The refusal is a check in the writer, not a procedure. From
slice 15 part 2a no pilot-rules journal is four-key (the writer refuses a pilot-rules launch
without `deposit_day`), so this refusal can no longer be reached and is removed. The
usage read reports the kept day's sum even when asked for an earlier day, as enforcement uses it.

**Line checker and vectors.** `check/journal_lines.py` gains: the five-key pilot-rules `limits` grammar
and the four-key grammar with `deposit_day` refused in every other journal; step 4 of the classification; the credit
out rule; the (day, sum) state, record by record; and the new pilot maxima (3.3). The pilot-eth vectors
(`crates/fbx-journal/tests/record_lines_pilot_eth.json`, 1zr section 7) gain a rehearsal journal
on the regtest/anvil set, and `record_lines_mainnet.json` the same journey on mainnet rails, in which: the launch carries
the 2026-12-04 values; one account takes two USDT credits in one UTC day that reach `deposit_day`
exactly while `net` has room; a third that day is `over_limit`; it is credited out the next UTC day;
and a `limits_changed` lowers then restores BTC's `deposit_day` (a BTC reset).

### 3.3 The pilot's values and maxima

All amounts are base units: satoshis and micro-USDT. **Launch** values are required exactly at a
pilot-rules launch, mainnet or rehearsal (1zr section 3: "the pilot's exact values"). A `limits_changed` may set any value from 0 up to the **maximum**, never `null`. A `day` or
`exchange_day` of 0 stops withdrawals; a `deposit_day` of 0 sends every further credit to suspense as
`over_limit`. **A `net` of 0 does not stop credits:** N can be negative (withdrawals of BTC bought by
trading), and a credit is taken while N plus it stays at or under `net` (spec 1c section 3). To stop
credits, set `deposit_day` to 0. This replaces the
50,000 / 50,000,000 pins of spec 1m section 1.

| Key | BTC launch | BTC maximum | USDT launch | USDT maximum |
| --- | --- | --- | --- | --- |
| `deposit_day` | 180,000 | 270,000 | 100,000,000 | 100,000,000 |
| `day` | 1,800,000 | 2,700,000 | 1,000,000,000 | 1,000,000,000 |
| `exchange_day` | 1,800,000 | 2,700,000 | 1,000,000,000 | 1,000,000,000 |
| `net` | 90,000 | 450,000 | 50,000,000 | 250,000,000 |

**Why the BTC maxima are 1.5 times the launch values** for the flow keys: decision 2 resets BTC
figures when BTC moves more than 20%. A fall needs more satoshis for the same dollars. 1.5 times
covers BTC down to about US$35,364 (US$53,046 ÷ 1.5, the plan's 2026-12-03 price). Below that, a
further reset needs another amendment. **`net` has no such headroom:** it is the journal's backstop
for the holdings stop, and a BTC fall only makes it tighter in dollars. Its maxima are the phase-2
values (3.5): 250 USDT and 450,000 sat (about US$489), **decided by the owner 2026-12-04**.

**The BTC reset (procedure).** The writer cannot see a dollar price it could replay, so the "more
than 20%" condition is a procedure: both operators sign the reset only when two public sources (the
two spec 1m section 3 uses) show BTC more than 20% from the price of the last reset. The new BTC
value is the USDT value × 10^8 ÷ price, rounded down to a multiple of 10,000 sat, and at most the
maximum. The signed `limits_changed` is the record of it.

**Which cap binds.** `net` bounds the venue's net inflow: while it is 50 USDT and 90,000 sat (about
US$98), credited money that stayed in is at most that, which is what keeps holdings near the stop.
It does not bound gross flow: withdrawing makes room, so money cycled out and back in is limited only
by the daily caps (100 a day in per account, 1,000 a day out). Cycling does not raise holdings, so
the holdings figure still binds through `net`.

### 3.4 What is not capped by any key

- **`house_funded`** (the owner paying the house's fees) is no deposit to an account, so neither
  `deposit_day` nor `net` counts it (spec 1c, "Net deposits"). It is bounded only by the holdings
  stop and by the runbook (about 20,000 sat of fee float, plan section 2a).
- **Suspense** (`unknown_origin`, `over_limit`, and the rest) counts in holdings but not in N.
- **A deposit already shown** can still arrive during a funding stop (spec 1m section 3).

So the holdings stop, not any flow key, is the real bound, as spec 1m says.

### 3.5 The holdings stop: code, with a procedure for the phase change

**Code.** In Variant M the unattended monitor prices all holdings each minute and posts
`funding_stop` (spec 1m section 3), as the custody service would. Its threshold is a constant with
two allowed values, US$100 and US$500 (resume under US$90 and US$450). It starts at US$100.
Replay cannot check the dollar figure (spec 1c, "What replay cannot check").

**Procedure for US$500.** Phase 2 starts only when all of these hold, and the owner signs the
checklist that names their evidence:

1. at least 14 days since the first `deposit_credited`;
2. one full withdrawal and return: every seat withdrew its whole balance to the owner's inventory,
   every reconciliation after it showed no difference, and the owner sent it back;
3. no unexplained reconciliation difference or page in those 14 days.

**Who checks.** An agent that did not run the pilot reads the journal (record positions for 1 to 3)
and writes the evidence. The owner signs. Then both operators sign a `limits_changed` raising `net`
(at most 3.3's maxima), and the monitor's threshold is switched to US$500 in the same change. The
order is fixed: the `limits_changed` second, so `net` is never above the stop.

### 3.6 The lifetime funding budget: a procedure, plainly

The US$300 budget is not enforced by code: no key can sum two assets in dollars, and no part of
our system can stop the owner from sending. It is a **procedure**:

- **The record:** a read-only report, run on demand and at least daily by the monitor's host, lists
  every disposition whose origin is an owner wallet (`deposit_credited`, `deposit_suspense` with an
  inventory origin) and every `house_funded`, once per transfer identity (a removal and re-inclusion
  counts once), each priced at the higher of its day's high and today's price by spec 1m section 3's
  rule; plus every transfer the watch sees from an owner wallet that has no disposition yet; plus the
  transfer the owner is about to send, entered by him as a reservation. Reservations are kept in
  the report's own file until each is matched to a transfer identity, so a send the watch has not
  yet seen still counts. Its total is against US$300.
- **Who checks:** the owner runs it immediately before every transfer he sends, and sends only if
  the total with that transfer stays at or under US$300. At 80% it pages. Above 100% the
  owner sends nothing more, and the operators lower `deposit_day` to 0 by `limits_changed`, so that
  anything further goes to suspense.
- **Never refill after an unexplained difference:** any non-zero reconciliation pauses the rail
  (spec 1m section 5). The runbook adds: no transfer in until the difference is explained in
  writing and the rail resumed by both keys.

### 3.7 The bot's limits: bot code and a procedure

The `maker` seat is an ordinary enrolled account with a trade-only key (spec 1k). The journal does
not limit it more than any seat. The limits are the bot's own (plan 1zl, policy v2):

- **Funding (procedure, then code):** the owner funds the `maker` seat with at most 25 USDT and
  45,000 sat. The bot refuses to start, and stops, when its account's total balance passes those
  amounts (bot code, plan 1zl).
- **Daily loss stop (code):** the bot cancels all and stops when its marked loss for the UTC day
  passes 10 USDT, and keeps that across restarts (plan section 2b).
- **Who checks:** the owner at funding; the bot's own test suite in plan 1zl.

## 4. Slices, in order

Each slice is plan → failing tests (their own commit) → code. Each test below fails on today's main
for the reason given. Days are agent-days, Codex rounds included (class A caps at four).

### Slice 0: the format gate (fbx-exchange `check/`, vectors, the journal crate's reading, the writer's refusal), 3 days

Built on top of 1zr S0 (section 0). Tests, in `check/journal_lines_selftest.py` (1zr's pilot-eth
plant set, each plant after its valid control) and the regenerated vectors:
- `mainnet_launch_takes_the_2026_12_04_caps` and `rehearsal_launch_takes_the_2026_12_04_caps` (fail:
  `PILOT_CAPS` pins 50,000, `journal_lines.py:103`).
- `pilot_rules_limits_without_deposit_day_are_refused` and `test_journal_limits_with_deposit_day_are_refused`.
- `a_rehearsal_credit_past_deposit_day_is_over_limit` (the cap on the testnet4/Sepolia shape).
- `a_sweep_moves_no_deposit_day` and `r3_never_blocks_a_sweep_or_top_up`.
- `a_third_credit_past_deposit_day_is_over_limit_while_net_has_room`.
- `an_over_limit_entry_is_credited_out_on_the_next_utc_day`.
- `a_removed_credit_gives_no_deposit_day_room_back`; `a_clock_step_back_over_midnight_adds_to_the_newer_day`.
- `an_unprepared_send_older_than_an_hour_is_never_prepared` (R1), `only_a_cancel_follows_an_expired_send` (R2),
  `a_request_on_a_rail_with_an_expired_attempt_is_refused` (R3), `a_late_cancel_is_taken`.
- The encoding-4 oracle: `pilot` with `deposit_day`, `deposit_daily` and authorization `time` and `time_high`.

Wrong builds to try (each must turn a test red): count removals as giving room back; use the day of
arrival, not the record's `time`; apply step 4 before `unknown_origin`; let a `suspense_credited`
skip `deposit_day`; measure the age from the `withdrawal_prepared`'s parent instead of the
authorization's `time`; apply R1 to a cancel; keep the 50,000 maxima.

**Slice 0 build choices (2026-12-07).** Each choice below was made on the reading that cannot
lose or strand money. No pilot-rules journal can launch before gate G5, which waits on slices 0,
1 and 2 (`crates/fbx-api/src/launch_terms.rs`, `read`: a mainnet journal's terms are refused).
Slice 2 is in that list because the line checker enforces R1 to R3 on every pilot-rules journal
from this slice, and the writer only from slice 2: a writer that launched before slice 2 could
journal a preparation the checker refuses. A second switch guards it:
`check/journal_lines.py` states `UNPREPARED_AGE_WRITER_LATER = True`, and the guard test below fails
while it is true and the launch path takes a mainnet or rehearsal journal's terms. Slice 2 sets it
`False` in the commit that teaches the writer R1 to R3.

- **The stage decision: no new stage; a second, independent switch.** 1zr S2's `STAGES` are one
  line, S1, S2, `final`, and 1zr S4 sets `final` when the writer books gas. This slice's form
  cannot be a fourth stage on that line: the writer replays every mainnet vector and refuses a
  launch whose caps are not today's 50,000 pins (`check_pilot_caps`, `ledgers.rs`), so a
  five-key mainnet vector may land only in slice 1, which teaches the writer the new caps, and
  slice 1 may land before or after 1zr S4. So `MAINNET_FILE_STAGE` stays `S2`, `STAGES` is
  unchanged, and `check/journal_lines.py` states the new axis as `DEPOSIT_DAY_MAINNET_LATER =
  True`. While it is true, a journal whose rails are mainnet keeps the four-key `limits` and the
  50,000 pins at every stage (the four-key form is required, the five-key form refused), in
  `record_lines_mainnet.json` and in the pilot-eth `mainnet_usdt` journal alike; a rehearsal
  journal takes the five-key form and the 3.3 launch values at once. Slice 1 sets it `False`
  and regenerates both mainnet-rails journals in the same commit that teaches the writer;
  then a mainnet journal takes the five-key form only. The selftest takes a mainnet journal in
  each form under each setting and requires the other form to be refused by the named check.
  **The guard widens:** `the_oracles_staged_mainnet_form_and_a_launchable_pilot_journal_never_coexist`
  also fails while either switch (`DEPOSIT_DAY_MAINNET_LATER`, `UNPREPARED_AGE_WRITER_LATER`) is
  `True` and the launch path takes a mainnet or rehearsal journal's terms, even at stage `final`.
- **The `rehearsal_sepolia` journal is regenerated with the five-key launch.**
  The writer still refuses every rehearsal journal (1zr S2, naming S5), so this changes no Rust
  test. A third journal, `rehearsal_deposit_day`, on the regtest/anvil set, is the 3.2 journey.
- **`net` binds before `deposit_day` at the launch values.** `net` is 50 USDT, `deposit_day` 100
  USDT: a first account's credits cannot reach 100 while `net` has no room. So the journey's
  `limits_changed` first raises USDT's `net` to its phase-2 value (3.5, within 3.3's maximum),
  then the credits reach `deposit_day` exactly with room in `net`.
- **The high-water time is per authorization (review 1, 2026-12-08).** Section 2.4 defined the
  age per attempt and also said replay keeps "one number". One number cannot give each attempt its
  own range: with a record at 10:00, a clock step back of 90 minutes, and a send authorized at 08:31
  and prepared at 08:32, one number gives an age of 89 minutes (refused, and R3 blocks the rail),
  where 2.4's definition gives 1 minute (taken). The definition, "a step back only makes an attempt
  look younger" and slice 2's `a_negative_age_is_zero` and `expiry_survives_a_clock_step_back` all
  read per attempt, so 2.4 now says per authorization and the single pilot-level `time_high` is
  gone. Each authorization's `time_high` starts at its own `time`, takes every later record's
  `time` while the attempt is unprepared, and stops at its `withdrawal_prepared`. Expired means
  `time_high` minus `time` over 60 minutes; it never goes back.
- **`deposit_day` counts BTC and USDT only.** Replay adds a credit to the (day, sum) pairs only for
  the two assets that have a `deposit_day`; a credit of a gas asset (none is possible on today's
  rails) moves nothing, as encoding 4's `deposit_daily` holds only `BTC` and `USDT`.
- **R1x is slice 2's.** Slice 0 takes R1, R2 and R3 only. The line checker refuses every
  `withdrawal_prepared` of a `send` or `bump` older than 60 minutes; slice 2 adds R1x's
  recovery preparation, with its own vectors, in the same commit as the writer.
- **"In its transaction" is what replay writes again (builder escalation, 2026-12-15).** A
  record carries no transaction mark (`crates/fbx-journal/src/record.rs` `Record`: position,
  format, time, account, prev, body). Replay finds the boundary by writing the transaction again
  from its first record and requiring the journal's next records to be those, byte for byte
  (`crates/fbx-server/src/replay.rs` `again` and `same`); every record of one writer transaction
  carries its `time` (`Tx`, `crates/fbx-server/src/book.rs`). An R1x transaction is the
  preparation, its `withdrawal_completed`, and that completion's balance block. So the line
  checker requires the completion next and every record through its balance block at the
  preparation's time. Two writes at one time whose bytes are those of one transaction are
  indistinguishable from it to replay and to the checker alike, and both take them.
- **Encoding 4: the two fields come with plan 1zr's four.** The `pilot` map's two new keys
  and each authorization's `time` and `time_high` are required exactly when plan 1zr's four keys
  are present, and refused without them. A map without all six is spec 1m's form, which the Rust
  encoder writes while a journal's limits are four-key. Slice 1 takes a five-key launch before the
  snapshot carries `deposit_day` and `deposit_daily`, so a five-key journal's 1m form would drop
  both. The writer therefore refuses every snapshot of a five-key journal until slice 15, as it
  refuses a house operation's until 1zr's S5 (`crates/fbx-server/src/snapshot.rs`). A map with
  1zr's four and not 1zs's two is refused, and so is one with 1zs's two and not 1zr's four, so the
  one format gate cannot be built half.
- **Until slice 15 the writer refuses a snapshot while an age can still decide (builder
  escalation, 2026-12-15).** Without `time_high` in encoding 4, a restore rebuilds each
  authorization's high-water time from the journal's custody records and the record the
  snapshot covers (`crates/fbx-server/src/restore4.rs` `scan`), while full replay takes every
  transaction's time. A record of another kind at 61 minutes, a clock step back, and a snapshot
  at 30 minutes give a restore an age of 30 minutes where full replay gives 61: the restored
  writer took a preparation full replay refuses (measured on q/12 at e5bbb379 with a probe test,
  `cargo +1.96.0 test -p fbx-server --test writer`: "the high-water time is 61 minutes" panicked
  on an accepted preparation). **A written snapshot is one a restore rebuilds exactly (owner
  decision A, 2026-12-18; review 12b round 3).** The writer and replay tick every
  transaction's time into each unprepared `send` or `bump` of an open withdrawal; a restore ticks
  only the custody records it scans and the covered record, books a record before ticking its
  time, and ticks no closed withdrawal. A restore's value cannot be computed from the state
  alone (the custody records' times are not in it), so `snapshot::encode_4` and
  `snapshot::encode_5` (one shared check, `Ledgers::holds_expiry_clock`) write a snapshot only
  in states where the rebuilt value provably equals the true one, and otherwise refuse, naming
  slice 15:
  - an open withdrawal's unprepared `send` or `bump`: written only when its high-water time is
    the covered record's time. Every rebuilt tick is one the writer also made, so the rebuilt
    value is at most the true one, and the restore's last tick is the covered record's time, so
    it is at least that: equal. A clock step back since a later record is refused. Two open
    withdrawals are ticked by the same transactions, so each meets the rule or the snapshot is
    refused; a `bump` beside an earlier attempt is one more unprepared authorization under it.
  - a closed withdrawal that may reopen (`withdrawal_reopened` takes a live completion or a
    not-paid resolution) and holds an unprepared `send` or `bump`: refused. Its high-water time
    stopped when it closed, at the latest transaction while it was open, which may be a record of
    another kind the restore never sees.
  - a recovery preparation, in a withdrawal in any state: refused. Its classification is its
    high-water time at the preparation, which the writer ticks before booking it and a restore
    after, so a restore can rebuild it as an ordinary preparation; `broadcast_check` reads it in
    any state.
  - a prepared ordinary attempt: written. Both stop its high-water time at the preparation, the
    rebuilt value is at most the true one, so both class it ordinary; nothing else reads it.
  - an unprepared authorization of a withdrawal that ended and cannot reopen: written. It can
    never be prepared, sent or broadcast, and no request or authorization reads it.
  Otherwise the snapshot is written, unprepared authorizations included (spec 1o item 36).
  **What ends the refusal.** A step-back hold ends at the first transaction whose time reaches
  the high-water time (after the step's own size), or when the attempt is prepared, or when its
  withdrawal ends and cannot reopen. A closed withdrawal's hold ends when it can no longer
  reopen. A recovery preparation's hold **never ends** until slice 15: once a journal holds one,
  it writes no encoding-4 or encoding-5 snapshot again, and the tail after the last snapshot grows
  with it (`fbx_budget::START_BOUND` is measured with one hour of tail, spec 1j; a start is slower,
  not refused). Slice 15 removes every hold by carrying `time_high` and the recovery mark. It is
  a refusal like the house operation's until 1zr's S5.
- **The refusal never fires in a deployable journal (review 4, 2026-12-15).** Every
  authorization is a pilot-rules record (`attempt_authorized` exists only in a mainnet or
  rehearsal journal: the line checker's `PILOT_KINDS`, and `inventory_transition` refuses it
  otherwise), and no pilot-rules journal can launch: `fbx-api` reads test terms only
  (`launch_terms::read`), the writer's one launch path refuses pilot-rules terms
  (`pilot_launch_refusal`, `crates/fbx-server/src/writer.rs`), a format-1 journal cannot
  upgrade into either (`check_pilot_launch`), and a recovery keeps its parent's terms. That
  launch refusal named only 1zr's S6, which could land before slice 15, so it now names slice 15
  too: a pilot-rules launch is refused until the snapshot carries each authorization's `time` and
  `time_high` (`a_pilot_rules_launch_waits_for_slice_15s_authorization_times`). Slice 15 lifts
  both refusals together. The refusal's lifetime in any deployable journal is therefore zero; a
  test journal (the AWS pilot's) holds no authorization at all.
- **The scan before an upgrade.** A journal that already holds a preparation more than 60 minutes
  of record time after its authorization fails replay under R1 after an upgrade, and an
  unprepared `send` or `bump` past 60 minutes holds its rail under R2 and R3.
  `check/unprepared_age_scan.py` reads the journal with `psql` and fails naming each one; the
  pilot runbook runs it before upgrading any pilot-rules journal. No such journal exists today.
  It also fails naming each encoding-4 or encoding-5 `snapshot` record written while a `send` or
  `bump` authorization was not yet prepared: full replay writes that snapshot again through the
  same refusal, which may refuse it (review 12b, 2026-12-18). The scan takes every such
  authorization, step back or not and closed withdrawal or not, so it can flag a snapshot
  record replay accepts; it never passes one replay refuses. A preparation past 60 minutes, which
  a recovery preparation always is, is already named by its first check. When it flags a
  snapshot record, the operator replays the journal from its launch with the new release on a
  copy (the upgrade rehearsal): if replay takes it, the flag was conservative and the upgrade
  goes ahead; if replay refuses, the journal waits for slice 15.
- **A restore takes a snapshot the writer could write, and passes over one it could not (review
  12b, owner decision A, 2026-12-18).** `restore4::restore`, which both encoding 4 and encoding 5
  restore through, applies `Ledgers::holds_expiry_clock` to the state it rebuilt and passes the
  snapshot over when it holds, and the writer tries an older one or replays from the launch. On
  rebuilt times it sees a closed withdrawal that may reopen exactly, an open one's step back
  only when a custody record shows it, and a recovery preparation only when its rebuilt time
  shows it. It assumes the snapshot was written under the writer's check. No shipped writer
  could write one that breaks the assumption: every release the pilot has run (each sha in
  `deploy/aws/pilot-release` and the
  rollout inputs, 2026-12-08 to 50eb643a) refuses a mainnet launch in `launch_terms::read`,
  refuses a rehearsal journal in `check_pilot_launch`, and refuses every pilot-rules launch in
  `pilot_launch_refusal`; before 2026-11-24 `fbx-api` launched record format 1 journals only
  (`Writer::start_stamped`). `attempt_authorized` exists only in a pilot-rules journal.
- **Restore's clock is a separate defect (queue brief `rst`).** The same sparse scan misses
  record times that activate a pending owner wallet, on `origin/main` too. Its fix, and lifting
  the time part of this refusal, is the high-water time carried in the snapshot (slice 15's
  encoding), not derived from the snapshot's last record.
  Slice 15 writes `time` and `time_high` and lifts this refusal and the restore's.
  `a_restore_computes_the_same_age` requires both encoders to refuse a cut after a record at 61
  minutes and a step back to 30, and, for a cut whose high-water time is its own time, writes
  encoding 4 and encoding 5 with the writer's encoders, restores each through `restore4`, and
  requires the same authorization times and the same refusal of a preparation at 61 minutes as
  full replay; slice 15 keeps it.
- **The journal crate reads and writes both forms; slice 1 takes the new one.**
  `Limits` keeps the five-key form beside the four-key form without a change to `AssetLimits`;
  a launch or upgrade whose terms are not pilot-rules but carry `deposit_day` is refused by the
  crate. From slice 1 `check_pilot_launch` takes a five-key pilot-rules launch at 3.3's exact
  values, and `change_limits` takes a five-key change within the maxima from a five-key journal,
  refuses a five-key change from a four-key journal until slice 15, and refuses a map that
  drops `deposit_day` from a journal whose limits have it. A four-key journal keeps spec 1m's
  form and its 50,000 pins until slice 15 regenerates the vectors. A `format_upgrade` never
  carries `deposit_day`, whatever its rails (it is never a pilot-rules record): the crate and
  the checker both refuse it by the `deposit_day` check. **Known gap:** `Record::parse_line`
  has no journal context, so it reads a five-key `limits_changed` in any journal; the line
  checker refuses one outside a pilot-rules journal. The guard on the write path is the
  writer's own refusal, not the parser.

### Slice 1: the writer's caps (fbx-journal, fbx-server, fbx-api), 3 days

`AssetLimits` gains `deposit_day` (pilot-rules journals only), the wire parser (`internal_protocol.rs:707-748`)
takes it, `check_pilot_caps` uses 3.3's table, `transfer_kind` and `credit_out_check` (`ledgers.rs:2239`) add step 4,
the state and encoding 4 carry it, and replay agrees with slice 0.

Tests: `a_mainnet_launch_with_the_new_caps_is_taken_and_one_above_is_refused`;
`a_second_usdt_credit_past_100_in_a_utc_day_goes_to_over_limit`;
`the_day_rolls_over_at_utc_midnight_by_record_time`;
`a_limits_changed_above_the_maximum_is_refused`; `a_btc_reset_lowers_and_restores_deposit_day`;
`a_snapshot_restore_keeps_deposit_daily`; `a_rehearsal_journal_enforces_deposit_day`;
`a_four_key_journal_refuses_a_five_key_change`. They fail today because no `deposit_day` exists and
`check_pilot_caps` refuses anything above 50,000 (`ledgers.rs:986-997`). The tests that pin 50,000
today (`ledgers.rs:4684-4706`, `crates/fbx-api/tests/launch_terms/mod.rs:80-83`) are replaced in the
tests commit by these, because this plan changes the rule they test; that is a spec change, not a
test edited to pass.

Wrong builds: the same as slice 0, against Rust.

### Slice 2: the unprepared age (fbx-server), 3 days

R1, R1x, R2 and R3 in `prepare_event_check` (`ledgers.rs:2718`), the authorization check (`authorize`, `:1472-1560`) and
`request_check` (`:2418`); each authorization's `time` and `time_high` in state. Encoding 4 and
encoding 5 carry them from slice 15; until then a written snapshot is one a restore rebuilds
exactly: both refuse one only across a clock step back or with a recovery preparation (the
slice 0 bullet "Until slice 15 the writer refuses a snapshot").
`UNPREPARED_AGE_WRITER_LATER` turns `False` in the same commit.

Tests: `a_preparation_61_minutes_after_its_authorization_is_refused`;
`a_preparation_59_minutes_after_is_taken_under_a_new_holders_token`;
`after_expiry_only_a_cancel_is_authorized`;
`a_new_request_on_the_rail_waits_until_the_expired_withdrawal_ends`;
`the_cancel_then_a_failure_with_its_proof_ends_it_and_lifts_the_wait`;
`a_mined_expired_send_is_prepared_from_chain_bytes_while_paused_and_completed`;
`a_mined_expired_send_is_refused_while_the_rail_is_open`;
`a_recovery_preparation_is_never_broadcast_after_resume_and_keeps_r3`;
`a_recovery_preparation_without_its_final_completion_in_the_same_transaction_is_refused`;
`r1x_is_refused_with_two_live_nonces`;
`a_recovery_preparation_from_in_flight_to_a_since_removed_wallet_is_taken`;
`expiry_survives_a_clock_step_back`; `two_live_nonces_need_two_cancels`; `a_negative_age_is_zero`;
`a_restore_computes_the_same_age`;
`a_snapshot_waits_for_slice_15_while_an_authorization_is_unprepared`;
`an_encoding_5_snapshot_waits_for_slice_15_while_an_authorization_is_unprepared`;
`a_snapshot_is_written_while_an_unprepared_authorizations_clock_is_the_covered_records`;
`a_restore_passes_over_a_snapshot_whose_custody_records_show_a_step_back`;
`a_closed_withdrawal_that_may_reopen_keeps_its_unprepared_bumps_clock`;
`a_recovery_preparation_holds_the_clock_after_its_withdrawal_ends`;
`a_snapshot_waits_for_slice_15_after_a_recovery_preparation`;
`a_snapshot_is_written_once_an_expired_withdrawal_ends_and_cannot_reopen`;
`a_pilot_rules_launch_waits_for_slice_15s_authorization_times`. They fail today: nothing reads an authorization's age
(`ledgers.rs:2718-2770`).

Wrong builds: age from the writer's wall clock at the call instead of record times; R3 per account
instead of per rail; R1 on a cancel.

### Slice 15, part 1: the clock and the day in the snapshot (queue slices 15 and `rst`, 2026-12-19)

Slice 15 is built in four parts. Part 1 carries what a snapshot needs for every clock-derived
answer and for the day's credits, and lifts the holds of slices 2 (queue 12) and 1 (queue 11b).
Part 2a flips the deposit-day switch for mainnet journals. Part 2b takes the rehearsal rails
(it needs the `tb` and `bcrt` address forms first). Part 3 carries plan 1zr's house operations,
failed executions and receipt gas (1zr's S5), lifts 1zr's S3 and S4 holds, and with them the
launch refusal that names slice 15. Until part 3 the writer still refuses a snapshot of a journal holding a house operation or a record booked from a
receipt's gas, and still launches no pilot-rules journal; neither can strand a journal, as before.

- **Two key groups, plan 1zs's first (changes slice 0's "one format gate").** The `pilot` map's
  plan 1zs group is `deposit_day` and `deposit_daily`, each `authorizations` entry's `time` and
  `time_high`, each `owner_wallets` entry's `time_high` (below) and the map's `clock_high`
  (round 2, below). Part 1 makes the group
  required in every `pilot` map, in the Rust encoder, the Rust decoder and both oracles
  (`check/snapshot_encoding_4.py`, `check/snapshot_encoding_5.py`); spec 1m's form (no group) is
  refused. Plan 1zr's four keys stay all or none, and are taken only beside the plan 1zs group;
  part 3 makes them required. Slice 0 tied the two groups so that a map with 1zr's four could not
  drop `deposit_day`; requiring 1zs's group first, and 1zr's only beside it, keeps that guarantee.
  The selftest's control "spec 1m's pilot map" becomes a plant refused by name, and its plant
  "plan 1zs's two without plan 1zr's four" becomes the control the encoder takes.
- **Old objects.** A `pilot` map exists only in a pilot-rules journal's snapshot, and no
  pilot-rules journal has ever launched: every release the pilot has run refuses a pilot-rules
  launch (`pilot_launch_refusal`, and before it `launch_terms::read` and `check_pilot_launch`).
  So no stored object and no journaled snapshot digest names a `pilot` map, and a test journal's
  bytes do not change: `snapshot_encoding_4.hex` and the four `snapshot_encoding_5_*.hex` fixtures
  stay byte for byte, and replay, which writes every encoding-4 and encoding-5 snapshot record
  again and compares its digest, takes the pilot's journal as before. No new encoding number is
  needed; the published mainnet fixtures are regenerated in the new form.
- **`deposit_day` in a four-key journal** is the empty array, and `deposit_daily` is then empty
  too: no credit counts while no `deposit_day` is in force. A five-key journal's `deposit_day` has
  exactly `BTC` and `USDT`. A restore rebuilds the limits' `deposit_day` from it and checks it, and
  `deposit_daily`, against the journal as it checks `limits` and `daily`. A snapshot's limits are
  held to spec 1m's 50,000 pins when its `deposit_day` is empty and to section 3.3's maxima when it
  is not, in both oracles and the Rust decoder, as the line checker holds the journal's. This
  lifts slice 1's refusal of every snapshot of a five-key journal.
- **An owner wallet's `time_high` (queue brief `rst`).** Each owner wallet carries its high-water
  time: the latest record `time` from its newest `owner_wallet_added` or `owner_wallet_confirmed`
  through the snapshot's position, taken by every record while the wallet is pending or active,
  and not while it is suspended or removed. A pending wallet becomes active when its `time_high`
  reaches `active_at`, so a pending wallet's `time_high` is below `active_at` and an active one's
  is at least `active_at`; both oracles and the Rust decoder check this. A single journal-wide
  maximum is not used: a record before the add can be later than `active_at` after a step back of
  more than 24 hours.
- **The restore checks each carried value against the journal (review rounds 1 and 2,
  2026-12-19).** Round 1 bounded each mark by the latest record time in its own range, read by
  a query over that range; round 2 found that work grows with the journal (an owner wallet
  active since the launch scans the whole journal at every start). So the `pilot` map carries
  one more value of plan 1zs's group, `clock_high`: the latest record `time` the journal holds
  through the snapshot's position (the writer's journal-wide high-water), and every mark is
  bounded by it. No range query remains: a restore reads only the
  rows it read before this slice. Per value:
  - `clock_high`: never null, and at least the latest time of the records the restore reads
    (every custody record and the covered record); above that, it rests on the snapshot digest
    (below). Null cannot occur in a true snapshot (review round 3): every snapshot covers a
    record, every record has a time, and replay ticks every record, the launch included; so the
    restore refuses null outright, whatever else the map holds, and the decoder and both oracles
    take only a time. The writer's own launch path does not tick its launch, but it launches no
    pilot-rules journal (`pilot_launch_refusal`); plan 1zr's S6, which lifts that refusal, must
    tick the launch so a snapshot right after it is written.
  - authorization `time`: equality with the scanned `attempt_authorized` record's time.
  - authorization `time_high`, and the recovery mark it carries: a band, at least the scan's
    and at most `clock_high`.
  - owner wallet `time_high`: a band, at least the scan's and at most `clock_high`. It is not
    `clock_high` itself even for an active wallet: a record before the wallet's add can be later
    than every record since, after a clock step back (the `rst` brief), so equality with the
    journal-wide value would refuse valid snapshots.
  - `deposit_day`: equality with the limits in force at the snapshot's position.
  - `deposit_daily`: equality with what the scanned credits give.
  The decoder and both oracles also refuse any authorization or wallet `time_high` above
  `clock_high`. No check above is skipped when a side is null or absent: the restore refuses an
  authorization or wallet the scan holds that the object lacks, a missing mark is a decoder
  refusal, and `deposit_day` and `deposit_daily` compare as whole values, empty included
  (`a_null_clock_high_is_refused_and_a_step_back_keeps_the_high_water`).
  `an_authorizations_time_high_above_the_journals_clock_is_refused`,
  `a_recovery_mark_above_the_journals_clock_is_refused`,
  `a_wallets_time_high_above_the_journals_clock_is_refused` and
  `a_clock_high_below_the_journals_records_is_refused` plant each value one past its bound
  (refused) and one inside it (restored); `a_restore_reads_no_more_rows_for_a_longer_journal`
  counts the journal rows a restore reads and requires the same count with a short and a long
  stretch of non-custody records.
- **Why the band is safe.** A value inside the band is one the journal's records could have
  given; which one the writer took is fixed by the snapshot record, whose digest the writer
  journaled under its lease in the hash chain. A restore takes only bytes with that digest, and
  full replay (the drill, the upgrade rehearsal) writes the snapshot again and compares the
  digest, so a wrong mark or a wrong `clock_high` in a named object is a broken digest, as a
  wrong engine balance is: the restore checks a balance only against the newest `balance`
  record and trusts the digest for the rest.
- **The recovery mark is `time_high`.** A recovery preparation is one whose authorization's
  frozen `time_high` is over 60 minutes past its `time`; carrying both carries the mark, so a
  restored writer refuses its broadcast in any state as full replay does.
- **What is lifted.** `Ledgers::holds_expiry_clock`, `Ledgers::authorization_ages_known` and
  `Book::limits_have_deposit_day` are removed: the writer writes, and a restore takes, a snapshot
  across a clock step back, beside a closed withdrawal that may reopen, after a recovery
  preparation, and of a five-key journal. Restore applies `Ledgers::snapshot_hold` (1zr's holds,
  until part 3) to the state it rebuilt, as the writer does.
- **Not in part 1.** `DEPOSIT_DAY_MAINNET_LATER` stays `True` and the mainnet vectors keep the
  four-key form; the rehearsal journal stays refused at replay and snapshot (`REHEARSAL_LATER`),
  so `a_rehearsal_journal_enforces_deposit_day` waits; a four-key journal still refuses a five-key
  `limits_changed`. Parts 2a and 2b bring these, and 2a regenerates the vectors.

Tests (part 1): `a_restore_keeps_an_authorizations_high_water_time_after_a_clock_step_back`,
`an_authorizations_time_high_above_the_journals_clock_is_refused`,
`a_recovery_mark_above_the_journals_clock_is_refused`,
`a_wallets_time_high_above_the_journals_clock_is_refused`,
`a_clock_high_below_the_journals_records_is_refused`,
`a_restore_reads_no_more_rows_for_a_longer_journal`,
`a_restore_after_a_clock_step_back_keeps_a_pending_wallet_active`,
`a_snapshot_with_an_unprepared_authorization_is_written_and_restored`,
`a_snapshot_whose_high_water_time_is_below_the_journals_is_refused`,
`a_restore_and_a_full_replay_agree_on_every_clock_derived_state`,
`a_snapshot_restore_keeps_deposit_daily`, `a_restore_computes_the_same_age` (its first half now
requires both encoders to write the stepped cut and a restore to take it), and the writer's
`a_damaged_newest_snapshot_falls_back_and_pays_once`. The slice 2 tests that asserted a hold
"until slice 15" now assert the snapshot is written and restored with the same times.

Wrong builds: restore the scan's `time_high` instead of the carried one; take a carried
`time_high` below the scan's; tick the restore with a journal-wide maximum; drop `deposit_daily`
from the restore; keep a wallet pending whose carried `time_high` reaches `active_at`.

### Slice 15, part 2a: the deposit-day switch for mainnet (2026-12-19)

- **The switch.** `check/journal_lines.py` sets `DEPOSIT_DAY_MAINNET_LATER = False`. Every
  mainnet journal now takes only the five-key `limits`, with section 3.3's launch values (slice 0:
  "then a mainnet journal takes the five-key form only"). This holds at every stage of plan
  1zr's line, so the checker drops the exception for stage `S1` (`not legacy`). The generators
  write the vectors again: `python3 -I check/journal_lines_selftest.py --write-mainnet` writes
  `record_lines_mainnet.json`, and `--write-pilot-eth` writes the pilot-eth `mainnet_usdt`
  journal. Each journey keeps its records in the same order. Its launch takes the five-key
  launch values, and each `limits_changed` lowers the same caps from them. The two rehearsal
  journals stay byte for byte.
- **The writer refuses a four-key pilot-rules launch.** `check_pilot_caps` refuses a limits map
  without `deposit_day` ("a pilot-rules journal's limits carry deposit_day"). So
  `check_pilot_launch` refuses a four-key mainnet launch, when it is written and when it is
  replayed. After that, the four-key refusal of a five-key change (section 3.2, "Until slice
  15") cannot be reached. A pilot-rules journal launches five-key and cannot drop the key, and
  every other journal refuses the key. The refusal and the 50,000 branch of `check_pilot_caps`
  are removed. `a_four_key_journal_refuses_a_five_key_change` becomes
  `a_four_key_pilot_rules_launch_is_refused`.
- **The snapshot.** A `pilot` map's `deposit_day` holds exactly `BTC` and `USDT`. An empty one is
  refused, in the Rust decoder and in both oracles. The snapshot's caps are held to section
  3.3's maxima only, so the branch for spec 1m's 50,000 pins goes. Each check has a planted case,
  "spec 1m's pins with an empty deposit_day" (part 1's fixture form). The Rust decoder takes the
  same planted state from `check/snapshot_encoding_4_selftest.py --dump`.
- **The fixtures.** The `*_state.json` files are kept by hand. Their new values come from the line
  checker's replay of the new vectors, never from reasoning. `snapshot_encoding_4_mainnet_state.json`
  (record 48) and `snapshot_encoding_4_mainnet_early_state.json` (record 29) take `hash`,
  `launch_hash`, `limits`, `deposit_day` and `deposit_daily` from that record. The line checker
  compares each of them with its replay. `snapshot_encoding_4_mainnet_edge_state.json` continues
  record 48 with made-up records, and `snapshot_encoding_4_pilot_eth_state.json` is made up too.
  Both take `launch_hash`, `limits` and `deposit_day` from record 48, and edge also takes
  `deposit_daily`. Both keep their made-up `hash`. `check/snapshot_encoding_4.py` writes each
  `.hex` again.
- **Tests that pinned 50,000.** `mainnet_launch_enforces_rails_and_caps` takes section 3.3's
  maxima. Slice 1 already said that tests pinning 50,000 are replaced, because this plan changes
  that rule. The line checker's mainnet plants now name plan 1zs's checks.
- **Test journals do not change.** `record_lines_format2.json`, `record_lines.json`,
  `snapshot_encoding_4.hex` and the encoding-5 fixtures stay byte for byte. The pilot's journal
  is a test journal, so its encoding and restore do not change.
- **The mainnet deposit-day journey (review round 1, 2026-12-19).** The switch does not go on
  without a mainnet vector that uses it. `record_lines_mainnet.json` gains section 3.2's journey,
  appended after the journal's last record, so every earlier record keeps its position and hash.
  The journal is then in generation 2, after the region-loss recovery, with BTC closing and USDT
  open. On the next UTC day (2026-11-22) a `limits_changed` raises USDT's `net` to its maximum, so
  that `deposit_day` binds before `net`. Seat A takes two USDT credits that reach `deposit_day`
  exactly (60 and 40 USDT), and a third of 5 USDT that day is `over_limit`. On the UTC day after
  (2026-11-23) the 5 USDT is credited out, and it counts toward that day. Then the BTC reset: a
  `limits_changed` lowers BTC's `deposit_day` to 10,000 satoshis, and a BTC arrival of 20,000
  from an active owner wallet is `over_limit`. Step 4 comes before `rail_stopped`, so it is not
  `rail_stopped`, although BTC is closing. A last `limits_changed` restores 180,000. The
  snapshot fixtures sit at records 29 and 48, before the journey, so they do not change. The
  writer replays the journey in every Rust test that replays the whole vector.
- **The checker compares the snapshot's limits (review round 1).** `snapshot_pilot_checks`
  compared `deposit_day` and `deposit_daily` with replay, but not the top-level `limits`. A
  snapshot with BTC's `day` set to 1 passed every check. It now compares the whole `limits` with
  the limits in force at the snapshot's record ("snapshot limits match replay"), and a planted
  case sets BTC's `day` to 1.
- **Not in part 2a.** Rehearsal journals stay refused (`REHEARSAL_LATER`, whose text now names
  part 2b).

Tests (part 2a): `a_four_key_pilot_rules_launch_is_refused`,
`a_snapshot_with_spec_1ms_pins_and_no_deposit_day_is_refused`, `mainnet_launch_enforces_rails_and_caps`
at section 3.3's maxima, the line checker's mainnet plants and the mainnet deposit-day journey, and
the snapshot plant "snapshot limits match replay".

Wrong builds: keep the 50,000 branch in the decoder (the planted case is taken); keep `not legacy`
(stage `S1` refuses its own form); take a four-key launch.

### Slice 15, part 2b: rehearsal rails (plan)

A rehearsal journal is refused at replay and at snapshot (`REHEARSAL_LATER`,
`crates/fbx-server/src/ledgers.rs` `check_pilot_launch` and `ledgers/state4.rs` `encoding_4`).
Lifting the refusal alone would only move it: the writer cannot read a `tb` or `bcrt` address.
Part 2b first builds those forms (plan 1zr section 3, "a canonical Bitcoin address has the
human-readable part `tb` on testnet4 and `bcrt` on regtest"). The places to change, as found on
2026-12-19:
- `fbx_journal::canonical_address` (`crates/fbx-journal/src/custody.rs`) takes only `bc`, and only
  when the network is exactly `bitcoin`. For `bitcoin-regtest` it falls through to the Ethereum
  form.
- `fbx_journal::bitcoin_script_address` (`crates/fbx-journal/src/transaction.rs`) always writes the
  `bc` part.
- `inventory_proof` (`ledgers.rs`) expects Ethereum evidence on every network that is not
  exactly `bitcoin`.
- Each `network(..) == "bitcoin"` and `network_of(..) == "bitcoin"` test in `ledgers.rs` (withdrawal
  liveness, change outputs, broadcast checks, live nonces, failures) and in the
  `crates/fbx-server/src/encoding4.rs` decoder (authorizations, failures, attempts, dispositions).
- In both oracles, `mainnet_address` (`check/snapshot_encoding_4.py`, `_5.py`) takes only `bc`, and
  "pilot: present exactly for mainnet rails" refuses a rehearsal journal's `pilot` map.
Then part 2b lifts `REHEARSAL_LATER` at replay and at snapshot, replays `rehearsal_deposit_day`
through the writer (`a_rehearsal_journal_enforces_deposit_day`). The mainnet deposit-day
journey is part 2a's.

### Slice 15, part 3: Ethereum state in the snapshot (plan)

Plan 1zr's four keys from the Rust encoder (house operations, executions, indices, sender
nonces, receipt gas), the S3 and S4 holds lifted, `AUTHORIZATION_TIMES_LATER` and
`PILOT_LAUNCH_LATER`: plan 1zr section 9, "S5 is built in parts".

### Slice 3: the caps on the page's read (fbx-api, class B), 0.5 day

`rails_answer` (`crates/fbx-api/src/http.rs:4335-4356`) adds `account_deposit_day_limit` and, in the
account read, what is left today in and out. Test: `a_mainnet_rails_read_shows_deposit_day`.
Fails today: the read has only `account_day_limit` and `exchange_day_limit`.

### Slice 4: the adapter's signing protocol (fbx-custody, a new crate), 3.5 days

This is the part of Variant M's adapter (plan section 4, 10 days) that this plan governs. Tests run
on regtest and Sepolia with device **emulators** (HWI supports the Trezor emulator; Ledger has
Speculos), not mocks.

Tests: `renews_every_ten_seconds_while_the_owner_signs_for_five_minutes`;
`a_lost_lease_discards_the_signature_and_nothing_is_posted_or_broadcast`;
`asks_the_device_only_after_the_authorization_is_verified`;
`broadcasts_only_after_the_preparation_is_verified`;
`a_restart_resumes_the_same_terms_under_a_higher_token`;
`refuses_to_ask_the_device_for_an_attempt_older_than_fifty_minutes`;
`refuses_an_unsigned_transaction_with_an_extra_output_or_wrong_calldata`;
`signs_a_bitcoin_and_an_ethereum_cancel`; `a_rehearsal_transaction_uses_the_network_chain_id_and_rail_token`;
`the_recovery_signer_from_seed_words_signs_a_cancel`;
`never_writes_signed_bytes_to_disk` (the test reads the adapter's whole data directory after a run);
`a_signed_transaction_with_other_terms_or_a_fee_above_the_cap_is_refused_before_posting`.
They fail today because the crate does not exist.

**Acceptance step (before anything else in the slice is called done):** from the owner's small
host, the adapter takes the custody lease over mutual TLS and reads `rail_state` and
`verified_run` from the pilot's custody listener (on the rehearsal deployment first). The route
from that host to the listener is **not verified** until this step's record exists
(`the_adapter_host_reaches_the_custody_listener`).

Wrong builds: renew only when asked to sign; keep the signature after a token change; broadcast on
`prepared`'s answer before the verified run passes it.

### Slice 5: procedures and the report, 1 day

The runbook rows for 3.3 (BTC reset), 3.5 (phase change), 3.6 (budget), 3.7 (bot funding) and 2.4
(an expired attempt). The daily funding report (3.6), with a test that a planted fourth deposit
crosses 80% and pages, and that an unconfirmed transfer and a reservation count, also for two sends before the watch sees
either. Fails today: there is no report.

**Total: 14 agent-days.** Slices 0 to 2 are gate G1 of the plan (it priced 5 days for the cap key
alone; the age rule adds the rest). Slice 4 sits inside Variant M's adapter estimate.

## 5. Build or buy

| Need | Considered | Choice |
| --- | --- | --- |
| Signing a Bitcoin PSBT on a hardware wallet with no broadcast | Our own device code; vendor apps (they can broadcast); Bitcoin Core's external signer with HWI | **HWI** (Bitcoin Core's Hardware Wallet Interface, 2.0 or newer, which Bitcoin Core's `-signer` uses) to sign a PSBT our watch-only wallet made. Sources: [HWI with Bitcoin Core](https://hwi.readthedocs.io/en/latest/examples/bitcoin-core-usage.html), [Bitcoin Core external signer](https://github.com/bitcoin/bitcoin/blob/master/doc/external-signer.md). **Not spiked:** slice 4 runs it against the emulator first and pins its real output |
| Signing an EIP-1559 transaction on a hardware wallet with no broadcast | Our own Ledger APDU code; Foundry's `cast mktx --ledger` / `--trezor` | **`cast mktx`**, which "builds and signs a transaction, without publishing it" ([Foundry](https://getfoundry.sh/cast/reference/cast-mktx)). **Not spiked** |
| A per-account daily deposit cap | A provider's limits; an outside rate limiter | **A journal key:** only the journal can make replay reach the same answer years later |
| The lifetime budget in dollars | A key per asset | **A procedure with a report:** two per-asset keys would not add up to dollars, and a second format change is not worth it for a US$300 phase |

## 6. Owner rulings (2026-12-04, through the coordinator)

1. **Phase-2 `net`:** 250 USDT and 450,000 sat. Yes.
2. **The adapter** runs on a small host the owner controls, with the device attached only during
   signing. Yes; the route to the custody listener stays **not verified** until slice 4's
   acceptance step.
3. **A cap that cannot be rehearsed is not acceptable for class A.** So `deposit_day` holds in
   rehearsal journals as well as mainnet ones (section 3.2, using plan 1zr's rehearsal journal).
4. **`UNPREPARED_MAX`:** 60 minutes. Yes.

## 7. Review

Codex (`gpt-6.1-terra`, high effort, read-only), three rounds, 2026-12-04. Every finding was accepted
and fixed, one (round 3, two nonces) in part.

| Round | Finding | Ruling |
| --- | --- | --- |
| 1 P1 | The full transaction and fee are not authorized before signing | Fixed in the adapter (2.3 item 4). A digest in `attempt_authorized` was declined: a format change for a check the adapter and the device screen already make |
| 1 P1 | A mined expired attempt had no record; `house_adjusted` cannot end the withdrawal | Fixed: R1x journals the chain's bytes while paused and the completion ends it |
| 1 P1 | Record times are not monotone across steps | Fixed: deposit days never move back (3.2); ages use the high-water time (2.4) |
| 1 P2 | Expiry does not bound how long a hold is stuck | Fixed: the claim now says liveness rests on the device or the seed-word recovery signer |
| 1 P2 | One cancel may not cover every live attempt | Fixed: the cancel conflicts with each live attempt |
| 1 P2 | The budget report can be stale | Fixed: run before each transfer, with unseen transfers and a reservation |
| 1 P2 | `net` 0 does not stop credits; cycling makes room | Fixed: text corrected; `deposit_day` 0 stops credits |
| 1 P3 | Phase-2 resume threshold contradicted spec 1m | Fixed in spec 1m |
| 2 P1 | An R1x preparation could be broadcast after resume | Fixed: a recovery preparation is never broadcast, and R3 stays until the withdrawal ends |
| 2 P2 | Expiry could reverse after a clock step back | Fixed: the high-water time |
| 2 P2 | R1x missed `in_flight` and a since-removed destination | Fixed |
| 2 P2 | Two live Ethereum nonces need two cancels | Fixed |
| 2 P2 | A send not yet seen could fall out of the report | Fixed: reservations persist until matched |

| 3 P1 | R1x bytes in the journal could be broadcast by a journal reader and race the cancel | Fixed: an R1x preparation is taken only in one transaction with its final completion |
| 3 P2 | The adapter's checks covered only sends on mainnet | Fixed: checks by attempt kind and rail, cancels and rehearsal chain ids and tokens included |
| 3 P2 | With two live Ethereum nonces a completion does not kill the other cancel | Fixed in part: R1x is refused then, and that case keeps spec 1c's "left to hands" path; per-nonce booking of a stray cancel's gas was declined as out of proportion to a case needing a deep reorg and a leaked signature together |

Round 3 (coordinator's request) covered the round-2 fixes, the rehearsal-journal change and the
shared format gate with plan 1zr. Its fixes were not reviewed again.
